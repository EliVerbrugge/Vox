//! Military units: recruited at the keep with iron + food; they chase and fight enemies in
//! range, and otherwise go where they're ordered.

use bevy_ecs::prelude::*;
use vs_combat::Health;
use vs_core::glam::{Vec2, Vec3};
use vs_core::{Aabb, App, Plugin, Position, Time};
use vs_economy::Cost;
use vs_physics::{CharacterBody, PhysicsConfig, move_and_slide};
use vs_voxel::{BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelGeometry;

use crate::SimSet;
use crate::effects::Effects;
use crate::enemy::Enemy;
use crate::keep::Keep;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::nav::Navigation;
use crate::resources::{FOOD, IRON};
use crate::stats::GameStats;
use crate::world::Blocks;

/// Enemies attack anything with this marker.
#[derive(Component, Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct Friendly;

/// Units the player can select and order around.
#[derive(Component, Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct Selectable;

#[derive(Component, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Soldier {
    #[serde(skip)]
    path: Vec<Vec3>,
    #[serde(skip)]
    attack_cooldown: f32,
    #[serde(skip)]
    calm: f32,
    #[serde(skip)]
    last_hp: f32,
    /// Enemy being fought, if any (for presentation).
    pub engaged: bool,
    /// Defending this spot: fight anything within [`DEFEND_RADIUS`] of it, then return.
    pub guard: Option<Vec3>,
}

impl Soldier {
    /// Walk this path (from a move order); fighting still takes priority when enemies are near.
    /// A move order ends any guard duty.
    pub fn set_path(&mut self, path: Vec<Vec3>) {
        self.path = path;
        self.guard = None;
    }
}

/// How far around its post a defending soldier engages enemies.
pub const DEFEND_RADIUS: f32 = 9.0;

/// Command handler: soldiers walk to `at` and defend it.
pub fn order_defend(world: &mut World, player: PlayerId, units: &[vs_core::NetId], at: vs_core::glam::IVec2) {
    let Some(floor) = world.resource::<Navigation>().surface_at(at) else { return };
    let post = floor.as_vec3() + Vec3::new(0.5, 0.0, 0.5);
    // Walk there like a move order, then take up the post.
    crate::workers::order_move(world, player, units, at);
    let mut q = world.query::<(&vs_core::NetId, &mut Soldier)>();
    for (id, mut s) in q.iter_mut(world) {
        if units.contains(id) {
            s.guard = Some(post);
        }
    }
}

pub const SOLDIER_HP: f32 = 25.0;
pub const SOLDIER_HALF: Vec3 = Vec3::new(0.35, 0.8, 0.35);
const SPEED: f32 = 4.6;
const JUMP_SPEED: f32 = 8.5;
const DAMAGE: f32 = 2.5;
const ATTACK_INTERVAL: f32 = 0.7;
const MELEE_RANGE: f32 = 1.7;
const AGGRO_RANGE: f32 = 10.0;
const HEAL_DELAY: f32 = 8.0;
const HEAL_RATE: f32 = 0.5;

pub fn recruit_cost() -> Cost {
    Cost::of(&[(IRON, 3), (FOOD, 15)])
}

pub struct MilitaryPlugin;

impl Plugin for MilitaryPlugin {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems(soldier_ai.in_set(SimSet::Act));
        app.fixed.add_systems(soldier_deaths.in_set(SimSet::Cleanup));
    }
}

/// Command handler: recruit a soldier at the keep if affordable. The soldier appears once the
/// goods are at the keep (at once if they're in its cellar).
pub fn recruit(world: &mut World, player: PlayerId) {
    if !crate::population::of(world, player).has_room() {
        log::info!("No room for another soldier: build houses");
        return;
    }
    let (site, radius) = crate::storage::keep_site(world, player);
    crate::storage::request(world, player, &recruit_cost(), site, radius, crate::storage::DemandAction::RecruitSoldier);
}

/// Command handler: recruit a soldier at the town center with this id.
pub fn recruit_at(world: &mut World, player: PlayerId, center: vs_core::NetId) {
    let Some((site, radius)) = crate::buildings::town_center_site(world, center) else { return };
    if !crate::population::of(world, player).has_room() {
        return;
    }
    crate::storage::request(world, player, &recruit_cost(), site, radius, crate::storage::DemandAction::RecruitAt(center.0));
}

/// A recruit's goods have arrived at a town center: the soldier steps out of its doorway.
pub fn spawn_recruit_at(world: &mut World, player: PlayerId, center: vs_core::NetId) {
    let Some(near) = crate::buildings::town_center_door(world, center) else { return spawn_recruit(world, player) };
    let ground = world.resource::<Navigation>().ground(near.x, near.z).unwrap_or(near.y as i32) as f32;
    let pos = Vec3::new(near.x, ground + 0.05, near.z);
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    spawn_soldier(world, player, id, pos, SOLDIER_HP);
    world.resource_mut::<Effects>().poof(pos + Vec3::Y * 0.8, [0.75, 0.8, 0.95, 1.0]);
    world.resource_mut::<PerPlayer<GameStats>>()[player].soldiers_recruited += 1;
}

/// A recruit's goods have arrived: the soldier steps out of the keep.
pub fn spawn_recruit(world: &mut World, player: PlayerId) {
    let keep = world.resource::<PerPlayer<Keep>>()[player].clone();
    let tick = world.resource::<Time>().tick;
    let a = (tick % 360) as f32 * 0.53 + 1.0;
    let near = keep.spawn_point(a);
    let ground = world.resource::<Navigation>().ground(near.x, near.z).unwrap_or(near.y as i32) as f32;
    let pos = Vec3::new(near.x, ground + 0.05, near.z);
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    spawn_soldier(world, player, id, pos, SOLDIER_HP);
    world.resource_mut::<Effects>().poof(pos + Vec3::Y * 0.8, [0.75, 0.8, 0.95, 1.0]);
    world.resource_mut::<PerPlayer<GameStats>>()[player].soldiers_recruited += 1;
}

/// A soldier standing at `pos` (recruited, or restored from a save game).
pub(crate) fn spawn_soldier(world: &mut World, owner: PlayerId, id: vs_core::NetId, pos: Vec3, hp: f32) {
    let mut health = Health::new(SOLDIER_HP);
    health.hp = hp.min(SOLDIER_HP);
    world.spawn((
        Soldier { last_hp: health.hp, ..Default::default() },
        id,
        Owner(owner),
        Friendly,
        Selectable,
        CharacterBody::new(pos, SOLDIER_HALF),
        Position(pos),
        health,
    ));
}

#[allow(clippy::too_many_arguments)]
fn soldier_ai(
    time: Res<Time>,
    physics: Res<PhysicsConfig>,
    world: Res<VoxelWorld>,
    reg: Res<BlockRegistry>,
    blocks: Res<Blocks>,
    mut soldiers: Query<(&mut Soldier, &mut CharacterBody, &mut Position, &mut Health), Without<Enemy>>,
    mut enemies: Query<(&Position, &mut Health, &vs_core::NetId), (With<Enemy>, Without<Soldier>)>,
    mut scratch: Local<Vec<Aabb>>,
) {
    let dt = time.fixed_dt;
    for (mut s, mut body, mut position, mut health) in &mut soldiers {
        s.calm = if health.hp < s.last_hp { 0.0 } else { s.calm + dt };
        if s.calm > HEAL_DELAY {
            health.hp = (health.hp + HEAL_RATE * dt).min(health.max);
        }
        s.last_hp = health.hp;
        s.attack_cooldown -= dt;

        let center = body.aabb().center();
        // Guards fight what comes near their post; others what comes near them.
        let guard = s.guard;
        let target = enemies
            .iter_mut()
            .filter(|(_, h, _)| !h.dead())
            .filter(|(p, ..)| match guard {
                Some(post) => Vec2::new(p.0.x - post.x, p.0.z - post.z).length() < DEFEND_RADIUS,
                None => p.0.distance(center) < AGGRO_RANGE,
            })
            .map(|(p, h, id)| (p.0.distance(center), p.0, h, *id))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.3.cmp(&b.3)));

        let here = body.position;
        let mut wish = Vec2::ZERO;
        s.engaged = target.is_some();
        if let Some((dist, at, mut h, _)) = target {
            if dist < MELEE_RANGE {
                if s.attack_cooldown <= 0.0 {
                    h.damage(DAMAGE);
                    s.attack_cooldown = ATTACK_INTERVAL;
                }
            } else {
                wish = Vec2::new(at.x - here.x, at.z - here.z).normalize_or_zero() * SPEED;
            }
        } else {
            while let Some(&wp) = s.path.first() {
                let d = Vec2::new(wp.x - here.x, wp.z - here.z);
                if d.length() < 0.3 || (s.path.len() > 1 && d.length() < 0.6) {
                    s.path.remove(0);
                    continue;
                }
                wish = d.normalize() * SPEED;
                break;
            }
            // Back to the post after a fight (straight there: fights stay close to it).
            if let (true, Some(post)) = (s.path.is_empty(), guard) {
                let d = Vec2::new(post.x - here.x, post.z - here.z);
                if d.length() > 1.0 {
                    wish = d.normalize() * SPEED;
                }
            }
        }

        // In deep water: swim slowly, floating up to the surface.
        let swimming = crate::water::swimming(&world, &reg, &body);
        if swimming {
            wish *= crate::water::SWIM_SPEED;
        }
        body.velocity.x = wish.x;
        body.velocity.z = wish.y;
        body.velocity += physics.gravity * dt;
        if swimming {
            crate::water::float(&mut body, dt);
        }
        let geo = VoxelGeometry { world: &world, registry: &reg, passable: &[blocks.door] };
        let res = move_and_slide(&mut body, dt, &geo, &mut scratch);
        if (res.blocked[0] || res.blocked[2]) && (body.grounded || swimming) && wish != Vec2::ZERO {
            body.velocity.y = JUMP_SPEED;
        }
        position.0 = body.aabb().center();
    }
}

fn soldier_deaths(mut commands: Commands, mut stats: ResMut<PerPlayer<GameStats>>, q: Query<(Entity, &Health, &CharacterBody, &Owner), With<Soldier>>) {
    for (e, h, body, owner) in &q {
        if h.dead() || body.position.y < -20.0 {
            if let Some(s) = stats.get_mut(owner.0) {
                s.soldiers_lost += 1;
            }
            commands.entity(e).despawn();
        }
    }
}
