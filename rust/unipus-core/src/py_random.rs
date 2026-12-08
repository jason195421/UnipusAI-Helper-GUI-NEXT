//! CPython-compatible Mersenne Twister used by the accuracy controller.
//!
//! The Python implementation relies on `random.Random`, so seeded runs must
//! produce the exact same streams for `uniform`, `choice`, `sample` and
//! `randrange`. Re-implementing MT19937 here keeps those results stable after
//! the migration.

const N: usize = 624;
const M: usize = 397;
const MATRIX_A: u32 = 0x9908_b0df;
const UPPER_MASK: u32 = 0x8000_0000;
const LOWER_MASK: u32 = 0x7fff_ffff;

#[derive(Clone, Debug)]
pub struct PyRandom {
    mt: [u32; N],
    mti: usize,
}

impl PyRandom {
    pub fn new() -> Self {
        // Python seeds from OS entropy when no seed is supplied. Wall-clock
        // nanoseconds are sufficient here because callers that need repeatable
        // output always pass an explicit seed.
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);
        Self::from_u64(seed)
    }

    pub fn from_u64(seed: u64) -> Self {
        let mut rng = Self {
            mt: [0; N],
            mti: N + 1,
        };
        rng.seed_array(&key_words(seed));
        rng
    }

    pub fn from_u32(seed: u32) -> Self {
        Self::from_u64(seed as u64)
    }

    fn init_genrand(&mut self, seed: u32) {
        self.mt[0] = seed;
        for i in 1..N {
            let prev = self.mt[i - 1];
            self.mt[i] = 1812433253u32
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(i as u32);
        }
        self.mti = N;
    }

    fn init_by_array(&mut self, key: &[u32]) {
        self.init_genrand(19650218);
        let mut i = 1usize;
        let mut j = 0usize;
        let mut k = N.max(key.len());
        while k > 0 {
            let prev = self.mt[i - 1];
            let mixed = prev ^ (prev >> 30);
            self.mt[i] = (self.mt[i] ^ mixed.wrapping_mul(1664525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= N {
                self.mt[0] = self.mt[N - 1];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
            k -= 1;
        }
        k = N - 1;
        while k > 0 {
            let prev = self.mt[i - 1];
            let mixed = prev ^ (prev >> 30);
            self.mt[i] = (self.mt[i] ^ mixed.wrapping_mul(1566083941))
                .wrapping_sub(i as u32);
            i += 1;
            if i >= N {
                self.mt[0] = self.mt[N - 1];
                i = 1;
            }
            k -= 1;
        }
        self.mt[0] = 0x8000_0000;
        self.mti = N;
    }

    fn seed_array(&mut self, key: &[u32]) {
        self.init_by_array(key);
    }

    pub fn genrand_u32(&mut self) -> u32 {
        if self.mti >= N {
            if self.mti == N + 1 {
                self.init_genrand(5489);
            }
            let mag01 = [0u32, MATRIX_A];
            let mut kk = 0usize;
            while kk < N - M {
                let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
                self.mt[kk] = self.mt[kk + M] ^ (y >> 1) ^ mag01[(y & 1) as usize];
                kk += 1;
            }
            while kk < N - 1 {
                let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
                self.mt[kk] = self.mt[kk + M - N] ^ (y >> 1) ^ mag01[(y & 1) as usize];
                kk += 1;
            }
            let y = (self.mt[N - 1] & UPPER_MASK) | (self.mt[0] & LOWER_MASK);
            self.mt[N - 1] = self.mt[M - 1] ^ (y >> 1) ^ mag01[(y & 1) as usize];
            self.mti = 0;
        }
        let mut y = self.mt[self.mti];
        self.mti += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        y
    }

    pub fn getrandbits(&mut self, bits: u32) -> u64 {
        if bits == 0 {
            return 0;
        }
        let mut remaining = bits;
        let mut result = 0u64;
        let mut shift = 0u32;
        while remaining > 0 {
            let take = remaining.min(32);
            let mut word = self.genrand_u32() as u64;
            if take < 32 {
                word >>= 32 - take;
            }
            result |= word << shift;
            shift += 32;
            remaining -= take;
        }
        result
    }

    pub fn random(&mut self) -> f64 {
        let a = (self.genrand_u32() >> 5) as u64;
        let b = (self.genrand_u32() >> 6) as u64;
        (a * 67_108_864 + b) as f64 * (1.0 / 9_007_199_254_740_992.0)
    }

    pub fn uniform(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.random()
    }

    fn randbelow(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let bits = usize::BITS - (n as u64).leading_zeros();
        loop {
            let candidate = self.getrandbits(bits) as usize;
            if candidate < n {
                return candidate;
            }
        }
    }

    pub fn choice_index(&mut self, len: usize) -> usize {
        self.randbelow(len)
    }

    pub fn randrange(&mut self, stop: usize) -> usize {
        self.randbelow(stop)
    }

    pub fn sample(&mut self, total: usize, count: usize) -> Vec<usize> {
        let count = count.min(total);
        let mut pool: Vec<usize> = (0..total).collect();
        let mut result = Vec::with_capacity(count);
        for i in 0..count {
            let j = self.randbelow(total - i);
            result.push(pool[j]);
            pool[j] = pool[total - i - 1];
        }
        result
    }
}

fn key_words(seed: u64) -> Vec<u32> {
    if seed <= u32::MAX as u64 {
        // CPython converts a small int seed to a single 32-bit key word.
        return vec![seed as u32];
    }
    vec![(seed & 0xffff_ffff) as u32, (seed >> 32) as u32]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_stream_is_repeatable() {
        let mut a = PyRandom::from_u64(12345);
        let mut b = PyRandom::from_u64(12345);
        for _ in 0..20 {
            assert_eq!(a.genrand_u32(), b.genrand_u32());
        }
    }

    #[test]
    fn matches_cpython_seeded_stream() {
        let mut rng = PyRandom::from_u64(12345);
        assert!((rng.random() - 0.41661987254534116).abs() < 1e-15);

        let mut rng = PyRandom::from_u64(12345);
        assert!((rng.uniform(50.0, 100.0) - 70.83099362726706).abs() < 1e-12);

        let mut rng = PyRandom::from_u64(12345);
        assert_eq!(rng.sample(10, 5), vec![6, 0, 4, 9, 2]);

        let mut rng = PyRandom::from_u64(12345);
        let letters = ['A', 'B', 'C', 'D', 'E'];
        let chosen: Vec<char> = (0..8)
            .map(|_| letters[rng.choice_index(letters.len())])
            .collect();
        assert_eq!(chosen, vec!['D', 'A', 'C', 'C', 'B', 'C', 'E', 'D']);
    }

    #[test]
    fn sample_contains_unique_indices() {
        let mut rng = PyRandom::from_u64(7);
        let sample = rng.sample(10, 4);
        assert_eq!(sample.len(), 4);
        let mut sorted = sample.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 4);
    }
}
