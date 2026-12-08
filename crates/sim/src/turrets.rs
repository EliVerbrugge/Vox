//! Turret kinds and placement. The turret behaviour itself (targeting, projectiles, effects)
//! lives in `vs-combat`; this module decides what turrets exist and ties them to the voxel world.

use bevy_ecs::prelude::*;
use vs_combat::{Effect, TurretStats};
use vs_core::glam::{IVec3, Vec3};
use vs_core::{App, Plugin};
use vs_economy::Cost;
use vs_voxel::VoxelWorld;

use crate::SimSet;

use crate::resources::{BARS, IRON, STONE, WOOD};
use crate::players::PerPlayer;
use crate::world::Blocks;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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

    /// The standard rules' numbers (the game reads a match's from its `rules::RuleBook`).
    pub fn base_stats(self) -> TurretStats {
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
                // Twice the range of the others (and well beyond archers), a shot every 5 s.
                // (Workshop upgrades still raise it like every turret.)
                range: 36.0,
                fire_interval: 5.0,
                damage: 6.0,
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
    /// Power it needs in the standard rules (the game reads a match's from its `rules::RuleBook`).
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

/// A fortress gun: a heavier version of a turret kind's stats `base` (before workshop
/// upgrades).
pub fn fortress_stats(base: TurretStats) -> TurretStats {
    let mut s = base;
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

/// What a turret can see (`vs_combat::Sightline`): nothing behind the ground. Blocks players
/// built don't block its view (towers fire over their own walls; a rival's wall stops the shot
/// instead, see [`walls_stop_shots`]).
#[derive(bevy_ecs::system::SystemParam)]
pub struct TerrainSight<'w> {
    world: Res<'w, VoxelWorld>,
    registry: Res<'w, vs_voxel::BlockRegistry>,
    blocks: Res<'w, Blocks>,
}

impl vs_combat::Sightline for TerrainSight<'static> {
    fn clear(p: &TerrainSight<'_>, from: Vec3, to: Vec3) -> bool {
        let d = to - from;
        let ground = |v: IVec3| {
            let b = p.world.get(v);
            p.registry.is_solid(b) && !p.blocks.is_player_built(b)
        };
        // (Up to just short of the target: the block it stands in doesn't hide it.)
        vs_voxel::raycast(from, d, (d.length() - 0.8).max(0.0), ground).is_none()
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
        app.fixed.add_systems((walls_stop_shots, destroy_unmounted, remove_orphan_guns).chain().in_set(SimSet::Cleanup));
    }
}

/// Block hits a shot that strikes a wall does, per point of its damage (a sniper's 6: 3 hits).
const WALL_HITS_PER_DAMAGE: f32 = 0.5;

/// Versus matches: a shot fired this tick at a rival (a unit or structure on another side) that
/// has a rival's wall in its way (a block a player built, nearer a rival keep than the shooter's
/// own side's) strikes the wall instead: it takes damage and, hit enough, breaks. The shooter's
/// own walls don't stop shots (towers fire over them; the terrain hides a target from a turret
/// in the first place, see [`TerrainSight`]); nor at the waves.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn walls_stop_shots(
    mut commands: Commands,
    mut world: ResMut<VoxelWorld>,
    reg: Res<vs_voxel::BlockRegistry>,
    blocks: Res<crate::world::Blocks>,
    keeps: Res<PerPlayer<crate::keep::Keep>>,
    config: Res<crate::maps::GameConfig>,
    mut damage: ResMut<crate::enemy::BlockDamage>,
    mut fx: ResMut<crate::effects::Effects>,
    shots: Query<(Entity, &vs_combat::Projectile), Added<vs_combat::Projectile>>,
    teams: Query<&vs_combat::Team>,
) {
    if keeps.len() < 2 {
        return;
    }
    let sides: Vec<(vs_combat::Team, &crate::keep::Keep)> = keeps.iter().filter(|(_, k)| !k.destroyed()).map(|(p, k)| (crate::military::team_of(&config, p), k)).collect();
    // (In a fixed order, so every machine breaks the same blocks.)
    let mut list: Vec<(Entity, Vec3, Vec3, Option<vs_combat::Team>, f32, Option<vs_combat::Team>)> =
        shots.iter().map(|(e, p)| (e, p.origin, p.target_pos, p.team, p.damage, teams.get(p.target).ok().copied())).collect();
    list.sort_by(|a, b| a.1.to_array().map(f32::to_bits).cmp(&b.1.to_array().map(f32::to_bits)).then(a.2.to_array().map(f32::to_bits).cmp(&b.2.to_array().map(f32::to_bits))));
    for (e, from, to, team, dmg, target_team) in list {
        // Only shots at a rival: their target is on a team that isn't the shooter's.
        let (Some(team), Some(them)) = (team, target_team) else { continue };
        if them == team {
            continue;
        }
        let d = to - from;
        let theirs = |p: IVec3| {
            let b = world.get(p);
            if !reg.is_solid(b) || !blocks.is_player_built(b) {
                return false;
            }
            let at = p.as_vec3() + Vec3::splat(0.5);
            let near = |own: bool| sides.iter().filter(|(t, _)| (*t == team) == own).map(|(_, k)| k.distance_xz(at)).fold(f32::MAX, f32::min);
            near(false) < near(true)
        };
        // (Up to just short of the target: a block it stands on or in isn't in the way.)
        let Some(hit) = vs_voxel::raycast(from, d, (d.length() - 0.8).max(0.0), theirs) else { continue };
        commands.entity(e).despawn();
        let wall = hit.voxel;
        fx.arrow(from, wall.as_vec3() + Vec3::splat(0.5));
        let hardness = reg.get(world.get(wall)).hardness;
        if hardness == 0 {
            continue;
        }
        damage.hit(wall, (dmg * WALL_HITS_PER_DAMAGE).ceil().max(1.0) as u8);
        if damage.hits(wall) >= hardness {
            damage.clear(wall);
            world.set(wall, vs_voxel::BlockId::AIR);
        }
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
pub fn repair(world: &mut World, player: crate::players::PlayerId, id: vs_core::NetId) -> crate::commands::Outcome {
    use crate::commands::{RefusalCode, refuse};
    let Some((e, b)) = crate::buildings::find(world, id) else { return refuse(RefusalCode::NotFound, "That building isn't there any more") };
    let Some(mount) = world.get::<TurretMount>(e).copied() else { return refuse(RefusalCode::Invalid, "Only turrets are repaired") };
    let health = health(&mount, world.resource::<crate::enemy::BlockDamage>(), world.resource::<vs_voxel::BlockRegistry>(), world.resource::<Blocks>());
    let pending = {
        let mut q = world.query::<&crate::storage::Demand>();
        q.iter(world).any(|d| d.action == crate::storage::DemandAction::Repair(id.0))
    };
    if health >= 1.0 {
        return refuse(RefusalCode::NothingToDo, "It isn't damaged");
    }
    if pending {
        return refuse(RefusalCode::Busy, "Its repair is already on the way");
    }
    let cost = repair_cost(health);
    crate::storage::request_or_refuse(world, player, &cost, b.origin, 2, crate::storage::DemandAction::Repair(id.0))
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
pub fn rebuild(world: &mut World, player: crate::players::PlayerId, id: vs_core::NetId) -> crate::commands::Outcome {
    use crate::commands::{RefusalCode, refuse};
    let Some((e, b)) = crate::buildings::find(world, id) else { return refuse(RefusalCode::NotFound, "That building isn't there any more") };
    if world.get::<Ruin>(e).is_none() {
        return refuse(RefusalCode::NothingToDo, "It isn't a ruin");
    }
    let kind = b.kind;
    let cost = b.cost(world.resource::<crate::rules::RuleBook>());
    crate::storage::afford(world, player, &cost)?;
    world.entity_mut(e).remove::<Ruin>();
    let group = world.resource_mut::<crate::players::PerPlayer<crate::orders::Orders>>()[player].create(format!("Rebuild {}", kind.name().to_lowercase()), 0);
    let (site, radius) = crate::buildings::supply_site(world, player, kind, b.origin);
    crate::storage::request_in(world, player, &cost, site, radius, crate::storage::DemandAction::Building(id.0), Some(group));
    Ok(())
}
