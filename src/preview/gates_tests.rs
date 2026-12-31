use super::*;
#[test]
fn every_gate() {
    for a in [false, true] {
        for b in [false, true] {
            for c in [false, true] {
                assert_eq!(ready(a, b, c), (a, b, c) == (false, true, false));
                assert_eq!(
                    release(a, 1, u64::from(b), c),
                    (a, b, c) == (true, true, false)
                );
            }
        }
        for name in ["", "p", "ph", "phO", "pho", "PHO", "pho/"] {
            assert_eq!(allows(a, b"pho", name.as_bytes()), !a || name == "pho");
        }
    }
}
