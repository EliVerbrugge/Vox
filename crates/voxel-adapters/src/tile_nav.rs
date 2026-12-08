//! The voxel world as a tile graph for navigation (`docs/protocol-plan.md` §5): each column
//! of the map is a tile, with at most two places to stand, its top and one beneath it (a
//! tunnel's floor, the water under a bridge, a doorway under a wall, a hollow under an
//! overhang): the same tiles the protocol sends.
//!
//! A place to stand is a free cell on solid ground with room for a unit above it, as in the
//! layered graph ([`crate::navigation`]); a column with more than two keeps its highest two.
//! Ladders aren't places to stand: a ladder is a way from its foot straight onto the ledges
//! beside it, at any height it reaches (one above its top rung included), costing
//! [`CLIMB_COST`] a block climbed. Everything else costs what it does in the layered graph:
//! `length + 0.25·|Δy|` a step, ×[`WATER_COST`] into water, drops of up to three (eight for
//! diggers), a step up of one (two out of the water), diagonals only on the flat, and diggers
//! tunnel through what's in the way at [`DIG_COST_PER_BLOCK`] a block above one.
//!
//! Node ids never move: column `i`'s two places are nodes `2i` and `2i + 1`, bottom first (the
//! top is the higher of the two it has). An edit rewrites its column's two in place.

use vs_core::glam::{IVec2, IVec3, UVec2, Vec3};
use vs_nav::{NavGraph, NodeId, Splice};
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};

use crate::navigation::{CLIMB_COST, DIG_COST_PER_BLOCK, EMPTY, HEADROOM_CAP, JUMP_HEADROOM, STAND_HEADROOM, Surface, VoxelNavGraph, WATER_COST, scan_column};

/// Places to stand a column keeps (its top, and one beneath).
pub const LEVELS: usize = 2;

#[derive(Debug, Clone)]
pub struct TileNavGraph {
    pub origin: IVec2,
    pub size: UVec2,
    y_range: (i32, i32),
    /// Solid blocks treated as open (doors, for friendly units).
    passable: Vec<BlockId>,
    /// [`LEVELS`] per column, bottom first; the ones it has come first, then [`EMPTY`].
    nodes: Vec<Surface>,
    /// For a place at the foot of a ladder: the highest cell of the ladder (climbable cells
    /// straight up from it). `i32::MIN` elsewhere.
    ladder_top: Vec<i32>,
}

impl TileNavGraph {
    pub fn build(world: &VoxelWorld, reg: &BlockRegistry, origin: IVec2, size: UVec2, y_range: (i32, i32)) -> Self {
        Self::build_with(world, reg, origin, size, y_range, &[])
    }

    /// Like [`TileNavGraph::build`], treating the `passable` blocks as open space.
    pub fn build_with(world: &VoxelWorld, reg: &BlockRegistry, origin: IVec2, size: UVec2, y_range: (i32, i32), passable: &[BlockId]) -> Self {
        Self::build_several(world, reg, origin, size, y_range, &[passable]).pop().expect("one graph")
    }

    /// One graph per set of `passable` blocks, from one pass over the world (the layered
    /// graph's scan, reduced to tiles).
    pub fn build_several(world: &VoxelWorld, reg: &BlockRegistry, origin: IVec2, size: UVec2, y_range: (i32, i32), passable: &[&[BlockId]]) -> Vec<Self> {
        let layered = VoxelNavGraph::build_several(world, reg, origin, size, y_range, passable);
        let cols = (size.x * size.y) as usize;
        layered
            .into_iter()
            .zip(passable)
            .map(|(l, p)| {
                let mut g = Self { origin, size, y_range, passable: p.to_vec(), nodes: vec![EMPTY; cols * LEVELS], ladder_top: vec![i32::MIN; cols * LEVELS] };
                for i in 0..cols {
                    let c = IVec2::new((i as u32 % size.x) as i32, (i as u32 / size.x) as i32) + origin;
                    g.set_column(i, l.surfaces(c));
                }
                g
            })
            .collect()
    }

    /// Column `i`'s places from its layered surfaces (bottom first, rungs included): the top
    /// two that stand on ground, and how high a ladder at each reaches.
    fn set_column(&mut self, i: usize, all: &[Surface]) {
        let ground: Vec<(usize, Surface)> = all.iter().copied().enumerate().filter(|(_, s)| !s.rung).collect();
        let keep = &ground[ground.len().saturating_sub(LEVELS)..];
        for k in 0..LEVELS {
            let (s, top) = match keep.get(k) {
                Some(&(at, s)) => {
                    let mut top = i32::MIN;
                    if s.ladder {
                        top = s.y;
                        for r in &all[at + 1..] {
                            if r.rung && r.ladder && r.y == top + 1 {
                                top = r.y;
                            } else {
                                break;
                            }
                        }
                    }
                    (s, top)
                }
                None => (EMPTY, i32::MIN),
            };
            self.nodes[i * LEVELS + k] = s;
            self.ladder_top[i * LEVELS + k] = top;
        }
    }

    /// Re-scan the given columns (world x, z) after edits. Ids don't move: each re-scanned
    /// column is reported as its slots replaced in place (their values redone), for anything
    /// holding node ids from before.
    pub fn update_columns(&mut self, world: &VoxelWorld, reg: &BlockRegistry, columns: &[IVec2]) -> Vec<Splice> {
        let mut scratch = Vec::new();
        let mut done: Vec<usize> = Vec::new();
        for &c in columns {
            let Some(i) = self.col_index(c - self.origin) else { continue };
            let all = scan_column(world, reg, c.x, c.y, self.y_range, &self.passable, &mut scratch);
            self.set_column(i, &all);
            done.push(i);
        }
        done.sort_unstable();
        done.dedup();
        done.into_iter().map(|i| Splice { start: (i * LEVELS) as u32, old_len: LEVELS as u32, new_len: LEVELS as u32 }).collect()
    }

    /// Every node in the columns round `column` (world x, z) and in it: the nodes whose edges
    /// may change when that column changes (a flow field repairs from these). Ladders reach
    /// only the columns beside them, so this is enough.
    pub fn nodes_around(&self, column: IVec2, out: &mut Vec<NodeId>) {
        for dz in -1..=1 {
            for dx in -1..=1 {
                if let Some(i) = self.col_index(column + IVec2::new(dx, dz) - self.origin) {
                    out.extend(self.column_nodes(i));
                }
            }
        }
    }

    fn col_index(&self, cell: IVec2) -> Option<usize> {
        (cell.x >= 0 && cell.y >= 0 && (cell.x as u32) < self.size.x && (cell.y as u32) < self.size.y).then(|| (cell.x as u32 + cell.y as u32 * self.size.x) as usize)
    }

    /// The places column `i` has (not its empty slots).
    fn column_nodes(&self, i: usize) -> std::ops::Range<u32> {
        let start = (i * LEVELS) as u32;
        let len = self.nodes[i * LEVELS..(i + 1) * LEVELS].iter().take_while(|s| s.headroom > 0).count() as u32;
        start..start + len
    }

    /// Is this id a place to stand (not an empty slot)?
    pub fn is_node(&self, node: NodeId) -> bool {
        self.nodes.get(node as usize).is_some_and(|s| s.headroom > 0)
    }

    /// Places to stand in the world column (x, z), bottom first (at most [`LEVELS`]).
    pub fn surfaces(&self, column: IVec2) -> &[Surface] {
        self.col_index(column - self.origin).map_or(&[], |i| {
            let r = self.column_nodes(i);
            &self.nodes[r.start as usize..r.end as usize]
        })
    }

    pub fn surface(&self, node: NodeId) -> Surface {
        self.nodes[node as usize]
    }

    /// For a node at the foot of a ladder: the ladder's highest cell.
    pub fn ladder_top(&self, node: NodeId) -> Option<i32> {
        self.ladder_top.get(node as usize).copied().filter(|&t| t != i32::MIN)
    }

    /// World column of a node.
    pub fn node_column(&self, node: NodeId) -> IVec2 {
        let i = node / LEVELS as u32;
        IVec2::new((i % self.size.x) as i32, (i / self.size.x) as i32) + self.origin
    }

    /// The voxel cell a unit standing on `node` occupies (its feet).
    pub fn node_cell(&self, node: NodeId) -> IVec3 {
        let c = self.node_column(node);
        IVec3::new(c.x, self.nodes[node as usize].y, c.y)
    }

    /// The `k`th place (from the bottom) of column (x, z), if it has that many.
    pub fn node_index(&self, column: IVec2, k: usize) -> Option<NodeId> {
        let i = self.col_index(column - self.origin)?;
        let r = self.column_nodes(i);
        (k < r.len()).then(|| r.start + k as u32)
    }

    /// The node in column (x, z) at exactly height `y`.
    pub fn node_at(&self, column: IVec2, y: i32) -> Option<NodeId> {
        let i = self.col_index(column - self.origin)?;
        self.column_nodes(i).find(|&n| self.nodes[n as usize].y == y)
    }

    /// The place a body with feet at `feet` is standing on (or about to land on): the highest
    /// at or below the feet, else the lowest one above.
    pub fn node_under(&self, feet: Vec3) -> Option<NodeId> {
        let i = self.col_index(IVec2::new(feet.x.floor() as i32, feet.z.floor() as i32) - self.origin)?;
        let fy = (feet.y + 0.5).floor() as i32;
        let r = self.column_nodes(i);
        r.clone().rev().find(|&n| self.nodes[n as usize].y <= fy).or_else(|| r.clone().next())
    }

    /// Like [`TileNavGraph::node_under`], for a body `half` wide: the place it's actually
    /// resting on, which may be under its edge rather than its middle. The highest at or below
    /// its feet of the columns it covers (ties: its middle's).
    pub fn node_under_body(&self, feet: Vec3, half: f32) -> Option<NodeId> {
        let fy = (feet.y + 0.5).floor() as i32;
        let middle = self.node_under(feet);
        let mut best = middle.filter(|&n| self.nodes[n as usize].y <= fy);
        for (dx, dz) in [(-half, -half), (half, -half), (-half, half), (half, half)] {
            let c = IVec2::new((feet.x + dx).floor() as i32, (feet.z + dz).floor() as i32) - self.origin;
            let Some(i) = self.col_index(c) else { continue };
            if let Some(n) = self.column_nodes(i).rev().find(|&n| self.nodes[n as usize].y <= fy)
                && best.is_none_or(|b| self.nodes[n as usize].y > self.nodes[b as usize].y)
            {
                best = Some(n);
            }
        }
        best.or(middle)
    }

    /// The top place of a world column (the tile's height).
    pub fn top(&self, column: IVec2) -> Option<NodeId> {
        let i = self.col_index(column - self.origin)?;
        self.column_nodes(i).last()
    }

    /// Standing height of the top of a column (what you see from above).
    pub fn top_height(&self, column: IVec2) -> Option<i32> {
        self.top(column).map(|n| self.nodes[n as usize].y)
    }

    /// Cost view for units that dig through walls (enemies).
    pub fn diggers(&self) -> TileNavView<'_> {
        TileNavView { g: self, dig: true, dry: false, max_drop: 8 }
    }

    /// Cost view for units that only walk (workers): no digging, short drops.
    pub fn walkers(&self) -> TileNavView<'_> {
        TileNavView { g: self, dig: false, dry: false, max_drop: 3 }
    }

    /// Walkers that keep their feet dry: they never step into water (bridges get them across),
    /// though one already in the water can walk out.
    pub fn dry_walkers(&self) -> TileNavView<'_> {
        TileNavView { g: self, dig: false, dry: true, max_drop: 3 }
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
            // Out of the water up a bank two high: swimmers haul themselves up.
            2 => from.water && !to.water && from.headroom >= JUMP_HEADROOM,
            // (Room to fall into: open from the landing up past where it fell from. Headroom
            // is counted only up to its cap, which stands for "that or more".)
            d if d < 0 => -d <= max_drop && (to.headroom >= HEADROOM_CAP || to.headroom as i32 >= -d + STAND_HEADROOM as i32),
            _ => false,
        }
    }

    /// What climbing a ladder from its foot `foot` (node) onto a ledge at height `ledge` beside
    /// it costs, if the ladder reaches (its top cell at least one below the ledge) and the
    /// ledge is more than a step up: up to the rung just below the ledge, then a step up off it.
    fn ladder_cost(&self, foot: NodeId, ledge: i32) -> Option<f32> {
        let top = self.ladder_top(foot)?;
        let y0 = self.nodes[foot as usize].y;
        (ledge >= y0 + 2 && ledge - 1 <= top).then(|| CLIMB_COST * (ledge - 1 - y0) as f32 + 1.25)
    }
}

/// A [`NavGraph`] view of a [`TileNavGraph`] for one kind of unit.
pub struct TileNavView<'a> {
    g: &'a TileNavGraph,
    dig: bool,
    /// Never step from dry ground into water.
    dry: bool,
    max_drop: i32,
}

/// The steps to a cell's neighbours: the map's lattice (`vs_core::lattice`), in its order.
const DIRS: &[IVec2] = vs_core::lattice::Lattice::SQUARE8.steps;

impl TileNavView<'_> {
    /// Could a unit of this kind ever arrive at `node` on a walk from `start`? False only where
    /// no edge can lead in: too little room to stand, or water for a dry walker who starts on
    /// dry ground (once out of the water it never steps back in). A quick test before a search
    /// that would otherwise go through its whole budget to find that out.
    pub fn could_arrive(&self, start: NodeId, node: NodeId) -> bool {
        let g = self.g;
        if node == start || self.dig {
            return true;
        }
        if !g.is_node(node) {
            return false;
        }
        let to = g.nodes[node as usize];
        let start_wet = g.nodes.get(start as usize).is_some_and(|s| s.water);
        to.headroom >= STAND_HEADROOM && !(self.dry && to.water && !start_wet)
    }

    /// The edges from `node` (in grid column `col`) into the neighbouring column `col + d`.
    fn edges_toward(&self, node: NodeId, col: IVec2, d: IVec2, out: &mut Vec<(NodeId, f32)>) {
        let g = self.g;
        let from = g.nodes[node as usize];
        let diagonal = d.x != 0 && d.y != 0;
        let Some(ni) = g.col_index(col + d) else { return };
        let len = if diagonal { std::f32::consts::SQRT_2 } else { 1.0 };
        // Diagonals only on the flat, and never cutting a corner: both columns beside the step
        // stand at this height.
        let corners_clear = !diagonal || {
            let flat = |c: IVec2| g.node_at(c + g.origin, from.y).is_some_and(|n| g.nodes[n as usize].headroom >= STAND_HEADROOM);
            flat(col + IVec2::new(d.x, 0)) && flat(col + IVec2::new(0, d.y))
        };
        let mut walked = false;
        for m in g.column_nodes(ni) {
            let to = g.nodes[m as usize];
            if self.dry && to.water && !from.water {
                continue;
            }
            if g.walk_edge(from, to, self.max_drop) {
                if diagonal && (to.y != from.y || !corners_clear) {
                    continue;
                }
                walked = true;
                let mut cost = len + 0.25 * (to.y - from.y).unsigned_abs() as f32;
                if to.water {
                    cost *= WATER_COST;
                }
                out.push((m, cost));
                continue;
            }
            if diagonal || to.headroom < STAND_HEADROOM {
                continue;
            }
            // Up a ladder at this foot onto the ledge over there, or down one over there from
            // this ledge.
            if let Some(c) = g.ladder_cost(node, to.y).or_else(|| g.ladder_cost(m, from.y)) {
                walked = true;
                out.push((m, c));
            }
        }
        // Diggers can tunnel through a wall: aim at the place on top of the obstacle.
        if self.dig
            && !walked
            && !diagonal
            && let Some(m) = g.column_nodes(ni).find(|&m| g.nodes[m as usize].y > from.y + 1)
        {
            let rise = g.nodes[m as usize].y - from.y;
            out.push((m, len + DIG_COST_PER_BLOCK * (rise - 1) as f32));
        }
    }

    /// The edge from `node` (in grid column `col`) into `target`, in the column `col + d`
    /// whose nodes are `targets`, if there is one: what [`edges_toward`](Self::edges_toward)
    /// gives for it, without working out the edges to the column's other nodes (a field asks
    /// for every node's incoming edges, so this is most of its time).
    fn edge_into(&self, node: NodeId, col: IVec2, d: IVec2, target: NodeId, targets: std::ops::Range<NodeId>) -> Option<f32> {
        let g = self.g;
        let from = g.nodes[node as usize];
        let to = g.nodes[target as usize];
        let diagonal = d.x != 0 && d.y != 0;
        let len = if diagonal { std::f32::consts::SQRT_2 } else { 1.0 };
        let corners_clear = || {
            !diagonal || {
                let flat = |c: IVec2| g.node_at(c + g.origin, from.y).is_some_and(|n| g.nodes[n as usize].headroom >= STAND_HEADROOM);
                flat(col + IVec2::new(d.x, 0)) && flat(col + IVec2::new(0, d.y))
            }
        };
        // Is there a walk (or ladder) edge to `m`, and what does it cost? (None: no edge, and
        // the bool says whether that column node counts as walked to.)
        let walk = |m: NodeId| -> (bool, Option<f32>) {
            let to = g.nodes[m as usize];
            if self.dry && to.water && !from.water {
                return (false, None);
            }
            if g.walk_edge(from, to, self.max_drop) {
                if diagonal && (to.y != from.y || !corners_clear()) {
                    return (false, None);
                }
                let mut cost = len + 0.25 * (to.y - from.y).unsigned_abs() as f32;
                if to.water {
                    cost *= WATER_COST;
                }
                return (true, Some(cost));
            }
            if diagonal || to.headroom < STAND_HEADROOM {
                return (false, None);
            }
            match g.ladder_cost(node, to.y).or_else(|| g.ladder_cost(m, from.y)) {
                Some(c) => (true, Some(c)),
                None => (false, None),
            }
        };
        let (walked, cost) = walk(target);
        if walked {
            return cost;
        }
        // Diggers tunnel through to the first place on top of the obstacle, when nothing in
        // that column could be walked to.
        if !self.dig || diagonal || to.y <= from.y + 1 {
            return None;
        }
        if targets.clone().find(|&m| g.nodes[m as usize].y > from.y + 1) != Some(target) {
            return None;
        }
        if targets.into_iter().any(|m| m != target && walk(m).0) {
            return None;
        }
        Some(len + DIG_COST_PER_BLOCK * (to.y - from.y - 1) as f32)
    }
}

impl NavGraph for TileNavView<'_> {
    fn node_count(&self) -> usize {
        self.g.nodes.len()
    }

    fn neighbors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
        if !self.g.is_node(node) {
            return; // an empty slot
        }
        let col = self.g.node_column(node) - self.g.origin;
        for &d in DIRS {
            self.edges_toward(node, col, d, out);
        }
    }

    fn predecessors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
        // Edges only join neighbouring columns: ask each node round about for its edges into
        // this column.
        let g = self.g;
        if !g.is_node(node) {
            return;
        }
        let col = g.node_column(node) - g.origin;
        let Some(here) = g.col_index(col) else { return };
        let targets = g.column_nodes(here);
        for &d in DIRS {
            let Some(ni) = g.col_index(col + d) else { continue };
            for m in g.column_nodes(ni) {
                if let Some(c) = self.edge_into(m, col + d, -d, node, targets.clone()) {
                    out.push((m, c));
                }
            }
        }
    }

    fn position(&self, node: NodeId) -> Vec3 {
        let c = self.g.node_column(node);
        Vec3::new(c.x as f32 + 0.5, self.g.nodes[node as usize].y as f32, c.y as f32 + 0.5)
    }
}
