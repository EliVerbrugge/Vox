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
//! Next upgrades: hierarchical (sector) A* for big maps, incremental flow-field repair, and a
//! GPU implementation behind the same output types.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use vs_core::bevy_ecs::prelude::*;
use vs_core::glam::Vec3;

pub type NodeId = u32;
pub const NO_NODE: NodeId = u32::MAX;

pub trait NavGraph {
    fn node_count(&self) -> usize;
    /// Append the edges leaving `node` as `(to, cost)`; costs must be >= the straight-line
    /// horizontal distance for the A* heuristic to stay admissible.
    fn neighbors(&self, node: NodeId, out: &mut Vec<(NodeId, f32)>);
    fn position(&self, node: NodeId) -> Vec3;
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
}

/// A [`FlowField`] computed a slice at a time, so a big graph doesn't stall one frame.
///
/// [`step`](Self::step) does a fixed amount of work (counted in nodes and edges, never in
/// wall-clock time), so the same graph and budgets give the same result after the same number
/// of steps on every machine. The graph must not change between steps.
#[derive(Debug, Clone)]
pub struct FlowFieldJob {
    phase: Phase,
    /// Next node (Edges) or edge (Reverse) to process.
    cursor: usize,
    /// Forward edges `(from, to, cost)` collected in the first phase.
    edges: Vec<(NodeId, NodeId, f32)>,
    /// Reverse adjacency (CSR): incoming edges of node `i` are `rev[start[i]..start[i + 1]]`.
    start: Vec<u32>,
    fill: Vec<u32>,
    rev: Vec<(NodeId, f32)>,
    /// Cost-to-goal and next node, side by side (one cache miss per relaxation, not two).
    best: Vec<(f32, NodeId)>,
    heap: BinaryHeap<Entry>,
    goals: Vec<NodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Gather every node's outgoing edges.
    Edges,
    /// Bucket them by target node.
    Reverse,
    /// Dijkstra outward from the goals along incoming edges.
    Search,
    Done,
}

/// Work units are balanced so one costs about the same in every phase: gathering one node's
/// edges is a unit, bucketing this many edges is a unit, and a search pop is this many units.
const EDGES_PER_UNIT: usize = 16;
const SEARCH_UNITS_PER_POP: usize = 2;

impl FlowFieldJob {
    pub fn new(graph: &dyn NavGraph, goals: &[NodeId]) -> Self {
        let n = graph.node_count();
        Self {
            phase: Phase::Edges,
            cursor: 0,
            edges: Vec::with_capacity(n * 8),
            start: vec![0; n + 1],
            fill: Vec::new(),
            rev: Vec::new(),
            best: Vec::new(),
            heap: BinaryHeap::new(),
            goals: goals.iter().copied().filter(|&g| (g as usize) < n).collect(),
        }
    }

    /// Do up to `budget` units of work (roughly: nodes expanded). Returns true once the field is
    /// complete.
    pub fn step(&mut self, graph: &dyn NavGraph, budget: usize) -> bool {
        let n = self.start.len() - 1;
        let mut left = budget;
        let mut buf = Vec::new();
        while left > 0 {
            match self.phase {
                Phase::Edges => {
                    let end = n.min(self.cursor.saturating_add(left));
                    for from in self.cursor..end {
                        buf.clear();
                        graph.neighbors(from as NodeId, &mut buf);
                        for &(to, c) in &buf {
                            self.start[to as usize + 1] += 1;
                            self.edges.push((from as NodeId, to, c));
                        }
                    }
                    left -= end - self.cursor;
                    self.cursor = end;
                    if end == n {
                        for i in 0..n {
                            self.start[i + 1] += self.start[i];
                        }
                        self.fill = self.start[..n].to_vec();
                        self.rev = vec![(0, 0.0); self.edges.len()];
                        (self.phase, self.cursor) = (Phase::Reverse, 0);
                    }
                }
                Phase::Reverse => {
                    let end = self.edges.len().min(self.cursor.saturating_add(left.saturating_mul(EDGES_PER_UNIT)));
                    for &(from, to, c) in &self.edges[self.cursor..end] {
                        let slot = &mut self.fill[to as usize];
                        self.rev[*slot as usize] = (from, c);
                        *slot += 1;
                    }
                    left = left.saturating_sub((end - self.cursor).div_ceil(EDGES_PER_UNIT).max(1));
                    self.cursor = end;
                    if end == self.edges.len() {
                        self.edges = Vec::new();
                        self.fill = Vec::new();
                        self.best = vec![(f32::INFINITY, NO_NODE); n];
                        for &g in &self.goals {
                            self.best[g as usize].0 = 0.0;
                            self.heap.push(Entry { cost: 0.0, node: g });
                        }
                        self.phase = Phase::Search;
                    }
                }
                Phase::Search => {
                    let Some(Entry { cost, node }) = self.heap.pop() else {
                        self.phase = Phase::Done;
                        continue;
                    };
                    left = left.saturating_sub(SEARCH_UNITS_PER_POP);
                    if cost > self.best[node as usize].0 {
                        continue;
                    }
                    let (a, b) = (self.start[node as usize] as usize, self.start[node as usize + 1] as usize);
                    for &(from, c) in &self.rev[a..b] {
                        let d = cost + c;
                        let b = &mut self.best[from as usize];
                        if d < b.0 {
                            *b = (d, node);
                            self.heap.push(Entry { cost: d, node: from });
                        }
                    }
                }
                Phase::Done => return true,
            }
        }
        self.phase == Phase::Done
    }

    /// The finished field. Call after [`step`](Self::step) returned true.
    pub fn finish(self) -> FlowField {
        debug_assert_eq!(self.phase, Phase::Done);
        FlowField { distance: self.best.iter().map(|b| b.0).collect(), next: self.best.iter().map(|b| b.1).collect() }
    }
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
    let mut g: HashMap<NodeId, (f32, NodeId)> = HashMap::new();
    let mut open = BinaryHeap::new();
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
        fn position(&self, node: NodeId) -> Vec3 {
            Vec3::new((node % 10) as f32, 0.0, (node / 10) as f32)
        }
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
