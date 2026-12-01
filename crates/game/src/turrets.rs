//! Turret kinds and placement. The turret behaviour itself (targeting, projectiles, effects)
//! lives in `vs-combat`; this module decides what turrets exist and ties them to the voxel world.

use bevy_ecs::prelude::*;
use vs_combat::{Effect, TurretStats};
use vs_core::glam::IVec3;
use vs_core::{App, Plugin};
use vs_economy::Cost;
use vs_voxel::VoxelWorld;

use crate::SimSet;

use crate::resources::{BARS, IRON, STONE, WOOD};
use crate::world::Blocks;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TurretKind {
    /// Fast single-target bolts that slow.
    Frost,
    /// Slow, heavy shots that splash and poison.
    Blast,
    /// Very long range, very slow, heavy single shots.
    Sniper,
    /// The basic turret: hand-cranked, so it needs no power, but it fires slowly.
    Bolt,
    /// A deck gun on a raft, moored near a dock: guards the water and the shore. Crewed, so it
    /// needs no power.
    Naval,
}

impl TurretKind {
    pub const ALL: [TurretKind; 5] = [TurretKind::Bolt, TurretKind::Frost, TurretKind::Blast, TurretKind::Sniper, TurretKind::Naval];

    pub fn name(self) -> &'static str {
        match self {
            TurretKind::Frost => "Frost turret",
            TurretKind::Blast => "Blast turret",
            TurretKind::Sniper => "Sniper tower",
            TurretKind::Bolt => "Bolt turret",
            TurretKind::Naval => "Naval turret",
        }
    }

    pub fn cost(self) -> Cost {
        match self {
            TurretKind::Frost => Cost::of(&[(STONE, 10), (WOOD, 10)]),
            // (Its shells need forged metal: keep level 4 and a blacksmith.)
            TurretKind::Blast => Cost::of(&[(STONE, 12), (WOOD, 10), (IRON, 2), (BARS, 3)]),
            TurretKind::Sniper => Cost::of(&[(STONE, 15), (WOOD, 10), (IRON, 4)]),
            TurretKind::Bolt => Cost::of(&[(STONE, 8), (WOOD, 8)]),
            TurretKind::Naval => Cost::of(&[(WOOD, 16), (STONE, 6), (IRON, 3)]),
        }
    }

    pub fn stats(self) -> TurretStats {
        match self {
            TurretKind::Frost => TurretStats {
                range: 14.0,
                fire_interval: 0.6,
                damage: 1.0,
                projectile_speed: 40.0,
                aoe_radius: 0.0,
                effects: vec![Effect::Slow { factor: 0.45, secs: 2.0 }],
            },
            TurretKind::Blast => TurretStats {
                range: 18.0,
                fire_interval: 2.2,
                damage: 2.0,
                projectile_speed: 22.0,
                aoe_radius: 3.0,
                effects: vec![Effect::Poison { dps: 0.6, secs: 3.0 }],
            },
            TurretKind::Sniper => TurretStats {
                // Nearly three times the range of the others (and well beyond archers), a shot
                // every 4.5 s.
                range: 50.0,
                fire_interval: 4.5,
                damage: 9.0,
                projectile_speed: 90.0,
                aoe_radius: 0.0,
                effects: Vec::new(),
            },
            TurretKind::Bolt => TurretStats {
                // A crossbow someone winds by hand: a bolt every 1.6 s.
                range: 13.0,
                fire_interval: 1.6,
                damage: 1.5,
                projectile_speed: 36.0,
                aoe_radius: 0.0,
                effects: Vec::new(),
            },
            TurretKind::Naval => TurretStats {
                // A deck gun: longer reach over open water than a bolt turret, a heavy ball every
                // 1.4 s with a little splash.
                range: 17.0,
                fire_interval: 1.4,
                damage: 2.2,
                projectile_speed: 30.0,
                aoe_radius: 1.5,
                effects: Vec::new(),
            },
        }
    }

    /// Power the turret needs to fire (0 = none). Only the bolt turret runs without.
    pub fn power_need(self) -> f32 {
        match self {
            TurretKind::Bolt | TurretKind::Naval => 0.0,
            TurretKind::Frost => 2.0,
            TurretKind::Blast | TurretKind::Sniper => 3.0,
        }
    }

    pub fn color(self) -> [f32; 4] {
        match self {
            TurretKind::Frost => [0.55, 0.85, 1.0, 1.0],
            TurretKind::Blast => [1.0, 0.55, 0.25, 1.0],
            TurretKind::Sniper => [0.42, 0.52, 0.32, 1.0],
            TurretKind::Bolt => [0.62, 0.45, 0.28, 1.0],
            TurretKind::Naval => [0.25, 0.45, 0.62, 1.0],
        }
    }
}

/// The guns on a fortress's four towers, in corner order.
pub const FORTRESS_GUNS: [TurretKind; 4] = [TurretKind::Bolt, TurretKind::Frost, TurretKind::Blast, TurretKind::Sniper];

/// A fortress gun: a heavier version of a turret kind (before workshop upgrades).
pub fn fortress_stats(kind: TurretKind) -> TurretStats {
    let mut s = kind.stats();
    s.damage *= 1.75;
    s.range *= 1.25;
    s.fire_interval *= 0.75;
    s.aoe_radius *= 1.3;
    s
}

/// One of a fortress's guns (its own entity, on a corner tower). It goes when the fortress
/// does.
#[derive(Component, Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FortressGun {
    pub kind: TurretKind,
}

/// Guns whose fortress is gone, ruined or unfinished go too.
fn remove_orphan_guns(mut commands: Commands, guns: Query<(Entity, &vs_core::NetId), With<FortressGun>>, forts: Query<&crate::buildings::Building>) {
    let live: std::collections::BTreeSet<vs_core::NetId> = forts.iter().filter(|b| b.complete).flat_map(|b| b.guns.iter().copied()).collect();
    for (e, id) in &guns {
        if !live.contains(id) {
            commands.entity(e).despawn();
        }
    }
}

/// The pillar a turret stands on. If enemies break it, the turret is destroyed.
#[derive(Component, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TurretMount {
    pub kind: TurretKind,
    pub blocks: [IVec3; 2],
}

pub struct TurretsPlugin;

impl Plugin for TurretsPlugin {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems((destroy_unmounted, remove_orphan_guns).in_set(SimSet::Cleanup));
    }
}

/// A turret whose pillar was broken. Its blueprint stays, so it can be rebuilt (or cleared).
#[derive(Component, Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct Ruin;

/// A turret whose pillar lost a block falls: it becomes a ruin (its blueprint, waiting for the
/// player to rebuild or clear it).
fn destroy_unmounted(
    mut commands: Commands,
    world: Res<VoxelWorld>,
    blocks: Res<Blocks>,
    mut q: Query<(Entity, &TurretMount, Option<&mut crate::buildings::Building>)>,
) {
    for (e, m, building) in &mut q {
        if m.blocks.iter().all(|&p| world.get(p) == blocks.turret_base) {
            continue;
        }
        match building {
            Some(mut b) => {
                b.complete = false;
                b.supplied = false;
                commands
                    .entity(e)
                    .remove::<(vs_combat::Turret, TurretMount, vs_power::PowerNode, vs_power::Powered)>()
                    .insert(Ruin);
            }
            None => {
                commands.entity(e).despawn();
            }
        }
    }
}

/// How sound a turret's pillar is, 0 to 1 (enemies batter it block by block).
pub fn health(mount: &TurretMount, damage: &crate::enemy::BlockDamage, registry: &vs_voxel::BlockRegistry, blocks: &Blocks) -> f32 {
    let full = registry.get(blocks.turret_base).hardness.max(1) as f32;
    let left: f32 = mount.blocks.iter().map(|&p| (full - damage.hits(p) as f32).max(0.0)).sum();
    left / (full * mount.blocks.len() as f32)
}

/// Stone it takes to repair a turret at `health`.
pub fn repair_cost(health: f32) -> Cost {
    Cost::of(&[(STONE, ((1.0 - health) * 6.0).ceil().max(1.0) as u32)])
}

/// Command handler: workers bring stone to the turret; then its damage is gone.
pub fn repair(world: &mut World, player: crate::players::PlayerId, id: vs_core::NetId) {
    let Some((e, b)) = crate::buildings::find(world, id) else { return };
    let Some(mount) = world.get::<TurretMount>(e).copied() else { return };
    let health = health(&mount, world.resource::<crate::enemy::BlockDamage>(), world.resource::<vs_voxel::BlockRegistry>(), world.resource::<Blocks>());
    let pending = {
        let mut q = world.query::<&crate::storage::Demand>();
        q.iter(world).any(|d| d.action == crate::storage::DemandAction::Repair(id.0))
    };
    if health >= 1.0 || pending {
        return;
    }
    let cost = repair_cost(health);
    crate::storage::request(world, player, &cost, b.origin, 2, crate::storage::DemandAction::Repair(id.0));
}

/// The stone for a repair arrived.
pub fn repaired(world: &mut World, id: vs_core::NetId) {
    let Some((e, _)) = crate::buildings::find(world, id) else { return };
    let Some(mount) = world.get::<TurretMount>(e).copied() else { return };
    let mut damage = world.resource_mut::<crate::enemy::BlockDamage>();
    for p in mount.blocks {
        damage.clear(p);
    }
}

/// Command handler: rebuild a ruined turret, like a new blueprint (its materials are brought,
/// then the missing blocks built).
pub fn rebuild(world: &mut World, player: crate::players::PlayerId, id: vs_core::NetId) {
    let Some((e, b)) = crate::buildings::find(world, id) else { return };
    if world.get::<Ruin>(e).is_none() {
        return;
    }
    let kind = b.kind;
    if !world.resource::<crate::players::PerPlayer<crate::resources::Stockpile>>()[player].0.can_afford(&kind.cost()) {
        return;
    }
    world.entity_mut(e).remove::<Ruin>();
    let group = world.resource_mut::<crate::players::PerPlayer<crate::orders::Orders>>()[player].create(format!("Rebuild {}", kind.name().to_lowercase()), 0);
    let (site, radius) = crate::buildings::supply_site(world, player, kind, b.origin);
    crate::storage::request_in(world, player, &kind.cost(), site, radius, crate::storage::DemandAction::Building(id.0), Some(group));
}
