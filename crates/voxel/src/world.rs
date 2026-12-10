use vs_core::hash::{FastHashMap, FastHashSet};

use vs_core::bevy_ecs::prelude::*;
use vs_core::glam::IVec3;

use crate::chunk::{CHUNK_SIZE, Chunk, ChunkPos, chunk_of, local_of};
use crate::BlockId;

/// Sparse map of loaded chunks plus change tracking.
///
/// Missing chunks read as air. Edits record which chunks changed so adapters (meshing,
/// navigation) can update incrementally.
#[derive(Resource, Default)]
pub struct VoxelWorld {
    /// (A fast hash: every block read anywhere looks its chunk up here, and std's hasher was
    /// most of the cost of a read. The order chunks come out in decides nothing.)
    chunks: FastHashMap<ChunkPos, Chunk>,
    dirty_chunks: FastHashSet<ChunkPos>,
    edits: Vec<IVec3>,
    /// Rolling hash of every block change in order (for desync detection).
    edit_hash: u64,
    /// Final block at every position changed since `start_tracking` (for save games).
    changes: std::collections::BTreeMap<(i32, i32, i32), BlockId>,
    tracking: bool,
    /// Every change in order, for a mirror of this world elsewhere (see `start_replica_log`).
    replica_log: Option<Vec<(IVec3, BlockId)>>,
    /// Columns (x, z) changed since the last take, once asked for (see `track_columns`).
    column_log: Option<std::collections::BTreeSet<(i32, i32)>>,
}

impl VoxelWorld {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, p: IVec3) -> BlockId {
        self.chunks.get(&chunk_of(p)).map_or(BlockId::AIR, |c| c.get(local_of(p)))
    }

    /// Set a block and mark the owning chunk (and neighbours, if on a border) dirty.
    pub fn set(&mut self, p: IVec3, id: BlockId) {
        let cp = chunk_of(p);
        let local = local_of(p);
        let chunk = self.chunks.entry(cp).or_insert_with(|| Chunk::new(BlockId::AIR));
        if chunk.get(local) == id {
            return;
        }
        chunk.set(local, id);
        self.edit_hash = mix(mix(mix(mix(self.edit_hash, p.x as u32 as u64), p.y as u32 as u64), p.z as u32 as u64), id.0 as u64);
        if self.tracking {
            self.changes.insert((p.x, p.y, p.z), id);
        }
        if let Some(log) = &mut self.replica_log {
            log.push((p, id));
        }
        if let Some(log) = &mut self.column_log {
            log.insert((p.x, p.z));
        }
        self.dirty_chunks.insert(cp);
        for axis in 0..3 {
            if local[axis] == 0 {
                let mut n = cp;
                n[axis] -= 1;
                self.dirty_chunks.insert(n);
            } else if local[axis] == CHUNK_SIZE - 1 {
                let mut n = cp;
                n[axis] += 1;
                self.dirty_chunks.insert(n);
            }
        }
        self.edits.push(p);
    }

    /// From now on, record every block change (position and new block) for a mirror of this
    /// world, e.g. on another thread. Drain it with [`VoxelWorld::take_replica_log`].
    pub fn start_replica_log(&mut self) {
        self.replica_log = Some(Vec::new());
    }

    /// Block changes since the last call, in the order they happened.
    pub fn take_replica_log(&mut self) -> Vec<(IVec3, BlockId)> {
        self.replica_log.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// From now on, remember which columns (x, z) change, for a view of the world kept up to
    /// date whenever it's read, independent of [`VoxelWorld::take_edits`] and its consumers.
    /// Drain it with [`VoxelWorld::take_edited_columns`].
    pub fn track_columns(&mut self) {
        self.column_log.get_or_insert_with(Default::default);
    }

    /// Columns changed since the last call (in x, then z order); empty unless tracked.
    pub fn take_edited_columns(&mut self) -> Vec<(i32, i32)> {
        self.column_log.as_mut().map(|log| std::mem::take(log).into_iter().collect()).unwrap_or_default()
    }

    /// Insert a whole chunk (e.g. from generation or loading).
    pub fn insert_chunk(&mut self, cp: ChunkPos, chunk: Chunk) {
        self.chunks.insert(cp, chunk);
        self.dirty_chunks.insert(cp);
        for d in [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z] {
            if self.chunks.contains_key(&(cp + d)) {
                self.dirty_chunks.insert(cp + d);
            }
        }
    }

    pub fn chunk(&self, cp: ChunkPos) -> Option<&Chunk> {
        self.chunks.get(&cp)
    }

    pub fn chunk_positions(&self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.chunks.keys().copied()
    }

    /// Chunks whose contents (or neighbour borders) changed since the last call.
    pub fn take_dirty_chunks(&mut self) -> Vec<ChunkPos> {
        self.dirty_chunks.drain().filter(|c| self.chunks.contains_key(c)).collect()
    }

    /// Positions edited since the last [`VoxelWorld::take_edits`], without taking them.
    pub fn pending_edits(&self) -> &[IVec3] {
        &self.edits
    }

    /// Individual voxel positions edited since the last call.
    pub fn take_edits(&mut self) -> Vec<IVec3> {
        std::mem::take(&mut self.edits)
    }

    /// From now on, remember every changed position's final block. Call once the generated
    /// world is complete; [`VoxelWorld::changes`] is then exactly what a save file needs.
    pub fn start_tracking(&mut self) {
        self.tracking = true;
        self.changes.clear();
    }

    /// Positions changed since tracking started, with their current block, in a fixed order.
    pub fn changes(&self) -> impl Iterator<Item = (IVec3, BlockId)> + '_ {
        self.changes.iter().map(|(&(x, y, z), &b)| (IVec3::new(x, y, z), b))
    }

    /// Rolling hash of all block changes made through [`VoxelWorld::set`], in order. Two worlds
    /// generated the same way and edited the same way have the same hash.
    pub fn edit_hash(&self) -> u64 {
        self.edit_hash
    }

    /// Blocks of the column (x, z) for y in `min_y..=max_y`, bottom first. One chunk lookup per
    /// chunk the column passes through, instead of one per block.
    pub fn column(&self, x: i32, z: i32, min_y: i32, max_y: i32, out: &mut Vec<BlockId>) {
        out.clear();
        let mut y = min_y;
        while y <= max_y {
            let p = IVec3::new(x, y, z);
            let cp = chunk_of(p);
            let chunk_top = (cp.y + 1) * CHUNK_SIZE - 1;
            let end = chunk_top.min(max_y);
            match self.chunks.get(&cp) {
                Some(chunk) => {
                    let l = local_of(p);
                    for ly in l.y..=l.y + (end - y) {
                        out.push(chunk.get(IVec3::new(l.x, ly, l.z)));
                    }
                }
                None => out.extend(std::iter::repeat_n(BlockId::AIR, (end - y + 1) as usize)),
            }
            y = end + 1;
        }
    }

    /// Highest y in `[min_y, max_y]` whose block satisfies `pred`, scanning down.
    pub fn top_where(&self, x: i32, z: i32, min_y: i32, max_y: i32, pred: impl Fn(BlockId) -> bool) -> Option<i32> {
        (min_y..=max_y).rev().find(|&y| pred(self.get(IVec3::new(x, y, z))))
    }
}

fn mix(h: u64, v: u64) -> u64 {
    (h ^ v).wrapping_mul(0x0000_0100_0000_01b3) ^ (h >> 29)
}
