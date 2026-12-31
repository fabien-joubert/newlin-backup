use super::*;

#[test]
fn verdict_table() {
    for bits in 0u16..1024 {
        let bit = |i| bits & (1u16 << i) != 0u16;
        let (success, blocked, issued) = (bit(0), bit(1), bit(2));
        let stop = end(success, blocked, issued);
        assert_eq!(
            stop,
            match (blocked, issued, success) {
                (true, true, _) => End::Paused,
                (true, false, _) => End::TooSmall,
                (_, _, true) => End::Complete,
                _ => End::Failed,
            }
        );
        let e = Evidence {
            damaged: bit(3),
            uncertain: bit(4),
            incident: bit(5),
            recovered: bit(6),
            searching: bit(7),
        };
        let (recover, covered) = (bit(8), bit(9));
        let (original, restored) = verdict(stop, e, recover, covered);
        assert_eq!(original == OriginalState::Damaged, e.damaged);
        assert_eq!(
            original == OriginalState::Checked,
            success && !blocked && bits & 0xf8 == 0
        );
        let expected = match (recover, e.incident, e.searching, stop, covered, e.recovered) {
            (false, ..) | (_, false, false, ..) => RecoveryState::NotAttempted,
            (_, _, true, ..) => RecoveryState::SearchIncomplete,
            (_, _, _, End::Failed, false, _) => RecoveryState::Unavailable,
            (_, _, _, End::Complete, true, true) => RecoveryState::Verified,
            (_, _, _, End::Complete, ..) => RecoveryState::NotAttempted,
            _ => RecoveryState::SearchIncomplete,
        };
        assert_eq!(restored, expected, "bits {bits}");
    }
}

#[test]
fn only_original_complete_scan_can_issue_permit() {
    for strict in [false, true] {
        for same in [false, true] {
            for pubs in 0..=2 {
                for blocks in 0..=2 {
                    let result = finish_scan(strict, same, pubs, 1, blocks, 1);
                    match (strict, same && pubs == 1 && blocks == 1) {
                        (_, false) => assert!(matches!(result, Completion::Invalid)),
                        (false, true) => assert!(matches!(result, Completion::Counts)),
                        (true, true) => assert!(matches!(result, Completion::Strict(_))),
                    }
                }
            }
        }
    }
}

#[test]
fn frontier_checks_gaps_wrap_and_overlap() {
    let high = u64::MAX;
    assert_eq!(advance(high - 1, high, high - 1, high, 1), Some(high));
    for (pos, limit, decoded) in [
        (0, 3, 2),
        (2, 3, 2),
        (1, 3, 1),
        (1, 4, 3),
        (1, 1, 0),
        (1, 0, high),
    ] {
        assert_eq!(advance(pos, 3, 1, limit, decoded), None);
    }
}

#[test]
fn budget_matches_wide_integers() {
    let cases = [0u64, 1, 2, u64::MAX - 1, u64::MAX];
    for a in cases {
        for b in cases {
            for c in cases {
                for limit in cases {
                    let sum = a as u128 + b as u128;
                    assert_eq!(fits(a, b, limit, 0, 0, 0, 0), sum < limit as u128);
                    assert_eq!(
                        fits(0, 0, 1, a, b, c, limit),
                        sum + c as u128 <= limit as u128
                    );
                }
            }
        }
    }
}

#[derive(Default)]
struct Pass {
    calls: Vec<&'static str>,
    pause: bool,
    corrupt: bool,
}
impl FilePass for Pass {
    type File = u64;
    type Error = &'static str;
    fn stage(&mut self, file: &u64) -> Result<(), Self::Error> {
        assert_eq!(*file, 42);
        self.calls.push("stage");
        if self.pause { Err("paused") } else { Ok(()) }
    }
    fn verify(&mut self, file: u64) -> Result<(), Self::Error> {
        assert_eq!(file, 42);
        self.calls.push("verify");
        if self.corrupt { Err("digest") } else { Ok(()) }
    }
}

#[test]
fn eof_is_not_a_completed_check() {
    let mut p = Pass {
        pause: true,
        ..Default::default()
    };
    assert_eq!(full_file(&mut p, true, 42), Err("paused"));
    assert_eq!(p.calls, ["stage"]);
    p.pause = false;
    p.corrupt = true;
    assert_eq!(full_file(&mut p, true, 42), Err("digest"));
    p.corrupt = false;
    full_file(&mut p, false, 42).unwrap();
    full_file(&mut p, true, 42).unwrap();
    assert_eq!(
        p.calls,
        ["stage", "stage", "verify", "verify", "stage", "verify"]
    );
}

struct Prefix(u64, Option<u64>);

impl Checkpoints for Prefix {
    type Error = &'static str;
    fn read_offset(&self, i: u64) -> Result<Option<u64>, Self::Error> {
        assert!(i > 0);
        if self.1 == Some(i) {
            return Err("unreadable");
        }
        Ok((i <= self.0).then_some(i + 7))
    }
    fn exhausted(&self) -> Self::Error {
        "overflow"
    }
}

#[test]
fn find_last_offset_or_propagate_read_error() {
    for n in (0..=1025).chain([u64::MAX / 2]) {
        assert_eq!(
            cursor(&Prefix(n, None)),
            Ok((n + 1, if n == 0 { 0 } else { n + 7 }))
        );
    }
    assert_eq!(cursor(&Prefix(1 << 63, None)), Err("overflow"));
    for probe in [1, 2, 4, 8, 16, 12, 14, 13] {
        assert_eq!(cursor(&Prefix(13, Some(probe))), Err("unreadable"));
    }
}
