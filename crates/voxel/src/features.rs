//! World features placed after terrain: trees (which span chunk borders).

use vs_core::glam::IVec3;

use crate::terrain::{TerrainGen, hash2};
use crate::{BlockId, VoxelWorld};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
            // (Nor round the other players' keeps.)
            if terrain.extra_flat.iter().any(|&(ax, az, _)| (x as f32 - ax) * (x as f32 - ax) + (z as f32 - az) * (z as f32 - az) < 16.0 * 16.0) {
                continue;
            }
            let chance = terrain.tree_chance(x, z);
            if hash2(x, z, seed ^ 7) > chance {
                continue;
            }
            let col = terrain.column(x, z);
            // (Not under an arch or a caprock ledge.)
            if col.river || col.band.is_some() || world.get(IVec3::new(x, col.height, z)) != p.soil {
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

/// Where the start area is (no features there): centre x, z and how far to keep clear.
pub type ClearArea = (i32, i32, i32);

fn clear_of(area: Option<ClearArea>, x: i32, z: i32) -> bool {
    area.is_none_or(|(cx, cz, r)| (x - cx).pow(2) + (z - cz).pow(2) >= r * r)
}

/// Cave entrances: a 3-wide ramp from the surface down into the cave layer, ending in a small
/// chamber. Returns the top of each ramp.
pub fn place_cave_entrances(world: &mut VoxelWorld, terrain: &TerrainGen, min: IVec3, max: IVec3, clear: Option<ClearArea>) -> Vec<IVec3> {
    const CELL: i32 = 72;
    const LENGTH: i32 = 18;
    let seed = terrain.seed ^ 0xCA5E;
    let mut out = Vec::new();
    for cz in min.z.div_euclid(CELL)..=max.z.div_euclid(CELL) {
        for cx in min.x.div_euclid(CELL)..=max.x.div_euclid(CELL) {
            if hash2(cx, cz, seed) > 0.55 {
                continue;
            }
            let x = cx * CELL + 12 + (hash2(cz, cx, seed ^ 1) * (CELL - 24) as f32) as i32;
            let z = cz * CELL + 12 + (hash2(cx, cz, seed ^ 2) * (CELL - 24) as f32) as i32;
            let dir = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z][(hash2(cx, cz, seed ^ 3) * 4.0) as usize % 4];
            let side = IVec3::new(dir.z, 0, dir.x);
            let end = IVec3::new(x, 0, z) + dir * (LENGTH + 3);
            let inside = |p: IVec3| p.x > min.x + 4 && p.x < max.x - 4 && p.z > min.z + 4 && p.z < max.z - 4;
            if !inside(IVec3::new(x, 0, z)) || !inside(end) || !clear_of(clear, x, z) || !clear_of(clear, end.x, end.z) {
                continue;
            }
            // Only on dry land, well above the water.
            let top = terrain.column(x, z);
            if top.river || top.beach || top.rock || top.height < terrain.water_level + 3 {
                continue;
            }
            let mut ok = true;
            for i in 0..=LENGTH + 3 {
                let c = terrain.column(x + dir.x * i, z + dir.z * i);
                if c.river || c.beach {
                    ok = false;
                }
            }
            if !ok {
                continue;
            }
            // Down one block per step (walkable), three wide and three high.
            for i in 0..LENGTH {
                let floor = top.height - i;
                for s in -1..=1 {
                    let c = IVec3::new(x, 0, z) + dir * i + side * s;
                    let ground = terrain.column(c.x, c.z).height;
                    for y in floor + 1..=(floor + 3).max(ground) {
                        world.set(IVec3::new(c.x, y, c.z), BlockId::AIR);
                    }
                }
            }
            // A chamber at the bottom.
            let bottom = top.height - LENGTH + 1;
            let centre = IVec3::new(x, 0, z) + dir * (LENGTH + 1);
            for dz in -2..=2 {
                for dx in -2..=2 {
                    for y in bottom..bottom + 3 {
                        world.set(IVec3::new(centre.x + dx, y, centre.z + dz), BlockId::AIR);
                    }
                }
            }
            out.push(IVec3::new(x, top.height, z));
        }
    }
    out
}

/// Waterfalls: where the ground drops away sharply (plateau and mountain cliffs), a spring on
/// the edge, a curtain of water down the cliff, and a pool at its foot. Returns the lip of each.
pub fn place_waterfalls(world: &mut VoxelWorld, terrain: &TerrainGen, water: BlockId, min: IVec3, max: IVec3, clear: Option<ClearArea>) -> Vec<IVec3> {
    // Feature style 2 has far fewer (one candidate per much bigger cell, and a lower chance).
    // Generation 4 has more again: its mesa cliffs make plenty of edges to fall from.
    let (cell, chance) = if terrain.features >= 4 { (96, 0.6) } else if terrain.features >= 2 { (128, 0.35) } else { (48, 0.7) };
    const MIN_DROP: i32 = 6;
    let seed = terrain.seed ^ 0xFA11;
    let mut out = Vec::new();
    for cz in min.z.div_euclid(cell)..=max.z.div_euclid(cell) {
        for cx in min.x.div_euclid(cell)..=max.x.div_euclid(cell) {
            if hash2(cx, cz, seed) > chance {
                continue;
            }
            // Look for a cliff edge in this cell: the first column (in a fixed scan order) whose
            // neighbour two blocks out is at least MIN_DROP lower.
            let mut found = None;
            'scan: for i in 0..96 {
                let x = cx * cell + (hash2(i, cz, seed ^ 5) * cell as f32) as i32;
                let z = cz * cell + (hash2(cx, i, seed ^ 6) * cell as f32) as i32;
                if x < min.x + 6 || x > max.x - 6 || z < min.z + 6 || z > max.z - 6 || !clear_of(clear, x, z) {
                    continue;
                }
                let lip = terrain.column(x, z);
                // Only high ground can have a big drop next to it.
                if lip.river || lip.beach || lip.rock || lip.ore.is_some() || lip.height < terrain.base_height as i32 + 6 {
                    continue;
                }
                for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
                    let below = terrain.column(x + d.x * 2, z + d.z * 2);
                    if lip.height - below.height >= MIN_DROP && !below.river {
                        found = Some((IVec3::new(x, lip.height, z), d));
                        break 'scan;
                    }
                }
            }
            let Some((lip, d)) = found else { continue };
            // The spring: the edge and the block behind it hold water.
            world.set(lip, water);
            world.set(lip - d, water);
            // The curtain: every column from the lip outwards until the ground, filled with
            // water from the lip's height down.
            let mut foot = lip;
            for step in 1..=4 {
                let c = lip + d * step;
                let ground = terrain.column(c.x, c.z).height;
                for y in ground + 1..=lip.y {
                    if world.get(IVec3::new(c.x, y, c.z)).is_air() {
                        world.set(IVec3::new(c.x, y, c.z), water);
                    }
                }
                foot = IVec3::new(c.x, ground, c.z);
                if lip.y - ground >= MIN_DROP {
                    break;
                }
            }
            // The pool: sunk one block into the ground around the foot.
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let p = foot + IVec3::new(dx, 0, dz) + d;
                    let ground = terrain.column(p.x, p.z).height;
                    if (ground - foot.y).abs() <= 1 {
                        world.set(IVec3::new(p.x, ground, p.z), water);
                    }
                }
            }
            out.push(lip);
        }
    }
    out
}

/// Overhangs: shallow caves cut into the foot of steep slopes (hills, mountains, plateau
/// cliffs), with the hillside left above as a roof. Returns each mouth (floor level).
pub fn place_overhangs(world: &mut VoxelWorld, terrain: &TerrainGen, min: IVec3, max: IVec3, clear: Option<ClearArea>) -> Vec<IVec3> {
    // Few and big: one candidate per large cell, only on tall slopes.
    const CELL: i32 = 80;
    const MIN_RISE: i32 = 7;
    let seed = terrain.seed ^ 0x0E4A;
    let mut out = Vec::new();
    for cz in min.z.div_euclid(CELL)..=max.z.div_euclid(CELL) {
        for cx in min.x.div_euclid(CELL)..=max.x.div_euclid(CELL) {
            if hash2(cx, cz, seed) > 0.55 {
                continue;
            }
            // Find the foot of a steep slope in this cell: a column with ground rising sharply
            // right beside it (scanned in a fixed pseudo-random order).
            let mut found = None;
            'scan: for i in 0..96 {
                let x = cx * CELL + (hash2(i, cz, seed ^ 1) * CELL as f32) as i32;
                let z = cz * CELL + (hash2(cx, i, seed ^ 2) * CELL as f32) as i32;
                if x < min.x + 10 || x > max.x - 10 || z < min.z + 10 || z > max.z - 10 || !clear_of(clear, x, z) {
                    continue;
                }
                let foot = terrain.column(x, z);
                if foot.river || foot.beach || foot.height <= terrain.water_level + 1 {
                    continue;
                }
                for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
                    let wall = terrain.column(x + d.x, z + d.z);
                    if wall.height - foot.height >= MIN_RISE && wall.ore.is_none() {
                        found = Some((IVec3::new(x, foot.height, z), d));
                        break 'scan;
                    }
                }
            }
            let Some((foot, d)) = found else { continue };
            let side = IVec3::new(d.z, 0, d.x);
            let depth = 6 + (hash2(cx, cz, seed ^ 3) * 6.0) as i32; // 6..=11 deep
            let half = 3 + (hash2(cz, cx, seed ^ 4) * 3.0) as i32; // 7..=11 wide
            let mut carved = false;
            for i in 1..=depth {
                // A tall wide mouth, narrowing and lowering further in.
                let w = (half - i / 3).max(1);
                let h = if i <= 3 { 6 } else if i <= 7 { 5 } else { 4 };
                for s in -w..=w {
                    let c = foot + d * i + side * s;
                    let ground = terrain.column(c.x, c.z).height;
                    // Only where enough hillside stays above for a roof.
                    if ground < foot.y + h + 1 {
                        continue;
                    }
                    for y in foot.y + 1..=foot.y + h {
                        world.set(IVec3::new(c.x, y, c.z), BlockId::AIR);
                    }
                    carved = true;
                }
            }
            if carved {
                out.push(foot + d);
            }
        }
    }
    out
}
