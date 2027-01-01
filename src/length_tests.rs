use super::*;

#[test]
fn read_bound_and_eof() {
    for remaining in [0, 1, 2, 1024, u32::MAX as u64, u64::MAX - 1, u64::MAX] {
        for n in [0, 1, 2, 3, 1024, 1025, usize::MAX - 1, usize::MAX] {
            let cap = u128::from(remaining) + 1;
            assert_eq!(limit(remaining, n) as u128, cap.min(n as u128));
            let expected = match (n, remaining) {
                (0, 0) => Some(0),
                (0, _) => None,
                _ => remaining.checked_sub(n as u64),
            };
            assert_eq!(advance(remaining, n), expected);
        }
    }
}
