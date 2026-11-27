//! Simple heightmap terrain generation (value noise, a few octaves). Placeholder for a real
//! generator; kept dependency-free on purpose.

use vs_core::glam::IVec3;

use crate::chunk::{CHUNK_SIZE, Chunk, ChunkPos, chunk_origin};
use crate::BlockId;

#[derive(Debug, Clone, Copy)]
pub struct TerrainPalette {
    pub stone: BlockId,
    pub dirt: BlockId,
    pub grass: BlockId,
    pub sand: BlockId,
}

#[derive(Debug, Clone, Copy)]
pub struct TerrainGen {
    pub seed: u32,
    pub base_height: f32,
    pub amplitude: f32,
}

impl TerrainGen {
    pub fn height(&self, x: i32, z: i32) -> i32 {
        let (x, z) = (x as f32, z as f32);
        let mut h = 0.0;
        let mut amp = 1.0;
        let mut freq = 1.0 / 48.0;
        let mut norm = 0.0;
        for octave in 0..4 {
            h += value_noise(x * freq, z * freq, self.seed.wrapping_add(octave * 1013)) * amp;
            norm += amp;
            amp *= 0.5;
            freq *= 2.0;
        }
        (self.base_height + (h / norm) * self.amplitude).round() as i32
    }

    pub fn generate_chunk(&self, cp: ChunkPos, pal: &TerrainPalette) -> Chunk {
        let origin = chunk_origin(cp);
        let mut chunk = Chunk::new(BlockId::AIR);
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let h = self.height(origin.x + lx, origin.z + lz);
                for ly in 0..CHUNK_SIZE {
                    let y = origin.y + ly;
                    if y > h {
                        break;
                    }
                    let block = if y == h {
                        if h <= self.base_height as i32 - 2 { pal.sand } else { pal.grass }
                    } else if y >= h - 3 {
                        pal.dirt
                    } else {
                        pal.stone
                    };
                    chunk.set(IVec3::new(lx, ly, lz), block);
                }
            }
        }
        chunk
    }
}

/// Smooth value noise in roughly [-1, 1].
fn value_noise(x: f32, z: f32, seed: u32) -> f32 {
    let (xi, zi) = (x.floor() as i32, z.floor() as i32);
    let (fx, fz) = (x - xi as f32, z - zi as f32);
    let (sx, sz) = (fx * fx * (3.0 - 2.0 * fx), fz * fz * (3.0 - 2.0 * fz));
    let c = |dx: i32, dz: i32| hash(xi + dx, zi + dz, seed);
    let a = c(0, 0) + (c(1, 0) - c(0, 0)) * sx;
    let b = c(0, 1) + (c(1, 1) - c(0, 1)) * sx;
    a + (b - a) * sz
}

fn hash(x: i32, z: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x27d4_eb2d) ^ (z as u32).wrapping_mul(0x1656_67b1) ^ seed.wrapping_mul(0x9e37_79b9);
    h ^= h >> 15;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    (h as f32 / u32::MAX as f32) * 2.0 - 1.0
}
