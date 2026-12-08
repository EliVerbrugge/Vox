//! A fast hasher for our own keys (ids, block positions), for maps and sets that are only
//! looked up: std's default hasher is built to resist keys crafted against it, which costs far
//! more than a lookup's other work, and our keys aren't anyone else's.
//!
//! Never iterate a map hashed with it in simulation logic (no hashed map may be: iteration
//! order would decide results); lookups alone don't depend on the hasher.

/// Mixes each integer in with one multiply.
#[derive(Default, Clone, Copy)]
pub struct FastHasher(u64);

const K: u64 = 0x9E37_79B9_7F4A_7C15;

impl std::hash::Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(8) ^ u64::from(b)).wrapping_mul(K);
        }
    }
    fn write_u32(&mut self, n: u32) {
        // (The high bits pick the bucket: the multiply spreads each part into them.)
        self.0 = (self.0.rotate_left(21) ^ u64::from(n)).wrapping_mul(K);
    }
    fn write_i32(&mut self, n: i32) {
        self.write_u32(n as u32);
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(21) ^ n).wrapping_mul(K);
    }
}

pub type FastBuild = std::hash::BuildHasherDefault<FastHasher>;
/// A `HashSet` hashed with [`FastHasher`] (look up only, never iterate).
pub type FastHashSet<T> = std::collections::HashSet<T, FastBuild>;
/// A `HashMap` hashed with [`FastHasher`] (look up only, never iterate).
pub type FastHashMap<K, V> = std::collections::HashMap<K, V, FastBuild>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearby_positions_spread_over_buckets() {
        use std::hash::BuildHasher;
        let b = FastBuild::default();
        let mut buckets = [0u32; 64];
        for x in 0..16 {
            for z in 0..16 {
                for y in 0..4 {
                    buckets[(b.hash_one(glam::IVec3::new(x, y, z)) >> 58) as usize] += 1;
                }
            }
        }
        // 1024 keys over 64 buckets: none should hold more than a few times its share.
        assert!(buckets.iter().all(|&n| n > 0 && n < 64), "{buckets:?}");
    }
}
