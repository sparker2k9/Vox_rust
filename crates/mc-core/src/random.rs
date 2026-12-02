//! A bit-exact reimplementation of `java.util.Random` (the 48-bit LCG).
//!
//! This is the random number generator the vanilla game uses for all
//! world generation and gameplay RNG (via `LegacyRandomSource`), so exact
//! behavioral parity is a hard requirement for the project.
//!
//! The algorithm (documented in the `java.util.Random` specification):
//!
//! * The seed is scrambled on construction: `(seed ^ 0x5DEECE66D) & (2^48 - 1)`.
//! * `next(bits)`: `seed = (seed * 0x5DEECE66D + 0xB) & (2^48 - 1)`, then
//!   return the top `bits` bits of the new seed, reinterpreted as a signed
//!   32-bit integer.
//! * `nextInt(bound)` uses a power-of-two fast path (`(bound * next(31)) >> 31`)
//!   and otherwise a rejection loop whose overflow check is performed with
//!   **32-bit wrapping** arithmetic; replicating that wrapping is essential
//!   to match Java's output.
//! * `nextGaussian` is Marsaglia's polar method with the second value cached
//!   for the following call.
//!
//! Behavior is verified against committed fixtures generated from an
//! independent big-integer reference implementation, and (when a JDK is
//! available on the machine) directly against real Java by the differential
//! test in `tests/horizon-tests`.

/// The LCG multiplier, `0x5DEECE66D`.
pub const JAVA_LCG_MULTIPLIER: u64 = 0x5_DEEC_E66D;
/// The LCG addend, `0xB`.
pub const JAVA_LCG_ADDEND: u64 = 0xB;

const MASK_48: u64 = (1 << 48) - 1;
const DOUBLE_UNIT: f64 = 1.0 / ((1u64 << 53) as f64);

/// Java-compatible pseudorandom number generator.
///
/// `Clone` copies the full generator state (current seed plus any cached
/// second Gaussian), matching what a Java copy of the object would resume
/// from.
#[derive(Clone, Debug)]
pub struct JavaRandom {
    /// Current internal seed, always masked to 48 bits (the "scrambled"
    /// state Java keeps in its private `seed` field).
    seed: u64,
    /// Cached second value produced by the polar-method Gaussian, returned
    /// by the call following the one that computed it.
    next_next_gaussian: Option<f64>,
}

impl JavaRandom {
    /// Creates a generator seeded exactly like `new java.util.Random(seed)`.
    pub fn new(seed: i64) -> Self {
        let mut rng = JavaRandom {
            seed: 0,
            next_next_gaussian: None,
        };
        rng.set_seed(seed);
        rng
    }

    /// Re-seeds the generator like Java's `setSeed`: the Gaussian cache is
    /// cleared and the seed is scrambled with the multiplier.
    pub fn set_seed(&mut self, seed: i64) {
        self.seed = ((seed as u64) ^ JAVA_LCG_MULTIPLIER) & MASK_48;
        self.next_next_gaussian = None;
    }

    /// The core `next(bits)` primitive: advances the LCG and returns the
    /// top `bits` bits as a signed 32-bit value. `bits` must be 1..=32.
    ///
    /// Exposed publicly because Minecraft code paths (e.g. legacy terrain
    /// generators) occasionally call it directly via `Random`-like APIs.
    pub fn next_bits(&mut self, bits: u32) -> i32 {
        debug_assert!((1..=32).contains(&bits), "bits must be in 1..=32");
        self.seed = self
            .seed
            .wrapping_mul(JAVA_LCG_MULTIPLIER)
            .wrapping_add(JAVA_LCG_ADDEND)
            & MASK_48;
        // The top `bits` bits of a 48-bit value fit in 32 bits; `as i32`
        // reproduces Java's `(int)` truncation for bits == 32.
        (self.seed >> (48 - bits)) as i32
    }

    /// Java's `nextInt()`: a full signed 32-bit value.
    pub fn next_i32(&mut self) -> i32 {
        self.next_bits(32)
    }

    /// Java's `nextInt(bound)`: a uniform value in `0..bound`.
    ///
    /// # Panics
    /// Panics if `bound <= 0`, exactly like Java throws
    /// `IllegalArgumentException("Bound must be positive")`.
    pub fn next_i32_bound(&mut self, bound: i32) -> i32 {
        assert!(bound > 0, "Bound must be positive");
        if (bound as u32).is_power_of_two() {
            // Java: (int)((bound * (long)next(31)) >> 31)
            let r = (bound as i64 * self.next_bits(31) as i64) >> 31;
            r as i32
        } else {
            // Java's rejection loop. The overflow guard must be evaluated
            // with 32-bit wrapping semantics: `bits - val + (bound - 1)`
            // can overflow an i32 for large bounds, and Java treats the
            // wrapped (negative) result as "reject and retry".
            loop {
                let bits = self.next_bits(31);
                let val = bits % bound;
                if bits
                    .wrapping_sub(val)
                    .wrapping_add(bound.wrapping_sub(1))
                    < 0
                {
                    continue;
                }
                return val;
            }
        }
    }

    /// Java's `nextLong()`: two `next(32)` draws, the low word
    /// sign-extended when added.
    pub fn next_i64(&mut self) -> i64 {
        let hi = self.next_bits(32) as i64;
        let lo = self.next_bits(32) as i64;
        (hi << 32).wrapping_add(lo)
    }

    /// Java's `nextFloat()`: `next(24) / 2^24`, in `[0, 1)`.
    pub fn next_f32(&mut self) -> f32 {
        self.next_bits(24) as f32 / (1u32 << 24) as f32
    }

    /// Java's `nextDouble()`: `((next(26) << 27) + next(27)) / 2^53`,
    /// in `[0, 1)`.
    pub fn next_f64(&mut self) -> f64 {
        let hi = self.next_bits(26) as i64;
        let lo = self.next_bits(27) as i64;
        let bits = (hi << 27) + lo;
        bits as f64 * DOUBLE_UNIT
    }

    /// Java's `nextGaussian()`: standard deviation 1, mean 0. Uses
    /// Marsaglia's polar method; every other call returns the cached
    /// second value from the previous rejection round.
    ///
    /// Note: Java computes the multiplier with `StrictMath.sqrt` and
    /// `StrictMath.log`. `sqrt` is IEEE-exact everywhere; `log` is not
    /// specified bit-exactly, so the last ulp of this method's output may
    /// differ from Java depending on the platform libm. The differential
    /// test against a real JVM (when available) measures this directly.
    pub fn next_gaussian(&mut self) -> f64 {
        if let Some(cached) = self.next_next_gaussian.take() {
            return cached;
        }
        loop {
            // Java (JDK 17+): two 53-bit uniforms drawn as
            // ((long)next(26) << 27) + next(27), scaled by 2^-53.
            let d1 = {
                let hi = self.next_bits(26) as i64;
                let lo = self.next_bits(27) as i64;
                ((hi << 27) + lo) as f64 * DOUBLE_UNIT
            };
            let d2 = {
                let hi = self.next_bits(26) as i64;
                let lo = self.next_bits(27) as i64;
                ((hi << 27) + lo) as f64 * DOUBLE_UNIT
            };
            let v1 = 2.0 * d1 - 1.0;
            let v2 = 2.0 * d2 - 1.0;
            let s = v1 * v1 + v2 * v2;
            if s >= 1.0 || s == 0.0 {
                continue;
            }
            // Java: StrictMath.sqrt(-2 * StrictMath.log(s) / s)
            let multiplier = ((-2.0 * s.ln()) / s).sqrt();
            self.next_next_gaussian = Some(v2 * multiplier);
            return v1 * multiplier;
        }
    }

    /// The current internal (scrambled) 48-bit seed. Useful for debugging
    /// and for tests that checkpoint generator state.
    pub fn internal_seed(&self) -> u64 {
        self.seed
    }
}

impl PartialEq for JavaRandom {
    fn eq(&self, other: &Self) -> bool {
        // Compare full observable state; the Gaussian cache participates
        // because it affects the next output.
        self.seed == other.seed && self.next_next_gaussian == other.next_next_gaussian
    }
}

impl Eq for JavaRandom {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_scrambling_matches_java() {
        let r = JavaRandom::new(0);
        assert_eq!(r.internal_seed(), 0x5DEECE66D & MASK_48);
        // (Long.MIN_VALUE ^ multiplier) & mask
        let r = JavaRandom::new(i64::MIN);
        assert_eq!(
            r.internal_seed(),
            ((i64::MIN as u64) ^ JAVA_LCG_MULTIPLIER) & MASK_48
        );
        // set_seed must reset the Gaussian cache like Java's setSeed
        let mut r = JavaRandom::new(42);
        r.next_gaussian();
        r.set_seed(42);
        assert_eq!(r, JavaRandom::new(42));
    }

    #[test]
    fn lcg_advance_matches_reference() {
        // The authoritative sequences live in tests/fixtures/
        // random_sequences.json, generated by the independent big-integer
        // reference script (tests/tools/gen_random_fixtures.ps1) and, when
        // a JDK is present, re-verified against real Java by the
        // differential test. Structural checks only here.
        let mut r = JavaRandom::new(0);
        let _first = r.next_i32();
        // Internal seed must always stay masked to 48 bits.
        assert_eq!(r.internal_seed() & !((1u64 << 48) - 1), 0);
    }

    #[test]
    fn gaussian_cache_behaves_like_java() {
        // Re-seeding must clear the cached second Gaussian: replaying the
        // same seed always yields the same pair, in the same order.
        let mut a = JavaRandom::new(7);
        let (a1, a2) = (a.next_gaussian(), a.next_gaussian());
        let mut b = JavaRandom::new(7);
        b.next_gaussian(); // leaves a cached second value behind
        b.set_seed(7); // must discard it
        let (b1, b2) = (b.next_gaussian(), b.next_gaussian());
        assert_eq!((a1, a2), (b1, b2));
    }

    #[test]
    fn gaussian_distribution_is_standard_normal() {
        // Statistical check (the bit-exact check needs a real JVM and runs
        // in the differential test): mean ~0, standard deviation ~1.
        let mut rng = JavaRandom::new(1);
        let n = 20_000;
        let mut sum = 0.0;
        let mut sum_sq = 0.0;
        for _ in 0..n {
            let v = rng.next_gaussian();
            assert!(v.is_finite(), "gaussian must be finite, got {v}");
            sum += v;
            sum_sq += v * v;
        }
        let mean = sum / n as f64;
        let variance = sum_sq / n as f64 - mean * mean;
        assert!(mean.abs() < 0.05, "mean {mean} too far from 0");
        let std = variance.sqrt();
        assert!((0.95..1.05).contains(&std), "std {std} too far from 1");
    }

    #[test]
    fn next_int_bound_rejects_invalid() {
        let mut rng = JavaRandom::new(0);
        let result = std::panic::catch_unwind(move || rng.next_i32_bound(0));
        assert!(result.is_err(), "nextInt(0) must panic like Java throws");
    }

    #[test]
    fn next_int_bound_respects_range_and_uniformity() {
        // bound=1 always yields 0; large samples stay in range and cover
        // every bucket, exercising the power-of-two and rejection paths.
        let mut rng = JavaRandom::new(12345);
        for _ in 0..100 {
            assert_eq!(rng.next_i32_bound(1), 0);
        }
        for bound in [2i32, 3, 10, 16, 97, 1000, 65536, 2_000_000_000] {
            // Only small bounds can be expected to cover every bucket in
            // 10k samples; for large bounds staying in range is the check.
            let coverage = bound <= 100;
            let mut seen = vec![false; coverage.then(|| bound as usize).unwrap_or(0)];
            for _ in 0..10_000 {
                let v = rng.next_i32_bound(bound);
                assert!((0..bound).contains(&v), "nextInt({bound}) produced {v}");
                if !seen.is_empty() {
                    seen[v as usize] = true;
                }
            }
            if coverage {
                assert!(
                    seen.iter().all(|&s| s),
                    "nextInt({bound}) missed buckets over 10k samples"
                );
            }
        }
    }
}
