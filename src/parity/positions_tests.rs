use super::*;

#[test]
fn descending_prefix_and_exhaustion() {
    for floor in 0..=5 {
        for upper in 0..=5 {
            for hit in 0..=6 {
                for fail in [false, true] {
                    let mut seen = Vec::new();
                    let actual = descend(floor, upper, &mut |position| {
                        seen.push(position);
                        if position != hit {
                            Ok(None)
                        } else if fail {
                            Err(hit)
                        } else {
                            Ok(Some(hit))
                        }
                    });
                    let eligible = floor < hit && hit <= upper;
                    assert_eq!(
                        seen,
                        ((floor + 1)..=upper)
                            .rev()
                            .take_while(|&n| !eligible || n >= hit)
                            .collect::<Vec<_>>()
                    );
                    assert_eq!(
                        actual,
                        if eligible && fail {
                            Err(hit)
                        } else {
                            Ok(eligible.then_some(hit))
                        }
                    );
                }
            }
        }
    }
}

#[test]
fn upper_boundary_and_budget() {
    let last = u64::MAX;
    let mut seen = Vec::new();
    let result = descend(last - 2, last, &mut |position| {
        seen.push(position);
        Ok::<_, ()>(None::<()>)
    });
    assert_eq!(result, Ok(None));
    assert_eq!(seen, [last, last - 1]);
    for used in [0, 1, 2, last - 1, last] {
        for limit in [None, Some(0), Some(1), Some(2), Some(last)] {
            let expected = used.checked_add(1).filter(|n| *n <= limit.unwrap_or(last));
            assert_eq!(charge(used, limit), expected);
        }
    }
}
