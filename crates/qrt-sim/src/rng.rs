//! Deterministic, documented PRNG: SplitMix64 seeding of xoshiro256**.
//!
//! The algorithm name and version are part of the reproducibility contract:
//! `qrt-xoshiro256starstar-splitmix64-v1`. Changing it requires a documented
//! versioned migration and invalidates same-seed replay expectations.

#[derive(Debug, Clone)]
pub struct Rng {
    state: [u64; 4],
}

pub const RNG_ALGORITHM: &str = "qrt-xoshiro256starstar-splitmix64-v1";

impl Rng {
    pub(crate) fn snapshot(&self) -> [u64; 4] {
        self.state
    }
    pub(crate) fn restore(state: [u64; 4]) -> Option<Self> {
        (state != [0; 4]).then_some(Self { state })
    }
    pub fn from_seed(seed: u64) -> Self {
        let mut sm = seed;
        let mut next = || {
            sm = sm.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = sm;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let mut state = [next(), next(), next(), next()];
        if state.iter().all(|s| *s == 0) {
            state[0] = 1;
        }
        Self { state }
    }

    pub fn next_u64(&mut self) -> u64 {
        let result = self.state[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.state[1] << 17;
        self.state[2] ^= self.state[0];
        self.state[3] ^= self.state[1];
        self.state[1] ^= self.state[2];
        self.state[0] ^= self.state[3];
        self.state[2] ^= t;
        self.state[3] = self.state[3].rotate_left(45);
        result
    }

    /// Uniform in [0, 1) with 53 bits of precision.
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0)
    }

    pub fn next_bool(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }

    pub fn fill(&mut self, out: &mut [f64]) {
        for value in out {
            *value = self.next_f64();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_stream() {
        let mut a = Rng::from_seed(42);
        let mut b = Rng::from_seed(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn different_seeds_differ() {
        let mut a = Rng::from_seed(1);
        let mut b = Rng::from_seed(2);
        let mut equal = true;
        for _ in 0..10 {
            if a.next_u64() != b.next_u64() {
                equal = false;
            }
        }
        assert!(!equal);
    }

    #[test]
    fn floats_are_bounded() {
        let mut rng = Rng::from_seed(7);
        for _ in 0..100_000 {
            let x = rng.next_f64();
            assert!((0.0..1.0).contains(&x));
        }
    }

    #[test]
    fn known_stream_prefix_is_stable() {
        // Golden values lock the reproducibility contract. If this test needs to
        // change, the RNG version must change.
        let mut rng = Rng::from_seed(0);
        assert_eq!(rng.next_u64(), 11_091_344_671_253_066_420u64);
        assert_eq!(rng.next_u64(), 13_793_997_310_169_335_082u64);
    }
}
