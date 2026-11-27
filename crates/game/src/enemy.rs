use std::collections::HashMap;

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, Mat4, Vec2, Vec3};
use vs_core::{Aabb, App, Input, Key, Plugin, Time};
use vs_physics::{CharacterBody, PhysicsConfig, move_and_slide};
use vs_render::{Instance, MeshData, MeshId, RenderQueue};
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelGeometry;

use crate::base::Base;
use crate::nav::Navigation;
use crate::rng::Rng;

#[derive(Component, Debug)]
pub struct Enemy {
    pub hp: f32,
    /// Seconds spent pushing against something without making progress.
    stuck: f32,
    attack_cooldown: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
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
struct BlockDamage(HashMap<IVec3, u8>);

#[derive(Resource)]
struct EnemyMesh(MeshId);

const SPEED: f32 = 3.2;
const JUMP_SPEED: f32 = 8.5;
const HP: f32 = 3.0;
const HALF: Vec3 = Vec3::new(0.35, 0.8, 0.35);
const ATTACK_INTERVAL: f32 = 0.8;
const BASE_DAMAGE: f32 = 4.0;
const SPAWN_RADIUS: f32 = 95.0;
const FIRST_INTERMISSION: f32 = 20.0;
const INTERMISSION: f32 = 12.0;
const SEPARATION_RADIUS: f32 = 0.9;

pub fn wave_size(wave: u32) -> u32 {
    6 + wave * 5
}

pub struct EnemyPlugin;

impl Plugin for EnemyPlugin {
    fn build(&self, app: &mut App) {
        app.world.insert_resource(Waves { wave: 0, phase: WavePhase::Intermission { remaining: FIRST_INTERMISSION } });
        app.world.init_resource::<BlockDamage>();
        let mut rq = app.world.resource_mut::<RenderQueue>();
        let mesh = rq.alloc_mesh();
        rq.upload(mesh, MeshData::cube([200, 60, 50, 255]));
        app.world.insert_resource(EnemyMesh(mesh));

        app.fixed.add_systems((wave_director, enemy_ai, enemy_deaths).chain());
        app.frame.add_systems((draw_enemies, restart_on_r));
    }
}

#[allow(clippy::too_many_arguments)]
fn wave_director(
    mut commands: Commands,
    time: Res<Time>,
    mut waves: ResMut<Waves>,
    base: Res<Base>,
    nav: Res<Navigation>,
    mut rng: ResMut<Rng>,
    enemies: Query<(), With<Enemy>>,
) {
    let dt = time.fixed_dt;
    if base.destroyed() {
        waves.phase = WavePhase::GameOver;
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
            spawn_enemy(&mut commands, &base, &nav, &mut rng);
            WavePhase::Spawning { left: left - 1, timer: 0.35 }
        }
        WavePhase::Spawning { left, timer } => WavePhase::Spawning { left, timer: timer - dt },
        WavePhase::Fighting if enemies.is_empty() => WavePhase::Intermission { remaining: INTERMISSION },
        other => other,
    };
}

fn spawn_enemy(commands: &mut Commands, base: &Base, nav: &Navigation, rng: &mut Rng) {
    // Pick a reachable point on a ring around the base.
    for _ in 0..16 {
        let a = rng.range(0.0, std::f32::consts::TAU);
        let p = base.center() + Vec3::new(a.cos(), 0.0, a.sin()) * SPAWN_RADIUS;
        let cell = nav.grid.world_to_cell(p.x, p.z);
        if !nav.field.distance_at(cell).is_finite() {
            continue;
        }
        let Some(surface) = nav.grid.surface(cell) else { continue };
        let pos = surface.as_vec3() + Vec3::new(0.5, 0.1, 0.5);
        commands.spawn((Enemy { hp: HP, stuck: 0.0, attack_cooldown: 0.0 }, CharacterBody::new(pos, HALF)));
        return;
    }
}

#[allow(clippy::too_many_arguments)]
fn enemy_ai(
    time: Res<Time>,
    physics: Res<PhysicsConfig>,
    nav: Res<Navigation>,
    mut world: ResMut<VoxelWorld>,
    registry: Res<BlockRegistry>,
    mut base: ResMut<Base>,
    mut damage: ResMut<BlockDamage>,
    mut q: Query<(&mut Enemy, &mut CharacterBody)>,
    mut scratch: Local<Vec<Aabb>>,
    mut buckets: Local<HashMap<IVec2, Vec<Vec2>>>,
) {
    let dt = time.fixed_dt;

    // Spatial hash of positions for cheap separation steering.
    buckets.values_mut().for_each(Vec::clear);
    for (_, body) in &q {
        let p = Vec2::new(body.position.x, body.position.z);
        buckets.entry(p.floor().as_ivec2()).or_default().push(p);
    }

    let mut digs: Vec<IVec3> = Vec::new();
    for (mut enemy, mut body) in &mut q {
        let here = Vec2::new(body.position.x, body.position.z);
        let to_base = Vec2::new(base.center().x, base.center().z) - here;
        enemy.attack_cooldown -= dt;

        // Attack the base when adjacent.
        if to_base.length() < 1.6 && (body.position.y - base.block.y as f32).abs() < 2.5 {
            if enemy.attack_cooldown <= 0.0 && !base.destroyed() {
                base.hp = (base.hp - BASE_DAMAGE).max(0.0);
                enemy.attack_cooldown = ATTACK_INTERVAL;
            }
            body.velocity.x = 0.0;
            body.velocity.z = 0.0;
        } else {
            let cell = nav.grid.world_to_cell(body.position.x, body.position.z);
            let mut dir = nav.field.direction_at(cell);
            if dir == Vec2::ZERO {
                dir = to_base.normalize_or_zero();
            }
            // Separation from neighbours.
            let mut push = Vec2::ZERO;
            let c = here.floor().as_ivec2();
            for dz in -1..=1 {
                for dx in -1..=1 {
                    for &o in buckets.get(&(c + IVec2::new(dx, dz))).map_or(&[][..], Vec::as_slice) {
                        let d = here - o;
                        let len = d.length();
                        if len > 1e-4 && len < SEPARATION_RADIUS {
                            push += d / len * (SEPARATION_RADIUS - len);
                        }
                    }
                }
            }
            let wish = (dir + push * 1.5).normalize_or_zero() * SPEED;
            body.velocity.x = wish.x;
            body.velocity.z = wish.y;

            let before = body.position;
            body.velocity += physics.gravity * dt;
            let geo = VoxelGeometry { world: &world, registry: &registry };
            let res = move_and_slide(&mut body, dt, &geo, &mut scratch);
            let blocked = res.blocked[0] || res.blocked[2];
            if blocked && body.grounded {
                body.velocity.y = JUMP_SPEED;
            }
            let progress = (body.position - before).length();
            enemy.stuck = if progress < SPEED * dt * 0.3 { enemy.stuck + dt } else { 0.0 };

            // Still stuck after jumping: dig through whatever is in the way.
            if enemy.stuck > 0.7 && enemy.attack_cooldown <= 0.0 {
                let ahead = body.position + Vec3::new(dir.x, 0.0, dir.y) * (HALF.x + 0.4);
                for dy in [0.5, 1.5] {
                    let v = (ahead + Vec3::Y * dy).floor().as_ivec3();
                    if registry.is_solid(world.get(v)) {
                        digs.push(v);
                        enemy.attack_cooldown = ATTACK_INTERVAL;
                        break;
                    }
                }
            }
            continue;
        }
        // Standing still at the base: still apply gravity.
        body.velocity += physics.gravity * dt;
        let geo = VoxelGeometry { world: &world, registry: &registry };
        move_and_slide(&mut body, dt, &geo, &mut scratch);
    }

    for v in digs {
        let def = registry.get(world.get(v));
        if def.hardness == 0 {
            continue;
        }
        let hits = damage.0.entry(v).or_default();
        *hits += 1;
        if *hits >= def.hardness {
            damage.0.remove(&v);
            world.set(v, BlockId::AIR);
        }
    }
}

fn enemy_deaths(mut commands: Commands, q: Query<(Entity, &Enemy, &CharacterBody)>) {
    for (e, enemy, body) in &q {
        if enemy.hp <= 0.0 || body.position.y < -20.0 {
            commands.entity(e).despawn();
        }
    }
}

fn draw_enemies(mesh: Res<EnemyMesh>, mut rq: ResMut<RenderQueue>, q: Query<(&Enemy, &CharacterBody)>) {
    for (enemy, body) in &q {
        let flash = if enemy.hp < HP { 0.6 + 0.4 * (enemy.hp / HP) } else { 1.0 };
        let model = Mat4::from_scale_rotation_translation(HALF * 2.0, Default::default(), body.aabb().center());
        rq.draw(mesh.0, Instance::new(model, [1.0, flash, flash, 1.0]));
    }
}

fn restart_on_r(
    mut commands: Commands,
    input: Res<Input>,
    mut waves: ResMut<Waves>,
    mut base: ResMut<Base>,
    q: Query<Entity, With<Enemy>>,
) {
    if waves.phase == WavePhase::GameOver && input.key_pressed(Key::Other(u32::from(b'R'))) {
        q.iter().for_each(|e| commands.entity(e).despawn());
        base.hp = base.max_hp;
        *waves = Waves { wave: 0, phase: WavePhase::Intermission { remaining: FIRST_INTERMISSION } };
    }
}

/// Ray vs box slab test; returns the entry distance.
pub fn ray_aabb(origin: Vec3, dir: Vec3, b: &Aabb) -> Option<f32> {
    let inv = dir.recip();
    let t1 = (b.min - origin) * inv;
    let t2 = (b.max - origin) * inv;
    let tmin = t1.min(t2).max_element();
    let tmax = t1.max(t2).min_element();
    (tmax >= tmin.max(0.0)).then_some(tmin.max(0.0))
}
