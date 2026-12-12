//! A small generator of numbers for the tests that make random input.
//!
//! The generator is the xorshift64 generator. It needs no dependency, and a
//! seed gives the same numbers on each machine.

/// A generator of numbers (xorshift64). The seed must not be 0.
pub struct Rng(pub u64);

impl Rng {
    /// A generator for any seed: the seed is mixed first, so near seeds give
    /// different numbers, and 0 is a good seed.
    pub fn from_seed(seed: u64) -> Rng {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for _ in 0..4 {
            rng.next();
        }
        rng
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A number in `0..n`. `n` must not be 0.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// A number in `lo..=hi`.
    pub fn between(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as usize) as i64
    }

    /// `true` in `percent` of 100 calls.
    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    /// One of the items of a list that is not empty.
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

#[test]
fn the_same_seed_gives_the_same_numbers() {
    let mut a = Rng::from_seed(0);
    let mut b = Rng::from_seed(0);
    let mut c = Rng::from_seed(1);
    let first: Vec<u64> = (0..5).map(|_| a.next()).collect();
    assert_eq!(first, (0..5).map(|_| b.next()).collect::<Vec<u64>>());
    assert_ne!(first[0], c.next());
    for _ in 0..200 {
        assert!(a.below(7) < 7);
        assert!((-3..=2).contains(&a.between(-3, 2)));
        assert!(*a.pick(&[1, 2, 3]) > 0);
    }
    assert!((0..200).any(|_| a.chance(50)) && (0..200).any(|_| !a.chance(50)));
}
