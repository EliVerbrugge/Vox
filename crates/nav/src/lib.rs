//! Pathfinding over a generic navigation graph.
//!
//! The world is seen only through [`NavGraph`]: numbered nodes with world positions and
//! directed, weighted edges. The voxel adapter turns every standable surface into a node (so
//! walls, bridges and stairs give several levels per column); a navmesh could implement it too.
//!
//! - [`FlowField`]: one Dijkstra pass from the goal(s) gives every node its cost-to-goal and the
//!   next node to walk to, so any number of agents can follow it for the cost of a lookup.
//! - [`astar`]: point-to-point paths for individual agents.
//!
//! A field is kept up to date as the graph changes without computing it again: when nodes are
//! renumbered ([`FlowField::renumber`]) its arrays follow, and [`FlowField::repair`] redoes
//! only what the change affects. Ties between equally short routes always go to the lowest node
//! id, so a repaired field is identical to one computed from scratch.
//!
//! Next upgrades: hierarchical (sector) A* for big maps, and a GPU implementation behind the
//! same output types.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
// (BinaryHeap: A*, whose costs aren't monotone.)

use vs_core::bevy_ecs::prelude::*;
use vs_core::glam::Vec3;

pub type NodeId = u32;
pub const NO_NODE: NodeId = u32::MAX;

pub trait NavGraph {
    fn node_count(&self) -> usize;
    /// Append the edges leaving `node` as `(to, cost)`; costs must be >= the straight-line
    /// horizontal distance for the A* heuristic to stay admissible.
    fn neighbors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>);
    /// Append the edges arriving at `node` as `(from, cost)`: the same edges [`neighbors`]
    /// gives, seen from the other end (for [`FlowField::repair`]).
    ///
    /// [`neighbors`]: NavGraph::neighbors
    fn predecessors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>);
    fn position(&self, node: NodeId) -> Vec3;
}

/// A change to a graph's node numbering: the nodes `start..start + old_len` (ids before the
/// change) were replaced by `new_len` new ones, and the nodes after them moved along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Splice {
    pub start: u32,
    pub old_len: u32,
    pub new_len: u32,
}

/// Maps old node ids to new ones after `splices`, fast for ids that come near each other (a
/// node's next step is nearly always a neighbour): it tries the stretch between splices the
/// last id was in before searching.
struct Renumberer {
    /// Old ids from one splice's end to the next one's start, and how far they moved.
    gaps: Vec<(u32, u32, i64)>,
    last: usize,
}

impl Renumberer {
    fn new(splices: &[Splice]) -> Self {
        let mut gaps = Vec::with_capacity(splices.len() + 1);
        let (mut from, mut shift) = (0u32, 0i64);
        for sp in splices {
            gaps.push((from, sp.start, shift));
            shift += sp.new_len as i64 - sp.old_len as i64;
            from = sp.start + sp.old_len;
        }
        gaps.push((from, u32::MAX, shift));
        Self { gaps, last: 0 }
    }

    /// Where old id `n` is now (`None`: replaced).
    fn map(&mut self, n: NodeId) -> Option<NodeId> {
        let (lo, hi, sh) = self.gaps[self.last];
        if (lo..hi).contains(&n) {
            return Some((n as i64 + sh) as NodeId);
        }
        let k = self.gaps.partition_point(|g| g.1 <= n);
        let &(lo, _, sh) = self.gaps.get(k)?;
        (lo <= n).then(|| {
            self.last = k;
            (n as i64 + sh) as NodeId
        })
    }
}

/// Move each run (old start, old end, shift) of `v` by its shift, in place. The runs are in
/// order and keep it, so those moving left go first (left to right), then those moving right
/// (right to left): nothing is overwritten before it has moved. `v` must already be long
/// enough for where they end up.
fn shift_runs<T: Copy>(v: &mut [T], runs: &[(usize, usize, i64)]) {
    for &(a, b, sh) in runs.iter().filter(|r| r.2 < 0) {
        if a < b {
            v.copy_within(a..b, (a as i64 + sh) as usize);
        }
    }
    for &(a, b, sh) in runs.iter().rev().filter(|r| r.2 > 0) {
        if a < b {
            v.copy_within(a..b, (a as i64 + sh) as usize);
        }
    }
}

/// Where node `id` (before `splices`: sorted, not overlapping) is after them; `None` if it
/// was replaced.
pub fn renumbered(splices: &[Splice], id: NodeId) -> Option<NodeId> {
    // Splices starting at or before `id`.
    let k = splices.partition_point(|s| s.start <= id);
    let mut shift: i64 = 0;
    for s in &splices[..k] {
        if id < s.start + s.old_len {
            return None;
        }
        shift += s.new_len as i64 - s.old_len as i64;
    }
    Some((id as i64 + shift) as NodeId)
}

#[derive(Resource, Debug, Clone, Default)]
pub struct FlowField {
    /// Cost-to-goal per node; `f32::INFINITY` = can't reach a goal.
    pub distance: Vec<f32>,
    /// Next node on the cheapest path; [`NO_NODE`] at goals and unreachable nodes.
    pub next: Vec<NodeId>,
}

impl FlowField {
    pub fn compute(graph: &dyn NavGraph, goals: &[NodeId]) -> Self {
        let mut job = FlowFieldJob::new(graph, goals);
        while !job.step(graph, usize::MAX) {}
        job.finish()
    }

    pub fn next(&self, node: NodeId) -> Option<NodeId> {
        self.next.get(node as usize).copied().filter(|&n| n != NO_NODE)
    }

    pub fn distance(&self, node: NodeId) -> f32 {
        self.distance.get(node as usize).copied().unwrap_or(f32::INFINITY)
    }

    /// Follow the field from `start` to a goal: the nodes after `start`, ending at the goal.
    /// `None` if there's no way (or the walk exceeds `max_len` steps).
    pub fn route(&self, start: NodeId, max_len: usize) -> Option<Vec<NodeId>> {
        if !self.distance(start).is_finite() {
            return None;
        }
        let mut out = Vec::new();
        let mut at = start;
        while let Some(n) = self.next(at) {
            out.push(n);
            at = n;
            if out.len() > max_len {
                return None;
            }
        }
        (self.distance(at) == 0.0).then_some(out)
    }

    /// Follow a graph whose nodes were renumbered by `splices` (sorted by start, not
    /// overlapping, ids before the change). Replaced nodes start out with no distance, and
    /// nodes whose next step was replaced lose it: both are returned, to pass to
    /// [`FlowField::repair`] (with the nodes whose edges changed).
    pub fn renumber(&mut self, splices: &[Splice]) -> Vec<NodeId> {
        let mut orphans = Vec::new();
        if self.distance.is_empty() || splices.is_empty() {
            return orphans;
        }
        // The usual edit keeps every column's node count: ids stay, the changed ones reset.
        if splices.iter().all(|s| s.old_len == s.new_len) {
            for s in splices {
                for i in s.start..s.start + s.new_len {
                    self.distance[i as usize] = f32::INFINITY;
                    self.next[i as usize] = NO_NODE;
                    orphans.push(i);
                }
            }
            return orphans;
        }
        // Moved inside the arrays as they are (no new allocation): the untouched runs between
        // splices keep their order, so those moving left go first (left to right), then those
        // moving right (right to left): nothing is overwritten before it's moved.
        let old_len = self.distance.len();
        let grow: i64 = splices.iter().map(|s| s.new_len as i64 - s.old_len as i64).sum();
        let new_len = (old_len as i64 + grow) as usize;
        // Runs: (old start, old end, shift); then the splices' new places (new start, length).
        let mut runs: Vec<(usize, usize, i64)> = Vec::with_capacity(splices.len() + 1);
        let mut fresh: Vec<(usize, usize)> = Vec::with_capacity(splices.len());
        let (mut from, mut shift) = (0usize, 0i64);
        for sp in splices {
            runs.push((from, sp.start as usize, shift));
            fresh.push(((sp.start as i64 + shift) as usize, sp.new_len as usize));
            shift += sp.new_len as i64 - sp.old_len as i64;
            from = (sp.start + sp.old_len) as usize;
        }
        runs.push((from, old_len, shift));
        if new_len > old_len {
            self.distance.resize(new_len, f32::INFINITY);
            self.next.resize(new_len, NO_NODE);
        }
        shift_runs(&mut self.distance, &runs);
        shift_runs(&mut self.next, &runs);
        self.distance.truncate(new_len);
        self.next.truncate(new_len);
        for &(at, n) in &fresh {
            for i in at..at + n {
                self.distance[i] = f32::INFINITY;
                self.next[i] = NO_NODE;
                orphans.push(i as NodeId);
            }
        }
        let next = &mut self.next;
        // Next steps, in old ids, to new ones.
        let mut ids = Renumberer::new(splices);
        for (i, n) in next.iter_mut().enumerate() {
            if *n == NO_NODE {
                continue;
            }
            match ids.map(*n) {
                Some(m) => *n = m,
                None => {
                    orphans.push(i as NodeId);
                    *n = NO_NODE;
                }
            }
        }
        orphans
    }

    /// Bring the field up to date with a change to the graph: `seeds` are the nodes whose
    /// edges may have changed (their old values are thrown away, with every node whose route
    /// led through them), and the goals went from `old_goals` to `goals`. Does at most
    /// `budget` units of work (edges looked at, roughly); if more is needed it undoes
    /// everything and returns false: compute the field again instead. Afterwards the field is
    /// exactly what [`FlowField::compute`] would give.
    pub fn repair(&mut self, graph: &dyn NavGraph, seeds: &[NodeId], old_goals: &[NodeId], goals: &[NodeId], budget: usize) -> bool {
        let n = graph.node_count();
        assert_eq!(self.distance.len(), n, "the field follows the graph's numbering");
        let goal_set: HashSet<NodeId> = goals.iter().copied().filter(|&g| (g as usize) < n).collect();
        let mut undo: Vec<(NodeId, f32, NodeId)> = Vec::new();
        let mut work = 0usize;
        let mut buf = Vec::new();
        // Undo every write and give up.
        macro_rules! over_budget {
            () => {
                if work > budget {
                    for &(u, d, nx) in undo.iter().rev() {
                        self.distance[u as usize] = d;
                        self.next[u as usize] = nx;
                    }
                    return false;
                }
            };
        }

        // 1. Throw away the seeds (and goals no longer goals) and every node routed through them
        //    that has no other step just as short (on open ground most do: then only the step
        //    changes, and nothing beyond it).
        let mut invalid: HashSet<NodeId> = HashSet::new();
        let mut alt = Vec::new();
        let mut queue: Vec<NodeId> = seeds.iter().copied().chain(old_goals.iter().copied().filter(|g| !goal_set.contains(g))).filter(|&u| (u as usize) < n).collect();
        // (Seeds' own edges changed: they're always worked out again.)
        let seed_set: HashSet<NodeId> = queue.iter().copied().collect();
        let mut qi = 0;
        while qi < queue.len() {
            let u = queue[qi];
            qi += 1;
            if !invalid.insert(u) {
                continue;
            }
            undo.push((u, self.distance[u as usize], self.next[u as usize]));
            self.distance[u as usize] = f32::INFINITY;
            self.next[u as usize] = NO_NODE;
            buf.clear();
            graph.predecessors(u, &mut buf);
            work += 1 + buf.len();
            for &(w, _) in &buf {
                if self.next[w as usize] != u || invalid.contains(&w) || seed_set.contains(&w) {
                    continue;
                }
                // Another step from `w` exactly as short, to a node still holding its value?
                // (Lowest id, as a fresh field would pick. If that node is thrown away later,
                // `w` is looked at again then.)
                let dw = self.distance[w as usize];
                alt.clear();
                graph.neighbors(w, &mut alt);
                work += alt.len();
                let other = alt.iter().filter(|&&(v, c)| v != u && !invalid.contains(&v) && self.distance[v as usize] + c == dw).map(|&(v, _)| v).min();
                match other {
                    Some(v) => {
                        undo.push((w, dw, u));
                        self.next[w as usize] = v;
                    }
                    None => queue.push(w),
                }
            }
            over_budget!();
        }
        let invalid_order: Vec<NodeId> = queue.into_iter().filter(|u| invalid.contains(u)).collect();

        // 2. Each thrown-away node's best step to a node still holding its value (or 0 at a goal).
        let mut heap = RadixHeap::default();
        let mut seen: HashSet<NodeId> = HashSet::new();
        for &u in &invalid_order {
            if !seen.insert(u) {
                continue;
            }
            if goal_set.contains(&u) {
                self.distance[u as usize] = 0.0;
                heap.push(Entry { cost: 0.0, node: u });
                continue;
            }
            buf.clear();
            graph.neighbors(u, &mut buf);
            work += 1 + buf.len();
            let mut best = (f32::INFINITY, NO_NODE);
            for &(v, c) in &buf {
                if invalid.contains(&v) {
                    continue;
                }
                let d = self.distance[v as usize] + c;
                if d < best.0 || (d == best.0 && v < best.1) {
                    best = (d, v);
                }
            }
            if best.0.is_finite() {
                (self.distance[u as usize], self.next[u as usize]) = best;
                heap.push(Entry { cost: best.0, node: u });
            }
            over_budget!();
        }
        // New goals that weren't thrown away.
        for &g in goals {
            if (g as usize) < n && self.distance[g as usize] != 0.0 {
                undo.push((g, self.distance[g as usize], self.next[g as usize]));
                (self.distance[g as usize], self.next[g as usize]) = (0.0, NO_NODE);
                heap.push(Entry { cost: 0.0, node: g });
            }
        }

        // 3. Dijkstra outward from there (it also carries shorter routes into the rest).
        while let Some(Entry { cost, node }) = heap.pop() {
            if cost > self.distance[node as usize] {
                continue;
            }
            buf.clear();
            graph.predecessors(node, &mut buf);
            work += 1 + buf.len();
            for &(w, c) in &buf {
                if goal_set.contains(&w) {
                    continue;
                }
                let d = cost + c;
                let (dw, nw) = (self.distance[w as usize], self.next[w as usize]);
                if d < dw || (d == dw && node < nw) {
                    undo.push((w, dw, nw));
                    (self.distance[w as usize], self.next[w as usize]) = (d, node);
                    if d < dw {
                        heap.push(Entry { cost: d, node: w });
                    }
                }
            }
            over_budget!();
        }
        true
    }
}

/// A [`FlowField`] computed a slice at a time, so a big graph doesn't stall one frame.
///
/// [`step`](Self::step) does a fixed amount of work (counted in nodes, never in wall-clock
/// time), so the same graph and budgets give the same result after the same number of steps on
/// every machine. The graph may change between steps, as long as the job is told
/// ([`FlowFieldJob::renumber`]) and whatever changed is repaired once it's done
/// ([`FlowField::repair`] from the nodes round the changes and [`FlowFieldJob::orphans`]).
///
/// It's Dijkstra outward from the goals, asking each node reached for its incoming edges
/// ([`NavGraph::predecessors`]) rather than first gathering and sorting every edge of the graph
/// (on a big map that was hundreds of megabytes per field).
#[derive(Debug, Clone)]
pub struct FlowFieldJob {
    /// Cost-to-goal and next node, side by side (one cache miss per relaxation, not two).
    best: Vec<(f32, NodeId)>,
    heap: RadixHeap,
    buf: Vec<(NodeId, f32)>,
    done: bool,
    /// Nodes whose next step was renumbered away while it ran (current ids): repair them.
    orphans: Vec<NodeId>,
}

/// Work units per node taken from the queue (asking it for its incoming edges is most of it).
const UNITS_PER_POP: usize = 3;

impl FlowFieldJob {
    pub fn new(graph: &dyn NavGraph, goals: &[NodeId]) -> Self {
        let n = graph.node_count();
        let mut best = vec![(f32::INFINITY, NO_NODE); n];
        let mut heap = RadixHeap::default();
        for &g in goals.iter().filter(|&&g| (g as usize) < n) {
            best[g as usize].0 = 0.0;
            heap.push(Entry { cost: 0.0, node: g });
        }
        Self { best, heap, buf: Vec::new(), done: false, orphans: Vec::new() }
    }

    /// Do up to `budget` units of work (roughly: nodes expanded). Returns true once the field is
    /// complete.
    pub fn step(&mut self, graph: &dyn NavGraph, budget: usize) -> bool {
        let mut left = budget;
        while left > 0 && !self.done {
            let Some(Entry { cost, node }) = self.heap.pop() else {
                self.done = true;
                break;
            };
            left = left.saturating_sub(UNITS_PER_POP);
            // (Not the node's value any more: a better one came along, or it was thrown away
            // when the graph changed.)
            if cost != self.best[node as usize].0 {
                continue;
            }
            self.buf.clear();
            graph.predecessors(node, &mut self.buf);
            for &(from, c) in &self.buf {
                let d = cost + c;
                let b = &mut self.best[from as usize];
                // (Equally short: the lowest next node, so a field repaired later is identical
                // to one computed from scratch.)
                if d < b.0 {
                    *b = (d, node);
                    self.heap.push(Entry { cost: d, node: from });
                } else if d == b.0 && node < b.1 && b.0 != 0.0 {
                    b.1 = node;
                }
            }
        }
        self.done
    }

    /// The graph's nodes were renumbered by `splices` (sorted, not overlapping, old ids)
    /// while this ran: follow them. Replaced nodes start over with no value (they're round
    /// a change, to be repaired); nodes whose next step was replaced lose their value too (see
    /// [`FlowFieldJob::orphans`]).
    pub fn renumber(&mut self, splices: &[Splice]) {
        if splices.is_empty() {
            return;
        }
        // The usual edit keeps every column's node count: the changed nodes start over.
        if splices.iter().all(|s| s.old_len == s.new_len) {
            for s in splices {
                for i in s.start..s.start + s.new_len {
                    self.best[i as usize] = (f32::INFINITY, NO_NODE);
                }
            }
            return;
        }
        let old_len = self.best.len();
        let grow: i64 = splices.iter().map(|s| s.new_len as i64 - s.old_len as i64).sum();
        let new_len = (old_len as i64 + grow) as usize;
        let mut runs: Vec<(usize, usize, i64)> = Vec::with_capacity(splices.len() + 1);
        let mut fresh: Vec<(usize, usize)> = Vec::with_capacity(splices.len());
        let (mut from, mut shift) = (0usize, 0i64);
        for sp in splices {
            runs.push((from, sp.start as usize, shift));
            fresh.push(((sp.start as i64 + shift) as usize, sp.new_len as usize));
            shift += sp.new_len as i64 - sp.old_len as i64;
            from = (sp.start + sp.old_len) as usize;
        }
        runs.push((from, old_len, shift));
        if new_len > old_len {
            self.best.resize(new_len, (f32::INFINITY, NO_NODE));
        }
        shift_runs(&mut self.best, &runs);
        self.best.truncate(new_len);
        for &(at, n) in &fresh {
            for b in &mut self.best[at..at + n] {
                *b = (f32::INFINITY, NO_NODE);
            }
        }
        // Next steps to new ids (a next step is nearly always a neighbour: same shift).
        let mut ids = Renumberer::new(splices);
        for (i, b) in self.best.iter_mut().enumerate() {
            if b.1 == NO_NODE {
                continue;
            }
            match ids.map(b.1) {
                Some(m) => b.1 = m,
                None => {
                    *b = (f32::INFINITY, NO_NODE);
                    self.orphans.push(i as NodeId);
                }
            }
        }
        self.orphans.retain_mut(|n| match renumbered(splices, *n) {
            Some(m) => {
                *n = m;
                true
            }
            None => false,
        });
        self.orphans.sort_unstable();
        self.orphans.dedup();
        self.heap.renumber(splices);
    }

    /// Nodes that lost their value when the graph changed while this ran (current ids).
    pub fn orphans(&self) -> &[NodeId] {
        &self.orphans
    }

    /// The search is over: [`finish`](Self::finish) it.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Which phase it's in (for measuring): "search" or "done".
    pub fn phase(&self) -> &'static str {
        if self.done { "done" } else { "search" }
    }

    /// The finished field. Call after [`step`](Self::step) returned true.
    pub fn finish(self) -> FlowField {
        let mut field = FlowField::default();
        self.finish_into(&mut field);
        field
    }

    /// The finished field, written over `field` (in its arrays: a big map's field is tens of
    /// megabytes, not worth allocating and paging in afresh each time).
    pub fn finish_into(self, field: &mut FlowField) {
        debug_assert!(self.done);
        field.distance.clear();
        field.distance.extend(self.best.iter().map(|b| b.0));
        field.next.clear();
        field.next.extend(self.best.iter().map(|b| b.1));
    }
}

/// Which nodes can possibly reach each other: nodes joined by an edge (either way) share an
/// area, so a node in another area than the start can't be reached from it, and a search for
/// it can stop before it starts. Areas only ever merge: after the graph changes,
/// [`Areas::joined`] merges what new edges join, and what a change cuts apart stays one area
/// (a search there just runs as usual). Nodes left out (`include`) are in no area.
#[derive(Debug, Clone, Default)]
pub struct Areas {
    /// Union-find: each node's parent; a root is its own parent. `u32::MAX`: left out.
    parent: Vec<u32>,
}

impl Areas {
    /// The areas of `graph`'s nodes that `include` takes.
    pub fn compute(graph: &dyn NavGraph, include: &dyn Fn(NodeId) -> bool) -> Self {
        let n = graph.node_count();
        let mut a = Self { parent: (0..n as u32).map(|i| if include(i) { i } else { u32::MAX }).collect() };
        let mut buf = Vec::new();
        for i in 0..n as u32 {
            a.join_edges(graph, i, &mut buf);
        }
        // (Every node straight to its root: lookups are one step.)
        for i in 0..n {
            if a.parent[i] != u32::MAX {
                a.parent[i] = a.root_compress(i as u32);
            }
        }
        a
    }

    /// After edges changed: merge what the edges out of `nodes` now join (pass every node an
    /// edge may have changed at, at either end), taking in nodes `include` now takes.
    pub fn joined(&mut self, graph: &dyn NavGraph, nodes: &[NodeId], include: &dyn Fn(NodeId) -> bool) {
        if self.parent.len() < graph.node_count() {
            self.parent.resize(graph.node_count(), u32::MAX);
        }
        for &n in nodes {
            if self.parent.get(n as usize) == Some(&u32::MAX) && include(n) {
                self.parent[n as usize] = n;
            }
        }
        let mut buf = Vec::new();
        for &n in nodes {
            self.join_edges(graph, n, &mut buf);
        }
    }

    fn join_edges(&mut self, graph: &dyn NavGraph, n: NodeId, buf: &mut Vec<(NodeId, f32)>) {
        if self.parent.get(n as usize).is_none_or(|&p| p == u32::MAX) {
            return;
        }
        buf.clear();
        graph.neighbors(n, buf);
        for &(m, _) in buf.iter() {
            if self.parent.get(m as usize).is_some_and(|&p| p != u32::MAX) {
                let (a, b) = (self.root_compress(n), self.root_compress(m));
                // (The lower id is the root: no sizes to keep.)
                if a != b {
                    self.parent[a.max(b) as usize] = a.min(b);
                }
            }
        }
    }

    fn root_compress(&mut self, mut n: NodeId) -> NodeId {
        while self.parent[n as usize] != n {
            let up = self.parent[self.parent[n as usize] as usize];
            self.parent[n as usize] = up;
            n = up;
        }
        n
    }

    /// The area `node` is in (`None`: left out, or unknown).
    pub fn area(&self, mut node: NodeId) -> Option<u32> {
        let mut p = *self.parent.get(node as usize)?;
        if p == u32::MAX {
            return None;
        }
        while p != node {
            node = p;
            p = self.parent[node as usize];
        }
        Some(node)
    }
}

/// Hashes a node id with one multiply (std's default hasher is built to resist crafted keys,
/// which costs most of a search's time; node ids are ours). Lookups only: nothing iterates a
/// map hashed with it, so results don't depend on it.
#[derive(Default, Clone, Copy)]
struct NodeHasher(u64);

impl std::hash::Hasher for NodeHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(8) ^ u64::from(b)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }
    fn write_u32(&mut self, n: u32) {
        // (The high bits pick the bucket: spread the id into them.)
        self.0 = u64::from(n).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

type NodeMap<V> = HashMap<NodeId, V, std::hash::BuildHasherDefault<NodeHasher>>;

/// A* bookkeeping: each reached node's cost so far and where it came from, and the open set.
type AstarScratch = (NodeMap<(f32, NodeId)>, BinaryHeap<Entry>);

thread_local! {
    /// A* bookkeeping kept between searches on a thread (cleared, its memory reused).
    static ASTAR_SCRATCH: std::cell::RefCell<AstarScratch> = std::cell::RefCell::default();
}

/// A* from `start` to any node accepted by `is_goal`. `heuristic` must never overestimate the
/// remaining cost. Returns the node path including `start`, or `None` if nothing was found
/// within `max_expanded` expansions.
pub fn astar(
    graph: &dyn NavGraph,
    start: NodeId,
    is_goal: &dyn Fn(NodeId) -> bool,
    heuristic: &dyn Fn(NodeId) -> f32,
    max_expanded: usize,
) -> Option<Vec<NodeId>> {
    if start as usize >= graph.node_count() {
        return None;
    }
    ASTAR_SCRATCH.with(|scratch| match scratch.try_borrow_mut() {
        Ok(mut s) => {
            let (g, open) = &mut *s;
            g.clear();
            open.clear();
            astar_with(graph, start, is_goal, heuristic, max_expanded, g, open)
        }
        // (A search inside a search's callbacks: its own bookkeeping.)
        Err(_) => astar_with(graph, start, is_goal, heuristic, max_expanded, &mut NodeMap::default(), &mut BinaryHeap::new()),
    })
}

fn astar_with(
    graph: &dyn NavGraph,
    start: NodeId,
    is_goal: &dyn Fn(NodeId) -> bool,
    heuristic: &dyn Fn(NodeId) -> f32,
    max_expanded: usize,
    g: &mut NodeMap<(f32, NodeId)>,
    open: &mut BinaryHeap<Entry>,
) -> Option<Vec<NodeId>> {
    let mut buf = Vec::new();
    g.insert(start, (0.0, start));
    open.push(Entry { cost: heuristic(start), node: start });
    let mut expanded = 0;

    while let Some(Entry { cost, node }) = open.pop() {
        let gn = g[&node].0;
        if cost > gn + heuristic(node) + 1e-4 {
            continue; // stale entry
        }
        if is_goal(node) {
            let mut path = vec![node];
            let mut p = node;
            while p != start {
                p = g[&p].1;
                path.push(p);
            }
            path.reverse();
            return Some(path);
        }
        expanded += 1;
        if expanded > max_expanded {
            return None;
        }
        buf.clear();
        graph.neighbors(node, &mut buf);
        for &(nb, c) in &buf {
            let ng = gn + c;
            if g.get(&nb).is_none_or(|&(old, _)| ng < old) {
                g.insert(nb, (ng, node));
                open.push(Entry { cost: ng + heuristic(nb), node: nb });
            }
        }
    }
    None
}

/// A priority queue for Dijkstra (costs never go below the last one taken out): a radix heap
/// over the costs' bits (non-negative floats order like their bits). Far cheaper than a binary
/// heap on a field of a million nodes; ties come out in a fixed order, and the field doesn't
/// depend on it (equal routes go to the lowest node id either way).
#[derive(Debug, Clone)]
struct RadixHeap {
    /// The last key taken out; bucket i holds keys whose highest bit differing from it is i - 1
    /// (bucket 0: equal to it).
    last: u32,
    buckets: [Vec<(u32, NodeId)>; 33],
    len: usize,
}

impl Default for RadixHeap {
    fn default() -> Self {
        Self { last: 0, buckets: std::array::from_fn(|_| Vec::new()), len: 0 }
    }
}

impl RadixHeap {
    fn bucket(last: u32, key: u32) -> usize {
        if key == last { 0 } else { 32 - (key ^ last).leading_zeros() as usize }
    }

    fn push(&mut self, e: Entry) {
        let key = e.cost.to_bits();
        debug_assert!(key >= self.last, "monotone: never below what was taken out");
        self.buckets[Self::bucket(self.last, key)].push((key, e.node));
        self.len += 1;
    }

    /// Follow nodes renumbered by `splices`; entries for replaced nodes go.
    fn renumber(&mut self, splices: &[Splice]) {
        let mut len = 0;
        for b in &mut self.buckets {
            b.retain_mut(|(_, n)| match renumbered(splices, *n) {
                Some(m) => {
                    *n = m;
                    true
                }
                None => false,
            });
            len += b.len();
        }
        self.len = len;
    }

    fn pop(&mut self) -> Option<Entry> {
        if self.len == 0 {
            return None;
        }
        if self.buckets[0].is_empty() {
            let i = (1..33).find(|&i| !self.buckets[i].is_empty())?;
            let moved = std::mem::take(&mut self.buckets[i]);
            self.last = moved.iter().map(|&(k, _)| k).min()?;
            for (k, n) in moved {
                self.buckets[Self::bucket(self.last, k)].push((k, n));
            }
        }
        let (k, node) = self.buckets[0].pop()?;
        self.len -= 1;
        Some(Entry { cost: f32::from_bits(k), node })
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    cost: f32,
    node: NodeId,
}

impl PartialEq for Entry {
    fn eq(&self, o: &Self) -> bool {
        self.cost == o.cost
    }
}
impl Eq for Entry {}
impl PartialOrd for Entry {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Entry {
    // Reversed: BinaryHeap is a max-heap, we want the cheapest first. Ties broken by node id
    // so results don't depend on insertion order.
    fn cmp(&self, o: &Self) -> Ordering {
        o.cost.total_cmp(&self.cost).then_with(|| o.node.cmp(&self.node))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10x10 grid with a wall along x = 5 except a gap at y = 9.
    struct Walls;
    impl Walls {
        fn id(x: i32, y: i32) -> Option<NodeId> {
            ((0..10).contains(&x) && (0..10).contains(&y) && (x != 5 || y == 9)).then(|| (x + y * 10) as NodeId)
        }
    }
    impl NavGraph for Walls {
        fn node_count(&self) -> usize {
            100
        }
        fn neighbors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
            let (x, y) = ((node % 10) as i32, (node / 10) as i32);
            if Walls::id(x, y).is_none() {
                return;
            }
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                if let Some(n) = Walls::id(x + dx, y + dy) {
                    out.push((n, 1.0));
                }
            }
        }
        fn predecessors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
            // (Edges go both ways at the same cost.)
            self.neighbors(node, out);
        }
        fn position(&self, node: NodeId) -> Vec3 {
            Vec3::new((node % 10) as f32, 0.0, (node / 10) as f32)
        }
    }

    /// The wall's gap left out: two areas, one each side, and the wall in none; the gap let in
    /// (as an edit would): one area.
    #[test]
    fn areas_tell_apart_what_cant_reach_each_other_and_merge_when_joined() {
        let gap = 5 + 9 * 10;
        let mut areas = Areas::compute(&Walls, &|n| n != gap && Walls::id((n % 10) as i32, (n / 10) as i32).is_some());
        let (left, right) = (areas.area(0).unwrap(), areas.area(9).unwrap());
        assert_ne!(left, right, "the wall parts them");
        assert_eq!(areas.area(4 + 8 * 10), Some(left));
        assert_eq!(areas.area(6 + 3 * 10), Some(right));
        assert_eq!(areas.area(5), None, "in the wall");
        assert_eq!(areas.area(gap), None, "left out");
        // The gap and the nodes beside it (whose edges reach it).
        areas.joined(&Walls, &[gap, gap - 1, gap + 1, gap - 10], &|n| Walls::id((n % 10) as i32, (n / 10) as i32).is_some());
        assert_eq!(areas.area(0), areas.area(9), "joined through the gap");
        assert!(areas.area(gap).is_some());
    }

    /// A grid whose cells open and close, with diagonal moves (so equally short routes abound)
    /// and slow cells (so costs differ by direction).
    struct Grid {
        w: i32,
        h: i32,
        open: Vec<bool>,
        slow: Vec<bool>,
    }
    impl Grid {
        fn id(&self, x: i32, y: i32) -> Option<NodeId> {
            ((0..self.w).contains(&x) && (0..self.h).contains(&y) && self.open[(x + y * self.w) as usize]).then(|| (x + y * self.w) as NodeId)
        }
        fn cost(&self, to: NodeId, diagonal: bool) -> f32 {
            (if diagonal { std::f32::consts::SQRT_2 } else { 1.0 }) * if self.slow[to as usize] { 3.0 } else { 1.0 }
        }
    }
    impl NavGraph for Grid {
        fn node_count(&self) -> usize {
            (self.w * self.h) as usize
        }
        fn neighbors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
            let (x, y) = (node as i32 % self.w, node as i32 / self.w);
            if self.id(x, y).is_none() {
                return;
            }
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if (dx, dy) == (0, 0) {
                        continue;
                    }
                    if let Some(n) = self.id(x + dx, y + dy) {
                        out.push((n, self.cost(n, dx != 0 && dy != 0)));
                    }
                }
            }
        }
        fn predecessors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>) {
            let (x, y) = (node as i32 % self.w, node as i32 / self.w);
            if self.id(x, y).is_none() {
                return;
            }
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if (dx, dy) == (0, 0) {
                        continue;
                    }
                    if let Some(n) = self.id(x + dx, y + dy) {
                        out.push((n, self.cost(node, dx != 0 && dy != 0)));
                    }
                }
            }
        }
        fn position(&self, node: NodeId) -> Vec3 {
            Vec3::new((node as i32 % self.w) as f32, 0.0, (node as i32 / self.w) as f32)
        }
    }

    /// Cells open, close and slow down at random, and goals come and go: after each change the
    /// repaired field is exactly the one computed from scratch.
    #[test]
    fn a_repaired_field_matches_one_computed_from_scratch() {
        let (w, h) = (24, 18);
        let mut g = Grid { w, h, open: vec![true; (w * h) as usize], slow: vec![false; (w * h) as usize] };
        let mut rng = 0x2545_f491_4f6c_dd1du64;
        let mut rand = move |n: u32| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng % n as u64) as u32
        };
        let mut goals = vec![0, (w * h - 1) as NodeId];
        let mut field = FlowField::compute(&g, &goals);
        let mut repaired = 0;
        for step in 0..400 {
            // A few cells change (a wall goes up, one is dug, mud), sometimes a goal moves.
            let mut seeds = Vec::new();
            for _ in 0..1 + rand(3) {
                let c = rand((w * h) as u32) as usize;
                match rand(3) {
                    0 => g.open[c] = !g.open[c],
                    _ => g.slow[c] = !g.slow[c],
                }
                // Its edges and its neighbours' edges changed.
                let (x, y) = (c as i32 % w, c as i32 / w);
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if (0..w).contains(&(x + dx)) && (0..h).contains(&(y + dy)) {
                            seeds.push(((x + dx) + (y + dy) * w) as NodeId);
                        }
                    }
                }
            }
            let old_goals = goals.clone();
            if step % 7 == 0 {
                goals = vec![rand((w * h) as u32), rand((w * h) as u32)];
            }
            if field.repair(&g, &seeds, &old_goals, &goals, usize::MAX) {
                repaired += 1;
            }
            let fresh = FlowField::compute(&g, &goals);
            assert_eq!(field.distance, fresh.distance, "distances after step {step}");
            assert_eq!(field.next, fresh.next, "next steps after step {step}");
        }
        assert_eq!(repaired, 400);
        // Over budget: nothing changes, and it says so.
        let before = field.clone();
        g.open[5] = !g.open[5];
        assert!(!field.repair(&g, &[5, 6, 4, 29, 30, 28], &goals, &goals, 3));
        assert_eq!((field.distance, field.next), (before.distance, before.next), "undone");
    }

    /// Random mixes of splices (growing, shrinking, the same size) on a field: renumbering in
    /// place gives what copying into new arrays would.
    #[test]
    fn renumbering_in_place_matches_copying() {
        let mut rng = 0x1234_5678_9abc_def1u64;
        let mut rand = move |n: u32| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng % n.max(1) as u64) as u32
        };
        for _ in 0..300 {
            let len = 5 + rand(60);
            let distance: Vec<f32> = (0..len).map(|i| i as f32).collect();
            let next: Vec<NodeId> = (0..len).map(|_| if rand(5) == 0 { NO_NODE } else { rand(len) }).collect();
            // Non-overlapping splices, sorted.
            let mut splices = Vec::new();
            let mut at = 0;
            while at < len {
                at += rand(6);
                if at >= len {
                    break;
                }
                let old_len = rand(3).min(len - at);
                splices.push(Splice { start: at, old_len, new_len: rand(4) });
                at += old_len + 1;
            }
            if splices.iter().all(|s| s.old_len == s.new_len) {
                continue;
            }
            // Reference: copy into new arrays.
            let (mut rd, mut rn) = (Vec::new(), Vec::new());
            let mut done = 0;
            for s in &splices {
                for i in done..s.start as usize {
                    rd.push(distance[i]);
                    rn.push(next[i]);
                }
                for _ in 0..s.new_len {
                    rd.push(f32::INFINITY);
                    rn.push(NO_NODE);
                }
                done = (s.start + s.old_len) as usize;
            }
            for i in done..len as usize {
                rd.push(distance[i]);
                rn.push(next[i]);
            }
            for n in rn.iter_mut() {
                if *n != NO_NODE {
                    *n = renumbered(&splices, *n).unwrap_or(NO_NODE);
                }
            }
            let mut f = FlowField { distance: distance.clone(), next: next.clone() };
            let mut orphans = f.renumber(&splices);
            assert_eq!(f.distance.len(), rd.len());
            for (i, (&got, &want)) in f.distance.iter().zip(&rd).enumerate() {
                assert!(got == want || (got.is_infinite() && want.is_infinite()), "distance {i} of {splices:?}");
            }
            assert_eq!(f.next, rn, "next steps after {splices:?}");
            // Reported: every new node, and every node whose next step went.
            orphans.sort_unstable();
            let expected_fresh: usize = splices.iter().map(|s| s.new_len as usize).sum();
            assert!(orphans.len() >= expected_fresh, "the new nodes are reported");
        }
    }

    #[test]
    fn renumbering_follows_spliced_nodes() {
        let mut f = FlowField { distance: vec![0.0, 1.0, 2.0, 3.0, 4.0], next: vec![NO_NODE, 0, 1, 2, 3] };
        // Node 2 becomes two nodes.
        let orphans = f.renumber(&[Splice { start: 2, old_len: 1, new_len: 2 }]);
        assert_eq!(f.distance.len(), 6);
        assert_eq!(f.next, vec![NO_NODE, 0, NO_NODE, NO_NODE, NO_NODE, 4]);
        assert_eq!(orphans, vec![2, 3, 4], "the new nodes and the node that stepped onto the old one");
        assert_eq!(renumbered(&[Splice { start: 2, old_len: 1, new_len: 2 }], 4), Some(5));
    }

    #[test]
    fn flow_field_routes_around_wall() {
        let goal = Walls::id(9, 0).unwrap();
        let f = FlowField::compute(&Walls, &[goal]);
        let start = Walls::id(0, 0).unwrap();
        assert_eq!(f.distance(start), 9.0 + 9.0 * 2.0, "detour through the gap");
        let next = f.next(Walls::id(4, 0).unwrap()).unwrap();
        assert_eq!(next, Walls::id(4, 1).unwrap(), "next to the wall, head toward the gap");
        assert!(f.next(goal).is_none());
    }

    #[test]
    fn sliced_job_matches_one_shot() {
        let goals = [Walls::id(9, 0).unwrap(), Walls::id(0, 9).unwrap()];
        let whole = FlowField::compute(&Walls, &goals);
        for budget in [1, 3, 17] {
            let mut job = FlowFieldJob::new(&Walls, &goals);
            let mut steps = 0;
            while !job.step(&Walls, budget) {
                steps += 1;
                assert!(steps < 10_000);
            }
            assert!(steps > 1 || budget > 1);
            let f = job.finish();
            assert_eq!(f.next, whole.next);
            assert_eq!(f.distance, whole.distance);
        }
    }

    #[test]
    fn astar_detours() {
        let goal = Walls::id(9, 0).unwrap();
        let gp = Walls.position(goal);
        let path = astar(&Walls, Walls::id(0, 0).unwrap(), &|n| n == goal, &|n| (Walls.position(n) - gp).length(), 10_000).unwrap();
        assert_eq!(*path.last().unwrap(), goal);
        assert!(path.contains(&Walls::id(5, 9).unwrap()), "goes through the gap");
    }
}
