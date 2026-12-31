use super::*;

struct Trace {
    step: usize,
    cut: usize,
    n: usize,
    sync: bool,
}
impl Trace {
    fn next(&mut self) -> Result<(), usize> {
        self.step += 1;
        if self.step == self.cut {
            Err(self.step)
        } else {
            Ok(())
        }
    }
}
impl Batch for Trace {
    type Error = usize;
    fn invalid(&self) -> usize {
        0
    }
    fn len(&self) -> usize {
        self.n
    }
    fn intentions(&mut self) -> Result<(), usize> {
        assert_eq!(self.step, 0);
        self.next()
    }
    fn install(&mut self, i: usize) -> Result<bool, usize> {
        assert_eq!(self.step, 1 + 2 * i);
        self.next()?;
        Ok(i != 1)
    }
    fn record(&mut self, i: usize, ok: bool) -> Result<(), usize> {
        assert_eq!(self.step, 2 + 2 * i);
        assert_eq!(ok, i != 1);
        self.next()
    }
    fn sync_results(&mut self) -> Result<(), usize> {
        assert_eq!(self.step, 1 + 2 * self.n);
        self.next()?;
        self.sync = true;
        Ok(())
    }
}
#[test]
fn every_cut_stops_the_batch() {
    for n in [1, 3, 7] {
        for cut in 0..=2 * n + 2 {
            let mut t = Trace {
                step: 0,
                cut,
                n,
                sync: false,
            };
            let result = publish(&mut t, n);
            if cut == 0 {
                assert_eq!(result, Ok(()));
                assert!(t.sync);
            } else {
                assert_eq!(result, Err(cut));
                assert_eq!(t.step, cut);
                assert!(!t.sync);
            }
        }
    }
    for n in [0, 4] {
        let mut t = Trace {
            step: 0,
            cut: 0,
            n,
            sync: false,
        };
        assert_eq!(publish(&mut t, 3), Err(0));
        assert_eq!(t.step, 0);
    }
}
#[test]
fn phase_and_retry_truth_tables() {
    for (a, b, can_retry, phase) in [
        (false, false, false, true),
        (true, false, false, false),
        (false, true, false, false),
        (true, true, true, true),
    ] {
        assert_eq!(retry(a, b), can_retry);
        assert_eq!(permitted(a, b), phase);
    }
}

#[test]
fn only_complete_reports_can_close() {
    assert!(complete(0, 0, 0, 0, false));
    assert!(complete(3, 3, 2, 2, true));
    assert!(!complete(2, 1, 1, 1, true));
    assert!(!complete(2, 2, 1, 2, true));
    assert!(!complete(1, 1, 2, 2, true));
    assert!(!complete(2, 2, 2, 2, false));
}
