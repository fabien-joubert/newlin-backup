use super::*;

struct Probe {
    calls: usize,
    fail: bool,
}
impl Root for Probe {
    type Error = ();
    fn sync(&mut self) -> Result<(), ()> {
        self.calls += 1;
        if self.fail { Err(()) } else { Ok(()) }
    }
}

#[test]
fn sync_before_reuse() {
    let current = [11, 42];
    for known in [None, Some([11, 41]), Some([10, 42]), Some(current)] {
        for created in [false, true] {
            for fail in [false, true] {
                let mut root = Probe { calls: 0, fail };
                let mut cached = known;
                let sync = created || known != Some(current);
                let result = prepare(&mut root, &mut cached, current, created);
                assert_eq!(root.calls, usize::from(sync));
                assert_eq!(result.is_err(), sync && fail);
                assert_eq!(cached, result.ok().map(|()| current));
                root.fail = false;
                prepare(&mut root, &mut cached, current, false).unwrap();
                assert_eq!(root.calls, usize::from(sync) + usize::from(sync && fail));
                assert_eq!(cached, Some(current));
            }
        }
    }
}
