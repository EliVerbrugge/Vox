//! Flow fields: one Dijkstra pass from the goal(s) gives every cell its distance and the
//! direction to walk, so any number of agents can follow it for the cost of a lookup.
//!
//! The world is seen only through [`CostGrid`]. The voxel adapter maps terrain columns to grid
//! cells and step heights to costs. Next upgrades: incremental repair around edits, and a GPU
//! compute implementation behind the same output type.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use vs_core::bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, UVec2, Vec2};

/// A rectangular grid of cells addressed `0..size`.
pub trait CostGrid {
    fn size(&self) -> UVec2;
    /// Cost of stepping from `from` to the adjacent cell `to`, or `None` if impassable.
    fn step_cost(&self, from: IVec2, to: IVec2) -> Option<f32>;
}

#[derive(Resource, Debug, Clone, Default)]
pub struct FlowField {
    pub size: UVec2,
    /// Cost-to-goal per cell; `f32::INFINITY` = unreachable.
    pub distance: Vec<f32>,
    /// Unit direction toward the next cell on the cheapest path; zero at goals/unreachable.
    pub direction: Vec<Vec2>,
}

const NEIGHBOURS: [IVec2; 8] = [
    IVec2::new(1, 0),
    IVec2::new(-1, 0),
    IVec2::new(0, 1),
    IVec2::new(0, -1),
    IVec2::new(1, 1),
    IVec2::new(1, -1),
    IVec2::new(-1, 1),
    IVec2::new(-1, -1),
];

impl FlowField {
    pub fn compute(grid: &dyn CostGrid, goals: &[IVec2]) -> Self {
        let size = grid.size();
        let n = (size.x * size.y) as usize;
        let mut distance = vec![f32::INFINITY; n];
        let mut heap = BinaryHeap::new();
        let idx = |p: IVec2| (p.x as u32 + p.y as u32 * size.x) as usize;
        let inside = |p: IVec2| p.x >= 0 && p.y >= 0 && (p.x as u32) < size.x && (p.y as u32) < size.y;

        for &g in goals.iter().filter(|g| inside(**g)) {
            distance[idx(g)] = 0.0;
            heap.push(Node { cost: 0.0, pos: g });
        }

        // Dijkstra outward from the goals. Edges are traversed in reverse (neighbour -> current),
        // because agents walk toward the goal.
        while let Some(Node { cost, pos }) = heap.pop() {
            if cost > distance[idx(pos)] {
                continue;
            }
            for d in NEIGHBOURS {
                let nb = pos + d;
                if !inside(nb) {
                    continue;
                }
                // No diagonal corner-cutting: both orthogonal steps must be passable.
                if d.x != 0 && d.y != 0 {
                    let a = nb + IVec2::new(-d.x, 0);
                    let b = nb + IVec2::new(0, -d.y);
                    if grid.step_cost(nb, a).is_none() || grid.step_cost(nb, b).is_none() {
                        continue;
                    }
                }
                let Some(step) = grid.step_cost(nb, pos) else { continue };
                let len = if d.x != 0 && d.y != 0 { std::f32::consts::SQRT_2 } else { 1.0 };
                let c = cost + step * len;
                if c < distance[idx(nb)] {
                    distance[idx(nb)] = c;
                    heap.push(Node { cost: c, pos: nb });
                }
            }
        }

        // Direction = toward the cheapest neighbour.
        let mut direction = vec![Vec2::ZERO; n];
        for y in 0..size.y as i32 {
            for x in 0..size.x as i32 {
                let p = IVec2::new(x, y);
                let here = distance[idx(p)];
                if !here.is_finite() || here == 0.0 {
                    continue;
                }
                let mut best = (here, IVec2::ZERO);
                for d in NEIGHBOURS {
                    let nb = p + d;
                    if inside(nb) && distance[idx(nb)] < best.0 && grid.step_cost(p, nb).is_some() {
                        best = (distance[idx(nb)], d);
                    }
                }
                direction[idx(p)] = best.1.as_vec2().normalize_or_zero();
            }
        }

        Self { size, distance, direction }
    }

    pub fn direction_at(&self, cell: IVec2) -> Vec2 {
        self.index(cell).map_or(Vec2::ZERO, |i| self.direction[i])
    }

    pub fn distance_at(&self, cell: IVec2) -> f32 {
        self.index(cell).map_or(f32::INFINITY, |i| self.distance[i])
    }

    fn index(&self, p: IVec2) -> Option<usize> {
        (p.x >= 0 && p.y >= 0 && (p.x as u32) < self.size.x && (p.y as u32) < self.size.y)
            .then(|| (p.x as u32 + p.y as u32 * self.size.x) as usize)
    }
}

/// A* from `start` to any cell within Chebyshev distance `radius` of `target` (radius 0 = the
/// target itself). Returns the cell path including `start`, or `None` if no path was found
/// within `max_expanded` node expansions.
pub fn astar(grid: &dyn CostGrid, start: IVec2, target: IVec2, radius: i32, max_expanded: usize) -> Option<Vec<IVec2>> {
    astar_where(grid, start, target, radius, &|p| (p - target).abs().max_element() <= radius, max_expanded)
}

/// A* to any cell accepted by `is_goal`. `target`/`radius` describe the goal region for the
/// heuristic: every goal cell must lie within Chebyshev `radius` of `target`.
pub fn astar_where(
    grid: &dyn CostGrid,
    start: IVec2,
    target: IVec2,
    radius: i32,
    is_goal: &dyn Fn(IVec2) -> bool,
    max_expanded: usize,
) -> Option<Vec<IVec2>> {
    let size = grid.size();
    let inside = |p: IVec2| p.x >= 0 && p.y >= 0 && (p.x as u32) < size.x && (p.y as u32) < size.y;
    if !inside(start) {
        return None;
    }
    // Octile distance to the goal region; admissible because every step costs >= 1.
    let h = |p: IVec2| {
        let d = ((p - target).abs() - IVec2::splat(radius)).max(IVec2::ZERO);
        let (a, b) = (d.x.max(d.y) as f32, d.x.min(d.y) as f32);
        a + (std::f32::consts::SQRT_2 - 1.0) * b
    };

    let mut g: std::collections::HashMap<IVec2, (f32, IVec2)> = std::collections::HashMap::new();
    let mut open = BinaryHeap::new();
    g.insert(start, (0.0, start));
    open.push(Node { cost: h(start), pos: start });
    let mut expanded = 0;

    while let Some(Node { cost, pos }) = open.pop() {
        let gp = g[&pos].0;
        if cost > gp + h(pos) + 1e-4 {
            continue; // stale entry
        }
        if is_goal(pos) {
            let mut path = vec![pos];
            let mut p = pos;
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
        for d in NEIGHBOURS {
            let nb = pos + d;
            if !inside(nb) {
                continue;
            }
            let diagonal = d.x != 0 && d.y != 0;
            if diagonal
                && (grid.step_cost(pos, pos + IVec2::new(d.x, 0)).is_none()
                    || grid.step_cost(pos, pos + IVec2::new(0, d.y)).is_none())
            {
                continue;
            }
            let Some(step) = grid.step_cost(pos, nb) else { continue };
            let ng = gp + step * if diagonal { std::f32::consts::SQRT_2 } else { 1.0 };
            if g.get(&nb).is_none_or(|&(old, _)| ng < old) {
                g.insert(nb, (ng, pos));
                open.push(Node { cost: ng + h(nb), pos: nb });
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy)]
struct Node {
    cost: f32,
    pos: IVec2,
}

impl PartialEq for Node {
    fn eq(&self, o: &Self) -> bool {
        self.cost == o.cost
    }
}
impl Eq for Node {}
impl PartialOrd for Node {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Node {
    // Reversed: BinaryHeap is a max-heap, we want the cheapest first.
    fn cmp(&self, o: &Self) -> Ordering {
        o.cost.total_cmp(&self.cost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Walls;
    impl CostGrid for Walls {
        fn size(&self) -> UVec2 {
            UVec2::new(10, 10)
        }
        fn step_cost(&self, _from: IVec2, to: IVec2) -> Option<f32> {
            // Wall along x = 5 except a gap at y = 9.
            (to.x != 5 || to.y == 9).then_some(1.0)
        }
    }

    #[test]
    fn routes_around_wall() {
        let f = FlowField::compute(&Walls, &[IVec2::new(9, 0)]);
        assert!(f.distance_at(IVec2::new(0, 0)).is_finite());
        assert!(f.distance_at(IVec2::new(0, 0)) > 18.0, "must detour through the gap");
        assert!(f.direction_at(IVec2::new(4, 0)).y > 0.0, "next to the wall, head toward the gap");
    }

    #[test]
    fn astar_detours_and_stops_near_target() {
        let path = astar(&Walls, IVec2::new(0, 0), IVec2::new(9, 0), 0, 10_000).unwrap();
        assert_eq!(*path.last().unwrap(), IVec2::new(9, 0));
        assert!(path.iter().any(|p| *p == IVec2::new(5, 9)), "goes through the gap");

        let near = astar(&Walls, IVec2::new(0, 0), IVec2::new(4, 4), 1, 10_000).unwrap();
        assert_eq!((*near.last().unwrap() - IVec2::new(4, 4)).abs().max_element(), 1);
    }
}
