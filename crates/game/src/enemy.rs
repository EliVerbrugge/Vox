//! Enemy waves: spawn on a ring around the keep, follow the flow field, dig through walls,
//! attack workers they bump into, and batter the keep.

use std::collections::{BTreeMap, HashMap};

use bevy_ecs::prelude::*;
use vs_combat::{Health, Hostile, Status};
use vs_core::glam::{IVec2, IVec3, Vec2, Vec3};
use vs_core::{Aabb, App, NetId, Plugin, Position, Time, dmath};
use vs_physics::{CharacterBody, PhysicsConfig, move_and_slide};
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelGeometry;

use crate::SimSet;
use crate::keep::Keep;
use crate::nav::Navigation;
use crate::effects::Effects;
use crate::rng::Rng;
use crate::workers::Worker;

#[derive(Component, Debug)]
pub struct Enemy {
    /// Seconds spent pushing against something without making progress.
    stuck: f32,
    attack_cooldown: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum WavePhase {
    /// Time to build before the next wave.
    Intermission { remaining: f32 },
    Spawning { left: u32, timer: f32 },
    Fighting,
    GameOver,
}

#[derive(Resource, Debug)]
pub struct Waves {
    pub wave: u32,
    pub phase: WavePhase,
}

/// Accumulated hits on blocks enemies are digging through.
#[derive(Resource, Default)]
struct BlockDamage(BTreeMap<(i32, i32, i32), u8>);

const SPEED: f32 = 3.0;
const JUMP_SPEED: f32 = 8.5;
pub const ENEMY_HALF: Vec3 = Vec3::new(0.35, 0.8, 0.35);
const ATTACK_INTERVAL: f32 = 0.8;
const KEEP_DAMAGE: f32 = 3.0;
const WORKER_DAMAGE: f32 = 2.0;
const SPAWN_RADIUS: f32 = 105.0;
const FIRST_INTERMISSION: f32 = 480.0;
const INTERMISSION: f32 = 60.0;
const SEPARATION_RADIUS: f32 = 0.9;

pub fn wave_size(wave: u32) -> u32 {
    4 + wave * 4
}

pub fn wave_hp(wave: u32) -> f32 {
    3.0 + wave as f32 * 1.0
}

pub struct EnemyPlugin;

impl Plugin for EnemyPlugin {
    fn build(&self, app: &mut App) {
        app.world.insert_resource(Waves { wave: 0, phase: WavePhase::Intermission { remaining: FIRST_INTERMISSION } });
        app.world.init_resource::<BlockDamage>();
        app.fixed.add_systems((wave_director, enemy_ai).chain().in_set(SimSet::Act));
        app.fixed.add_systems(enemy_deaths.in_set(SimSet::Cleanup));
    }
}

impl Waves {
    /// Skip the rest of the current intermission (e.g. "call wave early").
    pub fn start_now(&mut self) {
        if let WavePhase::Intermission { .. } = self.phase {
            self.phase = WavePhase::Intermission { remaining: 0.0 };
        }
    }
}

fn wave_director(
    mut commands: Commands,
    time: Res<Time>,
    mut waves: ResMut<Waves>,
    keep: Res<Keep>,
    nav: Res<Navigation>,
    mut rng: ResMut<Rng>,
    mut fx: ResMut<Effects>,
    mut ids: ResMut<vs_core::NetIds>,
    enemies: Query<(), With<Enemy>>,
) {
    let dt = time.fixed_dt;
    if keep.destroyed() {
        waves.phase = WavePhase::GameOver;
        return;
    }
    waves.phase = match waves.phase {
        WavePhase::Intermission { remaining } if remaining - dt <= 0.0 => {
            waves.wave += 1;
            log::info!("Wave {} incoming", waves.wave);
            WavePhase::Spawning { left: wave_size(waves.wave), timer: 0.0 }
        }
        WavePhase::Intermission { remaining } => WavePhase::Intermission { remaining: remaining - dt },
        WavePhase::Spawning { left: 0, .. } => WavePhase::Fighting,
        WavePhase::Spawning { left, timer } if timer <= 0.0 => {
            spawn_enemy(&mut commands, &keep, &nav, &mut rng, wave_hp(waves.wave), &mut fx, ids.allocate());
            WavePhase::Spawning { left: left - 1, timer: 0.5 }
        }
        WavePhase::Spawning { left, timer } => WavePhase::Spawning { left, timer: timer - dt },
        WavePhase::Fighting if enemies.is_empty() => WavePhase::Intermission { remaining: INTERMISSION },
        other => other,
    };
}

fn spawn_enemy(commands: &mut Commands, keep: &Keep, nav: &Navigation, rng: &mut Rng, hp: f32, fx: &mut Effects, id: NetId) {
    // Pick a reachable point on a ring around the keep.
    for _ in 0..16 {
        let a = rng.range(0.0, std::f32::consts::TAU);
        let p = keep.center() + Vec3::new(dmath::cos(a), 0.0, dmath::sin(a)) * SPAWN_RADIUS;
        let column = IVec2::new(p.x.floor() as i32, p.z.floor() as i32);
        let Some(pos) = nav.enemy_spawn(column) else { continue };
        commands.spawn(enemy_bundle(id, pos, Health::new(hp)));
        fx.poof(pos + Vec3::Y * 0.8, [0.55, 0.45, 0.5, 1.0]);
        return;
    }
}

/// Everything an enemy entity consists of (also used when loading a save game).
pub(crate) fn enemy_bundle(id: NetId, pos: Vec3, health: Health) -> impl Bundle {
    (
        Enemy { stuck: 0.0, attack_cooldown: 0.0 },
        id,
        Hostile,
        health,
        Status::default(),
        CharacterBody::new(pos, ENEMY_HALF),
        Position(pos),
    )
}

#[allow(clippy::too_many_arguments)]
fn enemy_ai(
    time: Res<Time>,
    physics: Res<PhysicsConfig>,
    nav: Res<Navigation>,
    mut world: ResMut<VoxelWorld>,
    registry: Res<BlockRegistry>,
    mut keep: ResMut<Keep>,
    mut damage: ResMut<BlockDamage>,
    mut q: Query<(&mut Enemy, &mut CharacterBody, &mut Position, &Status, &NetId), Without<Worker>>,
    mut workers: Query<(&Position, &mut Health, Option<&Worker>, &NetId), (With<crate::military::Friendly>, Without<Enemy>)>,
    mut scratch: Local<Vec<Aabb>>,
    mut buckets: Local<HashMap<IVec2, Vec<(NetId, Vec2)>>>,
) {
    let dt = time.fixed_dt;

    // Spatial hash of positions for cheap separation steering (lookups only, order-independent).
    buckets.values_mut().for_each(Vec::clear);
    for (_, body, _, _, id) in &q {
        let p = Vec2::new(body.position.x, body.position.z);
        buckets.entry(p.floor().as_ivec2()).or_default().push((*id, p));
    }
    // Sum separation forces in NetId order, whatever order the query returned them in
    // (float addition isn't associative).
    buckets.values_mut().for_each(|b| b.sort_by_key(|(id, _)| *id));

    let mut digs: Vec<IVec3> = Vec::new();
    for (mut enemy, mut body, mut position, status, _) in &mut q {
        let here = Vec2::new(body.position.x, body.position.z);
        enemy.attack_cooldown -= dt;
        let mut wish = Vec2::ZERO;

        let at_keep = keep.distance_xz(body.position) < 1.2 && (body.position.y - keep.base.y as f32).abs() < 3.0;
        if at_keep {
            if enemy.attack_cooldown <= 0.0 && !keep.destroyed() {
                keep.hp = (keep.hp - KEEP_DAMAGE).max(0.0);
                enemy.attack_cooldown = ATTACK_INTERVAL;
            }
        } else {
            // Hit a worker in reach, otherwise march.
            let center = body.aabb().center();
            // Nearest friendly in reach; ties go to the lowest NetId.
            let victim = workers
                .iter_mut()
                .filter(|(p, h, w, _)| !w.is_some_and(|w| w.sheltered) && !h.dead() && p.0.distance_squared(center) < 1.6 * 1.6)
                .min_by(|a, b| a.0.0.distance_squared(center).total_cmp(&b.0.0.distance_squared(center)).then(a.3.cmp(b.3)));
            if let Some((_, mut h, _, _)) = victim {
                if enemy.attack_cooldown <= 0.0 {
                    h.damage(WORKER_DAMAGE);
                    enemy.attack_cooldown = ATTACK_INTERVAL;
                }
            } else {
                let mut dir = nav.flow_step(body.position).map_or(Vec2::ZERO, |to| Navigation::heading(body.position, to));
                if dir == Vec2::ZERO {
                    let k = keep.center();
                    dir = (Vec2::new(k.x, k.z) - here).normalize_or_zero();
                }
                let mut push = Vec2::ZERO;
                let c = here.floor().as_ivec2();
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        for &(_, o) in buckets.get(&(c + IVec2::new(dx, dz))).map_or(&[][..], Vec::as_slice) {
                            let d = here - o;
                            let len = d.length();
                            if len > 1e-4 && len < SEPARATION_RADIUS {
                                push += d / len * (SEPARATION_RADIUS - len);
                            }
                        }
                    }
                }
                wish = (dir + push * 1.5).normalize_or_zero() * SPEED * status.speed_multiplier();

                // Stuck against a wall: dig through whatever is in the way.
                if enemy.stuck > 0.7 && enemy.attack_cooldown <= 0.0 {
                    let ahead = body.position + Vec3::new(dir.x, 0.0, dir.y) * (ENEMY_HALF.x + 0.45);
                    for dy in [0.5, 1.5] {
                        let v = (ahead + Vec3::Y * dy).floor().as_ivec3();
                        if registry.is_solid(world.get(v)) {
                            digs.push(v);
                            enemy.attack_cooldown = ATTACK_INTERVAL;
                            break;
                        }
                    }
                }
            }
        }

        let before = body.position;
        body.velocity.x = wish.x;
        body.velocity.z = wish.y;
        body.velocity += physics.gravity * dt;
        let geo = VoxelGeometry { world: &world, registry: &registry, passable: &[] };
        let res = move_and_slide(&mut body, dt, &geo, &mut scratch);
        if (res.blocked[0] || res.blocked[2]) && body.grounded && wish != Vec2::ZERO {
            body.velocity.y = JUMP_SPEED;
        }
        let progress = Vec2::new(body.position.x - before.x, body.position.z - before.z).length();
        let expected = wish.length() * dt;
        enemy.stuck = if expected > 0.0 && progress < expected * 0.3 { enemy.stuck + dt } else { 0.0 };
        position.0 = body.aabb().center();
    }

    for v in digs {
        let def = registry.get(world.get(v));
        if def.hardness == 0 {
            continue;
        }
        let hits = damage.0.entry((v.x, v.y, v.z)).or_default();
        *hits += 1;
        if *hits >= def.hardness {
            damage.0.remove(&(v.x, v.y, v.z));
            world.set(v, BlockId::AIR);
        }
    }
}

fn enemy_deaths(
    mut commands: Commands,
    mut stats: ResMut<crate::stats::GameStats>,
    q: Query<(Entity, &Health, &CharacterBody), With<Enemy>>,
) {
    for (e, h, body) in &q {
        if h.dead() || body.position.y < -20.0 {
            if h.dead() {
                stats.enemies_killed += 1;
            }
            commands.entity(e).despawn();
        }
    }
}
