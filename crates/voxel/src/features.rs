//! World features placed after terrain: trees (which span chunk borders).

use vs_core::glam::IVec3;

use crate::terrain::{TerrainGen, fbm, hash2};
use crate::{BlockId, VoxelWorld};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tree {
    /// Lowest log block.
    pub base: IVec3,
    pub trunk_height: i32,
    pub leaf_radius: i32,
}

impl Tree {
    pub fn top(&self) -> IVec3 {
        self.base + IVec3::Y * (self.trunk_height - 1)
    }

    /// Remove the tree's logs and leaves from the world. Returns the number of logs removed.
    pub fn fell(&self, world: &mut VoxelWorld, log: BlockId, leaves: BlockId) -> u32 {
        let mut logs = 0;
        for i in 0..self.trunk_height {
            let p = self.base + IVec3::Y * i;
            if world.get(p) == log {
                world.set(p, BlockId::AIR);
                logs += 1;
            }
        }
        let r = self.leaf_radius + 1;
        let top = self.top();
        for y in -r..=r + 1 {
            for z in -r..=r {
                for x in -r..=r {
                    let p = top + IVec3::new(x, y, z);
                    if world.get(p) == leaves {
                        world.set(p, BlockId::AIR);
                    }
                }
            }
        }
        logs
    }

    pub fn standing(&self, world: &VoxelWorld, log: BlockId) -> bool {
        world.get(self.base) == log
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TreeParams {
    pub log: BlockId,
    pub leaves: BlockId,
    /// Only grow on this block.
    pub soil: BlockId,
    /// No trees within this radius of (x, z).
    pub clear_area: Option<(i32, i32, i32)>,
}

/// Scatter forests over `[min, max]` (x/z, inclusive). One candidate per 4x4 cell keeps trees
/// from overlapping; a low-frequency noise decides where forests are dense.
pub fn place_trees(world: &mut VoxelWorld, terrain: &TerrainGen, p: &TreeParams, min: IVec3, max: IVec3) -> Vec<Tree> {
    const CELL: i32 = 4;
    let mut trees = Vec::new();
    let seed = terrain.seed ^ 0x7ee5;
    let (cx0, cz0) = (min.x.div_euclid(CELL), min.z.div_euclid(CELL));
    let (cx1, cz1) = (max.x.div_euclid(CELL), max.z.div_euclid(CELL));
    for cz in cz0..=cz1 {
        for cx in cx0..=cx1 {
            let x = cx * CELL + (hash2(cx, cz, seed) * CELL as f32) as i32;
            let z = cz * CELL + (hash2(cz, cx, seed ^ 99) * CELL as f32) as i32;
            if x < min.x + 3 || x > max.x - 3 || z < min.z + 3 || z > max.z - 3 {
                continue;
            }
            if let Some((ax, az, r)) = p.clear_area
                && (x - ax).pow(2) + (z - az).pow(2) < r * r {
                    continue;
                }
            let forest = fbm(x as f32 / 90.0, z as f32 / 90.0, seed, 3);
            let chance = if forest > 0.15 { 0.75 } else if forest > 0.0 { 0.12 } else { 0.015 };
            if hash2(x, z, seed ^ 7) > chance {
                continue;
            }
            let col = terrain.column(x, z);
            if col.river || world.get(IVec3::new(x, col.height, z)) != p.soil {
                continue;
            }
            let trunk_height = 4 + (hash2(x, z, seed ^ 3) * 3.0) as i32;
            let tree = Tree { base: IVec3::new(x, col.height + 1, z), trunk_height, leaf_radius: 2 };
            grow(world, &tree, p);
            trees.push(tree);
        }
    }
    trees
}

fn grow(world: &mut VoxelWorld, t: &Tree, p: &TreeParams) {
    let top = t.top();
    let r = t.leaf_radius;
    for y in -1..=r {
        for z in -r..=r {
            for x in -r..=r {
                let d2 = x * x + z * z + (y * y * 2);
                if d2 <= r * r + 1 {
                    let q = top + IVec3::new(x, y + 1, z);
                    if world.get(q).is_air() {
                        world.set(q, p.leaves);
                    }
                }
            }
        }
    }
    for i in 0..t.trunk_height {
        world.set(t.base + IVec3::Y * i, p.log);
    }
}
