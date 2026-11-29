//! The voxel world as a layered navigation graph.
//!
//! Every *standable surface* is a node: a solid block below, and at least two free (non-solid)
//! cells above. A column can hold several (ground, wall top, bridge, stairs), so units can walk
//! on walls and under overhangs. Edges connect surfaces in neighbouring columns when a unit can
//! step up one block (needs headroom to jump) or drop down safely.

use vs_core::glam::{IVec2, IVec3, UVec2, Vec3};
use vs_nav::{NavGraph, NodeId};
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surface {
    /// The y of the free cell a unit stands in (top of the solid block below is at `y`).
    pub y: i32,
    /// Free cells above `y`, including `y` itself (capped).
    pub headroom: u8,
    pub water: bool,
}

/// Extra cost per block of wall that must be dug through.
pub const DIG_COST_PER_BLOCK: f32 = 12.0;
/// Cost multiplier for wading through water.
pub const WATER_COST: f32 = 4.0;
/// Units need this many free cells to stand.
const STAND_HEADROOM: u8 = 2;
/// Stepping up one block needs room to jump.
const JUMP_HEADROOM: u8 = 3;
const HEADROOM_CAP: u8 = 8;

#[derive(Debug, Clone)]
pub struct VoxelNavGraph {
    pub origin: IVec2,
    pub size: UVec2,
    y_range: (i32, i32),
    /// Solid blocks treated as open (e.g. doors for friendly units).
    passable: Vec<BlockId>,
    /// Node ids of column `i` are `col_start[i]..col_start[i + 1]`, bottom first.
    col_start: Vec<u32>,
    nodes: Vec<Surface>,
    node_col: Vec<u32>,
}

impl VoxelNavGraph {
    pub fn build(world: &VoxelWorld, reg: &BlockRegistry, origin: IVec2, size: UVec2, y_range: (i32, i32)) -> Self {
        Self::build_with(world, reg, origin, size, y_range, &[])
    }

    /// Like [`VoxelNavGraph::build`], treating the `passable` blocks as open space.
    pub fn build_with(
        world: &VoxelWorld,
        reg: &BlockRegistry,
        origin: IVec2,
        size: UVec2,
        y_range: (i32, i32),
        passable: &[BlockId],
    ) -> Self {
        let cols = (size.x * size.y) as usize;
        let mut per_col: Vec<Vec<Surface>> = Vec::with_capacity(cols);
        let mut scratch = Vec::new();
        for z in 0..size.y as i32 {
            for x in 0..size.x as i32 {
                per_col.push(scan_column(world, reg, origin.x + x, origin.y + z, y_range, passable, &mut scratch));
            }
        }
        let mut g = Self {
            origin,
            size,
            y_range,
            passable: passable.to_vec(),
            col_start: Vec::new(),
            nodes: Vec::new(),
            node_col: Vec::new(),
        };
        g.pack(per_col);
        g
    }

    fn pack(&mut self, per_col: Vec<Vec<Surface>>) {
        self.col_start.clear();
        self.nodes.clear();
        self.node_col.clear();
        for (i, s) in per_col.into_iter().enumerate() {
            self.col_start.push(self.nodes.len() as u32);
            self.node_col.extend(std::iter::repeat_n(i as u32, s.len()));
            self.nodes.extend(s);
        }
        self.col_start.push(self.nodes.len() as u32);
    }

    /// Re-scan the given columns (world x, z) after edits. Node ids change; anything holding
    /// node ids from before (paths, flow fields) must be rebuilt or mapped by position.
    pub fn update_columns(&mut self, world: &VoxelWorld, reg: &BlockRegistry, columns: &[IVec2]) {
        let mut scratch = Vec::new();
        let mut changed: Vec<(usize, Vec<Surface>)> = columns
            .iter()
            .filter_map(|&c| {
                let i = self.col_index(c - self.origin)?;
                Some((i, scan_column(world, reg, c.x, c.y, self.y_range, &self.passable, &mut scratch)))
            })
            .collect();
        changed.sort_by_key(|(i, _)| *i);
        changed.dedup_by_key(|(i, _)| *i);

        // Same number of surfaces everywhere (the usual dig or build): overwrite in place.
        if changed.iter().all(|(i, s)| s.len() == self.column_nodes(*i).len()) {
            for (i, s) in changed {
                let start = self.col_start[i] as usize;
                self.nodes[start..start + s.len()].copy_from_slice(&s);
            }
            return;
        }

        // A few columns gained or lost a level: shift the rest in place (no big allocations).
        if changed.len() <= 8 {
            for (i, s) in changed {
                let r = self.column_nodes(i);
                let (a, b) = (r.start as usize, r.end as usize);
                let delta = s.len() as i64 - (b - a) as i64;
                self.node_col.splice(a..b, std::iter::repeat_n(i as u32, s.len()));
                self.nodes.splice(a..b, s);
                if delta != 0 {
                    for c in &mut self.col_start[i + 1..] {
                        *c = (*c as i64 + delta) as u32;
                    }
                }
            }
            return;
        }

        // Many columns: copy the untouched runs of columns between the changed ones.
        let grow: usize = changed.iter().map(|(_, s)| s.len()).sum();
        let mut nodes = Vec::with_capacity(self.nodes.len() + grow);
        let mut node_col = Vec::with_capacity(self.nodes.len() + grow);
        let mut done = 0; // columns before this are in `nodes`
        for (i, s) in changed {
            let (a, b) = (self.col_start[done] as usize, self.col_start[i] as usize);
            let shift = nodes.len() as i64 - a as i64;
            nodes.extend_from_slice(&self.nodes[a..b]);
            node_col.extend_from_slice(&self.node_col[a..b]);
            for c in &mut self.col_start[done..i] {
                *c = (*c as i64 + shift) as u32;
            }
            self.col_start[i] = nodes.len() as u32;
            node_col.extend(std::iter::repeat_n(i as u32, s.len()));
            nodes.extend(s);
            done = i + 1;
        }
        let cols = self.col_start.len() - 1;
        let (a, b) = (self.col_start[done] as usize, self.nodes.len());
        let shift = nodes.len() as i64 - a as i64;
        nodes.extend_from_slice(&self.nodes[a..b]);
        node_col.extend_from_slice(&self.node_col[a..b]);
        for c in &mut self.col_start[done..cols] {
            *c = (*c as i64 + shift) as u32;
        }
        self.col_start[cols] = nodes.len() as u32;
        self.nodes = nodes;
        self.node_col = node_col;
    }

    fn col_index(&self, cell: IVec2) -> Option<usize> {
        (cell.x >= 0 && cell.y >= 0 && (cell.x as u32) < self.size.x && (cell.y as u32) < self.size.y)
            .then(|| (cell.x as u32 + cell.y as u32 * self.size.x) as usize)
    }

    fn column_slice(&self, i: usize) -> &[Surface] {
        &self.nodes[self.col_start[i] as usize..self.col_start[i + 1] as usize]
    }

    fn column_nodes(&self, i: usize) -> std::ops::Range<u32> {
        self.col_start[i]..self.col_start[i + 1]
    }

    /// Surfaces of the world column (x, z), bottom first.
    pub fn surfaces(&self, column: IVec2) -> &[Surface] {
        self.col_index(column - self.origin).map_or(&[], |i| self.column_slice(i))
    }

    pub fn surface(&self, node: NodeId) -> Surface {
        self.nodes[node as usize]
    }

    /// World column of a node.
    pub fn node_column(&self, node: NodeId) -> IVec2 {
        let i = self.node_col[node as usize];
        IVec2::new((i % self.size.x) as i32, (i / self.size.x) as i32) + self.origin
    }

    /// The voxel cell a unit standing on `node` occupies (its feet).
    pub fn node_cell(&self, node: NodeId) -> IVec3 {
        let c = self.node_column(node);
        IVec3::new(c.x, self.nodes[node as usize].y, c.y)
    }

    /// The node in column (x, z) at exactly height `y`.
    pub fn node_at(&self, column: IVec2, y: i32) -> Option<NodeId> {
        let i = self.col_index(column - self.origin)?;
        self.column_nodes(i).find(|&n| self.nodes[n as usize].y == y)
    }

    /// The surface a body with feet at `feet` is standing on (or about to land on): the highest
    /// surface at or below the feet, else the lowest one above.
    pub fn node_under(&self, feet: Vec3) -> Option<NodeId> {
        let i = self.col_index(IVec2::new(feet.x.floor() as i32, feet.z.floor() as i32) - self.origin)?;
        let fy = (feet.y + 0.5).floor() as i32;
        let r = self.column_nodes(i);
        r.clone().rev().find(|&n| self.nodes[n as usize].y <= fy).or_else(|| r.clone().next())
    }

    /// Topmost surface of a world column.
    pub fn top(&self, column: IVec2) -> Option<NodeId> {
        let i = self.col_index(column - self.origin)?;
        let r = self.column_nodes(i);
        (!r.is_empty()).then(|| r.end - 1)
    }

    /// Standing height of the topmost surface (what you see from above).
    pub fn top_height(&self, column: IVec2) -> Option<i32> {
        self.top(column).map(|n| self.nodes[n as usize].y)
    }

    /// Cost view for units that dig through walls (enemies).
    pub fn diggers(&self) -> NavView<'_> {
        NavView { g: self, dig: true, dry: false, max_drop: 8 }
    }

    /// Cost view for units that only walk (workers): no digging, short drops.
    pub fn walkers(&self) -> NavView<'_> {
        NavView { g: self, dig: false, dry: false, max_drop: 3 }
    }

    /// Walkers that keep their feet dry: they never step into water (bridges get them across),
    /// though one already in the water can walk out.
    pub fn dry_walkers(&self) -> NavView<'_> {
        NavView { g: self, dig: false, dry: true, max_drop: 3 }
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    fn walk_edge(&self, from: Surface, to: Surface, max_drop: i32) -> bool {
        let dy = to.y - from.y;
        if to.headroom < STAND_HEADROOM {
            return false;
        }
        match dy {
            0 => true,
            1 => from.headroom >= JUMP_HEADROOM,
            d if d < 0 => -d <= max_drop && to.headroom as i32 >= -d + STAND_HEADROOM as i32,
            _ => false,
        }
    }
}

fn scan_column(
    world: &VoxelWorld,
    reg: &BlockRegistry,
    x: i32,
    z: i32,
    (min_y, max_y): (i32, i32),
    passable: &[BlockId],
    scratch: &mut Vec<BlockId>,
) -> Vec<Surface> {
    world.column(x, z, min_y, max_y + HEADROOM_CAP as i32, scratch);
    let solid = |i: usize| scratch.get(i).is_some_and(|&b| reg.is_solid(b) && !passable.contains(&b));
    let mut out = Vec::new();
    for i in 1..=(max_y - min_y) as usize {
        if !solid(i - 1) || solid(i) {
            continue;
        }
        let mut free = 0u8;
        while free < HEADROOM_CAP && !solid(i + free as usize) {
            free += 1;
        }
        if free >= STAND_HEADROOM {
            let water = scratch.get(i).is_some_and(|&b| reg.is_liquid(b));
            out.push(Surface { y: min_y + i as i32, headroom: free, water });
        }
    }
    out
}

/// A [`NavGraph`] view of a [`VoxelNavGraph`] for one kind of unit.
pub struct NavView<'a> {
    g: &'a VoxelNavGraph,
    dig: bool,
    /// Never step from dry ground into water.
    dry: bool,
    max_drop: i32,
}

const DIRS: [IVec2; 8] = [
    IVec2::new(1, 0),
    IVec2::new(-1, 0),
    IVec2::new(0, 1),
    IVec2::new(0, -1),
    IVec2::new(1, 1),
    IVec2::new(1, -1),
    IVec2::new(-1, 1),
    IVec2::new(-1, -1),
];

impl NavGraph for NavView<'_> {
    fn node_count(&self) -> usize {
        self.g.nodes.len()
    }

    fn neighbors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
        let g = self.g;
        let from = g.nodes[node as usize];
        let col = g.node_column(node) - g.origin;
        for d in DIRS {
            let diagonal = d.x != 0 && d.y != 0;
            let Some(ni) = g.col_index(col + d) else { continue };
            let len = if diagonal { std::f32::consts::SQRT_2 } else { 1.0 };
            let mut walked = false;
            for m in g.column_nodes(ni) {
                let to = g.nodes[m as usize];
                if !g.walk_edge(from, to, self.max_drop) || (self.dry && to.water && !from.water) {
                    continue;
                }
                // Diagonals only on the flat, and never cutting a corner.
                if diagonal {
                    if to.y != from.y {
                        continue;
                    }
                    let flat = |c: IVec2| g.node_at(c + g.origin, from.y).is_some_and(|n| g.nodes[n as usize].headroom >= STAND_HEADROOM);
                    if !flat(col + IVec2::new(d.x, 0)) || !flat(col + IVec2::new(0, d.y)) {
                        continue;
                    }
                }
                walked = true;
                let mut cost = len + 0.25 * (to.y - from.y).unsigned_abs() as f32;
                if to.water {
                    cost *= WATER_COST;
                }
                out.push((m, cost));
            }
            // Diggers can tunnel through a wall: aim at the surface on top of the obstacle.
            if self.dig && !walked && !diagonal
                && let Some(m) = g.column_nodes(ni).find(|&m| g.nodes[m as usize].y > from.y + 1) {
                    let rise = g.nodes[m as usize].y - from.y;
                    out.push((m, len + DIG_COST_PER_BLOCK * (rise - 1) as f32));
                }
        }
    }

    fn position(&self, node: NodeId) -> Vec3 {
        let c = self.g.node_column(node);
        Vec3::new(c.x as f32 + 0.5, self.g.nodes[node as usize].y as f32, c.y as f32 + 0.5)
    }
}
