//! Palette-compressed voxel storage.
//!
//! A chunk stores a small palette of distinct block ids plus one bit-packed palette index per
//! voxel. Bits per index grow (0, 1, 2, 4, 8, 16) as the palette grows, so a chunk of pure air
//! or stone costs a few bytes instead of 64 KiB.

use crate::BlockId;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PalettedStorage {
    len: usize,
    palette: Vec<BlockId>,
    bits: u32,
    data: Vec<u64>,
}

impl PalettedStorage {
    /// Storage of `len` entries, all set to `fill`.
    pub fn new(len: usize, fill: BlockId) -> Self {
        Self { len, palette: vec![fill], bits: 0, data: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn palette(&self) -> &[BlockId] {
        &self.palette
    }

    /// True if every entry is the same block.
    pub fn is_uniform(&self) -> bool {
        self.bits == 0
    }

    pub fn get(&self, i: usize) -> BlockId {
        debug_assert!(i < self.len);
        if self.bits == 0 {
            return self.palette[0];
        }
        self.palette[self.read(i) as usize]
    }

    pub fn set(&mut self, i: usize, id: BlockId) {
        debug_assert!(i < self.len);
        let idx = match self.palette.iter().position(|&p| p == id) {
            Some(idx) => idx,
            None => {
                self.palette.push(id);
                let needed = bits_for(self.palette.len());
                if needed > self.bits {
                    self.repack(needed);
                }
                self.palette.len() - 1
            }
        };
        if self.bits > 0 {
            self.write(i, idx as u64);
        }
    }

    /// Storage from a palette and every entry's index into it, packed in one go (much faster
    /// than `set` per entry). The result is the same as `set`ting each entry in turn, as long
    /// as `palette` lists blocks in the order they first appear in those `set`s.
    pub fn from_indices(palette: Vec<BlockId>, indices: &[u16]) -> Self {
        debug_assert!(!palette.is_empty() && indices.iter().all(|&i| (i as usize) < palette.len()));
        let bits = bits_for(palette.len());
        if bits == 0 {
            return Self { len: indices.len(), palette, bits, data: Vec::new() };
        }
        let per_word = 64 / bits as usize;
        let data = indices
            .chunks(per_word)
            .map(|c| c.iter().enumerate().fold(0u64, |w, (o, &v)| w | ((v as u64) << (o * bits as usize))))
            .collect();
        Self { len: indices.len(), palette, bits, data }
    }

    /// Remove unused palette entries and shrink the bit width. Call occasionally, e.g. on save.
    pub fn compact(&mut self) {
        if self.bits == 0 {
            return;
        }
        let mut used = vec![false; self.palette.len()];
        for i in 0..self.len {
            used[self.read(i) as usize] = true;
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let values: Vec<BlockId> = (0..self.len).map(|i| self.get(i)).collect();
        let mut fresh = PalettedStorage::new(self.len, values[0]);
        for (i, v) in values.into_iter().enumerate() {
            fresh.set(i, v);
        }
        *self = fresh;
    }

    /// Every entry's palette index, in order, into `out` (which must hold `len` entries). Much
    /// faster than `get` per entry: whole words are unpacked at once.
    pub fn decode_indices(&self, out: &mut [u16]) {
        let out = &mut out[..self.len];
        if self.bits == 0 {
            out.fill(0);
            return;
        }
        let per_word = 64 / self.bits as usize;
        let m = mask(self.bits);
        for (w, chunk) in out.chunks_mut(per_word).enumerate() {
            let mut word = self.data[w];
            for o in chunk {
                *o = (word & m) as u16;
                word >>= self.bits;
            }
        }
    }

    fn read(&self, i: usize) -> u64 {
        let bit = i * self.bits as usize;
        let (word, off) = (bit / 64, bit % 64);
        (self.data[word] >> off) & mask(self.bits)
    }

    fn write(&mut self, i: usize, v: u64) {
        let bit = i * self.bits as usize;
        let (word, off) = (bit / 64, bit % 64);
        let m = mask(self.bits) << off;
        self.data[word] = (self.data[word] & !m) | (v << off);
    }

    fn repack(&mut self, bits: u32) {
        let old_bits = self.bits;
        let old_data = std::mem::take(&mut self.data);
        let words = (self.len * bits as usize).div_ceil(64);
        self.data = vec![0; words];
        self.bits = bits;
        if old_bits == 0 {
            return; // every entry was palette index 0
        }
        for i in 0..self.len {
            let bit = i * old_bits as usize;
            let v = (old_data[bit / 64] >> (bit % 64)) & mask(old_bits);
            self.write(i, v);
        }
    }
}

/// Bit widths are powers of two so entries never straddle a u64 boundary.
fn bits_for(palette_len: usize) -> u32 {
    match palette_len {
        0..=1 => 0,
        2 => 1,
        3..=4 => 2,
        5..=16 => 4,
        17..=256 => 8,
        _ => 16,
    }
}

fn mask(bits: u32) -> u64 {
    if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing_at_once_matches_setting_one_by_one() {
        for kinds in [1u16, 2, 3, 7, 40] {
            let ids: Vec<BlockId> = (0..4096u32).map(|i| BlockId((i.wrapping_mul(2654435761) >> 7) as u16 % kinds + 5)).collect();
            let mut one = PalettedStorage::new(4096, BlockId(0));
            let mut palette = vec![BlockId(0)];
            let mut indices = Vec::new();
            for (i, &id) in ids.iter().enumerate() {
                one.set(i, id);
                let p = palette.iter().position(|&p| p == id).unwrap_or_else(|| {
                    palette.push(id);
                    palette.len() - 1
                });
                indices.push(p as u16);
            }
            let all = PalettedStorage::from_indices(palette, &indices);
            assert_eq!((&one.palette, one.bits, &one.data), (&all.palette, all.bits, &all.data), "{kinds} kinds");
        }
    }

    #[test]
    fn grows_and_reads_back() {
        let mut s = PalettedStorage::new(4096, BlockId(0));
        assert!(s.is_uniform());
        for i in 0..4096 {
            s.set(i, BlockId((i % 37) as u16));
        }
        for i in 0..4096 {
            assert_eq!(s.get(i), BlockId((i % 37) as u16));
        }
    }

    #[test]
    fn compacts() {
        let mut s = PalettedStorage::new(64, BlockId(0));
        for i in 0..20 {
            s.set(i, BlockId(i as u16 + 1));
        }
        for i in 0..64 {
            s.set(i, BlockId(5));
        }
        s.compact();
        assert!(s.is_uniform());
        assert_eq!(s.get(10), BlockId(5));
    }
}

#[cfg(test)]
mod decode_tests {
    use super::*;

    #[test]
    fn decode_matches_get_at_every_width() {
        for distinct in [1u16, 2, 3, 5, 17, 300] {
            let mut s = PalettedStorage::new(1000, BlockId(0));
            for i in 0..1000 {
                s.set(i, BlockId((i as u16 * 7 + i as u16 / 3) % distinct));
            }
            let mut out = vec![0u16; 1000];
            s.decode_indices(&mut out);
            for (i, &p) in out.iter().enumerate() {
                assert_eq!(s.palette()[p as usize], s.get(i), "distinct {distinct} at {i}");
            }
        }
    }
}
