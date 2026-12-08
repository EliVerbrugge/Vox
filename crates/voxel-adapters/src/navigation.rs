//! The voxel world as a layered navigation graph.
//!
//! Every *standable surface* is a node: a solid block below, and at least two free (non-solid)
//! cells above. A column can hold several (ground, wall top, bridge, stairs), so units can walk
//! on walls and under overhangs. Edges connect surfaces in neighbouring columns when a unit can
//! step up one block (needs headroom to jump) or drop down safely.
//!
//! Ladders: every climbable cell that isn't on solid ground is a node too (a *rung*), joined to
//! the rungs above and below it in its column, and to ledges next door at its height or one up
//! (stepping off, or on). Rungs aren't ground: [`VoxelNavGraph::top`] skips them.

use vs_core::glam::{IVec2, IVec3, UVec2, Vec3};
use vs_nav::{NavGraph, NodeId, Splice};
use vs_voxel::{BlockId, BlockRegistry, CHUNK_SIZE, VoxelWorld};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surface {
    /// The y of the free cell a unit stands in (top of the solid block below is at `y`).
    pub y: i32,
    /// Free cells above `y`, including `y` itself (capped).
    pub headroom: u8,
    pub water: bool,
    /// The cell at `y` is climbable (a ladder): from here a unit can climb to the rung above.
    pub ladder: bool,
    /// On a ladder, not standing on anything (see the module docs).
    pub rung: bool,
}

/// Extra cost per block of wall that must be dug through.
pub const DIG_COST_PER_BLOCK: f32 = 12.0;
/// Cost per block climbed up or down a ladder (walking a block costs 1).
pub const CLIMB_COST: f32 = 1.5;
/// Cost multiplier for wading through water.
pub const WATER_COST: f32 = 4.0;
/// Units need this many free cells to stand.
pub(crate) const STAND_HEADROOM: u8 = 2;
/// Stepping up one block needs room to jump.
pub(crate) const JUMP_HEADROOM: u8 = 3;
/// Headroom is counted up to this (a surface with this much may have any amount more).
pub(crate) const HEADROOM_CAP: u8 = 8;

#[derive(Debug, Clone)]
pub struct VoxelNavGraph {
    pub origin: IVec2,
    pub size: UVec2,
    y_range: (i32, i32),
    /// Solid blocks treated as open (e.g. doors for friendly units).
    passable: Vec<BlockId>,
    /// Column `i` owns the node ids `col_start[i]..col_start[i + 1]` (its slots); the first
    /// `col_len[i]` are its surfaces, bottom first, and the rest are empty, room to grow. So an
    /// edit that keeps a column within its slots changes no other column's ids: nothing
    /// holding node ids (flow fields) has to be renumbered, only that column's values redone.
    col_start: Vec<u32>,
    col_len: Vec<u32>,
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
        Self::build_several(world, reg, origin, size, y_range, &[passable]).pop().expect("one graph")
    }

    /// Several graphs of the same area, one per set of `passable` blocks (at most
    /// [`MAX_PASSABLE_SETS`]), from one pass over the world: each the same as
    /// [`VoxelNavGraph::build_with`] would make.
    pub fn build_several(world: &VoxelWorld, reg: &BlockRegistry, origin: IVec2, size: UVec2, y_range: (i32, i32), passable: &[&[BlockId]]) -> Vec<Self> {
        assert!(passable.len() <= MAX_PASSABLE_SETS);
        let mut graphs: Vec<Self> = passable
            .iter()
            .map(|p| Self { origin, size, y_range, passable: p.to_vec(), col_start: Vec::new(), col_len: Vec::new(), nodes: Vec::new(), node_col: Vec::new() })
            .collect();
        let rows = y_range.1 + HEADROOM_CAP as i32 - y_range.0 + 1;
        if rows > 128 {
            // Too tall for the bit masks: block by block.
            let mut scratch = Vec::new();
            for g in &mut graphs {
                let mut per_col = Vec::with_capacity((size.x * size.y) as usize);
                for z in 0..size.y as i32 {
                    for x in 0..size.x as i32 {
                        per_col.push(scan_column(world, reg, origin.x + x, origin.y + z, y_range, &g.passable, &mut scratch));
                    }
                }
                g.pack(per_col);
            }
            return graphs;
        }
        // A band of columns one chunk deep at a time: decode each chunk once into bit masks of
        // its columns, then read the surfaces off the masks, in column order.
        let width = size.x as usize;
        let mut buf = vec![0u16; (CHUNK_SIZE * CHUNK_SIZE * CHUNK_SIZE) as usize];
        let (z0, z1) = (origin.y, origin.y + size.y as i32);
        let mut band_z = z0;
        while band_z < z1 && width > 0 {
            let band_end = ((band_z.div_euclid(CHUNK_SIZE) + 1) * CHUNK_SIZE).min(z1);
            let mut bits = vec![ColumnBits::default(); (band_end - band_z) as usize * width];
            let (cx0, cx1) = (origin.x.div_euclid(CHUNK_SIZE), (origin.x + size.x as i32 - 1).div_euclid(CHUNK_SIZE));
            let (cy0, cy1) = (y_range.0.div_euclid(CHUNK_SIZE), (y_range.0 + rows - 1).div_euclid(CHUNK_SIZE));
            let cz = band_z.div_euclid(CHUNK_SIZE);
            for cy in cy0..=cy1 {
                for cx in cx0..=cx1 {
                    let Some(chunk) = world.chunk(IVec3::new(cx, cy, cz)) else { continue };
                    // Per palette entry: solid, liquid, and which graphs treat it as open.
                    let kinds: Vec<(bool, bool, u32, bool)> = chunk
                        .palette()
                        .iter()
                        .map(|&b| (reg.is_solid(b), reg.is_liquid(b), passable.iter().enumerate().fold(0, |m, (k, p)| m | ((p.contains(&b) as u32) << k)), reg.is_climbable(b)))
                        .collect();
                    if kinds.iter().all(|&(s, l, _, c)| !s && !l && !c) {
                        continue; // all air
                    }
                    let base = IVec3::new(cx, cy, cz) * CHUNK_SIZE;
                    let (xa, xb) = (base.x.max(origin.x), (base.x + CHUNK_SIZE).min(origin.x + size.x as i32));
                    let (ya, yb) = (base.y.max(y_range.0), (base.y + CHUNK_SIZE).min(y_range.0 + rows));
                    // A run of bits for this chunk's part of the range, set in one go per column
                    // where the whole chunk is one block.
                    let set = |col: &mut ColumnBits, (s, l, p, c): (bool, bool, u32, bool), bits: u128| {
                        if c {
                            col.climb |= bits;
                        }
                        if s {
                            col.solid |= bits;
                            for (m, open) in col.open.iter_mut().enumerate() {
                                if p & (1 << m) != 0 {
                                    *open |= bits;
                                }
                            }
                        }
                        if l {
                            col.liquid |= bits;
                        }
                    };
                    if chunk.is_uniform().is_some() {
                        let run = (((1u128 << (yb - ya - 1)) << 1) - 1) << (ya - y_range.0);
                        for wz in band_z..band_end {
                            let row = (wz - band_z) as usize * width;
                            for wx in xa..xb {
                                set(&mut bits[row + (wx - origin.x) as usize], kinds[0], run);
                            }
                        }
                        continue;
                    }
                    chunk.decode_indices(&mut buf);
                    // In the buffer's own order (x fastest, then z, then y).
                    for wy in ya..yb {
                        let bit = 1u128 << (wy - y_range.0);
                        let ly = wy - base.y;
                        for wz in band_z..band_end {
                            let lz = wz - base.z;
                            let src = &buf[(CHUNK_SIZE * (lz + CHUNK_SIZE * ly)) as usize..][..CHUNK_SIZE as usize];
                            let row = (wz - band_z) as usize * width;
                            for wx in xa..xb {
                                let kind = kinds[src[(wx - base.x) as usize] as usize];
                                if kind.0 || kind.1 || kind.3 {
                                    set(&mut bits[row + (wx - origin.x) as usize], kind, bit);
                                }
                            }
                        }
                    }
                }
            }
            let first = (band_z - z0) as usize * width;
            for (k, g) in graphs.iter_mut().enumerate() {
                for (i, c) in bits.iter().enumerate() {
                    g.col_start.push(g.nodes.len() as u32);
                    let before = g.nodes.len();
                    surfaces_from_bits(c.solid & !c.open[k], c.liquid, c.climb, y_range, &mut g.nodes);
                    g.col_len.push((g.nodes.len() - before) as u32);
                    g.nodes.extend(std::iter::repeat_n(EMPTY, SPARE_SLOTS as usize));
                    g.node_col.extend(std::iter::repeat_n((first + i) as u32, g.nodes.len() - before));
                }
            }
            band_z = band_end;
        }
        for g in &mut graphs {
            if width == 0 {
                g.col_start.extend(std::iter::repeat_n(0, (size.x * size.y) as usize));
                g.col_len.extend(std::iter::repeat_n(0, (size.x * size.y) as usize));
            }
            g.col_start.push(g.nodes.len() as u32);
        }
        graphs
    }

    fn pack(&mut self, per_col: Vec<Vec<Surface>>) {
        self.col_start.clear();
        self.col_len.clear();
        self.nodes.clear();
        self.node_col.clear();
        for (i, s) in per_col.into_iter().enumerate() {
            self.col_start.push(self.nodes.len() as u32);
            self.col_len.push(s.len() as u32);
            self.node_col.extend(std::iter::repeat_n(i as u32, s.len() + SPARE_SLOTS as usize));
            self.nodes.extend(s);
            self.nodes.extend(std::iter::repeat_n(EMPTY, SPARE_SLOTS as usize));
        }
        self.col_start.push(self.nodes.len() as u32);
    }

    /// Re-scan the given columns (world x, z) after edits. Node ids change: the returned
    /// splices (one per re-scanned column, in old ids, sorted) say how, for anything holding
    /// node ids from before (a flow field follows them with `FlowField::renumber`).
    pub fn update_columns(&mut self, world: &VoxelWorld, reg: &BlockRegistry, columns: &[IVec2]) -> Vec<Splice> {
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

        // Columns that still fit their slots are rewritten in place: no other ids move. Each is
        // reported as its slots replaced by as many (their values redone, nothing renumbered).
        let mut splices = Vec::with_capacity(changed.len());
        let mut grown: Vec<(usize, Vec<Surface>)> = Vec::new();
        for (i, s) in changed {
            let (start, slots) = (self.col_start[i], self.col_start[i + 1] - self.col_start[i]);
            if s.len() as u32 <= slots {
                let at = start as usize;
                self.nodes[at..at + s.len()].copy_from_slice(&s);
                self.nodes[at + s.len()..at + slots as usize].fill(EMPTY);
                self.col_len[i] = s.len() as u32;
                splices.push(Splice { start, old_len: slots, new_len: slots });
            } else {
                splices.push(Splice { start, old_len: slots, new_len: s.len() as u32 + GROW_SLOTS });
                grown.push((i, s));
            }
        }
        if grown.is_empty() {
            return splices;
        }
        // A column outgrew its slots (rare): lay the graph out again with more room there.
        let extra: usize = grown.iter().map(|(i, s)| s.len() + GROW_SLOTS as usize - (self.col_start[i + 1] - self.col_start[*i]) as usize).sum();
        let cols = self.col_len.len();
        let mut nodes = Vec::with_capacity(self.nodes.len() + extra);
        let mut node_col = Vec::with_capacity(self.nodes.len() + extra);
        let mut col_start = Vec::with_capacity(cols + 1);
        let mut g = grown.into_iter().peekable();
        for i in 0..cols {
            col_start.push(nodes.len() as u32);
            if g.peek().is_some_and(|(gi, _)| *gi == i) {
                let (_, s) = g.next().expect("peeked");
                self.col_len[i] = s.len() as u32;
                let slots = s.len() + GROW_SLOTS as usize;
                nodes.extend(s);
                nodes.extend(std::iter::repeat_n(EMPTY, GROW_SLOTS as usize));
                node_col.extend(std::iter::repeat_n(i as u32, slots));
            } else {
                let (a, b) = (self.col_start[i] as usize, self.col_start[i + 1] as usize);
                nodes.extend_from_slice(&self.nodes[a..b]);
                node_col.extend_from_slice(&self.node_col[a..b]);
            }
        }
        col_start.push(nodes.len() as u32);
        self.nodes = nodes;
        self.node_col = node_col;
        self.col_start = col_start;
        splices
    }

    /// Every node in the columns round `column` (world x, z) and in it: the nodes whose edges
    /// may change when that column changes (a flow field repairs from these).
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
        (cell.x >= 0 && cell.y >= 0 && (cell.x as u32) < self.size.x && (cell.y as u32) < self.size.y)
            .then(|| (cell.x as u32 + cell.y as u32 * self.size.x) as usize)
    }

    fn column_slice(&self, i: usize) -> &[Surface] {
        let r = self.column_nodes(i);
        &self.nodes[r.start as usize..r.end as usize]
    }

    /// The surfaces of column `i` (not its empty slots).
    fn column_nodes(&self, i: usize) -> std::ops::Range<u32> {
        self.col_start[i]..self.col_start[i] + self.col_len[i]
    }

    /// Is this id a surface (not an empty slot)?
    pub fn is_node(&self, node: NodeId) -> bool {
        self.nodes.get(node as usize).is_some_and(|s| s.headroom > 0)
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

    /// The `k`th surface (from the bottom) of column (x, z), if it has that many.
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

    /// The surface a body with feet at `feet` is standing on (or about to land on): the highest
    /// surface at or below the feet, else the lowest one above.
    pub fn node_under(&self, feet: Vec3) -> Option<NodeId> {
        let i = self.col_index(IVec2::new(feet.x.floor() as i32, feet.z.floor() as i32) - self.origin)?;
        let fy = (feet.y + 0.5).floor() as i32;
        let r = self.column_nodes(i);
        r.clone().rev().find(|&n| self.nodes[n as usize].y <= fy).or_else(|| r.clone().next())
    }

    /// Like [`VoxelNavGraph::node_under`], for a body `half` wide: the surface it's actually
    /// resting on, which may be under its edge rather than its middle (the middle out over a
    /// drop, the edge on the ledge beside it). The highest at or below its feet of the columns
    /// it covers (ties: its middle's).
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

    /// Topmost surface of a world column (ground, not a ladder's rungs).
    pub fn top(&self, column: IVec2) -> Option<NodeId> {
        let i = self.col_index(column - self.origin)?;
        self.column_nodes(i).rev().find(|&n| !self.nodes[n as usize].rung)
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
            // Out of the water up a bank two high: swimmers haul themselves up.
            2 => from.water && !to.water && from.headroom >= JUMP_HEADROOM,
            // (Room to fall into: open from the landing up past where it fell from. Headroom
            // is counted only up to its cap, which stands for "that or more".)
            d if d < 0 => -d <= max_drop && (to.headroom >= HEADROOM_CAP || to.headroom as i32 >= -d + STAND_HEADROOM as i32),
            _ => false,
        }
    }
}

/// An empty node slot (room for a column to gain surfaces without moving anyone's ids).
pub(crate) const EMPTY: Surface = Surface { y: i32::MIN, headroom: 0, water: false, ladder: false, rung: false };
/// Empty slots each column starts with, and gets when it outgrows its slots.
const SPARE_SLOTS: u32 = 1;
const GROW_SLOTS: u32 = 2;

/// Most sets of passable blocks [`VoxelNavGraph::build_several`] takes at once.
pub const MAX_PASSABLE_SETS: usize = 2;

/// One column's solid and liquid cells as bits (bit i is the bottom of the range plus i), and
/// per passable set, the solid cells that set opens.
#[derive(Debug, Clone, Copy, Default)]
struct ColumnBits {
    solid: u128,
    liquid: u128,
    climb: u128,
    open: [u128; MAX_PASSABLE_SETS],
}

/// [`scan_column`] on bit masks: the same surfaces, pushed onto `out`.
fn surfaces_from_bits(solid: u128, liquid: u128, climb: u128, (min_y, max_y): (i32, i32), out: &mut Vec<Surface>) {
    let top = (max_y - min_y) as u32; // surfaces stand in cells 1..=top
    let range = if top >= 127 { u128::MAX << 1 } else { ((1u128 << (top + 1)) - 1) & !1 };
    // Free cells with solid ground just below, and rungs (climbable, nothing solid below),
    // bottom first.
    let ground = (solid << 1) & !solid & range;
    let rungs = climb & !solid & !(solid << 1) & range;
    let mut cells = ground | rungs;
    while cells != 0 {
        let i = cells.trailing_zeros();
        cells &= cells - 1;
        let free = (solid >> i).trailing_zeros().min(HEADROOM_CAP as u32) as u8;
        if free >= STAND_HEADROOM {
            let bit = 1u128 << i;
            out.push(Surface { y: min_y + i as i32, headroom: free, water: liquid & bit != 0, ladder: climb & bit != 0, rung: ground & bit == 0 });
        }
    }
}

pub(crate) fn scan_column(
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
    let climbable = |i: usize| scratch.get(i).is_some_and(|&b| reg.is_climbable(b));
    for i in 1..=(max_y - min_y) as usize {
        let rung = !solid(i - 1) && climbable(i);
        if solid(i) || !(solid(i - 1) || rung) {
            continue;
        }
        let mut free = 0u8;
        while free < HEADROOM_CAP && !solid(i + free as usize) {
            free += 1;
        }
        if free >= STAND_HEADROOM {
            let water = scratch.get(i).is_some_and(|&b| reg.is_liquid(b));
            out.push(Surface { y: min_y + i as i32, headroom: free, water, ladder: climbable(i), rung });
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

/// The steps to a column's neighbours: the map's lattice (`vs_core::lattice`), in its order.
const DIRS: &[IVec2] = vs_core::lattice::Lattice::SQUARE8.steps;

impl NavView<'_> {
    /// The edges from `node` (in grid column `col`) into the neighbouring column `col + d`.
    fn edges_toward(&self, node: NodeId, col: IVec2, d: IVec2, out: &mut Vec<(NodeId, f32)>) {
        let g = self.g;
        let from = g.nodes[node as usize];
        let diagonal = d.x != 0 && d.y != 0;
        let Some(ni) = g.col_index(col + d) else { return };
        let len = if diagonal { std::f32::consts::SQRT_2 } else { 1.0 };
        // Diagonals only on the flat, and never cutting a corner: both columns beside the step
        // stand at this height (the same for every surface over there, so worked out once).
        let corners_clear = !diagonal || {
            let flat = |c: IVec2| g.node_at(c + g.origin, from.y).is_some_and(|n| g.nodes[n as usize].headroom >= STAND_HEADROOM);
            flat(col + IVec2::new(d.x, 0)) && flat(col + IVec2::new(0, d.y))
        };
        let mut walked = false;
        for m in g.column_nodes(ni) {
            let to = g.nodes[m as usize];
            // On or off a ladder (straight across only): from a rung onto a ledge level with it
            // or one up, and back; from rung to rung on the level.
            if from.rung || to.rung {
                let dy = to.y - from.y;
                let ok = match (from.rung, to.rung) {
                    (true, false) => dy == 0 || dy == 1,
                    (false, true) => dy == 0 || dy == -1,
                    _ => dy == 0,
                };
                if ok && !diagonal && to.headroom >= STAND_HEADROOM && !(self.dry && to.water && !from.water) {
                    walked = true;
                    out.push((m, len + 0.25 * dy.unsigned_abs() as f32));
                }
                continue;
            }
            if !g.walk_edge(from, to, self.max_drop) || (self.dry && to.water && !from.water) {
                continue;
            }
            if diagonal && (to.y != from.y || !corners_clear) {
                continue;
            }
            walked = true;
            let mut cost = len + 0.25 * (to.y - from.y).unsigned_abs() as f32;
            if to.water {
                cost *= WATER_COST;
            }
            out.push((m, cost));
        }
        // Diggers can tunnel through a wall: aim at the surface on top of the obstacle. (Not
        // from or onto a ladder: they climb it.)
        if self.dig && !walked && !diagonal && !from.rung
            && let Some(m) = g.column_nodes(ni).find(|&m| g.nodes[m as usize].y > from.y + 1 && !g.nodes[m as usize].rung)
        {
            let rise = g.nodes[m as usize].y - from.y;
            out.push((m, len + DIG_COST_PER_BLOCK * (rise - 1) as f32));
        }
    }
}

impl NavView<'_> {
    /// Up and down a ladder: from a climbable cell to the rung just above, and from a rung to
    /// whatever is just below it in the column (another rung, or the ladder's foot).
    fn ladder_edges(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
        let g = self.g;
        let from = g.nodes[node as usize];
        if !from.ladder && !from.rung {
            return;
        }
        let i = g.node_col[node as usize] as usize;
        for m in g.column_nodes(i) {
            let to = g.nodes[m as usize];
            if (from.ladder && to.rung && to.y == from.y + 1) || (from.rung && to.y == from.y - 1) {
                out.push((m, CLIMB_COST));
            }
        }
    }
}

impl NavGraph for NavView<'_> {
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
        self.ladder_edges(node, out);
    }

    fn predecessors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
        // Edges only join neighbouring columns: ask each node round about for its edges.
        // (Only the edges from each node round about into this column: not all of theirs.)
        let g = self.g;
        if !g.is_node(node) {
            return; // an empty slot
        }
        let col = g.node_column(node) - g.origin;
        let mut buf = Vec::new();
        for &d in DIRS {
            let Some(ni) = g.col_index(col + d) else { continue };
            for m in g.column_nodes(ni) {
                buf.clear();
                self.edges_toward(m, col + d, -d, &mut buf);
                out.extend(buf.iter().filter(|(to, _)| *to == node).map(|&(_, c)| (m, c)));
            }
        }
        // Up or down a ladder in its own column.
        if let Some(i) = g.col_index(col) {
            for m in g.column_nodes(i) {
                if (g.nodes[m as usize].y - g.nodes[node as usize].y).abs() == 1 {
                    buf.clear();
                    self.ladder_edges(m, &mut buf);
                    out.extend(buf.iter().filter(|(to, _)| *to == node).map(|&(_, c)| (m, c)));
                }
            }
        }
    }

    fn position(&self, node: NodeId) -> Vec3 {
        let c = self.g.node_column(node);
        Vec3::new(c.x as f32 + 0.5, self.g.nodes[node as usize].y as f32, c.y as f32 + 0.5)
    }
}
