//! Enemy waves: spawn on a ring around the keep, follow the flow field, dig through walls,
//! attack workers they bump into, and batter the keep.

use std::collections::BTreeMap;

use bevy_ecs::prelude::*;
use vs_combat::{Health, Hostile, Status};
use vs_core::glam::{IVec2, IVec3, Vec2, Vec3};
use vs_core::{Aabb, App, NetId, Plugin, Position, Time, dmath};
use vs_physics::{CharacterBody, PhysicsConfig};
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelGeometry;

use crate::SimSet;
use crate::keep::Keep;
use crate::players::{PerPlayer, PlayerId};
use crate::navigation::Navigation;
use crate::effects::Effects;
use crate::maps::GameConfig;
use crate::rng::Rng;
use crate::turrets::TurretMount;
use crate::workers::Worker;

#[derive(Component, Debug, serde::Serialize, serde::Deserialize)]
pub struct Enemy {
    /// Seconds spent pushing against something without making progress.
    #[serde(skip)]
    stuck: f32,
    #[serde(skip)]
    attack_cooldown: f32,
    /// An archer: shoots from range instead of fighting hand to hand.
    pub ranged: bool,
    /// A brute (from `brutes_from`): much bigger, tougher and harder-hitting. (For kinds of the
    /// rules' own: a big body, drawn like a brute.)
    #[serde(default)]
    pub big: bool,
    /// Its kind (`rules::RuleBook::kinds`): its numbers and attack.
    #[serde(default)]
    pub kind: crate::rules::Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum WavePhase {
    /// Time to build before the next wave.
    Intermission { remaining: f32 },
    Spawning { left: u32, timer: f32 },
    Fighting,
    GameOver,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Waves {
    pub wave: u32,
    pub phase: WavePhase,
}

/// Accumulated hits on blocks enemies are digging through.
#[derive(Resource, Default, Debug, serde::Serialize, serde::Deserialize)]
pub struct BlockDamage(BTreeMap<(i32, i32, i32), u8>);

impl BlockDamage {
    /// Hits block `p` has taken so far.
    pub fn hits(&self, p: IVec3) -> u8 {
        self.0.get(&(p.x, p.y, p.z)).copied().unwrap_or(0)
    }

    /// Add `n` hits to block `p` (without breaking it; enemies do that themselves).
    pub fn hit(&mut self, p: IVec3, n: u8) {
        let h = self.0.entry((p.x, p.y, p.z)).or_default();
        *h = h.saturating_add(n);
    }

    /// Forget the damage to block `p` (it was repaired).
    pub fn clear(&mut self, p: IVec3) {
        self.0.remove(&(p.x, p.y, p.z));
    }
}

const JUMP_SPEED: f32 = 8.5;
/// How an enemy gets about (see `physics::walk`): out of the water up a bank two blocks high,
/// as the walking graph allows, and under what stands in the water in its way.
pub const GAIT: crate::physics::Gait = crate::physics::Gait::walker(JUMP_SPEED, 12.0).diving();
pub const ENEMY_HALF: Vec3 = Vec3::new(0.35, 0.8, 0.35);
/// Brutes stand twice as tall and a little wider.
pub const BRUTE_HALF: Vec3 = Vec3::new(0.45, 1.5, 0.45);
/// Its blows (against units, the keep and structures) count for this many ordinary ones.
pub(crate) const BRUTE_DAMAGE: f32 = 3.0;
/// And it walks as fast as the rest: a slow one fell too far behind its wave.
pub(crate) const BRUTE_SPEED: f32 = 1.0;
pub(crate) const ATTACK_INTERVAL: f32 = 0.8;
/// How close (blocks) a unit must be for an enemy to hit it.
pub(crate) const MELEE_REACH: f32 = 1.6;
/// The keep takes this much more than units per hit.
pub(crate) const KEEP_DAMAGE_FACTOR: f32 = 1.5;
/// Enemies passing this close to a turret's pillar stop and smash it.
const TURRET_REACH: f32 = 1.8;
/// Enemies this close (horizontally) to a turret leave their path and go for it.
const TURRET_AGGRO: f32 = 6.0;
/// How far in from the map edge waves appear.
const CORNER_INSET: i32 = 20;
/// Waves start at most this many chunks out from the middle (see `spawn_corners`).
const WAVE_REACH_CHUNKS: i32 = 12;
/// In a match, how far beyond a player's keep their waves appear (see `spawn_points`).
const MATCH_SPAWN_DISTANCE: f32 = 170.0;
const FIRST_INTERMISSION: f32 = 480.0;
/// Build time between waves, once one is cleared.
const INTERMISSION: f32 = 150.0;
const SEPARATION_RADIUS: f32 = 0.75;
/// How far archers shoot: further than frost and blast turrets reach, not as far as snipers.
pub const ARCHER_RANGE: f32 = 20.0;
/// Seconds between arrows.
pub(crate) const ARCHER_INTERVAL: f32 = 2.0;
/// Archers are frailer than other enemies of the same wave.
pub(crate) const ARCHER_HEALTH: f32 = 0.7;

pub struct EnemyPlugin;

impl Enemy {
    /// It struck (a unit, a pillar, the keep, a wall in its way) or shot not long ago.
    pub fn striking(&self) -> bool {
        self.attack_cooldown > 0.0
    }

    /// Its kind's numbers (the game's rules).
    fn kind<'a>(&self, book: &'a crate::rules::RuleBook) -> &'a crate::rules::UnitStats {
        book.kind(self.kind)
    }

    /// Its hand-to-hand attack: a kind that shoots fights like an ordinary enemy up close.
    fn melee<'a>(&self, book: &'a crate::rules::RuleBook) -> &'a crate::rules::Attack {
        let k = self.kind(book);
        if k.ranged { book.enemy.attack() } else { k.attack() }
    }
}

/// Strikes a blow at a structure counts as (an attack's multiplier against structures).
fn strikes(a: &crate::rules::Attack) -> u32 {
    a.against.structures.round().max(0.0) as u32
}

impl Plugin for EnemyPlugin {
    fn build(&self, app: &mut App) {
        let n = crate::players::count(&app.world);
        app.world.insert_resource(PerPlayer::<Waves>::new(n));
        app.world.init_resource::<BlockDamage>();
        app.fixed.add_systems((wave_director, enemy_ai).chain().in_set(SimSet::Act));
        app.fixed.add_systems(enemy_deaths.in_set(SimSet::Cleanup));
    }
}

impl Default for Waves {
    /// A game's start: a long build phase before the first wave.
    fn default() -> Self {
        Self { wave: 0, phase: WavePhase::Intermission { remaining: FIRST_INTERMISSION } }
    }
}

impl Waves {
    /// Skip the rest of the current intermission (e.g. "call wave early").
    pub fn start_now(&mut self) {
        if let WavePhase::Intermission { .. } = self.phase {
            self.phase = WavePhase::Intermission { remaining: 0.0 };
        }
    }

    /// The current wave has been beaten (it's the build phase before the next one).
    pub fn cleared(&self) -> bool {
        matches!(self.phase, WavePhase::Intermission { .. })
    }
}

/// Which player's wave an enemy belongs to.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct WaveOf(pub PlayerId);

#[allow(clippy::too_many_arguments)]
pub(crate) fn wave_director(
    mut commands: Commands,
    time: Res<Time>,
    mut all_waves: ResMut<PerPlayer<Waves>>,
    keeps: Res<PerPlayer<Keep>>,
    mut nav: ResMut<Navigation>,
    mut rng: ResMut<Rng>,
    mut fx: ResMut<Effects>,
    mut ids: ResMut<vs_core::NetIds>,
    config: Res<GameConfig>,
    book: Res<crate::rules::RuleBook>,
    bounds: Res<crate::world::WorldBounds>,
    camps: Option<Res<crate::neutrals::Camps>>,
    enemies: Query<&WaveOf, With<Enemy>>,
) {
    let _profile = vs_core::profile::scope("wave_director");
    // Creative: no enemies, ever.
    if config.creative {
        return;
    }
    // Enemies follow the flow field: finish it now if it's still being worked out (it builds
    // over the first seconds of a game rather than holding up the start).
    if !enemies.is_empty() {
        nav.ensure_field();
    }
    // The field leads to the keeps still standing.
    // (Roamers set out from the camps, or the map's corners once they're cleared.)
    let starts = if book.neutrals.roamers.is_empty() {
        Vec::new()
    } else {
        let camps = camps.iter().flat_map(|c| c.list.iter().map(|c| Vec2::new(c.at.x as f32, c.at.z as f32)));
        camps.chain(spawn_corners(&bounds)).collect()
    };
    nav.set_keeps(&keeps, &bounds, starts);
    let settings = &config.enemies;
    let dt = time.fixed_dt;
    let players = keeps.len();
    // Each player has their own waves, coming at their own keep.
    for p in 0..players {
        let player = PlayerId(p as u8);
        let keep = &keeps[player];
        let waves = &mut all_waves[player];
        if keep.destroyed() || waves.phase == WavePhase::GameOver {
            waves.phase = WavePhase::GameOver;
            continue;
        }
        waves.phase = match waves.phase {
            WavePhase::Intermission { remaining } if remaining - dt <= 0.0 => {
                waves.wave += 1;
                log::info!("Wave {} incoming", waves.wave);
                WavePhase::Spawning { left: settings.wave_size(waves.wave), timer: 0.0 }
            }
            WavePhase::Intermission { remaining } => WavePhase::Intermission { remaining: remaining - dt },
            WavePhase::Spawning { left: 0, .. } => WavePhase::Fighting,
            // (A wave called before the enemies' first field is worked out waits for it, rather
            // than working all of it out in one tick: a big map's takes half a second.)
            WavePhase::Spawning { left, timer } if timer <= 0.0 && nav.field_ready() => {
                // A wave comes in batches that appear together, taking turns between two
                // neighbouring spawn points (the next pair each wave), so its enemies arrive as
                // groups rather than one by one, and not from every side.
                let size = settings.wave_size(waves.wave);
                let batch = batch_size(size);
                let first = size.saturating_sub(left);
                let corner = spawn_points(&bounds, &keeps, player)[((waves.wave + (first / batch) % 2) % 4) as usize];
                let n = left.min(batch);
                for nth in first..first + n {
                    let k = book.wave_kind(settings, waves.wave, nth);
                    let brute = k.0 == book.ids.brute;
                    let kind = book.kind(k);
                    let hp = settings.wave_hp(waves.wave) * if brute { settings.brute_health * kind.health } else { kind.health };
                    spawn_enemy(&mut commands, keep, &nav, &mut rng, hp, enemy_looks(&book, k), k, kind.half, corner, config.world.spawn_radius, &mut fx, ids.allocate(), player);
                }
                WavePhase::Spawning { left: left - n, timer: BATCH_INTERVAL }
            }
            WavePhase::Spawning { left, timer } => WavePhase::Spawning { left, timer: timer - dt },
            WavePhase::Fighting if !enemies.iter().any(|w| w.0 == player) => WavePhase::Intermission { remaining: INTERMISSION },
            other => other,
        };
    }
}

/// Seconds between a wave's batches.
const BATCH_INTERVAL: f32 = 2.5;

/// How many enemies of a wave of `size` appear at once: a quarter of it, from 4 to 12.
fn batch_size(size: u32) -> u32 {
    (size / 4).clamp(4, 12)
}

/// Where waves come from: a point toward each corner of the map, inset from the edge, and no
/// farther out than the corners of a 768-block map: on bigger maps waves still arrive in a
/// minute or two, and the land beyond is room to expand.
pub fn spawn_corners(bounds: &crate::world::WorldBounds) -> [Vec2; 4] {
    let reach = crate::world::WorldBounds { half_chunks: bounds.half_chunks.min(WAVE_REACH_CHUNKS), ..*bounds };
    let (lo, hi) = (reach.min_block(), reach.max_block());
    let inset = CORNER_INSET;
    let (x0, x1) = ((lo.x + inset) as f32, (hi.x - inset) as f32);
    let (z0, z1) = ((lo.z + inset) as f32, (hi.z - inset) as f32);
    [Vec2::new(x0, z0), Vec2::new(x1, z0), Vec2::new(x1, z1), Vec2::new(x0, z1)]
}

/// Where a player's waves come from. Alone: the four map corners ([`spawn_corners`]). In a
/// match: four points spread over an arc beyond their keep, away from the middle (so the
/// nearest keep to them is that player's), kept inside the map.
pub fn spawn_points(bounds: &crate::world::WorldBounds, keeps: &PerPlayer<Keep>, player: PlayerId) -> [Vec2; 4] {
    if keeps.len() <= 1 {
        return spawn_corners(bounds);
    }
    let k = keeps[player].center();
    let at = Vec2::new(k.x, k.z);
    let out = at.try_normalize().unwrap_or(Vec2::X);
    let (lo, hi) = (bounds.min_block(), bounds.max_block());
    let inset = CORNER_INSET as f32;
    [-0.7f32, -0.23, 0.23, 0.7].map(|a| {
        let (c, s) = (dmath::cos(a), dmath::sin(a));
        let dir = Vec2::new(out.x * c - out.y * s, out.x * s + out.y * c);
        let p = at + dir * MATCH_SPAWN_DISTANCE;
        Vec2::new(p.x.clamp(lo.x as f32 + inset, hi.x as f32 - inset), p.y.clamp(lo.z as f32 + inset, hi.z as f32 - inset))
    })
}

#[allow(clippy::too_many_arguments)]
fn spawn_enemy(commands: &mut Commands, keep: &Keep, nav: &Navigation, rng: &mut Rng, hp: f32, (archer, big): (bool, bool), kind: crate::rules::Kind, half: Vec3, corner: Vec2, radius: f32, fx: &mut Effects, id: NetId, wave_of: PlayerId) {
    // A reachable spot near the corner (right at the corner may be water or a mountain), widening
    // the search a little each try.
    let mut spots: Vec<Vec2> = (0..24)
        .map(|i| {
            let spread = 3.0 + i as f32 * 1.5;
            corner + Vec2::new(rng.range(-spread, spread), rng.range(-spread, spread))
        })
        .collect();
    // Failing that (an odd painted map), somewhere on a ring around the keep.
    let k = keep.center();
    spots.extend((0..16).map(|_| {
        let a = rng.range(0.0, std::f32::consts::TAU);
        Vec2::new(k.x, k.z) + Vec2::new(dmath::cos(a), dmath::sin(a)) * radius
    }));
    for p in spots {
        let Some(pos) = nav.enemy_spawn(IVec2::new(p.x.floor() as i32, p.y.floor() as i32)) else { continue };
        commands.spawn(enemy_bundle(id, pos, Health::new(hp), (archer, big), kind, half, wave_of));
        fx.poof(pos + Vec3::Y * 0.8, [0.55, 0.45, 0.5, 1.0]);
        return;
    }
}

/// Everything an enemy entity consists of (also used when loading a save game).
/// Whether an enemy of kind `k` shoots, and is drawn big (a brute, or a kind with a big body).
pub(crate) fn enemy_looks(book: &crate::rules::RuleBook, k: crate::rules::Kind) -> (bool, bool) {
    let kind = book.kind(k);
    (kind.ranged, k.0 == book.ids.brute || kind.half.y >= 1.2)
}

pub(crate) fn enemy_bundle(id: NetId, pos: Vec3, health: Health, looks: (bool, bool), kind: crate::rules::Kind, half: Vec3, wave_of: PlayerId) -> impl Bundle {
    (enemy_body(id, pos, health, looks, kind, half), WaveOf(wave_of))
}

/// An enemy without a wave of its own (a neutral: see `neutrals`).
pub(crate) fn enemy_body(id: NetId, pos: Vec3, health: Health, (ranged, big): (bool, bool), kind: crate::rules::Kind, half: Vec3) -> impl Bundle {
    (
        Enemy { stuck: 0.0, attack_cooldown: 0.0, ranged, big, kind },
        id,
        Hostile,
        health,
        Status::default(),
        CharacterBody::new(pos, half),
        Position(pos),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enemy_ai(
    time: Res<Time>,
    physics: Res<PhysicsConfig>,
    nav: Res<Navigation>,
    mut world: ResMut<VoxelWorld>,
    registry: Res<BlockRegistry>,
    mut keeps: ResMut<PerPlayer<Keep>>,
    mut damage: ResMut<BlockDamage>,
    mut q: EnemiesQuery,
    mut workers: Friendlies,
    friend_at: FriendsAt,
    turrets: Query<(&TurretMount, &NetId)>,
    config: Res<GameConfig>,
    book: Res<crate::rules::RuleBook>,
    mut fx: ResMut<Effects>,
    mut scratch: Local<Vec<Aabb>>,
    mut buckets: Local<vs_core::hash::FastHashMap<IVec2, Vec<(NetId, Vec2)>>>,
) {
    let _profile = vs_core::profile::scope("enemy_ai");
    let dt = time.fixed_dt;
    let settings = &config.enemies;
    // Turret pillar blocks, in NetId order so ties break the same way everywhere.
    let mut pillars: Vec<(NetId, IVec3)> = turrets.iter().flat_map(|(m, id)| m.blocks.map(|b| (*id, b))).collect();
    pillars.sort_by_key(|(id, b)| (*id, b.y));

    // Spatial hash of positions for cheap separation steering (lookups only, order-independent).
    buckets.values_mut().for_each(Vec::clear);
    for (_, body, _, _, id, _) in &q {
        let p = Vec2::new(body.position.x, body.position.z);
        buckets.entry(p.floor().as_ivec2()).or_default().push((*id, p));
    }
    // Sum separation forces in NetId order, whatever order the query returned them in
    // (float addition isn't associative).
    buckets.values_mut().for_each(|b| b.sort_by_key(|(id, _)| *id));

    // Pillar blocks still standing (block edits are applied after the loop, so once per tick).
    let standing: Vec<Vec3> =
        pillars.iter().map(|(_, b)| *b).filter(|b| world.get(*b) != BlockId::AIR).map(|b| b.as_vec3() + Vec3::splat(0.5)).collect();
    let mut digs: Vec<IVec3> = Vec::new();
    let friends = FriendGrid::new(&friend_at);
    let mut near_friends: Vec<Entity> = Vec::new();
    for (mut enemy, mut body, mut position, status, _, guard) in &mut q {
        let here = Vec2::new(body.position.x, body.position.z);
        let target = target_keep(&keeps, body.position);
        let keep = &mut keeps[target];
        enemy.attack_cooldown -= dt;
        let (kind, melee) = (enemy.kind(&book), enemy.melee(&book));
        let mut wish = Vec2::ZERO;

        // Where it's heading next, if up or down a ladder.
        let mut climb_to: Option<Vec3> = None;
        let at_keep = keep.distance_xz(body.position) < 1.2 && (body.position.y - keep.base.y as f32).abs() < 3.0;
        if at_keep {
            if enemy.attack_cooldown <= 0.0 && !keep.destroyed() {
                keep.hp = (keep.hp - settings.damage * melee.damage * melee.against.keep).max(0.0);
                enemy.attack_cooldown = melee.interval;
            }
        } else if enemy.ranged && archer_shoots(&mut enemy, &body, &world, &registry, keep, &mut workers, &friends, &mut near_friends, &pillars, &mut digs, &mut fx, settings, kind.attack()) {
            // Standing still and shooting.
        } else {
            // Hit a worker in reach, otherwise march.
            let center = body.aabb().center();
            // Nearest friendly in reach; ties go to the lowest NetId.
            let victim = friends.nearest(&workers, center, melee.range, &mut near_friends, |_| true).and_then(|e| workers.get_mut(e).ok());
            // A turret pillar close by: smash it (the turret falls when its pillar breaks).
            let pillar = standing.iter().copied().find(|b| b.distance_squared(center) < TURRET_REACH * TURRET_REACH);
            // Nearest turret within aggro range (first in NetId order on ties).
            let seek = standing
                .iter()
                .copied()
                .filter(|b| (b.y - center.y).abs() < 4.0)
                .map(|b| (Vec2::new(b.x, b.z).distance_squared(here), b))
                .filter(|(d, _)| *d < TURRET_AGGRO * TURRET_AGGRO)
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, b)| b);
            if let Some((_, mut h, _, _)) = victim {
                if enemy.attack_cooldown <= 0.0 {
                    h.damage(settings.damage * melee.damage * melee.against.units);
                    enemy.attack_cooldown = melee.interval;
                }
            } else if let Some(b) = pillar {
                if enemy.attack_cooldown <= 0.0 {
                    for _ in 0..strikes(melee) {
                        digs.push(b.floor().as_ivec3());
                    }
                    enemy.attack_cooldown = melee.interval;
                }
            } else {
                // A camp's guard goes for whoever comes near its post, or back to it (see
                // `neutrals`); the rest where the flow field says (its height tells us whether to
                // climb).
                let heading = guard.map(|g| {
                    let near = workers.iter().filter(|(_, h, w, _)| !h.dead() && !w.is_some_and(|w| w.sheltered)).map(|(p, _, _, id)| (p.0, *id));
                    crate::neutrals::guard_heading(g, body.position, near)
                });
                let step = if seek.is_some() || guard.is_some() { None } else { nav.flow_step(body.position) };
                climb_to = step;
                let mut dir = match (heading, seek) {
                    (Some(to), _) => to.map_or(Vec2::ZERO, |t| (Vec2::new(t.x, t.z) - here).normalize_or_zero()),
                    (None, Some(t)) => (Vec2::new(t.x, t.z) - here).normalize_or_zero(),
                    (None, None) => step.map_or(Vec2::ZERO, |to| Navigation::heading(body.position, to)),
                };
                if dir == Vec2::ZERO && guard.is_none() {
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
                wish = (dir + push * 1.1).normalize_or_zero() * settings.speed * status.speed_multiplier() * kind.speed;

                // Stuck against a wall: dig through whatever is in the way. (Guards don't.)
                if guard.is_none() && enemy.stuck > 0.7 && enemy.attack_cooldown <= 0.0 {
                    let feet = body.position.floor().as_ivec3();
                    let ahead = (body.position + Vec3::new(dir.x, 0.0, dir.y) * (body.half_extents.x + 0.45)).floor().as_ivec3();
                    let ahead = IVec3::new(ahead.x, feet.y, ahead.z);
                    // The path leads up more than a jump (out of a trench, up a cliff): cut a
                    // staircase. Leave the block ahead at foot level as the step, clear the two
                    // above it to stand on it, and clear the space overhead to jump onto it.
                    // Otherwise (a wall on the level, a door) dig straight through.
                    let climb = step.is_some_and(|to| to.y - body.position.y >= 1.5);
                    let order: &[IVec3] = if climb {
                        &[feet + IVec3::new(0, 2, 0), ahead + IVec3::Y, ahead + IVec3::new(0, 2, 0)]
                    } else {
                        &[ahead, ahead + IVec3::Y]
                    };
                    if let Some(&v) = order.iter().find(|&&v| registry.is_solid(world.get(v))) {
                        for _ in 0..strikes(melee) {
                            digs.push(v);
                        }
                        enemy.attack_cooldown = melee.interval;
                    }
                }
            }
        }

        // A kind that doesn't move stays put (shooting, or striking what comes in reach).
        if !kind.mobile {
            wish = Vec2::ZERO;
            climb_to = None;
        }
        let before = body.position;
        let geo = VoxelGeometry { world: &world, registry: &registry, passable: &[] };
        let step = crate::physics::walk(&mut body, &mut wish, climb_to, &GAIT, &geo, physics.gravity, dt, &mut scratch);
        let climbing = step.climbing;
        let progress = Vec2::new(body.position.x - before.x, body.position.z - before.z).length();
        let expected = wish.length() * dt;
        // (Climbing a ladder isn't being stuck: no digging into the wall beside it.)
        enemy.stuck = if expected > 0.0 && progress < expected * 0.3 && !climbing { enemy.stuck + dt } else { 0.0 };
        position.0 = body.aabb().center();
    }

    for v in digs {
        let def = registry.get(world.get(v));
        if def.hardness == 0 {
            continue;
        }
        let hits = damage.0.entry((v.x, v.y, v.z)).or_default();
        *hits = hits.saturating_add(settings.structure_damage);
        if *hits >= def.hardness {
            damage.0.remove(&(v.x, v.y, v.z));
            world.set(v, BlockId::AIR);
        }
    }
}

type EnemiesQuery<'w, 's> = Query<'w, 's, (&'static mut Enemy, &'static mut CharacterBody, &'static mut Position, &'static Status, &'static NetId, Option<&'static crate::neutrals::Guard>), Without<Worker>>;

type Friendlies<'w, 's> =
    Query<'w, 's, (&'static Position, &'static mut Health, Option<&'static Worker>, &'static NetId), (With<crate::military::Friendly>, Without<Enemy>)>;

/// Where every friendly unit is (to put them in a [`FriendGrid`]).
type FriendsAt<'w, 's> = Query<'w, 's, (Entity, &'static Position), (With<crate::military::Friendly>, Without<Enemy>)>;

/// Friendly units by 4-block column cell, as the tick began (nothing moves them during
/// `enemy_ai`): an enemy looking for one in reach asks the cells round it, not every unit on
/// the map (hundreds of enemies, thousands of workers). Lookups only, never iterated.
struct FriendGrid {
    cells: vs_core::hash::FastHashMap<IVec2, Vec<Entity>>,
}

const FRIEND_CELL: f32 = 4.0;

impl FriendGrid {
    fn new(friends: &FriendsAt) -> Self {
        let mut cells: vs_core::hash::FastHashMap<IVec2, Vec<Entity>> = Default::default();
        for (e, p) in friends {
            cells.entry(Self::cell(p.0)).or_default().push(e);
        }
        Self { cells }
    }

    fn cell(at: Vec3) -> IVec2 {
        (Vec2::new(at.x, at.z) / FRIEND_CELL).floor().as_ivec2()
    }

    /// The friendly units that may be within `r` of `at` (and some further).
    fn near(&self, at: Vec3, r: f32, out: &mut Vec<Entity>) {
        out.clear();
        let (lo, hi) = (Self::cell(at - Vec3::splat(r)), Self::cell(at + Vec3::splat(r)));
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                if let Some(c) = self.cells.get(&IVec2::new(x, z)) {
                    out.extend_from_slice(c);
                }
            }
        }
    }

    /// Of the friendly units within `r` of `at` (not sheltered, not dead) that `ok` allows,
    /// the nearest (ties: the lowest NetId).
    fn nearest(&self, workers: &Friendlies, at: Vec3, r: f32, scratch: &mut Vec<Entity>, ok: impl Fn(Vec3) -> bool) -> Option<Entity> {
        self.near(at, r, scratch);
        scratch
            .iter()
            .filter_map(|&e| workers.get(e).ok().map(|(p, h, w, id)| (e, p.0, h, w, *id)))
            .filter(|(_, p, h, w, _)| !w.is_some_and(|w| w.sheltered) && !h.dead() && p.distance_squared(at) < r * r)
            .filter(|(_, p, ..)| ok(*p))
            .min_by(|a, b| a.1.distance_squared(at).total_cmp(&b.1.distance_squared(at)).then(a.4.cmp(&b.4)))
            .map(|(e, ..)| e)
    }
}

/// An archer with something in range and in sight shoots at it (an arrow whenever it's ready)
/// and returns true: it stands still meanwhile. Targets, in order: the nearest friendly unit,
/// the nearest turret pillar, the keep. Arrows hit instantly.
#[allow(clippy::too_many_arguments)]
fn archer_shoots(
    enemy: &mut Enemy,
    body: &CharacterBody,
    world: &VoxelWorld,
    registry: &BlockRegistry,
    keep: &mut Keep,
    workers: &mut Friendlies,
    friends: &FriendGrid,
    scratch: &mut Vec<Entity>,
    pillars: &[(NetId, IVec3)],
    digs: &mut Vec<IVec3>,
    fx: &mut Effects,
    settings: &crate::maps::EnemySettings,
    atk: &crate::rules::Attack,
) -> bool {
    let eye = body.aabb().center() + Vec3::Y * 0.5;
    let range2 = atk.range * atk.range;
    let ready = enemy.attack_cooldown <= 0.0;
    let clear = |to: Vec3| line_clear(world, registry, eye, to);

    let victim = friends.nearest(workers, eye, atk.range, scratch, clear).and_then(|e| workers.get_mut(e).ok());
    if let Some((p, mut h, _, _)) = victim {
        if ready {
            h.damage(settings.damage * atk.damage * atk.against.units);
            fx.arrow(eye, p.0);
            enemy.attack_cooldown = atk.interval;
        }
        return true;
    }

    let pillar = pillars
        .iter()
        .map(|(_, b)| *b)
        .filter(|b| world.get(*b) != BlockId::AIR)
        .map(|b| b.as_vec3() + Vec3::splat(0.5))
        .filter(|b| b.distance_squared(eye) < range2 && clear(*b))
        .min_by(|a, b| a.distance_squared(eye).total_cmp(&b.distance_squared(eye)));
    if let Some(b) = pillar {
        if ready {
            for _ in 0..strikes(atk) {
                digs.push(b.floor().as_ivec3());
            }
            fx.arrow(eye, b);
            enemy.attack_cooldown = atk.interval;
        }
        return true;
    }

    if !keep.destroyed() && keep.distance_xz(body.position) < atk.range && (body.position.y - keep.base.y as f32).abs() < 10.0 {
        if ready {
            keep.hp = (keep.hp - settings.damage * atk.damage * atk.against.keep).max(0.0);
            fx.arrow(eye, keep.center());
            enemy.attack_cooldown = atk.interval;
        }
        return true;
    }
    false
}

/// Nothing solid between `from` and `to` (ignoring the last stretch, so a target block itself
/// doesn't count as being in the way).
pub(crate) fn line_clear(world: &VoxelWorld, registry: &BlockRegistry, from: Vec3, to: Vec3) -> bool {
    let d = to - from;
    let len = d.length();
    if len < 1e-3 {
        return true;
    }
    let dir = d / len;
    let mut t = 0.5;
    while t < len - 0.8 {
        if registry.is_solid(world.get((from + dir * t).floor().as_ivec3())) {
            return false;
        }
        t += 0.4;
    }
    true
}

fn enemy_deaths(
    mut commands: Commands,
    mut stats: ResMut<PerPlayer<crate::stats::GameStats>>,
    keeps: Res<PerPlayer<Keep>>,
    q: Query<(Entity, &Health, &CharacterBody), With<Enemy>>,
) {
    for (e, h, body) in &q {
        if h.dead() || body.position.y < -20.0 {
            // Credit goes to the player whose keep it was going for.
            if h.dead() {
                stats[target_keep(&keeps, body.position)].enemies_killed += 1;
            }
            commands.entity(e).despawn();
        }
    }
}

/// The keep an enemy goes for: the nearest one still standing (any, once all have fallen).
fn target_keep(keeps: &PerPlayer<Keep>, at: Vec3) -> PlayerId {
    keeps
        .iter()
        .min_by(|(pa, a), (pb, b)| a.destroyed().cmp(&b.destroyed()).then(a.distance_xz(at).total_cmp(&b.distance_xz(at))).then(pa.cmp(pb)))
        .map_or(PlayerId(0), |(p, _)| p)
}
