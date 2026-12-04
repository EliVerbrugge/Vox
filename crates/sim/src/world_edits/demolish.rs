//! Taking buildings down: destroyed buildings are dug out by workers, paying three quarters of
//! their cost back as the blocks come out; unfinished blueprints are cancelled, the unbuilt part
//! refunded at once.

use bevy_ecs::prelude::*;
use vs_core::NetId;
use vs_core::glam::IVec3;
use vs_economy::{ResourceId, Stock};
use vs_voxel::{BlockId, VoxelWorld};

use crate::buildings::{Building, BuildingKind, find, supply_site};
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::turrets::TurretKind;
use crate::workers::{Jobs, WorkJob};
use crate::world::Blocks;

/// Share of a finished building's cost (and of its upgrade) given back when it's destroyed.
pub const DESTROY_REFUND_PERCENT: u32 = 75;

/// A building being taken down: its blocks are dug out (yielding nothing) and what it's worth
/// comes back as they go: three quarters of what it cost when it's destroyed (its upgrade too;
/// of a ruin, of the share still standing), all of what was built when a blueprint is cancelled.
#[derive(Component, Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Demolishing {
    /// 75% of the cost, scaled by the standing share.
    pub basis: Stock,
    /// Standing blocks when the job started.
    pub total: u32,
    /// Already refunded.
    pub paid: Stock,
}

/// Command handler: take a building down. Finished ones are deconstructed by workers (block
/// refunds); unfinished blueprints are cancelled (unbuilt part refunded).
pub fn destroy(world: &mut World, id: NetId) -> crate::commands::Outcome {
    let Some((e, b)) = find(world, id) else { return crate::commands::refuse(crate::commands::RefusalCode::NotFound, "That building isn't there any more") };
    let owner = world.get::<Owner>(e).map_or(PlayerId(0), |o| o.0);
    if b.kind == BuildingKind::Turret(TurretKind::Naval) {
        // Nobody can reach a raft to take it apart: it's towed back to the dock at once, and
        // its materials go back into storage.
        let (water, mut vw) = (world.resource::<Blocks>().water, world.resource_mut::<VoxelWorld>());
        for &(p, blk) in &b.blocks {
            if vw.get(p) == blk {
                vw.set(p, if p.y == b.origin.y { water } else { BlockId::AIR });
            }
        }
        world.despawn(e);
        if b.complete {
            let (site, _) = supply_site(world, owner, b.kind, b.origin);
            for &(r, n) in &b.cost(world.resource::<crate::rules::RuleBook>()).0 {
                crate::storage::refund(world, owner, site.as_vec3(), r, n * crate::world_edits::DESTROY_REFUND_PERCENT / 100);
            }
        }
        return Ok(());
    }
    let cells: Vec<IVec3> = b.blocks.iter().map(|(p, _)| *p).collect();
    crate::world_edits::cancel_blocks(world, owner, &cells);
    // Still waiting for its materials: the delivery goes too (what was brought comes back),
    // and with it the blueprint.
    if !b.complete && !b.supplied {
        let mut q = world.query::<(&crate::storage::Demand, &NetId)>();
        let waiting: Vec<NetId> = q.iter(world).filter(|(d, _)| d.action == crate::storage::DemandAction::Building(id.0)).map(|(_, n)| *n).collect();
        for d in waiting {
            crate::storage::cancel_demand(world, d);
        }
    }
    let ruined = world.get::<crate::turrets::Ruin>(e).is_some();
    if b.complete || ruined {
        // Taken down by workers: its built blocks dug out (they give nothing back of their own);
        // three quarters of what it cost (its upgrade too; of a ruin, of the share of it still
        // standing) comes back as they go (see `Demolishing`).
        let blocks = *world.resource::<Blocks>();
        let total = b.blocks.len().max(1) as u32;
        let standing: Vec<IVec3> = {
            let vw = world.resource::<VoxelWorld>();
            b.blocks.iter().filter(|(p, blk)| vw.get(*p) == *blk && blocks.is_player_built(*blk)).map(|(p, _)| *p).collect()
        };
        let mut cost = vs_economy::Stock::default();
        cost.add_cost(&b.cost(world.resource::<crate::rules::RuleBook>()));
        if b.upgraded
            && let Some(up) = b.kind.upgrade_cost()
        {
            cost.add_cost(&up);
        }
        let part = if ruined { standing.len() as u32 } else { total };
        let mut basis = vs_economy::Stock::default();
        for (r, _) in crate::resources::ALL {
            basis.add(r, cost.get(r) * crate::world_edits::DESTROY_REFUND_PERCENT / 100 * part / total);
        }
        world.entity_mut(e).insert(Demolishing { basis, total: standing.len() as u32, paid: vs_economy::Stock::default() });
        crate::world_edits::dig_blocks(world, owner, &format!("Take down {}", b.kind.name()), standing);
    }
    Ok(())
}

/// Pays the demolition refund out a little as each block comes out (the blocks themselves yield
/// nothing, so workers don't carry the material home), then, once its blocks are all gone,
/// returns what was stored in it and despawns it. If the take-down is called off (its order
/// cancelled) it stays as it is, keeping what was paid.
pub(crate) fn demolish_system(
    mut commands: Commands,
    world: Res<VoxelWorld>,
    blocks: Res<Blocks>,
    jobs: Res<PerPlayer<Jobs>>,
    mut q: Query<(Entity, &mut Demolishing, &Building, &Owner, Option<&crate::storage::Store>)>,
) {
    for (e, mut d, b, owner, store) in &mut q {
        let vw = &world;
        let remaining = b
            .blocks
            .iter()
            .filter(|(p, blk)| vw.get(*p) == *blk && blocks.is_player_built(*blk))
            .count() as u32;
        let dug = d.total.saturating_sub(remaining);
        let owner = owner.0;
        let mut refund: Vec<(ResourceId, u32)> = Vec::new();
        for &(r, _) in &crate::resources::ALL {
            let target = d.basis.get(r) * dug / d.total.max(1);
            let delta = target.saturating_sub(d.paid.get(r));
            if delta > 0 {
                refund.push((r, delta));
            }
        }
        if !refund.is_empty() {
            let at = b.center();
            for &(r, n) in &refund {
                d.paid.add(r, n);
            }
            commands.queue(move |world: &mut World| {
                for (r, n) in refund {
                    crate::storage::refund(world, owner, at, r, n);
                }
            });
        }
        if remaining == 0 {
            commands.entity(e).despawn();
            if let Some(items) = store.map(|s| s.items.clone()) {
                let at = b.center();
                commands.queue(move |world: &mut World| {
                    for (r, _) in crate::resources::ALL {
                        let n = items.get(r);
                        if n > 0 {
                            crate::storage::refund(world, owner, at, r, n);
                        }
                    }
                });
            }
        } else {
            let cells: std::collections::BTreeSet<(i32, i32, i32)> = b.blocks.iter().map(|(p, _)| (p.x, p.y, p.z)).collect();
            let digging = jobs[owner].board.contains_where(|j| matches!(j, WorkJob::Dig(p) if cells.contains(&(p.x, p.y, p.z))));
            if !digging {
                commands.entity(e).remove::<Demolishing>();
            }
        }
    }
}

