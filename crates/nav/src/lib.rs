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
        let n = graph.node_count();

        // Reverse adjacency (CSR): Dijkstra runs outward from the goals along incoming edges.
        let mut buf = Vec::new();
        let mut counts = vec![0u32; n + 1];
        let mut edges: Vec<(NodeId, NodeId, f32)> = Vec::new();
        for from in 0..n as NodeId {
            buf.clear();
            graph.neighbors(from, &mut buf);
            for &(to, c) in &buf {
                counts[to as usize + 1] += 1;
                edges.push((from, to, c));
            }
        }
        for i in 0..n {
            counts[i + 1] += counts[i];
        }
        let mut fill = counts.clone();
        let mut rev: Vec<(NodeId, f32)> = vec![(0, 0.0); edges.len()];
        for (from, to, c) in edges {
            let slot = &mut fill[to as usize];
            rev[*slot as usize] = (from, c);
            *slot += 1;
        }

        let mut distance = vec![f32::INFINITY; n];
        let mut next = vec![NO_NODE; n];
        let mut heap = BinaryHeap::new();
        for &g in goals.iter().filter(|&&g| (g as usize) < n) {
            distance[g as usize] = 0.0;
            heap.push(Entry { cost: 0.0, node: g });
        }
        while let Some(Entry { cost, node }) = heap.pop() {
            if cost > distance[node as usize] {
                continue;
            }
            let (a, b) = (counts[node as usize] as usize, counts[node as usize + 1] as usize);
            for &(from, c) in &rev[a..b] {
                let d = cost + c;
                if d < distance[from as usize] {
                    distance[from as usize] = d;
                    next[from as usize] = node;
                    heap.push(Entry { cost: d, node: from });
                }
            }
        }
        Self { distance, next }
    }

    pub fn next(&self, node: NodeId) -> Option<NodeId> {
        self.next.get(node as usize).copied().filter(|&n| n != NO_NODE)
    }

    pub fn distance(&self, node: NodeId) -> f32 {
        self.distance.get(node as usize).copied().unwrap_or(f32::INFINITY)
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
    fn astar_detours() {
        let goal = Walls::id(9, 0).unwrap();
        let gp = Walls.position(goal);
        let path = astar(&Walls, Walls::id(0, 0).unwrap(), &|n| n == goal, &|n| (Walls.position(n) - gp).length(), 10_000).unwrap();
        assert_eq!(*path.last().unwrap(), goal);
        assert!(path.contains(&Walls::id(5, 9).unwrap()), "goes through the gap");
    }
}
