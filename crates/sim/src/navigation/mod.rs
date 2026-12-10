pub mod ladders;

use std::collections::BTreeSet;

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, UVec2, Vec2, Vec3};
use vs_core::{App, Plugin, Time};
use vs_nav::{Areas, FlowField, FlowFieldJob, NavGraph, NodeId, Splice, astar};
use vs_voxel::{BlockRegistry, VoxelWorld};
use vs_voxel_adapters::TileNavGraph;

use crate::SimSet;
use crate::keep::Keep;
use crate::world::WorldBounds;

/// Ground navigation over the tile graph (`vs_voxel_adapters::tile_nav`: each column's top and
/// one place beneath, the protocol's tiles; ladders lead from their foot onto the ledges beside
/// them): A* for workers and a flow field toward the keep for enemies.
#[derive(Resource)]
pub struct Navigation {
    /// Workers' view (doors are open), always up to date with the world.
    pub graph: TileNavGraph,
    /// Enemies' view (doors are solid), always up to date with the world.
    dig_graph: TileNavGraph,
    /// The enemies' flow field toward the keeps, over `dig_graph` (kept up to date as the world
    /// changes, see [`LiveField`]).
    enemy: LiveField,
    /// Where enemies head: the ring of columns round each standing keep, with that keep's floor.
    goals: Vec<(IVec2, i32)>,
    /// The part of the map the enemies' field covers: round each standing keep, out past where
    /// its waves appear (see [`Region`]); `None`: all of it.
    region: Option<Region>,
    /// Where else enemies set out from (camps sending roamers), as the region was made for.
    starts: Vec<Vec2>,
    /// A mirror that doesn't simulate (see `replica`): only the walking graph is kept (the
    /// enemy graph and flow field are the simulation's business).
    mirror: bool,
    /// A creative game: no enemies, so no flow field to keep up.
    no_enemies: bool,
    /// Changes to the walking graph not yet passed on to the carriers' fields
    /// ([`CarryFields`]): how its nodes were renumbered, and the columns that changed.
    walk_changes: Vec<(Vec<Splice>, Vec<IVec2>)>,
    /// Which dry places can possibly reach each other on foot ([`Areas`] of the walking graph,
    /// water left out): a search for a goal in another area than the start fails at once.
    /// Worked out at the first search, then merged as edits join places.
    walk_areas: std::sync::OnceLock<Areas>,
}

/// The places [`Navigation::walk_areas`] takes: dry ones.
fn dry_place(g: &TileNavGraph, n: NodeId) -> bool {
    g.is_node(n) && !g.surface(n).water
}

/// Workers carrying goods home can follow a flow field to the stores (one per player and good,
/// made when first needed) instead of searching a path each trip: the field leads to the
/// nearest store that takes that good, by the way there, from anywhere. Stores that are full
/// are still goals (pallets fill and empty all the time; goals that changed with them would
/// mean big repairs): a carrier whose field leads to a full one searches for another instead.
#[derive(Resource, Default)]
pub struct CarryFields {
    /// Off (the default): carriers search a path each trip. Measured faster than the fields
    /// (perf::carriers, 200 workers chopping and digging round the stores: 0.14 ms a tick
    /// against 1.8): workers edit the ground right by the stores, the fields' goals, so most
    /// edits change routes across the map, while a search home from nearby is cheap. Worth
    /// turning on only with far more workers.
    pub enabled: bool,
    fields: std::collections::BTreeMap<(u8, u8), CarryField>,
    /// Fields asked for since the last update (player, resource), by workers needing one.
    wanted: std::sync::Mutex<BTreeSet<(u8, u8)>>,
}


struct CarryField {
    live: LiveField,
    /// The last tick a worker asked for it (unused ones are dropped).
    used: u64,
}

/// A carriers' field nobody has asked for in this many ticks is dropped.
const CARRY_FIELD_IDLE: u64 = 60 * crate::FIXED_HZ as u64;
/// Work per tick on a carriers' field being worked out from scratch, and the most a repair may do.
const CARRY_WORK_PER_TICK: usize = 30_000;
const CARRY_REPAIR_BUDGET: usize = 60_000;
/// Longest route followed from a field (steps), against a broken one.
const MAX_ROUTE: usize = 20_000;

impl CarryFields {
    /// The way to the nearest store of `player` taking resource `r`, from `from`, as waypoints
    /// (like [`Navigation::find_path`]); `None` if there's no field yet, no way, or `from` is
    /// already there. Asks for the field (made over the next ticks if there isn't one).
    pub fn route(&self, nav: &Navigation, player: u8, r: u8, from: Vec3) -> Option<Vec<Vec3>> {
        if !self.enabled {
            return None;
        }
        if let Ok(mut w) = self.wanted.lock() {
            w.insert((player, r));
        }
        let f = self.fields.get(&(player, r))?.live.field()?;
        let start = nav.graph.node_under(from)?;
        let route = f.route(start, MAX_ROUTE)?;
        let view = nav.graph.dry_walkers();
        (!route.is_empty()).then(|| route.into_iter().map(|n| view.position(n)).collect())
    }

    /// Fields in use (for tests and tuning): (player, resource, ready, repairs, rebuilds).
    pub fn fields(&self) -> Vec<(u8, u8, bool, u32, u32)> {
        self.fields.iter().map(|(&(p, r), f)| (p, r, f.live.field().is_some(), f.live.repairs, f.live.rebuilds)).collect()
    }
}

/// Keep the carriers' fields up to date: the walking graph's edits, stores built and emptied,
/// fields asked for and dropped.
pub(crate) fn update_carry_fields(
    time: Res<Time>,
    mut nav: ResMut<Navigation>,
    mut carry: ResMut<CarryFields>,
    stores: Query<(&crate::storage::Store, &vs_core::Position, &crate::players::Owner)>,
) {
    let _profile = vs_core::profile::scope("update_carry_fields");
    let changes = std::mem::take(&mut nav.walk_changes);
    let tick = time.tick;
    let carry = &mut *carry;
    for (splices, columns) in &changes {
        for f in carry.fields.values_mut() {
            f.live.edited(splices, columns);
        }
    }
    let wanted = carry.wanted.get_mut().map(std::mem::take).unwrap_or_default();
    for key in wanted {
        carry.fields.entry(key).or_insert_with(|| CarryField { live: LiveField::new(FieldKind::Carriers), used: tick }).used = tick;
    }
    carry.fields.retain(|_, f| tick.saturating_sub(f.used) <= CARRY_FIELD_IDLE);
    let g = &nav.graph;
    for (&(player, r), f) in &mut carry.fields {
        // Stand anywhere round a store that takes it (as `Goal::Near` with its path radius).
        let mut goals = Vec::new();
        for (s, pos, owner) in &stores {
            if owner.0.0 != player || !s.takes(vs_economy::ResourceId(r)) {
                continue;
            }
            let c = IVec2::new(pos.0.x.floor() as i32, pos.0.z.floor() as i32);
            let radius = s.path_radius();
            for z in -radius..=radius {
                for x in -radius..=radius {
                    let col = c + IVec2::new(x, z);
                    goals.extend((0..g.surfaces(col).len()).filter_map(|k| g.node_index(col, k)));
                }
            }
        }
        goals.sort_unstable();
        goals.dedup();
        f.live.update(g, goals, None, CARRY_WORK_PER_TICK, CARRY_REPAIR_BUDGET);
    }
}

/// Which way of moving, over which graph, a [`LiveField`] is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    /// Enemies over the enemies' graph (they dig through walls).
    Enemies,
    /// Workers carrying goods, over the walking graph (dry feet).
    Carriers,
}

impl FieldKind {
    /// The graph its field is over, cut down to `region` if there is one.
    fn view<'a>(self, g: &'a TileNavGraph, region: Option<&'a Region>) -> Exact<'a, vs_voxel_adapters::TileNavView<'a>> {
        let view = match self {
            FieldKind::Enemies => g.diggers(),
            FieldKind::Carriers => g.dry_walkers(),
        };
        Exact(view, region.map(|r| (g, r)))
    }
}

/// The columns of the map a field covers: a field over a region is the field of the graph with
/// every edge into or out of the region left out (nodes outside it can't reach a goal).
///
/// The enemies' field covers a disc round each standing keep reaching past its waves' spawn
/// points, and a band from wherever else enemies set out (camps sending roamers, a fallen keep's
/// attackers) to the nearest standing keep: a field over the whole of a big map is mostly land
/// nobody crosses (eight keeps on a 2048-block map: two thirds of it). By the map, not by the
/// distance along the way: a pit dug by a keep is costly to climb out of, and must still lead
/// out. Beyond it an enemy walks straight at its keep.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Region {
    origin: IVec2,
    width: u32,
    /// A bit per column, row by row.
    bits: Vec<u64>,
}

/// How far past the farthest wave spawn point (from its keep) the enemies' field reaches, and
/// how wide a band from another start is (either side): waves appear round about a spawn point,
/// and enemies stray chasing units or detour round a lake.
const REGION_MARGIN: f32 = 72.0;

impl Region {
    /// For keeps `keeps` and enemies also setting out from `starts`; `None` if that's the whole
    /// map anyway.
    fn new(bounds: &WorldBounds, keeps: &crate::players::PerPlayer<Keep>, starts: &[Vec2]) -> Option<Self> {
        let centre = |k: &Keep| Vec2::new(k.base.x as f32, k.base.z as f32);
        let standing: Vec<Vec2> = keeps.iter().filter(|(_, k)| !k.destroyed()).map(|(_, k)| centre(k)).collect();
        if standing.is_empty() {
            return None;
        }
        let reach = keeps
            .iter()
            .filter(|(_, k)| !k.destroyed())
            .flat_map(|(p, k)| crate::enemy::spawn_points(bounds, keeps, p).map(|s| s.distance(centre(k))))
            .fold(0.0f32, f32::max);
        let r = reach + REGION_MARGIN;
        let (min, max) = (bounds.min_block(), bounds.max_block());
        let origin = IVec2::new(min.x, min.z);
        let size = IVec2::new(max.x - min.x, max.z - min.z);
        // (A disc covering the map's corners: the whole map.)
        let corners = [origin, IVec2::new(max.x, min.z), IVec2::new(min.x, max.z), max.truncate().with_y(max.z)].map(|c| c.as_vec2());
        if standing.iter().any(|k| corners.iter().all(|c| c.distance(*k) <= r)) {
            return None;
        }
        let width = size.x.max(0) as u32;
        let mut region = Self { origin, width, bits: vec![0u64; (width as usize * size.y.max(0) as usize).div_ceil(64)] };
        let nearest = |p: Vec2| standing.iter().copied().min_by(|a, b| a.distance_squared(p).total_cmp(&b.distance_squared(p))).unwrap_or(p);
        for &k in &standing {
            region.band(k, k, r, size);
        }
        // A fallen keep's attackers are all round it, as far as its waves came from.
        for (_, k) in keeps.iter().filter(|(_, k)| k.destroyed()) {
            region.band(centre(k), nearest(centre(k)), r, size);
        }
        for &p in starts {
            region.band(p, nearest(p), REGION_MARGIN, size);
        }
        Some(region)
    }

    /// Add the columns within `r` of the segment from `a` to `b` (map columns; `size`: the map's).
    fn band(&mut self, a: Vec2, b: Vec2, r: f32, size: IVec2) {
        let (a, b) = (a - self.origin.as_vec2(), b - self.origin.as_vec2());
        let lo = (a.min(b) - Vec2::splat(r)).floor().as_ivec2().max(IVec2::ZERO);
        let hi = (a.max(b) + Vec2::splat(r)).ceil().as_ivec2().min(size - IVec2::ONE);
        let ab = b - a;
        let len2 = ab.length_squared();
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let p = Vec2::new(x as f32, z as f32);
                let t = if len2 > 0.0 { ((p - a).dot(ab) / len2).clamp(0.0, 1.0) } else { 0.0 };
                if p.distance_squared(a + ab * t) <= r * r {
                    let i = x as usize + z as usize * self.width as usize;
                    self.bits[i / 64] |= 1 << (i % 64);
                }
            }
        }
    }

    fn contains(&self, column: IVec2) -> bool {
        let c = column - self.origin;
        if c.x < 0 || c.y < 0 || c.x as u32 >= self.width {
            return false;
        }
        let i = c.x as usize + c.y as usize * self.width as usize;
        self.bits.get(i / 64).is_some_and(|b| b >> (i % 64) & 1 == 1)
    }
}

/// A graph with every edge cost rounded to 1/64. Sums of such costs are exact in `f32`, so routes
/// made of the same steps in another order cost exactly the same: a field repair then finds
/// the many equally short ways round a change and stops there (with √2 diagonals the sums
/// differ in the last bit and every change spreads across the map). With a region, only the
/// edges within it.
struct Exact<'a, G>(G, Option<(&'a TileNavGraph, &'a Region)>);

impl<G> Exact<'_, G> {
    fn inside(&self, node: NodeId) -> bool {
        self.1.is_none_or(|(g, r)| r.contains(g.node_column(node)))
    }

    /// Round the costs of the edges from `from` on, and leave out those leaving the region.
    fn finish(&self, out: &mut Vec<(NodeId, f32)>, from: usize) {
        for e in &mut out[from..] {
            e.1 = (e.1 / COST_STEP).round() * COST_STEP;
        }
        if self.1.is_some() {
            let mut i = from;
            while i < out.len() {
                if self.inside(out[i].0) {
                    i += 1;
                } else {
                    out.swap_remove(i);
                }
            }
        }
    }
}

/// Edge costs are multiples of this.
const COST_STEP: f32 = 1.0 / 64.0;

impl<G: NavGraph> NavGraph for Exact<'_, G> {
    fn node_count(&self) -> usize {
        self.0.node_count()
    }
    fn neighbors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
        if !self.inside(node) {
            return;
        }
        let from = out.len();
        self.0.neighbors(node, out);
        self.finish(out, from);
    }
    fn predecessors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
        if !self.inside(node) {
            return;
        }
        let from = out.len();
        self.0.predecessors(node, out);
        self.finish(out, from);
    }
    fn position(&self, node: NodeId) -> Vec3 {
        self.0.position(node)
    }
}

/// A flow field kept up to date with a graph that keeps changing (blocks dug and built) and
/// goals that come and go, without working it out again each time: its node numbering follows
/// the graph's splices and only what a change affects is redone ([`FlowField::repair`]). It
/// is worked out from scratch only to begin with, or when a change affects too much to repair
/// in one go: then a slice per tick, on a snapshot of the graph, with the edits made
/// meanwhile applied when it's done.
pub(crate) struct LiveField {
    kind: FieldKind,
    field: FlowField,
    /// `field` follows the live graph (else: nothing to follow yet).
    ready: bool,
    /// The goal nodes `field` is for (live node ids).
    goals: Vec<NodeId>,
    /// Columns changed since the field was last repaired.
    dirty: BTreeSet<(i32, i32)>,
    /// Nodes whose next step was renumbered away (live ids): repaired with the dirty columns.
    orphans: Vec<NodeId>,
    pending: Option<PendingField>,
    /// The part of the map `field` covers (`None`: all of it).
    region: Option<Region>,
    /// Ticks to wait before working it out from scratch again (after one finishes); a repair
    /// that failed meanwhile leaves `rebuild_due` set until then.
    rest: u32,
    rebuild_due: bool,
    /// Repairs done, and times it had to be worked out from scratch (for tests and tuning).
    pub(crate) repairs: u32,
    pub(crate) rebuilds: u32,
}

/// A field being worked out from scratch on a snapshot of the graph.
struct PendingField {
    job: FlowFieldJob,
    goals: Vec<NodeId>,
    /// Columns changed while it ran (repaired once it's done).
    dirty: BTreeSet<(i32, i32)>,
    region: Option<Region>,
}

impl LiveField {
    fn new(kind: FieldKind) -> Self {
        Self { kind, field: FlowField::default(), ready: false, goals: Vec::new(), dirty: BTreeSet::new(), orphans: Vec::new(), pending: None, region: None, rest: 0, rebuild_due: false, repairs: 0, rebuilds: 0 }
    }

    /// The field to follow, if there is one (node ids of the live graph).
    pub(crate) fn field(&self) -> Option<&FlowField> {
        self.ready.then_some(&self.field)
    }

    /// The live graph changed: its nodes were renumbered by `splices` and `columns` changed.
    fn edited(&mut self, splices: &[Splice], columns: &[IVec2]) {
        if self.ready {
            let mut orphans = self.field.renumber(splices);
            self.orphans.retain_mut(|n| match vs_nav::renumbered(splices, *n) {
                Some(m) => {
                    *n = m;
                    true
                }
                None => false,
            });
            self.orphans.append(&mut orphans);
            self.goals = self.goals.iter().filter_map(|&g| vs_nav::renumbered(splices, g)).collect();
            self.dirty.extend(columns.iter().map(|c| (c.x, c.y)));
        }
        if let Some(p) = &mut self.pending {
            // It works on the live graph: it follows the renumbering, and what changed is
            // repaired once it's done.
            p.job.renumber(splices);
            p.goals = p.goals.iter().filter_map(|&g| vs_nav::renumbered(splices, g)).collect();
            p.dirty.extend(columns.iter().map(|c| (c.x, c.y)));
        }
    }

    /// Bring the field up to date with `graph` and `goals` (live node ids, sorted): a slice of
    /// `work` on a field being worked out from scratch, and a repair of up to `budget`.
    /// Work it out from scratch again from the next update (dropping one under way).
    fn renew(&mut self) {
        self.pending = None;
        if self.ready {
            self.rebuild_due = true;
            self.rest = 0;
        }
    }

    /// The graph its field is over.
    fn view<'a>(&'a self, graph: &'a TileNavGraph) -> Exact<'a, vs_voxel_adapters::TileNavView<'a>> {
        self.kind.view(graph, self.region.as_ref())
    }

    /// … over `region` (of the map; `None`: all of it) if it starts one from scratch.
    fn update(&mut self, graph: &TileNavGraph, goals: Vec<NodeId>, region: Option<&Region>, work: usize, budget: usize) {
        self.rest = self.rest.saturating_sub(1);
        // A rebuild waiting out its rest: edits pile up for it (no repair attempts meanwhile).
        if self.rebuild_due {
            if self.rest == 0 {
                self.rebuild_due = false;
                self.start(graph, goals, region);
            }
            return;
        }
        // One heavy step a tick at most (a slice, finishing, a repair, starting over), so the
        // worst tick costs one of them, not several together.
        if let Some(p) = self.pending.as_mut()
            && !p.job.is_done()
        {
            let _t = vs_core::profile::scope("field: rebuild slice");
            p.job.step(&self.kind.view(graph, p.region.as_ref()), work);
            // (Finishing waits for the next tick; edits made meanwhile are caught up then.)
            if !p.job.is_done() || work != usize::MAX {
                return;
            }
        }
        if self.pending.as_ref().is_some_and(|p| p.job.is_done()) {
            let _t = vs_core::profile::scope("field: rebuild finish");
            let p = self.pending.take().expect("pending");
            self.rest = FIELD_REBUILD_REST;
            self.ready = true;
            self.orphans.clear();
            // It followed the live graph as it went: what changed meanwhile is repaired next tick.
            self.orphans = p.job.orphans().to_vec();
            p.job.finish_into(&mut self.field);
            self.goals = p.goals;
            self.region = p.region;
            self.dirty.extend(p.dirty);
            if work != usize::MAX {
                return;
            }
        }
        // (While it's being worked out again, edits wait for that: they're applied when it's
        // done, rather than repairing a field about to be replaced.)
        if self.ready && self.pending.is_none() && (!self.dirty.is_empty() || !self.orphans.is_empty() || goals != self.goals) {
            let mut seeds = std::mem::take(&mut self.orphans);
            for &(x, z) in &self.dirty {
                graph.nodes_around(IVec2::new(x, z), &mut seeds);
            }
            seeds.sort_unstable();
            seeds.dedup();
            self.dirty.clear();
            let t = vs_core::profile::scope("field: repair");
            let ok = self.field.repair(&self.kind.view(graph, self.region.as_ref()), &seeds, &self.goals, &goals, budget);
            drop(t);
            if ok {
                self.goals = goals;
                self.repairs += 1;
                return;
            }
            // Too much changed to repair: work it out again (the old field serves meanwhile),
            // from the next tick, once the last one has rested.
            self.rebuild_due = true;
            return;
        }
        if !self.ready && self.pending.is_none() {
            self.start(graph, goals, region);
        }
    }

    fn start(&mut self, graph: &TileNavGraph, goals: Vec<NodeId>, region: Option<&Region>) {
        let _t = vs_core::profile::scope("field: rebuild start");
        self.rebuilds += 1;
        // (The snapshot has every edit so far.)
        self.dirty.clear();
        self.orphans.clear();
        // (On the live graph: no snapshot to copy.)
        let job = FlowFieldJob::new(&self.kind.view(graph, region), &goals);
        self.pending = Some(PendingField { job, goals, dirty: BTreeSet::new(), region: region.cloned() });
    }

    /// Finish now if there's no field to follow yet.
    fn finish_now(&mut self, graph: &TileNavGraph, goals: Vec<NodeId>, region: Option<&Region>) {
        if self.ready {
            return;
        }
        if self.pending.is_none() {
            self.start(graph, goals.clone(), region);
        }
        self.update(graph, goals, region, usize::MAX, usize::MAX);
    }
}

/// Most work a repair of a field may do in one go (edges looked at; counted in work, not
/// time, so every peer gets the same result): about 3 ms. Measured on the default map: most
/// edits away from the keeps repair in well under that; a wall right round a keep changes the
/// way for a whole wedge of the map, which costs more to repair than to work out again (a
/// full field there is about 220 ms), so such changes are worked out again, a slice per tick.
const FIELD_REPAIR_BUDGET: usize = 60_000;
/// Ticks between finishing a field from scratch and starting another (while edits keep
/// coming the enemies follow a field up to this much older). With hundreds of workers digging
/// and building, every change waits for the next field (too much for a repair). On the stress
/// map (eight keeps, 4000 workers) a field over the whole map took 17 s, so with 8 s' rest
/// enemies followed one up to 25 s old, and it was being worked out seven ticks in ten. Over
/// the discs round the keeps ([`Region`]) one takes 6 s: with 12 s' rest a field is at most
/// 18 s old and worked out a third of the ticks.
const FIELD_REBUILD_REST: u32 = (12.0 * crate::FIXED_HZ) as u32;
/// Flow-field work per tick when worked out from scratch (nodes, roughly; counted in work, not
/// time, so every peer finishes on the same tick). Measured in the browser: about 2 ms a tick
/// at this rate, so a slow device keeps up; a field of the default map (1.4 million nodes)
/// then takes about six seconds.
const FIELD_WORK_PER_TICK: usize = 24_000;
/// Goals of at most this many columns are checked for a place to arrive at before searching.
const GOAL_CHECK_COLUMNS: i32 = 625;
/// A* gives up after this many expansions (keeps worst-case cost per request bounded).
const MAX_EXPANDED: usize = 40_000;

/// Threads that work through a batch of path searches ([`Navigation::find_paths`]): 1 (the
/// default, and always in the browser) searches them one after another. The server sets more.
static PATH_THREADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// Search batches of paths on this many threads (the results don't depend on it).
pub fn set_path_threads(n: usize) {
    PATH_THREADS.store(n.max(1), std::sync::atomic::Ordering::Relaxed);
}

pub fn path_threads() -> usize {
    PATH_THREADS.load(std::sync::atomic::Ordering::Relaxed)
}

/// A batched search's result and how long it took (ms, if measuring).
#[cfg(not(target_arch = "wasm32"))]
type Searched = (Option<Vec<Vec3>>, Option<f64>);

/// One path search in a batch: from a body's feet to a goal, with a search budget (nodes).
#[derive(Debug, Clone, Copy)]
pub struct PathRequest {
    pub from: Vec3,
    pub goal: Goal,
    pub budget: usize,
}

impl PathRequest {
    /// With the usual budget ([`Navigation::find_path`]'s).
    pub fn new(from: Vec3, goal: Goal) -> Self {
        Self { from, goal, budget: MAX_EXPANDED }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    /// Stand where a worker can reach block `block`: a neighbouring column (or its own column if
    /// `beside` is false) at a height within arm's reach.
    Reach { block: IVec3, beside: bool },
    /// Like `Reach` (beside), but also from two columns away (straight out or a knight's move:
    /// within arm's length): builders set a roof's middle from outside the walls, so a house
    /// whose doorway is blocked still gets finished. Also higher: up to five blocks above the feet.
    ReachOver { block: IVec3 },
    /// Stand on a surface within `radius` columns of `column`; if `level` is set, within one
    /// block of that height (e.g. "on top of the wall", not "on the ground next to it").
    Near { column: IVec2, radius: i32, level: Option<i32> },
    /// Where a builder can put up a ladder's rung `block`: like `ReachOver`, or at the foot of
    /// the ladder below it (builders put up a ladder from its foot, however tall).
    Rung { block: IVec3 },
}

impl Navigation {
    /// Walking path (workers, soldiers, carts) from a body's feet to `goal`, as world-space
    /// waypoints. It never wades into water: rivers need a bridge.
    pub fn find_path(&self, from: Vec3, goal: Goal) -> Option<Vec<Vec3>> {
        self.find_path_within(from, goal, MAX_EXPANDED)
    }

    /// [`Navigation::find_path`] with its own search budget (`max_expanded` nodes), for long
    /// trips across the map (trade carts).
    ///
    /// A body in the water swims only to get out: first the nearest way onto dry ground, then
    /// on foot from there (never across the water to land on the far side).
    pub fn find_path_within(&self, from: Vec3, goal: Goal, max_expanded: usize) -> Option<Vec<Vec3>> {
        let _profile = vs_core::profile::scope("path search");
        let g = &self.graph;
        // (From where the body rests: its edge may be on a ledge with its middle over a drop.)
        let start = g.node_under_body(from, 0.3)?;
        let view = g.dry_walkers();
        let (out, shore) = if g.surface(start).water {
            let out = self.way_out_from(start, max_expanded)?;
            let shore = *out.last()?;
            (out, shore)
        } else {
            (vec![start], start)
        };
        let rest = self.dry_search(shore, goal, max_expanded)?;
        Some(out.into_iter().chain(rest.into_iter().skip(1)).skip(1).map(|n| view.position(n)).collect())
    }

    /// From a body in the water: the shortest swim onto dry ground, as waypoints (`None`: out of
    /// the water already, or no way out within the search budget).
    pub fn way_out_of_water(&self, from: Vec3) -> Option<Vec<Vec3>> {
        let g = &self.graph;
        let start = g.node_under_body(from, 0.3)?;
        if !g.surface(start).water {
            return None;
        }
        let view = g.dry_walkers();
        Some(self.way_out_from(start, MAX_EXPANDED)?.into_iter().skip(1).map(|n| view.position(n)).collect())
    }

    /// The nodes of the shortest swim from `start` (in the water) to the nearest dry place.
    fn way_out_from(&self, start: NodeId, max_expanded: usize) -> Option<Vec<NodeId>> {
        let g = &self.graph;
        astar(&g.dry_walkers(), start, &|n| !g.surface(n).water, &|_| 0.0, max_expanded)
    }

    /// A walking path's nodes from `start` (on dry ground) to `goal`, never into water.
    fn dry_search(&self, start: NodeId, goal: Goal, max_expanded: usize) -> Option<Vec<NodeId>> {
        let started = vs_core::profile::now();
        let g = &self.graph;
        let (target, radius) = match goal {
            Goal::Reach { block, .. } => (IVec2::new(block.x, block.z), 1),
            Goal::ReachOver { block } | Goal::Rung { block } => (IVec2::new(block.x, block.z), 2),
            Goal::Near { column, radius, .. } => (column, radius),
        };
        let is_goal = |n: NodeId| {
            let c = g.node_column(n);
            let d = (c - target).abs().max_element();
            match goal {
                Goal::Reach { block, beside } => {
                    // Feet height minus block height: reach up to 3 blocks above the feet
                    // (e.g. the top of a windmill) or 2 below (digging down beside you).
                    // Not while swimming: workers work from dry footing.
                    let dy = g.surface(n).y - block.y;
                    // (Building beside you, you reach a block further down: a pier's foot at the
                    // waterline from the deck above it.)
                    let down = if beside { 3 } else { 2 };
                    d <= 1 && !(beside && d == 0) && (-3..=down).contains(&dy) && !g.surface(n).water
                }
                // At the ladder's foot, with the ladder up to one or two below the rung (builders
                // put up a ladder from its foot, however tall; the one below may still be going
                // up).
                Goal::Rung { block } if d == 0 => g.surface(n).y < block.y && g.ladder_top(n).is_some_and(|t| t >= block.y - 2),
                Goal::ReachOver { block } | Goal::Rung { block } => {
                    let off = c - target;
                    let dy = g.surface(n).y - block.y;
                    // Up to five blocks above the feet (builders bring ladders: a windmill's top),
                    // three below (a pier's foot at the waterline, from the deck above).
                    d >= 1 && off.length_squared() <= 5 && (-5..=3).contains(&dy) && !g.surface(n).water
                }
                Goal::Near { radius, level, .. } => d <= radius && level.is_none_or(|y| (g.surface(n).y - y).abs() <= 1),
            }
        };
        let view = g.dry_walkers();
        // A goal nowhere a walker could arrive (in a lake, a hole too low to stand in, land with
        // no way there from here) fails at once: the search would go through its whole budget
        // to find out. (Only for goals of a few columns; the search's answer is the same either
        // way.)
        if (2 * radius + 1).pow(2) <= GOAL_CHECK_COLUMNS {
            let areas = self.walk_areas.get_or_init(|| {
                let _t = vs_core::profile::scope("walking areas");
                Areas::compute(&g.dry_walkers(), &|n| dry_place(g, n))
            });
            // (From the water a walker can climb out anywhere: no areas then.)
            let home = (!g.surface(start).water).then(|| areas.area(start)).flatten();
            let arrivable = (-radius..=radius).flat_map(|z| (-radius..=radius).map(move |x| target + IVec2::new(x, z))).any(|c| {
                (0..g.surfaces(c).len()).filter_map(|k| g.node_index(c, k)).any(|n| is_goal(n) && view.could_arrive(start, n) && home.is_none_or(|h| areas.area(n) == Some(h)))
            });
            if !arrivable {
                vs_core::profile::record("path search: nowhere to stand", 0.0);
                return None;
            }
        }
        // Octile distance to the goal region (admissible: every horizontal step costs >= 1).
        let heuristic = |n: NodeId| {
            let d = ((g.node_column(n) - target).abs() - IVec2::splat(radius)).max(IVec2::ZERO).as_vec2();
            d.max_element() + (std::f32::consts::SQRT_2 - 1.0) * d.min_element()
        };
        let Some(nodes) = astar(&view, start, &is_goal, &heuristic, max_expanded) else {
            // (Counted, with how long it took: a search that fails uses its whole budget.)
            if let (Some(t), Some(now)) = (started, vs_core::profile::now()) {
                vs_core::profile::record("path search: failed", now - t);
            }
            return None;
        };
        Some(nodes)
    }

    /// Several path searches at once ([`Navigation::find_path_within`] each), on
    /// [`path_threads`] threads: each search reads only the graph, and the results come back in
    /// the requests' order, so they're the same however many threads there are.
    pub fn find_paths(&self, requests: &[PathRequest]) -> Vec<Option<Vec<Vec3>>> {
        let _profile = vs_core::profile::scope("path batch");
        let threads = path_threads().min(requests.len());
        let one = |r: &PathRequest| self.find_path_within(r.from, r.goal, r.budget);
        // (Searches on helper threads are timed there and recorded here, with the failures.)
        let timed = |r: &PathRequest| {
            let t = vs_core::profile::now();
            let p = self.find_path_within(r.from, r.goal, r.budget);
            (p, t.and_then(|t| vs_core::profile::now().map(|n| n - t)))
        };
        #[cfg(not(target_arch = "wasm32"))]
        if threads > 1 {
            // Each thread takes the next request not yet taken (searches vary a lot in cost).
            let next = std::sync::atomic::AtomicUsize::new(0);
            let mut done: Vec<(usize, Searched)> = std::thread::scope(|s| {
                let workers: Vec<_> = (0..threads)
                    .map(|_| {
                        s.spawn(|| {
                            let mut out = Vec::new();
                            loop {
                                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let Some(r) = requests.get(i) else { break };
                                out.push((i, timed(r)));
                            }
                            out
                        })
                    })
                    .collect();
                workers.into_iter().flat_map(|w| w.join().expect("a path search panicked")).collect()
            });
            done.sort_by_key(|(i, _)| *i);
            for (_, (p, ms)) in &done {
                if let Some(ms) = ms {
                    vs_core::profile::record("path search", *ms);
                    if p.is_none() {
                        vs_core::profile::record("path search: failed", *ms);
                    }
                }
            }
            return done.into_iter().map(|(_, (p, _))| p).collect();
        }
        let _ = (threads, timed);
        requests.iter().map(one).collect()
    }

    /// Standing height of the topmost surface under world (x, z).
    pub fn ground(&self, x: f32, z: f32) -> Option<i32> {
        self.graph.top_height(IVec2::new(x.floor() as i32, z.floor() as i32))
    }

    /// The topmost standing cell of a column (what the player sees and clicks from above).
    pub fn surface_at(&self, column: IVec2) -> Option<IVec3> {
        self.graph.top_height(column).map(|y| IVec3::new(column.x, y, column.y))
    }

    /// Is the top of this column under water?
    pub fn is_water(&self, column: IVec2) -> bool {
        self.graph.top(column).is_some_and(|n| self.graph.surface(n).water)
    }

    /// Can a boat float through this column: open water on top, or water under something
    /// (a bridge) with a boat's height of clear air above the surface.
    pub fn boat_water(&self, column: IVec2) -> bool {
        // (Water below, and the topmost standing place well clear of the surface.)
        self.is_water(column)
            || self.graph.surfaces(column).last().is_some_and(|top| top.y >= crate::world::WATER_LEVEL + 4)
                && self.graph.surfaces(column).iter().any(|s| s.water)
    }

    /// Map extent in world columns: (min corner, size).
    pub fn extent(&self) -> (IVec2, UVec2) {
        (self.graph.origin, self.graph.size)
    }

    /// Where an enemy with feet at `feet` should walk next, following the flow field.
    pub fn flow_step(&self, feet: Vec3) -> Option<Vec3> {
        let g = &self.dig_graph;
        let n = g.node_under(feet)?;
        let next = self.enemy.field()?.next(n)?;
        let c = g.node_column(next);
        Some(Vec3::new(c.x as f32 + 0.5, g.surface(next).y as f32, c.y as f32 + 0.5))
    }

    /// A surface in `column` from which enemies can reach the keep, if any.
    pub fn enemy_spawn(&self, column: IVec2) -> Option<Vec3> {
        let g = &self.dig_graph;
        let n = g.top(column)?;
        self.enemy.field()?.distance(n).is_finite().then(|| {
            let s = g.surface(n);
            Vec3::new(column.x as f32 + 0.5, s.y as f32 + 0.1, column.y as f32 + 0.5)
        })
    }

    /// Horizontal direction of travel toward `to` from `from`.
    pub fn heading(from: Vec3, to: Vec3) -> Vec2 {
        Vec2::new(to.x - from.x, to.z - from.z).normalize_or_zero()
    }

    /// Head for the keeps still standing: when one falls, the field is worked out again without
    /// it, and its attackers go on to the next nearest. (Once none stand, nothing changes.)
    /// Enemies also set out from `starts` (camps sending roamers): the field reaches from there.
    pub fn set_keeps(&mut self, keeps: &crate::players::PerPlayer<Keep>, bounds: &WorldBounds, starts: Vec<Vec2>) {
        let goals = keep_goals(keeps);
        if goals.is_empty() {
            return;
        }
        if goals != self.goals || starts != self.starts {
            let region = Region::new(bounds, keeps, &starts);
            self.starts = starts;
            if region != self.region {
                self.region = region;
                // (Worked out again over the new region, rather than repaired.)
                self.enemy.renew();
            }
        }
        if goals != self.goals {
            self.goals = goals;
            // (No rest before working it out again: the enemies would march on to the fallen
            // keep meanwhile.)
            self.enemy.rest = 0;
        }
    }

    /// The enemies' goal nodes on the live graph: surfaces at each keep's floor round it.
    fn enemy_goals(&self) -> Vec<NodeId> {
        let g = &self.dig_graph;
        let mut goals: Vec<NodeId> = self
            .goals
            .iter()
            .flat_map(|&(c, floor)| g.surfaces(c).iter().map(move |s| (c, s.y, floor)))
            .filter(|&(_, y, floor)| (y - floor).abs() <= 1)
            .filter_map(|(c, y, _)| g.node_at(c, y))
            .collect();
        goals.sort_unstable();
        goals.dedup();
        goals
    }

    /// Tests: the enemies' field as kept up to date, against one worked out from scratch now.
    /// `Err` says where they differ.
    pub fn check_enemy_field(&self) -> Result<usize, String> {
        let Some(f) = self.enemy.field() else { return Err("no field yet".into()) };
        // (A field just worked out from scratch has the edits made meanwhile repaired on the next
        // tick: until then it's a tick behind them.)
        if self.enemy.pending.is_some() || self.enemy.rebuild_due || !self.enemy.dirty.is_empty() || !self.enemy.orphans.is_empty() {
            return Err("being worked out again".into());
        }
        let fresh = FlowField::compute(&self.enemy.view(&self.dig_graph), &self.enemy_goals());
        if f.distance.len() != fresh.distance.len() {
            return Err(format!("{} nodes, the graph has {}", f.distance.len(), fresh.distance.len()));
        }
        if let Some(i) = (0..f.distance.len()).find(|&i| f.distance[i] != fresh.distance[i] || f.next[i] != fresh.next[i]) {
            let c = self.dig_graph.node_cell(i as NodeId);
            return Err(format!("node {i} at {c}: {} → {} kept, {} → {} fresh", f.distance[i], f.next[i], fresh.distance[i], fresh.next[i]));
        }
        Ok(f.distance.len())
    }

    /// Benchmarks: work out the enemies' field from scratch, timing each phase (ms) with
    /// `clock`, and how many slices of `work` it took.
    pub fn time_enemy_field(&self, work: usize, clock: &dyn Fn() -> f64) -> (Vec<(&'static str, f64)>, usize) {
        let view = FieldKind::Enemies.view(&self.dig_graph, self.region.as_ref());
        let mut job = FlowFieldJob::new(&view, &self.enemy_goals());
        let mut phases: Vec<(&'static str, f64)> = Vec::new();
        let mut slices = 0;
        loop {
            let (phase, t) = (job.phase(), clock());
            let done = job.step(&view, work);
            slices += 1;
            match phases.last_mut() {
                Some((p, ms)) if *p == phase => *ms += clock() - t,
                _ => phases.push((phase, clock() - t)),
            }
            if done {
                return (phases, slices);
            }
        }
    }

    /// Does the enemies' field cover world column `column` (see [`Region`])?
    pub fn enemy_field_covers(&self, column: IVec2) -> bool {
        self.region.as_ref().is_none_or(|r| r.contains(column))
    }

    /// The enemies' field: repairs done and times worked out from scratch.
    pub fn enemy_field_stats(&self) -> (u32, u32) {
        (self.enemy.repairs, self.enemy.rebuilds)
    }

    /// Whether enemies have a field to follow (the first one is worked out a slice per tick
    /// from the start of a game; always so where there's no field to work out).
    pub fn field_ready(&self) -> bool {
        self.mirror || self.no_enemies || self.enemy.ready
    }

    /// Make sure there is a field to follow: finish the first one now if it's still being
    /// worked out a slice per tick (no change once one is done).
    pub fn ensure_field(&mut self) {
        if self.mirror || self.no_enemies {
            return;
        }
        let goals = self.enemy_goals();
        self.enemy.finish_now(&self.dig_graph, goals, self.region.as_ref());
    }

    /// Keep the enemies' field up to date: a slice of work if it's being worked out from
    /// scratch, a repair after edits.
    fn step_field(&mut self) {
        if self.no_enemies || self.mirror {
            return;
        }
        let goals = self.enemy_goals();
        self.enemy.update(&self.dig_graph, goals, self.region.as_ref(), FIELD_WORK_PER_TICK, FIELD_REPAIR_BUDGET);
    }
}

pub struct NavPlugin;

impl Plugin for NavPlugin {
    fn build(&self, app: &mut App) {
        let bounds = *app.world.resource::<WorldBounds>();
        let keeps = app.world.resource::<crate::players::PerPlayer<Keep>>().clone();
        let (min, max) = (bounds.min_block(), bounds.max_block());
        let size = UVec2::new((max.x - min.x + 1) as u32, (max.z - min.z + 1) as u32);
        let door = app.world.resource::<crate::world::Blocks>().door;
        let (vw, reg) = (app.world.resource::<VoxelWorld>(), app.world.resource::<BlockRegistry>());
        let origin = IVec2::new(min.x, min.z);
        let mirror = app.world.contains_resource::<crate::replica::MirrorApp>();
        let creative = app.world.get_resource::<crate::maps::GameConfig>().is_some_and(|c| c.creative);
        // Friendly units walk through doors; enemies (simulation only) don't. One pass for both.
        let (graph, dig_graph) = if mirror {
            (TileNavGraph::build_with(vw, reg, origin, size, (min.y, max.y), &[door]), TileNavGraph::build(vw, reg, origin, UVec2::ZERO, (min.y, max.y)))
        } else {
            let mut g = TileNavGraph::build_several(vw, reg, origin, size, (min.y, max.y), &[&[door], &[]]);
            let dig = g.pop().expect("two graphs");
            (g.pop().expect("two graphs"), dig)
        };
        let nav = Navigation { dig_graph, graph, enemy: LiveField::new(FieldKind::Enemies), goals: keep_goals(&keeps), region: Region::new(&bounds, &keeps, &[]), starts: Vec::new(), mirror, no_enemies: creative, walk_changes: Vec::new(), walk_areas: std::sync::OnceLock::new() };
        // (The enemy flow field builds a slice per tick from the start, see `ensure_field`.)
        if !mirror {
            // (Now, with the world being built, rather than on the first turn that searches.)
            let g = &nav.graph;
            let _ = nav.walk_areas.set(Areas::compute(&g.dry_walkers(), &|n| dry_place(g, n)));
        }
        app.world.insert_resource(nav);
        app.world.init_resource::<Doors>();
        app.world.init_resource::<crate::navigation::ladders::Ladders>();
        app.world.init_resource::<CarryFields>();
        app.fixed.add_systems(update_navigation.in_set(SimSet::Cleanup));
        if !mirror {
            app.fixed.add_systems(update_carry_fields.in_set(SimSet::Cleanup).after(update_navigation));
        }
    }
}

/// Positions of door blocks (for drawing them as panels). Kept up to date from block edits.
#[derive(Resource, Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Doors(pub BTreeSet<(i32, i32, i32)>);

pub(crate) fn update_navigation(
    mut world: ResMut<VoxelWorld>,
    reg: Res<BlockRegistry>,
    blocks: Res<crate::world::Blocks>,
    mut nav: ResMut<Navigation>,
    mut doors: ResMut<Doors>,
    mut ladders: ResMut<crate::navigation::ladders::Ladders>,
) {
    let _profile = vs_core::profile::scope("update_navigation");
    apply_edits(&mut world, &reg, &blocks, &mut nav, &mut doors, &mut ladders);
    nav.step_field();
}

/// Bring the walking graphs and door list up to date with the block edits since last time.
/// Returns whether there were any.
fn apply_edits(world: &mut VoxelWorld, reg: &BlockRegistry, blocks: &crate::world::Blocks, nav: &mut Navigation, doors: &mut Doors, ladders: &mut crate::navigation::ladders::Ladders) -> bool {
    let edits = world.take_edits();
    for e in &edits {
        let key = (e.x, e.y, e.z);
        let b = world.get(*e);
        if b == blocks.door {
            doors.0.insert(key);
        } else {
            doors.0.remove(&key);
        }
        if blocks.is_ladder(b) {
            ladders.0.insert(key);
        } else {
            ladders.0.remove(&key);
        }
    }
    if edits.is_empty() {
        return false;
    }
    let columns: BTreeSet<(i32, i32)> = edits.iter().map(|e| (e.x, e.z)).collect();
    let columns: Vec<IVec2> = columns.into_iter().map(|(x, z)| IVec2::new(x, z)).collect();
    let t = vs_core::profile::scope("edits: walking graph");
    let walk = nav.graph.update_columns(world, reg, &columns);
    drop(t);
    if let Some(areas) = nav.walk_areas.get_mut() {
        let _t = vs_core::profile::scope("edits: walking areas");
        let g = &nav.graph;
        let mut nodes = Vec::new();
        for &c in &columns {
            g.nodes_around(c, &mut nodes);
        }
        nodes.sort_unstable();
        nodes.dedup();
        areas.joined(&g.dry_walkers(), &nodes, &|n| dry_place(g, n));
    }
    if !nav.mirror {
        let t = vs_core::profile::scope("edits: enemy graph");
        let dig = nav.dig_graph.update_columns(world, reg, &columns);
        drop(t);
        let _t = vs_core::profile::scope("edits: enemy field renumber");
        nav.enemy.edited(&dig, &columns);
        // (The carriers' fields catch up in `update_carry_fields`.)
        nav.walk_changes.push((walk, columns));
    }
    true
}

/// For a mirror of the world that doesn't simulate (see `replica`): update the walking graphs
/// (for previews, picking, the minimap) and doors after edits. The enemy flow field, which
/// only the simulation uses, is left alone.
pub(crate) fn mirror_edits(world: &mut World) {
    world.resource_scope(|world, mut vw: Mut<VoxelWorld>| {
        world.resource_scope(|world, mut nav: Mut<Navigation>| {
            world.resource_scope(|world, mut doors: Mut<Doors>| {
                world.resource_scope(|world, mut ladders: Mut<crate::navigation::ladders::Ladders>| {
                    apply_edits(&mut vw, world.resource::<BlockRegistry>(), world.resource::<crate::world::Blocks>(), &mut nav, &mut doors, &mut ladders);
                });
            });
        });
    });
}

/// Where enemies converge: the ring of columns just outside each standing keep, at its floor
/// level (one field leads to whichever is nearest).
fn keep_goals(keeps: &crate::players::PerPlayer<Keep>) -> Vec<(IVec2, i32)> {
    let mut goals = Vec::new();
    for (_, keep) in keeps.iter().filter(|(_, k)| !k.destroyed()) {
        let r = keep.half + 1;
        for z in -r..=r {
            for x in -r..=r {
                if x.abs() == r || z.abs() == r {
                    goals.push((IVec2::new(keep.base.x + x, keep.base.z + z), keep.base.y));
                }
            }
        }
    }
    goals
}
