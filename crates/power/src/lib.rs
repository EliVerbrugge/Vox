//! Power networks.
//!
//! Every entity with a [`PowerNode`] and a [`Position`] takes part. Two nodes are connected when
//! either one's `radius` reaches the other; connected nodes form a network that pools its
//! production. Consumers in a network are switched on one by one (in a deterministic order) while
//! supply lasts. The result is written to each node's [`Powered`] component and summarised in
//! [`PowerStats`].
//!
//! The solver runs in [`PowerSet`] in the fixed schedule; order systems that read [`Powered`]
//! after it.

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin, Position};

#[derive(Component, Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PowerNode {
    /// Units produced (e.g. a windmill).
    pub produce: f32,
    /// Units needed to run (e.g. a turret).
    pub consume: f32,
    /// Connection reach, in world units.
    pub radius: f32,
}

/// Written by the solver: whether this consumer gets its full demand. Producers are always on.
#[derive(Component, Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Powered(pub bool);

#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PowerStats {
    pub supply: f32,
    pub demand: f32,
    /// Demand that couldn't be met (summed over all networks).
    pub unmet: f32,
    pub networks: u32,
}

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PowerSet;

pub struct PowerPlugin;

impl Plugin for PowerPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<PowerStats>();
        app.fixed.add_systems(solve_power.in_set(PowerSet));
    }
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// Solve networks for a list of nodes. Returns, per node, whether it is powered.
pub fn solve(nodes: &[(vs_core::glam::Vec3, PowerNode)]) -> (Vec<bool>, PowerStats) {
    let n = nodes.len();
    let mut parent: Vec<usize> = (0..n).collect();
    for i in 0..n {
        for j in i + 1..n {
            let reach = nodes[i].1.radius.max(nodes[j].1.radius);
            if nodes[i].0.distance_squared(nodes[j].0) <= reach * reach {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                if a != b {
                    parent[a.max(b)] = a.min(b);
                }
            }
        }
    }

    let roots: Vec<usize> = (0..n).map(|i| find(&mut parent, i)).collect();
    let mut supply = vec![0.0f32; n];
    for (i, (_, node)) in nodes.iter().enumerate() {
        supply[roots[i]] += node.produce;
    }

    let mut stats = PowerStats::default();
    let mut on = vec![false; n];
    for (i, (_, node)) in nodes.iter().enumerate() {
        stats.supply += node.produce;
        stats.demand += node.consume;
        if roots[i] == i {
            stats.networks += 1;
        }
        if node.consume <= 0.0 {
            on[i] = true;
            continue;
        }
        // Earlier nodes get served first.
        let pool = &mut supply[roots[i]];
        if *pool + 1e-4 >= node.consume {
            *pool -= node.consume;
            on[i] = true;
        } else {
            stats.unmet += node.consume;
        }
    }
    (on, stats)
}

fn solve_power(mut stats: ResMut<PowerStats>, mut q: Query<(Entity, &PowerNode, &Position, Option<&mut Powered>)>) {
    // Sort by entity so the result doesn't depend on archetype layout.
    let mut items: Vec<(Entity, vs_core::glam::Vec3, PowerNode)> = q.iter().map(|(e, n, p, _)| (e, p.0, *n)).collect();
    items.sort_by_key(|(e, _, _)| e.to_bits());
    let nodes: Vec<_> = items.iter().map(|(_, p, n)| (*p, *n)).collect();
    let (on, s) = solve(&nodes);
    *stats = s;
    for ((e, _, _), powered) in items.iter().zip(on) {
        if let Ok((_, _, _, Some(mut p))) = q.get_mut(*e)
            && p.0 != powered {
                p.0 = powered;
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vs_core::glam::Vec3;

    fn producer(x: f32) -> (Vec3, PowerNode) {
        (Vec3::new(x, 0.0, 0.0), PowerNode { produce: 5.0, consume: 0.0, radius: 10.0 })
    }
    fn consumer(x: f32, need: f32) -> (Vec3, PowerNode) {
        (Vec3::new(x, 0.0, 0.0), PowerNode { produce: 0.0, consume: need, radius: 0.0 })
    }

    #[test]
    fn range_and_supply_decide_who_runs() {
        let nodes = [producer(0.0), consumer(5.0, 3.0), consumer(8.0, 3.0), consumer(50.0, 1.0)];
        let (on, stats) = solve(&nodes);
        assert_eq!(on, vec![true, true, false, false], "second consumer exceeds supply; far one is disconnected");
        assert_eq!(stats.networks, 2);
        assert_eq!(stats.unmet, 4.0);
    }

    #[test]
    fn producers_chain_into_one_network() {
        let nodes = [producer(0.0), producer(9.0), consumer(17.0, 8.0)];
        let (on, stats) = solve(&nodes);
        assert!(on[2], "two chained windmills (10 supply) run an 8-unit consumer at the far end");
        assert_eq!(stats.networks, 1);
    }
}
