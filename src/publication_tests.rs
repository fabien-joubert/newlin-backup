use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Head(u64, Id);
impl Position for Head {
    fn sequence(&self) -> u64 {
        self.0
    }
    fn digest(&self) -> Id {
        self.1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    Before,
    Lost,
    Denied,
    Mismatch,
    Short,
    Empty,
    Normal,
}
struct Key {
    stored: Option<Vec<u8>>,
    calls: Vec<&'static str>,
    cut: Cut,
}
impl Key {
    fn new(cut: Cut) -> Self {
        Self {
            stored: None,
            calls: vec![],
            cut,
        }
    }
}
impl Slot for Key {
    type Error = &'static str;
    fn create(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        self.calls.push("create");
        if self.stored.is_some() {
            return Err("occupied");
        }
        if self.cut == Cut::Before {
            return Err("before");
        }
        if self.cut != Cut::Empty {
            self.stored = Some(bytes.to_vec());
        }
        if self.cut == Cut::Lost {
            return Err("lost");
        }
        Ok(())
    }
    fn read(&mut self) -> Result<Vec<u8>, Self::Error> {
        self.calls.push("read");
        let mut v = self.stored.clone().ok_or("missing")?;
        match self.cut {
            Cut::Denied => return Err("denied"),
            Cut::Mismatch => *v.last_mut().unwrap() ^= 1,
            Cut::Short => {
                v.pop();
            }
            _ => {}
        }
        Ok(v)
    }
    fn invalid(&self, msg: &'static str) -> Self::Error {
        msg
    }
}

#[test]
fn crash_or_lost_reply_cannot_acknowledge_the_wrong_head() {
    let old = Head(10, [4; 32]);
    let candidate = Head(11, [5; 32]);
    let bytes = b"complete root";
    for cut in [
        Cut::Before,
        Cut::Lost,
        Cut::Denied,
        Cut::Mismatch,
        Cut::Short,
        Cut::Empty,
        Cut::Normal,
    ] {
        let mut key = Key::new(cut);
        let mut head = old;
        let mut uncertain = false;
        let result = install(&mut key, &mut uncertain, &mut head, candidate, old.1, bytes);
        let success = cut == Cut::Normal;
        assert_eq!(result.is_ok(), success, "{cut:?}");
        assert_eq!(uncertain, !success);
        assert_eq!(head, if success { candidate } else { old });
        if matches!(cut, Cut::Before | Cut::Lost) {
            assert_eq!(key.calls, ["create"]);
        } else {
            assert_eq!(key.calls, ["create", "read"]);
        }
        let installed = !matches!(cut, Cut::Before | Cut::Empty);
        assert_eq!(key.stored.as_deref(), installed.then_some(bytes.as_slice()));
        key.cut = Cut::Normal;
        let mut rival = old;
        let mut pending = false;
        let contender = Head(11, [6; 32]);
        let result = install(
            &mut key,
            &mut pending,
            &mut rival,
            contender,
            old.1,
            b"rival",
        );
        assert_eq!(result.is_ok(), !installed);
        assert_eq!(pending, installed);
        assert_eq!(
            key.stored.unwrap(),
            if installed { &bytes[..] } else { &b"rival"[..] }
        );
    }
}

#[test]
fn reject_bad_chain_before_touching_storage() {
    for (n, m) in [(0, 0), (2, 2), (4, 6), (u64::MAX, 0), (u64::MAX, u64::MAX)] {
        let mut key = Key::new(Cut::Normal);
        let mut head = Head(n, [1; 32]);
        let mut pending = false;
        assert!(
            install(
                &mut key,
                &mut pending,
                &mut head,
                Head(m, [2; 32]),
                [1; 32],
                b"bad"
            )
            .is_err()
        );
        assert_eq!(head.0, n);
        assert!(pending && key.calls.is_empty());
    }
    assert_eq!(next(0), Some(1));
    assert_eq!(next(u64::MAX - 1), Some(u64::MAX));
    assert_eq!(next(u64::MAX), None);
    for i in 0..32 {
        let mut key = Key::new(Cut::Normal);
        let mut head = Head(4, [1; 32]);
        let mut parent = head.1;
        parent[i] ^= 1;
        let mut pending = false;
        assert!(
            install(
                &mut key,
                &mut pending,
                &mut head,
                Head(5, [2; 32]),
                parent,
                b"bad"
            )
            .is_err()
        );
        assert!(pending && key.calls.is_empty());
    }
}

#[test]
fn replay_requires_the_original_identity() {
    let value = [8; 32];
    let row = Some(([1; 32], value));
    assert_eq!(classify(None, [1; 32]), Replay::New);
    assert_eq!(classify(row, [1; 32]), Replay::Existing(value));
    for i in 0..32 {
        let mut changed = [1; 32];
        changed[i] ^= 1;
        assert_eq!(classify(row, changed), Replay::Conflict);
    }
}
