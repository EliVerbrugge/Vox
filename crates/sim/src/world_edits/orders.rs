//! The player's orders to change the world, turned into jobs on the workers' board: dig an area
//! or a list of blocks, level, chop trees, build walls, shapes, stairs, bridges, tunnels,
//! ladders and doorways, building blueprints, and cancelling them. A [`Planner`] works out which
//! blocks an order means; workers do the jobs (see `crate::workers`).

use bevy_ecs::prelude::*;
use vs_core::NetId;
use vs_jobs::JobBoard;
use vs_core::glam::{IVec2, IVec3, Vec3};
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};

use crate::commands::{DesignationKind, Outcome, Refusal, RefusalCode};
use crate::keep::Keep;
use crate::navigation::Navigation;
use crate::orders::Orders;
use crate::players::{PerPlayer, PlayerId};
use crate::workers::{Jobs, WorkJob, door_pair, job_key, wall_cost};
use crate::world::{Blocks, Forest};

/// Post construction jobs for a building blueprint.
pub fn post_construction(world: &mut World, player: PlayerId, label: &str, blocks: &[(IVec3, BlockId)]) {
    post_construction_in(world, player, None, label, blocks);
}

/// Post construction jobs into order `group` (made again if it was retired meanwhile), or a
/// new order.
pub fn post_construction_in(world: &mut World, player: PlayerId, group: Option<u32>, label: &str, blocks: &[(IVec3, BlockId)]) {
    let group = match group.filter(|g| *g != 0) {
        Some(g) => {
            world.resource_mut::<PerPlayer<Orders>>()[player].ensure(g, label, blocks.len() as u32);
            g
        }
        None => world.resource_mut::<PerPlayer<Orders>>()[player].create(label, blocks.len() as u32),
    };
    world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[player];
        for &(p, b) in blocks {
            jobs.board.post_in(group, WorkJob::Construct(p, b), p.as_vec3() + Vec3::splat(0.5));
        }
        jobs.rebuild_reserved(world.resource::<Forest>());
    });
}

/// Run `f` with a read-only [`Planner`] over the current world.
pub fn with_planner<R>(world: &mut World, player: PlayerId, f: impl FnOnce(&Planner) -> R) -> R {
    let docks = crate::buildings::dock_centres(world, player);
    world.resource_scope(|world, all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &all_jobs[player];
        f(&Planner {
            world: world.resource::<VoxelWorld>(),
            reg: world.resource::<BlockRegistry>(),
            blocks: world.resource::<Blocks>(),
            nav: world.resource::<Navigation>(),
            forest: world.resource::<Forest>(),
            keep: &world.resource::<PerPlayer<Keep>>()[player],
            keeps: &world.resource::<PerPlayer<Keep>>().0,
            jobs,
            docks: &docks,
            book: world.resource::<crate::rules::RuleBook>(),
        })
    })
}

/// Largest side of a designation rectangle or wall line, in blocks (more than the biggest map,
/// so in practice no limit).
pub const MAX_AREA: i32 = 1024;
/// Bridges get a pier about this often (blocks), arches between.
pub const BRIDGE_SPAN: i32 = 8;
/// Solid blocks a tunnel keeps between its ceiling and the bed of the water above.
pub const TUNNEL_ROOF: i32 = 2;
/// How far a bridge over water arches up in the middle (blocks), so boats fit underneath.
pub const BRIDGE_ARCH: i32 = 3;

pub fn clamp_rect(min: IVec2, max: IVec2) -> (IVec2, IVec2) {
    let (lo, hi) = (min.min(max), min.max(max));
    (lo, hi.min(lo + IVec2::splat(MAX_AREA - 1)))
}

fn in_rect(c: IVec2, lo: IVec2, hi: IVec2) -> bool {
    c.cmpge(lo).all() && c.cmple(hi).all()
}

/// Most blocks one dig order may designate.
pub const MAX_DIG_BLOCKS: usize = 50_000;
/// Levelling fills holes at most this deep (a cliff or a lake isn't filled in one go).
pub const MAX_LEVEL_FILL: i32 = 12;

/// The result of planning an excavation.
#[derive(Debug, Clone)]
pub struct DigPlan {
    /// Blocks to remove.
    pub blocks: Vec<IVec3>,
    /// Per column, the height the ground will end up at (the ramp's steps differ from `floor`).
    pub floors: Vec<(IVec2, i32)>,
    pub floor: i32,
    /// The steps reach the floor (else the pit is too deep for its rim: nobody could climb
    /// out, and the order is refused).
    pub steps_ok: bool,
    /// How deep a pit this size can be and still have steps to its floor (blocks).
    pub max_depth: i32,
}

/// Read-only view of what designations need. Shared by the command handlers (which post the
/// jobs) and the controls (which preview and summarise an order before it is confirmed), so the
/// two can never disagree.
pub struct Planner<'a> {
    pub world: &'a VoxelWorld,
    pub reg: &'a BlockRegistry,
    pub blocks: &'a Blocks,
    pub nav: &'a Navigation,
    pub forest: &'a Forest,
    pub keep: &'a Keep,
    /// Every player's keep (nothing may be built close round any of them).
    pub keeps: &'a [Keep],
    pub jobs: &'a Jobs,
    /// Centres of the player's finished docks (naval turrets go near one).
    pub docks: &'a [IVec2],
    /// The game's rules (buildings' footprints).
    pub book: &'a crate::rules::RuleBook,
}

/// Nothing may be built within this many blocks of any keep (its approach stays open).
pub const KEEP_CLEARANCE: f32 = 4.0;

impl Planner<'_> {
    /// Is column `c` too close to a keep to build on (see [`KEEP_CLEARANCE`])? Or in one.
    pub fn near_keep(&self, c: IVec2) -> bool {
        let p = Vec3::new(c.x as f32 + 0.5, 0.0, c.y as f32 + 0.5);
        self.keeps.iter().any(|k| k.distance_xz(p) < KEEP_CLEARANCE)
    }

    /// Is column `c` part of a keep?
    pub fn in_keep(&self, c: IVec2) -> bool {
        let p = Vec3::new(c.x as f32 + 0.5, 0.0, c.y as f32 + 0.5);
        self.keeps.iter().any(|k| k.distance_xz(p) < 0.5)
    }

    /// Excavate the rectangle down to `floor`: every diggable block at or above that height
    /// goes, so the whole area ends up level (lower parts of the area are dug too).
    ///
    /// Pits deeper than one block keep an earth staircase along the edge nearest the keep
    /// (one block lower per column), so units can walk in and out, unless `steps` is false: then
    /// the whole area goes down to the floor (workers left in the pit dig their own way out).
    pub fn dig_plan(&self, min: IVec2, max: IVec2, floor: i32, steps: bool) -> DigPlan {
        let (lo, hi) = clamp_rect(min, max);
        let mut floors: Vec<(IVec2, i32)> = Vec::new();
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                floors.push((IVec2::new(x, z), floor));
            }
        }

        // Ramp along the edge closest to the keep, descending from one end.
        let keep = IVec2::new(self.keep.base.x, self.keep.base.z).as_vec2();
        let edges = [
            (IVec2::new(lo.x, lo.y), IVec2::X, -IVec2::Y),         // north edge, walks +x, outside is -z
            (IVec2::new(lo.x, hi.y), IVec2::X, IVec2::Y),          // south
            (IVec2::new(lo.x, lo.y), IVec2::Y, -IVec2::X),         // west
            (IVec2::new(hi.x, lo.y), IVec2::Y, IVec2::X),          // east
        ];
        let size = hi - lo + IVec2::ONE;
        let (start, along, outward) = *edges
            .iter()
            .min_by(|a, b| {
                let mid = |e: &(IVec2, IVec2, IVec2)| {
                    let len = if e.1.x != 0 { size.x } else { size.y };
                    (e.0.as_vec2() + e.1.as_vec2() * (len as f32 - 1.0) * 0.5).distance_squared(keep)
                };
                mid(a).total_cmp(&mid(b))
            })
            .unwrap();
        // The steps start by that edge and, for a pit deeper than the edge is long, carry on round
        // the pit's rim (one block lower per column) until they reach the floor, so even a deep,
        // narrow pit has a way out. A pit deeper than its rim is long can't have steps all the
        // way down: refused.
        let rim_len = rim_cells(lo, hi).len() as i32;
        let outside_y = self.nav.surface_at(start + outward).map(|s| s.y);
        let max_depth = rim_len;
        let steps_ok = !steps || outside_y.is_none_or(|outside| outside - 1 - floor < rim_len);
        if steps
            && let Some(outside) = outside_y
            && outside - floor > 1
        {
            // The rim, walked round from `start` heading `along` first.
            let rim = rim_cells(lo, hi);
            if let Some(at) = rim.iter().position(|c| *c == start) {
                let n = rim.len();
                let forward = n > 1 && rim[(at + 1) % n] == start + along;
                for i in 0..n {
                    let c = if forward { rim[(at + i) % n] } else { rim[(at + n - i % n) % n] };
                    let step = (outside - 1 - i as i32).max(floor);
                    if let Some(f) = floors.iter_mut().find(|(col, _)| *col == c) {
                        f.1 = f.1.max(step);
                    }
                    if step == floor {
                        break;
                    }
                }
            }
        }

        let mut blocks = Vec::new();
        for &(c, f) in &floors {
            let Some(top) = self.nav.surface_at(c) else { continue };
            for y in f..top.y {
                let p = IVec3::new(c.x, y, c.y);
                let b = self.world.get(p);
                let def = self.reg.get(b);
                let diggable = def.solid && def.hardness > 0 && !self.blocks.is_log(b) && !self.blocks.is_player_built(b);
                if diggable && !self.jobs.reserved.contains(&p) {
                    blocks.push(p);
                }
            }
            if blocks.len() >= MAX_DIG_BLOCKS {
                blocks.truncate(MAX_DIG_BLOCKS);
                break;
            }
        }
        DigPlan { blocks, floors, floor, steps_ok, max_depth }
    }

    /// Level the rectangle to standing height `height`: every diggable block at or above it
    /// goes, and every hole below it is filled with earth (from the real bottom: through water
    /// too, so a pond's edge can be filled in). Returns (blocks to dig, cells to fill).
    pub fn level_plan(&self, min: IVec2, max: IVec2, height: i32) -> (Vec<IVec3>, Vec<IVec3>) {
        let (lo, hi) = clamp_rect(min, max);
        let (mut dig, mut fill) = (Vec::new(), Vec::new());
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let c = IVec2::new(x, z);
                let Some(top) = self.nav.surface_at(c) else { continue };
                for y in height..top.y {
                    let p = IVec3::new(x, y, z);
                    let b = self.world.get(p);
                    let def = self.reg.get(b);
                    if def.solid && def.hardness > 0 && !self.blocks.is_log(b) && !self.blocks.is_player_built(b) && !self.jobs.reserved.contains(&p) {
                        dig.push(p);
                    }
                }
                // Filling: down through water to the ground, at most this deep.
                let open = |p: IVec3| {
                    let b = self.world.get(p);
                    b.is_air() || self.reg.is_liquid(b) || self.blocks.is_leaves(b)
                };
                let mut bottom = top.y;
                while bottom > height - MAX_LEVEL_FILL && open(IVec3::new(x, bottom - 1, z)) {
                    bottom -= 1;
                }
                for y in bottom..height {
                    let p = IVec3::new(x, y, z);
                    if open(p) && !self.jobs.reserved.contains(&p) {
                        fill.push(p);
                    }
                }
            }
            if dig.len() + fill.len() >= MAX_DIG_BLOCKS {
                break;
            }
        }
        (dig, fill)
    }

    /// Standing trees whose trunk is in the rectangle.
    pub fn chop_targets(&self, min: IVec2, max: IVec2) -> Vec<usize> {
        let (lo, hi) = clamp_rect(min, max);
        (self.forest.trees.iter().enumerate())
            .filter(|(_, t)| {
                in_rect(IVec2::new(t.base.x, t.base.z), lo, hi)
                    && t.standing(self.world, |b| self.blocks.is_log(b))
                    && !self.jobs.reserved.contains(&t.base)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// A bridge along the line, level with the higher bank: a paved deck three blocks wide with
    /// a parapet along each side (taller posts every few blocks), stone piers down to the
    /// ground or riverbed every [`BRIDGE_SPAN`] blocks, and arches springing from each pier
    /// and bank. Can span water and gaps.
    pub fn bridge_targets(&self, from: IVec2, to: IVec2) -> Vec<(IVec3, BlockId)> {
        let mut out = Vec::new();
        let (Some(a), Some(b)) = (self.nav.surface_at(from), self.nav.surface_at(to)) else { return out };
        // Level with the higher bank, and clear of the water.
        let deck = (a.y.max(b.y) - 1).max(crate::world::WATER_LEVEL + 1);
        let cols: Vec<IVec2> = line(from, to).into_iter().take(MAX_AREA as usize).collect();
        let n = cols.len() as i32;
        let d = to - from;
        // Across the bridge.
        let side = if d.x.abs() >= d.y.abs() { IVec2::Y } else { IVec2::X };
        let free = |p: IVec3| {
            let blk = self.world.get(p);
            (blk.is_air() || self.reg.is_liquid(blk) || self.blocks.is_leaves(blk)) && !self.jobs.reserved.contains(&p)
        };
        let (paving, stone) = (self.blocks.stone_bricks, self.blocks.wall);
        let mut seen = std::collections::BTreeSet::new();
        let mut put = |p: IVec3, blk: BlockId| {
            if free(p) && !self.near_keep(IVec2::new(p.x, p.z)) && seen.insert((p.x, p.y, p.z)) {
                out.push((p, blk));
            }
        };
        let at = |c: IVec2, across: i32, y: i32| {
            let q = c + side * across;
            IVec3::new(q.x, y, q.y)
        };
        // Piers: evenly spaced, none right at the banks.
        let piers: Vec<i32> = if n > BRIDGE_SPAN + 2 {
            let count = (n - 2) / BRIDGE_SPAN;
            let step = n as f32 / (count + 1) as f32;
            (1..=count).map(|k| (k as f32 * step).round() as i32).collect()
        } else {
            Vec::new()
        };
        // Over water the deck arches up between supports (a block per column away from the columns
        // next to a pier or bank, at most `BRIDGE_ARCH`), leaving headroom for boats. Piers and banks stay at
        // the base level, where builders can reach down their blocks.
        let wet = n >= 10 && cols.iter().any(|&c| self.nav.is_water(c));
        let support_dist = |i: i32| piers.iter().map(|&p| (p - i).abs()).chain([i, n - 1 - i]).min().unwrap_or(0);
        // (Flat for a column either side of a support, so the pier's blocks stay within a builder's reach.)
        let rise = |i: i32| if wet { (support_dist(i) - 1).clamp(0, BRIDGE_ARCH) } else { 0 };
        for (i, &c) in cols.iter().enumerate() {
            let i = i as i32;
            let deck = deck + rise(i);
            for across in -1..=1 {
                put(at(c, across, deck), paving);
            }
            // Parapets on both edges, with a taller post every few blocks and at the ends.
            let post = i == 0 || i == n - 1 || i % 4 == 0;
            for across in [-2, 2] {
                put(at(c, across, deck), paving);
                put(at(c, across, deck + 1), stone);
                if post {
                    put(at(c, across, deck + 2), stone);
                }
            }
            // Supports: the banks (ends) and piers. Each column's distance to the nearest one
            // shapes the arches under the deck.
            let to_support = support_dist(i);
            if piers.contains(&i) {
                // A pier, as wide as the deck, down to solid ground. In a river it's built down
                // to the waterline: the stone placed there sinks a foundation to the bed.
                for across in -2..=2 {
                    for depth in 1..=32 {
                        let p = at(c, across, deck - depth);
                        if !free(p) {
                            break;
                        }
                        put(p, stone);
                        if self.reg.is_liquid(self.world.get(p)) {
                            break;
                        }
                    }
                }
            } else {
                // (Under a raised deck only the first layer: lower ones are out of a builder's reach.)
                let arch_depth = if rise(i) > 0 { 1 } else { 3 };
                let depth_here = if rise(i) > 0 { 1 } else { (3 - to_support).max(0).min(arch_depth) };
                for depth in 1..=depth_here {
                    for across in -2..=2 {
                        let p = at(c, across, deck - depth);
                        // Arches stop at the water.
                        if !self.reg.is_liquid(self.world.get(p)) {
                            put(p, paving);
                        }
                    }
                }
            }
        }
        // A bank lower than the deck gets a ramp of steps up to it (built solid from the ground).
        let along = if side == IVec2::Y { IVec2::new(d.x.signum(), 0) } else { IVec2::new(0, d.y.signum()) };
        if n > 0 && along != IVec2::ZERO {
            for (end, out_dir) in [(cols[0], -along), (cols[n as usize - 1], along)] {
                for k in 1..=24 {
                    let c = end + out_dir * k;
                    let Some(ground) = self.nav.surface_at(c).map(|s| s.y) else { break };
                    let step = deck - k; // top block of this step
                    if step < ground {
                        break;
                    }
                    for y in ground..=step {
                        for across in -1..=1 {
                            put(at(c, across, y), paving);
                        }
                    }
                }
            }
        }
        out
    }

    /// A tunnel along the line, deep enough under any water that it never floods: a passage three
    /// wide and three high, at least [`TUNNEL_ROOF`] solid blocks below the lowest bed it passes
    /// under, with steps down from the ground at each end (inside the drag). Returns the blocks to
    /// dig, top first, or why it can't be dug.
    pub fn tunnel_targets(&self, from: IVec2, to: IVec2) -> Result<Vec<IVec3>, &'static str> {
        let cols: Vec<IVec2> = line(from, to).into_iter().take(MAX_AREA as usize).collect();
        let n = cols.len() as i32;
        if n < 2 {
            return Err("Drag from one shore to the other");
        }
        let d = to - from;
        let side = if d.x.abs() >= d.y.abs() { IVec2::Y } else { IVec2::X };
        // Top solid block under each spot (beneath any water), across the tunnel's width.
        let top_solid = |c: IVec2| -> Option<i32> {
            let start = self.nav.surface_at(c)?.y.max(crate::world::WATER_LEVEL + 1);
            (start - 60..=start).rev().find(|&y| self.reg.is_solid(self.world.get(IVec3::new(c.x, y, c.y))))
        };
        let mut lowest = i32::MAX;
        for &c in &cols {
            for across in -1..=1 {
                lowest = lowest.min(top_solid(c + side * across).ok_or("The tunnel leaves the map")?);
            }
        }
        // The passage's floor: three high, with the roof between it and the lowest bed.
        let floor = lowest - TUNNEL_ROOF - 3 + 1;
        let (Some(s0), Some(s1)) = (self.nav.surface_at(from), self.nav.surface_at(to)) else { return Err("Start and end on dry land") };
        if self.nav.is_water(from) || self.nav.is_water(to) {
            return Err("Start and end on dry land");
        }
        // Feet height at each column: steps down from each end, the floor in between.
        let feet = |i: i32| floor.max(s0.y - i).max(s1.y - (n - 1 - i));
        if (0..n).all(|i| feet(i) > floor) {
            return Err("Too short to get under the water: drag further onto land at each end");
        }
        // Wherever there's water overhead the passage is all the way down (the steps at the
        // ends are under dry land), so the full roof is between it and the river.
        if cols.iter().enumerate().any(|(i, &c)| feet(i as i32) > floor && (-1..=1).any(|a| self.nav.is_water(c + side * a))) {
            return Err("The tunnel must go fully under the water: start and end further inland");
        }
        let mut out = Vec::new();
        let mut cells = std::collections::BTreeSet::new();
        for (i, &c) in cols.iter().enumerate() {
            let f = feet(i as i32);
            for across in -1..=1 {
                let q = c + side * across;
                for y in (f..f + 3).rev() {
                    let p = IVec3::new(q.x, y, q.y);
                    let b = self.world.get(p);
                    if self.reg.is_liquid(b) {
                        return Err("The steps would reach water: drag further onto land at each end");
                    }
                    if self.reg.is_solid(b) {
                        if self.reg.get(b).hardness == 0 || self.blocks.is_player_built(b) {
                            return Err("Something built is in the way");
                        }
                        if !self.jobs.reserved.contains(&p) && cells.insert((p.x, p.y, p.z)) {
                            out.push(p);
                        }
                    }
                }
            }
        }
        // Nothing dug may open onto water (sideways or from above).
        for &p in &out {
            for dir in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::Y] {
                let q = p + dir;
                if self.reg.is_liquid(self.world.get(q)) {
                    return Err("The tunnel would flood here: drag further onto land at each end");
                }
            }
        }
        Ok(out)
    }

    /// Empty cells a wall along the line would fill.
    pub fn wall_targets(&self, from: IVec2, to: IVec2, height: i32) -> Vec<IVec3> {
        self.shaped_targets(from, to, height, crate::materials::Shape::Solid)
    }

    /// Empty cells a run of `shape` along the line would fill.
    pub fn shaped_targets(&self, from: IVec2, to: IVec2, height: i32, shape: crate::materials::Shape) -> Vec<IVec3> {
        let mut out = Vec::new();
        let height = height.clamp(1, 8);
        for (i, c) in line(from, to).into_iter().take(MAX_AREA as usize).enumerate() {
            let Some(surface) = self.nav.surface_at(c) else { continue };
            if self.near_keep(c) || self.nav.is_water(c) {
                continue;
            }
            for k in 0..height {
                let p = surface + IVec3::Y * k;
                if shape.fills(i as i32, k, height) && self.world.get(p).is_air() && !self.jobs.reserved.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// A doorway along the line: two door blocks with a wall block on top, matching wall height.
    /// Columns a doorway covers: a single click in a gap the player left (in a wall, or a
    /// bridge's deck between its parapets) fills the gap, as a gate; elsewhere a single click
    /// makes it two wide, along the wall it sits in (the direction where the neighbouring
    /// columns are taller); a drag covers the line.
    pub fn door_columns(&self, from: IVec2, to: IVec2) -> Vec<IVec2> {
        if from != to {
            return line(from, to).into_iter().take(MAX_AREA as usize).collect();
        }
        match self.gate(from) {
            Some((cols, _)) => cols,
            None => door_pair(self.nav, from, None).to_vec(),
        }
    }

    /// The gap a single-click doorway at `at` fills, if it's in one ([`crate::workers::gate_gap`]).
    pub fn gate(&self, at: IVec2) -> Option<(Vec<IVec2>, [IVec2; 2])> {
        let block = |p: IVec3| self.world.get(p);
        crate::workers::gate_gap(self.nav, |top, floor| self.blocks.is_player_built(block(top)) && block(top) != block(floor), at)
    }

    pub fn door_targets(&self, from: IVec2, to: IVec2) -> Vec<(IVec3, BlockId)> {
        let mut out = Vec::new();
        // A gate's posts go up to its lintel, so nobody climbs round it (onto a bridge's parapet).
        if from == to
            && let Some((cols, posts)) = self.gate(from)
            && let Some(floor) = self.nav.surface_at(cols[0])
            && !cols.iter().any(|&c| self.near_keep(c) || self.nav.is_water(c))
        {
            for post in posts {
                let Some(top) = self.nav.surface_at(post) else { continue };
                for y in top.y..=floor.y + 2 {
                    let p = IVec3::new(post.x, y, post.y);
                    if self.world.get(p).is_air() && !self.jobs.reserved.contains(&p) {
                        out.push((p, self.blocks.wall));
                    }
                }
            }
        }
        for c in self.door_columns(from, to) {
            let Some(surface) = self.nav.surface_at(c) else { continue };
            if self.near_keep(c) || self.nav.is_water(c) {
                continue;
            }
            for (k, b) in [(0, self.blocks.door), (1, self.blocks.door), (2, self.blocks.wall)] {
                let p = surface + IVec3::Y * k;
                if self.world.get(p).is_air() && !self.jobs.reserved.contains(&p) {
                    out.push((p, b));
                }
            }
        }
        out
    }

    /// A staircase climbing one block per column along the line, from the ground at `from` up to
    /// the top of whatever is at `to` (typically a wall), so units can walk up onto it.
    pub fn stair_targets(&self, from: IVec2, to: IVec2) -> Vec<IVec3> {
        let mut out = Vec::new();
        let (Some(start), Some(end)) = (self.nav.surface_at(from), self.nav.surface_at(to)) else { return out };
        // Count blueprinted blocks at the target too, so stairs can be planned with a wall that
        // isn't built yet.
        let planned = (self.jobs.board.iter())
            .filter_map(|(_, j)| match j.data {
                WorkJob::Build(p, _) if p.x == to.x && p.z == to.y => Some(p.y + 1),
                _ => None,
            })
            .max()
            .unwrap_or(i32::MIN);
        let top = end.y.max(planned).max(start.y + 1);
        for (i, c) in line(from, to).into_iter().take(MAX_AREA as usize).enumerate() {
            let Some(surface) = self.nav.surface_at(c) else { continue };
            if self.near_keep(c) || self.nav.is_water(c) {
                continue;
            }
            let want = (start.y + i as i32 + 1).min(top);
            for y in surface.y..want {
                let p = IVec3::new(c.x, y, c.y);
                if self.world.get(p).is_air() && !self.jobs.reserved.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// Player-built blocks (walls, buildings, turret mounts) in the rectangle, top first.
    pub fn deconstruct_targets(&self, min: IVec2, max: IVec2) -> Vec<IVec3> {
        let (lo, hi) = clamp_rect(min, max);
        let built = |b: BlockId| self.blocks.is_player_built(b);
        let mut out = Vec::new();
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                // (Never a keep: its walls are built blocks too.)
                if self.in_keep(IVec2::new(x, z)) {
                    continue;
                }
                let Some(top) = self.nav.surface_at(IVec2::new(x, z)) else { continue };
                // Built blocks sit on the terrain, so they're within a few blocks of the top.
                for y in (top.y - 12..top.y).rev() {
                    let p = IVec3::new(x, y, z);
                    if built(self.world.get(p)) && !self.jobs.reserved.contains(&p) {
                        out.push(p);
                    }
                }
            }
        }
        out
    }

    /// Jobs (designations and blueprints) in the rectangle.
    pub fn jobs_in(&self, min: IVec2, max: IVec2) -> usize {
        let (lo, hi) = clamp_rect(min, max);
        (self.jobs.board.iter())
            .filter(|(_, j)| {
                let k = job_key(&j.data, self.forest);
                in_rect(IVec2::new(k.x, k.z), lo, hi)
            })
            .count()
    }
}

/// Plan with a read-only [`Planner`] (which sees the whole job board), then post the jobs it
/// returned as a new order called `label`; its id. `before` may drop jobs first (e.g.
/// blueprints being replaced). Refused if the plan was, or `nothing` if it has no jobs.
fn plan_and_post(world: &mut World, player: PlayerId, label: &str, nothing: &str, before: impl FnOnce(&mut JobBoard<WorkJob>), plan: impl FnOnce(&Planner) -> Result<Vec<WorkJob>, Refusal>) -> Result<u32, Refusal> {
    let group = world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[player];
        before(&mut jobs.board);
        let forest = world.resource::<Forest>();
        let planned = plan(&Planner {
            world: world.resource::<VoxelWorld>(),
            reg: world.resource::<BlockRegistry>(),
            blocks: world.resource::<Blocks>(),
            nav: world.resource::<Navigation>(),
            forest,
            keep: &world.resource::<PerPlayer<Keep>>()[player],
            keeps: &world.resource::<PerPlayer<Keep>>().0,
            jobs,
            docks: &[],
            book: world.resource::<crate::rules::RuleBook>(),
        });
        let new_jobs = planned.as_ref().map_or(&[][..], |j| j.as_slice()).to_vec();
        let n = new_jobs.len() as u32;
        let group = (n > 0).then(|| world.resource::<PerPlayer<Orders>>()[player].peek_next());
        for j in new_jobs {
            let site = job_key(&j, forest).as_vec3() + Vec3::splat(0.5);
            jobs.board.post_in(group.unwrap_or(0), j, site);
        }
        jobs.rebuild_reserved(forest);
        planned.map(|_| group.map(|_| n))
    })?;
    match group {
        Some(n) => Ok(world.resource_mut::<PerPlayer<Orders>>()[player].create(label, n)),
        None => Err(Refusal::new(RefusalCode::NothingToDo, nothing)),
    }
}

/// An order's plan, done or refused.
fn posted(r: Result<u32, Refusal>) -> Outcome {
    r.map(|_| ())
}

/// Command handler: remove every job of an order.
pub fn cancel_group(world: &mut World, player: PlayerId, group: u32) {
    world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[player];
        jobs.board.retain_jobs(|j| j.group != group);
        jobs.rebuild_reserved(world.resource::<Forest>());
    });
}

/// Command handler: level the rectangle to standing height `height`: dig what's above, fill
/// what's below with earth (earth is free: workers bring it from nowhere in particular).
pub fn level_area(world: &mut World, player: PlayerId, min: IVec2, max: IVec2, height: i32) -> Outcome {
    posted(plan_and_post(world, player, "Level ground", "That ground is already level", |_| {}, |p| {
        let (dig, fill) = p.level_plan(min, max, height);
        let earth = p.blocks.dirt;
        Ok(dig.into_iter().map(WorkJob::Dig).chain(fill.into_iter().map(|c| WorkJob::Construct(c, earth))).collect())
    }))
}

/// The columns round the edge of the rectangle `lo..=hi`, in order clockwise from `lo` (each
/// next to the one before). A single row or column is just its cells in order.
fn rim_cells(lo: IVec2, hi: IVec2) -> Vec<IVec2> {
    if lo.x == hi.x || lo.y == hi.y {
        let mut v = Vec::new();
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                v.push(IVec2::new(x, z));
            }
        }
        return v;
    }
    let mut v = Vec::new();
    for x in lo.x..=hi.x {
        v.push(IVec2::new(x, lo.y));
    }
    for z in lo.y + 1..=hi.y {
        v.push(IVec2::new(hi.x, z));
    }
    for x in (lo.x..hi.x).rev() {
        v.push(IVec2::new(x, hi.y));
    }
    for z in (lo.y + 1..hi.y).rev() {
        v.push(IVec2::new(lo.x, z));
    }
    v
}

/// Command handler: excavate the rectangle down to `floor` (with an access ramp).
pub fn dig_area(world: &mut World, player: PlayerId, min: IVec2, max: IVec2, floor: i32, steps: bool) -> Outcome {
    // (A pit too deep for steps to its floor is refused: see `DigPlan::steps_ok`.)
    posted(plan_and_post(world, player, "Dig", "Nothing to dig there", |_| {}, |p| {
        let plan = p.dig_plan(min, max, floor, steps);
        if plan.steps_ok { Ok(plan.blocks.into_iter().map(WorkJob::Dig).collect()) } else { Err(Refusal::new(RefusalCode::Blocked, "Too deep for steps down to the floor: make the pit wider")) }
    }))
}

pub fn designate(world: &mut World, player: PlayerId, kind: DesignationKind, min: IVec2, max: IVec2) -> Outcome {
    let (lo, hi) = clamp_rect(min, max);
    match kind {
        DesignationKind::Chop => {
            posted(plan_and_post(world, player, "Chop trees", "No trees to fell there", |_| {}, |p| Ok(p.chop_targets(min, max).into_iter().map(WorkJob::Chop).collect())))
        }
        DesignationKind::Deconstruct => {
            // The player's buildings in the area: blueprints cancelled (what was paid for and
            // not built comes back), finished ones taken down. Never a keep (it isn't one).
            let mut q = world.query::<(&crate::buildings::Building, &NetId, &crate::players::Owner)>();
            let ours: Vec<NetId> = q
                .iter(world)
                .filter(|(b, _, o)| o.0 == player && {
                    let (a, z) = b.footprint();
                    a.x <= hi.x && z.x >= lo.x && a.y <= hi.y && z.y >= lo.y
                })
                .map(|(_, id, _)| *id)
                .collect();
            let buildings = !ours.is_empty();
            for id in ours {
                let _ = crate::world_edits::destroy(world, id);
            }
            let blocks = plan_and_post(
                world,
                player,
                "Deconstruct",
                "Nothing you built there to take down",
                // Unbuilt blocks of other orders (walls, stairs) in the area are simply dropped.
                |board| board.retain(|j| !matches!(j, WorkJob::Build(b, _) | WorkJob::Construct(b, _) if in_rect(IVec2::new(b.x, b.z), lo, hi))),
                |p| Ok(p.deconstruct_targets(min, max).into_iter().map(WorkJob::Dig).collect()),
            );
            // (Buildings taken down count: their own orders hold the work.)
            if buildings { Ok(()) } else { posted(blocks) }
        }
    }
}
pub fn cancel(world: &mut World, player: PlayerId, min: IVec2, max: IVec2) {
    let (lo, hi) = clamp_rect(min, max);
    world.resource_scope(|world, mut all_jobs: Mut<PerPlayer<Jobs>>| {
        let jobs = &mut all_jobs[player];
        let forest = world.resource::<Forest>();
        jobs.board.retain(|j| {
            let k = job_key(j, forest);
            !in_rect(IVec2::new(k.x, k.z), lo, hi)
        });
        jobs.rebuild_reserved(forest);
    });
}

pub fn build_stairs(world: &mut World, player: PlayerId, from: IVec2, to: IVec2) -> Outcome {
    let wall = world.resource::<Blocks>().wall;
    posted(plan_and_post(world, player, "Stairs", "No stairs fit there", |_| {}, |p| Ok(p.stair_targets(from, to).into_iter().map(|t| WorkJob::Build(t, wall)).collect())))
}

/// Post dig jobs for specific blocks (e.g. taking a building down).
pub fn dig_blocks(world: &mut World, player: PlayerId, label: &str, cells: Vec<IVec3>) {
    let _ = plan_and_post(world, player, label, "", |_| {}, |p| Ok(cells.into_iter().filter(|c| !p.jobs.is_reserved(*c)).map(WorkJob::Dig).collect()));
}

/// Drop any build/construct/dig jobs on these cells.
pub fn cancel_blocks(world: &mut World, player: PlayerId, cells: &[IVec3]) {
    let set: std::collections::BTreeSet<(i32, i32, i32)> = cells.iter().map(|p| (p.x, p.y, p.z)).collect();
    let _ = plan_and_post(
        world,
        player,
        "",
        "",
        |board| {
            board.retain(|j| match *j {
                WorkJob::Build(p, _) | WorkJob::Construct(p, _) | WorkJob::Dig(p) => !set.contains(&(p.x, p.y, p.z)),
                _ => true,
            })
        },
        |_| Ok(Vec::new()),
    );
}

pub fn build_bridge(world: &mut World, player: PlayerId, from: IVec2, to: IVec2) -> Outcome {
    posted(plan_and_post(world, player, "Bridge", "No bridge fits there", |_| {}, |p| Ok(bridge_jobs(p.bridge_targets(from, to)))))
}

/// A bridge's jobs: three blocks in ten come free (placed without fetching stone), so a bridge
/// costs 30% less than a wall of its size.
pub fn bridge_jobs(targets: Vec<(IVec3, BlockId)>) -> Vec<WorkJob> {
    targets.into_iter().enumerate().map(|(i, (t, b))| if matches!(i % 10, 1 | 4 | 7) { WorkJob::Construct(t, b) } else { WorkJob::Build(t, b) }).collect()
}

/// Stone a bridge of `blocks` blocks costs (see [`bridge_jobs`]).
pub fn bridge_cost(blocks: usize) -> u32 {
    (0..blocks).filter(|i| !matches!(i % 10, 1 | 4 | 7)).count() as u32 * wall_cost().1
}

pub fn build_tunnel(world: &mut World, player: PlayerId, from: IVec2, to: IVec2) -> Outcome {
    let id = plan_and_post(world, player, "Tunnel", "Nothing to dig for a tunnel there", |_| {}, |p| {
        p.tunnel_targets(from, to).map(|t| t.into_iter().map(WorkJob::Dig).collect()).map_err(|why| Refusal::new(RefusalCode::Blocked, why))
    })?;
    // A tunnel is dug from each end inward, not layer by layer across it all: the far end can
    // only be reached through it.
    if let Some(o) = world.resource_mut::<PerPlayer<Orders>>()[player].list.iter_mut().find(|o| o.id == id) {
        o.free_layers = true;
    }
    Ok(())
}

/// Command handler: a wooden ladder in cell `at`, fixed to the block lying `toward`, from the
/// floor up that face (`ladders::plan`). Built from the bottom up, each rung by a worker
/// standing on the ones below.
pub fn build_ladder(world: &mut World, player: PlayerId, at: IVec3, toward: IVec2) -> Outcome {
    posted(plan_and_post(world, player, "Ladder", "A ladder is already there", |_| {}, |p| {
        let block = crate::navigation::ladders::block_for(p.blocks, toward);
        crate::navigation::ladders::plan_for(p.nav, p.keep, p.keeps, p.world, p.reg, at, toward).map(|cells| cells.into_iter().map(|c| WorkJob::Build(c, block)).collect()).map_err(|why| Refusal::new(RefusalCode::Blocked, why))
    }))
}

pub fn build_door(world: &mut World, player: PlayerId, from: IVec2, to: IVec2) -> Outcome {
    posted(plan_and_post(world, player, "Doorway", "No doorway fits there", |_| {}, |p| Ok(p.door_targets(from, to).into_iter().map(|(t, b)| WorkJob::Build(t, b)).collect())))
}

pub fn build_wall(world: &mut World, player: PlayerId, from: IVec2, to: IVec2, height: i32, material: crate::materials::Material) -> Outcome {
    let wall = material.block(world.resource::<Blocks>());
    let label = match (height, material) {
        (1, _) => "Blocks",
        (_, crate::materials::Material::StoneWall) => "Wall",
        (_, m) => m.name(),
    };
    posted(plan_and_post(world, player, label, "Nothing to build there (in the way, or too close to a keep)", |_| {}, |p| Ok(p.wall_targets(from, to, height).into_iter().map(|t| WorkJob::Build(t, wall)).collect())))
}

pub fn build_shaped(world: &mut World, player: PlayerId, from: IVec2, to: IVec2, height: i32, material: crate::materials::Material, shape: crate::materials::Shape) -> Outcome {
    let block = material.block(world.resource::<Blocks>());
    posted(plan_and_post(world, player, shape.name(), "Nothing to build there (in the way, or too close to a keep)", |_| {}, |p| Ok(p.shaped_targets(from, to, height, shape).into_iter().map(|t| WorkJob::Build(t, block)).collect())))
}

/// Grid line between two columns (Bresenham).
pub fn line(a: IVec2, b: IVec2) -> Vec<IVec2> {
    let mut out = Vec::new();
    let d = (b - a).abs();
    let s = (b - a).signum();
    let mut err = d.x - d.y;
    let mut p = a;
    loop {
        out.push(p);
        if p == b {
            break;
        }
        let e2 = 2 * err;
        if e2 > -d.y {
            err -= d.y;
            p.x += s.x;
        }
        if e2 < d.x {
            err += d.x;
            p.y += s.y;
        }
    }
    out
}

