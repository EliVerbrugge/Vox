use vs_core::glam::IVec3;

use crate::BlockId;
use crate::storage::PalettedStorage;

pub const CHUNK_SIZE: i32 = 32;
const VOLUME: usize = (CHUNK_SIZE * CHUNK_SIZE * CHUNK_SIZE) as usize;

/// Chunk coordinate (world voxel position divided by [`CHUNK_SIZE`], rounded down).
pub type ChunkPos = IVec3;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Chunk {
    blocks: PalettedStorage,
}

impl Chunk {
    pub fn new(fill: BlockId) -> Self {
        Self { blocks: PalettedStorage::new(VOLUME, fill) }
    }

    /// `local` must be in `0..CHUNK_SIZE` on every axis.
    pub fn get(&self, local: IVec3) -> BlockId {
        self.blocks.get(index(local))
    }

    pub fn set(&mut self, local: IVec3, id: BlockId) {
        self.blocks.set(index(local), id);
    }

    /// A chunk from its palette and every block's index into it (`CHUNK_SIZE³` entries, in
    /// [`Chunk::decode_indices`] order).
    pub fn from_indices(palette: Vec<BlockId>, indices: &[u16]) -> Self {
        assert_eq!(indices.len(), VOLUME);
        Self { blocks: PalettedStorage::from_indices(palette, indices) }
    }

    /// The distinct blocks in this chunk; [`Chunk::decode_indices`] indexes into it.
    pub fn palette(&self) -> &[BlockId] {
        self.blocks.palette()
    }

    /// Palette index of every block, x fastest, then z, then y (`CHUNK_SIZE³` entries).
    pub fn decode_indices(&self, out: &mut [u16]) {
        self.blocks.decode_indices(out);
    }

    pub fn is_uniform(&self) -> Option<BlockId> {
        self.blocks.is_uniform().then(|| self.blocks.palette()[0])
    }

    pub fn compact(&mut self) {
        self.blocks.compact();
    }
}

/// X fastest, then Z, then Y.
fn index(p: IVec3) -> usize {
    debug_assert!(p.cmpge(IVec3::ZERO).all() && p.cmplt(IVec3::splat(CHUNK_SIZE)).all());
    (p.x + CHUNK_SIZE * (p.z + CHUNK_SIZE * p.y)) as usize
}

pub fn chunk_of(world: IVec3) -> ChunkPos {
    world.div_euclid(IVec3::splat(CHUNK_SIZE))
}

pub fn local_of(world: IVec3) -> IVec3 {
    world.rem_euclid(IVec3::splat(CHUNK_SIZE))
}

pub fn chunk_origin(c: ChunkPos) -> IVec3 {
    c * CHUNK_SIZE
}
