use super::{INVERSE, multiply, row};

// Independent oracle. Form the full polynomial product, then divide by the
// monic polynomial 0x11d. No loop, table or coefficient comes from the codec.
pub(crate) fn product(x: u8, y: u8) -> u8 {
    let mut p = 0u16;
    for bit in 0..8 {
        if y & (1 << bit) != 0 {
            p ^= (x as u16) << bit;
        }
    }
    for bit in (8..=14).rev() {
        if p & (1 << bit) != 0 {
            p ^= 0x11d << (bit - 8);
        }
    }
    p as u8
}

// Direct Lagrange products, with denominators inverted by finite search.
pub(crate) struct Reference {
    table: Vec<[u8; 256]>,
    inverse: [u8; 256],
}

impl Reference {
    pub(crate) fn new() -> Self {
        let table: Vec<_> = (0..=255)
            .map(|x| std::array::from_fn(|y| product(x, y as u8)))
            .collect();
        let mut inverse = [0; 256];
        for i in 1..256 {
            inverse[i] = table[i].iter().position(|&v| v == 1).unwrap() as u8;
        }
        Self { table, inverse }
    }

    fn mul(&self, x: u8, y: u8) -> u8 {
        self.table[x as usize][y as usize]
    }

    pub(crate) fn weights(&self, xs: &[u8], t: u8) -> Vec<u8> {
        xs.iter()
            .map(|&x| {
                let (mut numerator, mut denominator) = (1, 1);
                for &y in xs {
                    if x != y {
                        numerator = self.mul(numerator, t ^ y);
                        denominator = self.mul(denominator, x ^ y);
                    }
                }
                assert_ne!(denominator, 0);
                self.mul(numerator, self.inverse[denominator as usize])
            })
            .collect()
    }
}

#[test]
fn scalar_matches_polynomial_remainders() {
    for x in 0..=255 {
        for y in 0..=255 {
            assert_eq!(multiply(x, y), product(x, y), "x={x} y={y}");
        }
    }
    for d in 1..32 {
        assert_eq!(product(d, INVERSE[d as usize]), 1, "divisor={d}");
    }
}

#[test]
fn position_limits_and_duplicates() {
    assert!(row(0, 1, 0, &[]).is_none());
    assert!(row(1, 0, 0, &[0]).is_none());
    assert!(row(21, 1, 21, &(0..21).collect::<Vec<_>>()).is_none());
    assert!(row(20, 5, 20, &(0..20).collect::<Vec<_>>()).is_none());
    assert!(row(5, 2, 0, &[1, 2, 3, 4, 6]).is_none());
    assert!(row(3, 1, 1, &[0, 2]).is_none());
    assert!(row(3, 1, 1, &[0, 2, 3, 3]).is_none());
    assert!(row(3, 1, 1, &[2, 3, 2]).is_none());
    assert!(row(3, 1, 1, &[2, 1, 0]).is_none());
    assert!(row(3, 1, 1, &[0, 2, 4]).is_none());
    assert!(row(3, 1, 4, &[0, 2, 3]).is_none());
    assert!(row(usize::MAX, 1, 1, &[0]).is_none());
    assert!(row(1, usize::MAX, 1, &[0]).is_none());
    assert!(row(1, 1, usize::MAX, &[0]).is_none());
    assert_eq!(row(1, 1, 0, &[1]).unwrap()[0], 1);
    assert_eq!(&row(2, 1, 2, &[0, 1]).unwrap()[..2], &[3, 2]);
}

#[test]
fn unequal_positions_in_any_order() {
    let oracle = Reference::new();
    for n in 1usize..=20 {
        for m in 1..=n.div_ceil(5) {
            for target in 0..n + m {
                let mut xs: Vec<_> = (0..(n + m) as u8)
                    .rev()
                    .filter(|&x| x as usize != target)
                    .take(n)
                    .collect();
                for _ in 0..2 {
                    let actual = row(n, m, target, &xs).unwrap();
                    assert_eq!(
                        &actual[..n],
                        oracle.weights(&xs, target as u8),
                        "n={n} m={m} target={target} xs={xs:?}"
                    );
                    xs.reverse();
                }
            }
        }
    }
}
