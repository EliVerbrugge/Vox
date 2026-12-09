//! Military units: recruited at the keep with iron + food; they chase and fight enemies in
//! range, and otherwise go where they're ordered.

use bevy_ecs::prelude::*;
use vs_combat::Health;
use vs_core::glam::{Vec2, Vec3};
use vs_core::{Aabb, App, Plugin, Position, Time};
use vs_economy::Cost;
use vs_physics::{CharacterBody, PhysicsConfig};
use vs_voxel::{BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelGeometry;

use crate::SimSet;
use crate::effects::Effects;
use crate::enemy::Enemy;
use crate::keep::Keep;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::navigation::Navigation;
use crate::resources::{FOOD, IRON, WOOD};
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
    /// An archer: shoots from range (and is drawn with a bow) rather than closing in with a
    /// sword. Archers leave walls and buildings to the swordsmen.
    #[serde(default)]
    pub archer: bool,
    /// Defending this spot: fight anything within [`DEFEND_RADIUS`] of it, then return.
    pub guard: Option<Vec3>,
    /// Its kind (`rules::RuleBook::kinds`): its numbers and attack. (`archer` says whether
    /// that attack is ranged.)
    #[serde(default)]
    pub kind: crate::rules::Kind,
    /// Marching somewhere too far to plan in one go: the destination column. Each time the path
    /// runs out the next leg (about [`LEG`] blocks) is planned.
    #[serde(skip)]
    march: Option<vs_core::glam::IVec2>,
    /// Seconds walking without getting anywhere (on a march: re-plan the leg, veering).
    #[serde(skip)]
    stuck: f32,
    /// Legs re-planned because the way was blocked: which way to veer next.
    #[serde(skip)]
    detours: u8,
}

impl Soldier {
    /// Walk this path (from a move order); fighting still takes priority when enemies are near.
    /// A move order ends any guard duty.
    pub fn set_path(&mut self, path: Vec<Vec3>) {
        self.path = path;
        self.guard = None;
        self.march = None;
    }

    /// March to a column too far to plan in one go: leg by leg (see `soldier_ai`).
    pub fn march_to(&mut self, to: vs_core::glam::IVec2) {
        self.path.clear();
        self.guard = None;
        self.march = Some(to);
    }
}

/// How far around its post a defending soldier engages enemies.
pub const DEFEND_RADIUS: f32 = 9.0;

/// Command handler: soldiers walk to `at` and defend it.
pub fn order_defend(world: &mut World, player: PlayerId, units: &[vs_core::NetId], at: vs_core::glam::IVec2) -> crate::commands::Outcome {
    let Some(floor) = world.resource::<Navigation>().surface_at(at) else { return crate::commands::refuse(crate::commands::RefusalCode::Blocked, "Outside the map") };
    let post = floor.as_vec3() + Vec3::new(0.5, 0.0, 0.5);
    // Walk there like a move order, then take up the post.
    crate::workers::order_move(world, player, units, at);
    let mut q = world.query::<(&vs_core::NetId, &mut Soldier)>();
    for (id, mut s) in q.iter_mut(world) {
        if units.contains(id) {
            s.guard = Some(post);
        }
    }
    Ok(())
}

pub const SOLDIER_HP: f32 = 25.0;
pub const SOLDIER_HALF: Vec3 = Vec3::new(0.35, 0.8, 0.35);
pub(crate) const SPEED: f32 = 4.6;
const JUMP_SPEED: f32 = 8.5;
/// The kick a swimming soldier gives to get up a bank.
const CLIMB_OUT_SPEED: f32 = 12.0;
/// How a soldier gets about (see `physics::walk`).
const GAIT: crate::physics::Gait = crate::physics::Gait::walker(JUMP_SPEED, CLIMB_OUT_SPEED);
pub(crate) const DAMAGE: f32 = 2.5;
pub(crate) const ATTACK_INTERVAL: f32 = 0.7;
pub(crate) const MELEE_RANGE: f32 = 1.7;
const AGGRO_RANGE: f32 = 10.0;
pub(crate) const HEAL_DELAY: f32 = 8.0;
/// A leg of a long march (blocks), and the search budget for planning one.
const LEG: f32 = 48.0;
const LEG_SEARCH: usize = 20_000;
pub(crate) const HEAL_RATE: f32 = 0.5;

pub fn recruit_cost() -> Cost {
    Cost::of(&[(IRON, 3), (FOOD, 15)])
}

/// An archer: a bow is wood, not iron.
pub fn archer_cost() -> Cost {
    Cost::of(&[(WOOD, 8), (FOOD, 15)])
}

pub const ARCHER_HP: f32 = 15.0;
/// How far an archer shoots (blocks), and needs a clear line to its target.
pub const ARCHER_RANGE: f32 = 22.0;
pub(crate) const ARROW_DAMAGE: f32 = 2.0;
pub(crate) const ARCHER_INTERVAL: f32 = 1.1;
/// An arrow does this much of a sword blow's damage to a keep.
pub(crate) const ARROW_KEEP_FACTOR: f32 = 0.4;

pub struct MilitaryPlugin;

impl Plugin for MilitaryPlugin {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems((assign_teams, soldier_ai).chain().in_set(SimSet::Act));
        app.fixed.add_systems(soldier_deaths.in_set(SimSet::Cleanup));
    }
}

/// Command handler: recruit a soldier at the keep if affordable. The soldier appears once the
/// goods are at the keep (at once if they're in its cellar).
pub fn recruit(world: &mut World, player: PlayerId) -> crate::commands::Outcome {
    crate::players::population::room(world, player)?;
    let (site, radius) = crate::storage::keep_site(world, player);
    crate::storage::request_or_refuse(world, player, &crate::workers::own_cost(world, |ids| ids.soldier), site, radius, crate::storage::DemandAction::RecruitSoldier)
}

/// Command handler: recruit a soldier at the town center with this id.
pub fn recruit_at(world: &mut World, player: PlayerId, center: vs_core::NetId) -> crate::commands::Outcome {
    let Some((site, radius)) = crate::buildings::town_center_site(world, center) else { return crate::commands::refuse(crate::commands::RefusalCode::Busy, "The town center isn't finished") };
    crate::players::population::room(world, player)?;
    crate::storage::request_or_refuse(world, player, &crate::workers::own_cost(world, |ids| ids.soldier), site, radius, crate::storage::DemandAction::RecruitAt(center.0))
}

/// A recruit's goods have arrived at a town center: the soldier steps out of its doorway.
pub fn spawn_recruit_at(world: &mut World, player: PlayerId, center: vs_core::NetId) {
    let Some(near) = crate::buildings::town_center_door(world, center) else { return spawn_recruit(world, player) };
    let ground = world.resource::<Navigation>().ground(near.x, near.z).unwrap_or(near.y as i32) as f32;
    let pos = Vec3::new(near.x, ground + 0.05, near.z);
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    let hp = world.resource::<crate::rules::RuleBook>().soldier.health;
    spawn_soldier(world, player, id, pos, hp);
    world.resource_mut::<Effects>().poof(pos + Vec3::Y * 0.8, [0.75, 0.8, 0.95, 1.0]);
    world.resource_mut::<PerPlayer<GameStats>>()[player].soldiers_recruited += 1;
}

/// Command handler: recruit an archer at the keep, or at the town center `at`.
pub fn recruit_archer(world: &mut World, player: PlayerId, at: Option<vs_core::NetId>) -> crate::commands::Outcome {
    crate::players::population::room(world, player)?;
    let site = match at {
        Some(center) => crate::buildings::town_center_site(world, center),
        None => Some(crate::storage::keep_site(world, player)),
    };
    let Some((site, radius)) = site else { return crate::commands::refuse(crate::commands::RefusalCode::Busy, "The town center isn't finished") };
    crate::storage::request_or_refuse(world, player, &crate::workers::own_cost(world, |ids| ids.archer), site, radius, crate::storage::DemandAction::RecruitArcher(at.map_or(0, |c| c.0)))
}

/// An archer's goods have arrived: it steps out of the keep (`center` 0) or that town center.
pub fn spawn_archer(world: &mut World, player: PlayerId, center: u32) {
    let pos = match (center != 0).then(|| crate::buildings::town_center_door(world, vs_core::NetId(center))).flatten() {
        Some(near) => near,
        None => {
            let keep = world.resource::<PerPlayer<Keep>>()[player].clone();
            let a = (world.resource::<Time>().tick % 360) as f32 * 0.53 + 1.0;
            keep.spawn_point(a)
        }
    };
    let ground = world.resource::<Navigation>().ground(pos.x, pos.z).unwrap_or(pos.y as i32) as f32;
    let pos = Vec3::new(pos.x, ground + 0.05, pos.z);
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    let hp = world.resource::<crate::rules::RuleBook>().archer.health;
    spawn_unit(world, player, id, pos, hp, true);
    if center == 0 {
        crate::keep::send_to_muster(world, player, id);
    }
    world.resource_mut::<Effects>().poof(pos + Vec3::Y * 0.8, [0.75, 0.9, 0.7, 1.0]);
    world.resource_mut::<PerPlayer<GameStats>>()[player].soldiers_recruited += 1;
}

/// Command handler: train or recruit a unit of the kind with id `kind` (a player-side kind of
/// the game's rules) at the keep, or at the town center `at`.
pub fn train_kind(world: &mut World, player: PlayerId, kind: &str, at: Option<vs_core::NetId>) -> crate::commands::Outcome {
    use crate::commands::{RefusalCode, refuse};
    let book = world.resource::<crate::rules::RuleBook>();
    let Some(k) = book.find(kind) else { return refuse(RefusalCode::NotFound, format!("There's no kind of unit called \"{kind}\"")) };
    if book.kind(k).side != crate::rules::Side::Player {
        return refuse(RefusalCode::Invalid, format!("{kind} isn't a kind players train"));
    }
    let cost = book.kind(k).cost.clone();
    crate::players::population::room(world, player)?;
    let site = match at {
        Some(center) => crate::buildings::town_center_site(world, center),
        None => Some(crate::storage::keep_site(world, player)),
    };
    let Some((site, radius)) = site else { return refuse(RefusalCode::Busy, "The town center isn't finished") };
    crate::storage::request_or_refuse(world, player, &cost, site, radius, crate::storage::DemandAction::Train { kind: k.0, at: at.map_or(0, |c| c.0) })
}

/// A trainee's goods have arrived: a unit of kind `kind` steps out of the keep (`at` 0) or that
/// town center.
pub fn spawn_trained_kind(world: &mut World, player: PlayerId, kind: u16, at: u32) {
    let pos = match (at != 0).then(|| crate::buildings::town_center_door(world, vs_core::NetId(at))).flatten() {
        Some(near) => near,
        None => {
            let keep = world.resource::<PerPlayer<Keep>>()[player].clone();
            let a = (world.resource::<Time>().tick % 360) as f32 * 0.53 + 1.0;
            keep.spawn_point(a)
        }
    };
    let kind = crate::rules::Kind(kind);
    let (role, health) = {
        let k = world.resource::<crate::rules::RuleBook>().kind(kind);
        (k.role, k.health)
    };
    if role == crate::rules::Role::Worker {
        crate::workers::spawn_worker_kind(world, player, pos, kind);
        world.resource_mut::<PerPlayer<GameStats>>()[player].workers_trained += 1;
        return;
    }
    let ground = world.resource::<Navigation>().ground(pos.x, pos.z).unwrap_or(pos.y as i32) as f32;
    let pos = Vec3::new(pos.x, ground + 0.05, pos.z);
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    spawn_fighter(world, player, id, pos, health, kind);
    if at == 0 {
        crate::keep::send_to_muster(world, player, id);
    }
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
    let hp = world.resource::<crate::rules::RuleBook>().soldier.health;
    spawn_soldier(world, player, id, pos, hp);
    crate::keep::send_to_muster(world, player, id);
    world.resource_mut::<Effects>().poof(pos + Vec3::Y * 0.8, [0.75, 0.8, 0.95, 1.0]);
    world.resource_mut::<PerPlayer<GameStats>>()[player].soldiers_recruited += 1;
}

/// A soldier standing at `pos` (recruited, or restored from a save game).
pub(crate) fn spawn_soldier(world: &mut World, owner: PlayerId, id: vs_core::NetId, pos: Vec3, hp: f32) {
    spawn_unit(world, owner, id, pos, hp, false);
}

/// A swordsman or (`archer`) an archer standing at `pos`.
pub(crate) fn spawn_unit(world: &mut World, owner: PlayerId, id: vs_core::NetId, pos: Vec3, hp: f32, archer: bool) {
    let ids = world.resource::<crate::rules::RuleBook>().ids;
    spawn_fighter(world, owner, id, pos, hp, crate::rules::Kind(if archer { ids.archer } else { ids.soldier }));
}

/// A fighter of kind `kind` (a player-side fighting kind) standing at `pos`, with `hp` (at most
/// its kind's health).
pub(crate) fn spawn_fighter(world: &mut World, owner: PlayerId, id: vs_core::NetId, pos: Vec3, hp: f32, kind: crate::rules::Kind) {
    let k = world.resource::<crate::rules::RuleBook>().kind(kind);
    let (max, half, archer) = (k.health, k.half, k.ranged);
    let mut health = Health::new(max);
    health.hp = hp.min(max);
    world.spawn((
        Soldier { last_hp: health.hp, archer, kind, ..Default::default() },
        id,
        Owner(owner),
        Friendly,
        Selectable,
        CharacterBody::new(pos, half),
        Position(pos),
        health,
    ));
}

/// Which side a player is on: in a last-keep-standing match their alliance (see
/// `GameConfig::teams`), or their own if they play alone; otherwise (co-op, survival) everyone is
/// on one side, so nobody fights anybody but the waves.
pub fn team_of(config: &crate::maps::GameConfig, player: PlayerId) -> vs_combat::Team {
    match config.mode {
        crate::maps::MatchMode::LastKeepStanding => match config.teams.get(player.index()).copied().filter(|t| *t > 0) {
            // (Alliances count from 100, clear of the player numbers.)
            Some(t) => vs_combat::Team(100 + t),
            None => vs_combat::Team(player.0),
        },
        _ => vs_combat::Team(0),
    }
}

/// Units, soldiers and turrets join their owner's side (turrets then fire at rivals, soldiers
/// fight them).
#[allow(clippy::type_complexity)]
fn assign_teams(
    mut commands: Commands,
    config: Res<crate::maps::GameConfig>,
    q: Query<(Entity, &Owner), (Without<vs_combat::Team>, Or<(With<crate::workers::Worker>, With<Soldier>, With<vs_combat::Turret>)>)>,
) {
    for (e, owner) in &q {
        commands.entity(e).insert(team_of(&config, owner.0));
    }
}

/// Damage a soldier deals to a keep per blow.
pub(crate) const KEEP_DAMAGE: f32 = 2.5;
/// A soldier this close (horizontally) to a rival keep's wall hits it.
const KEEP_REACH: f32 = 1.5;
/// Hits a soldier's blow does to a rival turret's pillar block (or a rival's building or wall).
const PILLAR_HITS: u8 = 2;
/// Seconds a marching soldier must be held up by a rival's wall before it breaks through.
const BREACH_AFTER: f32 = 1.0;

/// Something a soldier can go for, as it was at the start of the tick.
/// The cell of the foe grid in [`soldier_ai`] that `at` is in.
fn foe_cell(at: Vec3) -> vs_core::glam::IVec2 {
    vs_core::glam::IVec2::new((at.x / 8.0).floor() as i32, (at.z / 8.0).floor() as i32)
}

#[derive(Clone, Copy)]
struct Foe {
    entity: Entity,
    at: Vec3,
    id: vs_core::NetId,
    team: Option<vs_combat::Team>,
    wave: bool,
}

/// What a soldier does about a foe it picked.
enum Aim {
    Unit(Entity, Vec3),
    /// A block to break: a rival turret's pillar, or one of a rival building's blocks.
    Pillar(vs_core::glam::IVec3),
    Keep(PlayerId, Vec3),
}

/// Height of a body's feet.
fn here_y(body: &CharacterBody) -> f32 {
    body.position.y
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn soldier_ai(
    time: Res<Time>,
    physics: Res<PhysicsConfig>,
    mut world: ResMut<VoxelWorld>,
    reg: Res<BlockRegistry>,
    blocks: Res<Blocks>,
    mut keeps: ResMut<PerPlayer<Keep>>,
    mut damage: ResMut<crate::enemy::BlockDamage>,
    config: Res<crate::maps::GameConfig>,
    book: Res<crate::rules::RuleBook>,
    mut set: ParamSet<(
        Query<(Entity, &mut Soldier, &mut CharacterBody, &mut Position, &mut Health, &vs_core::NetId, Option<&vs_combat::Team>), Without<Enemy>>,
        Query<(Entity, &Position, &Health, &vs_core::NetId, Option<&vs_combat::Team>, Has<Enemy>), Or<(With<Enemy>, With<vs_combat::Team>)>>,
        Query<&mut Health>,
    )>,
    pillars: Query<(&crate::turrets::TurretMount, &vs_core::NetId, Option<&vs_combat::Team>)>,
    buildings: Query<(&crate::buildings::Building, &vs_core::NetId, &Owner)>,
    nav: Res<Navigation>,
    mut fx: ResMut<Effects>,
    mut scratch: Local<Vec<Aabb>>,
) {
    let _profile = vs_core::profile::scope("soldier_ai");
    let dt = time.fixed_dt;
    // Everything that could be fought, as it stands now: wave enemies and units on a team.
    let foes: Vec<Foe> = set.p1().iter().filter(|(_, _, h, ..)| !h.dead()).map(|(e, p, _, id, team, wave)| Foe { entity: e, at: p.0, id: *id, team: team.copied(), wave }).collect();
    // Rival turrets' pillar blocks still standing, in NetId order.
    let mut pillar_blocks: Vec<(vs_core::NetId, Option<vs_combat::Team>, vs_core::glam::IVec3)> =
        pillars.iter().flat_map(|(m, id, team)| m.blocks.map(|b| (*id, team.copied(), b))).filter(|(.., b)| world.get(*b) != vs_voxel::BlockId::AIR).collect();
    pillar_blocks.sort_by_key(|(id, _, b)| (*id, b.y));
    let keep_teams: Vec<(PlayerId, vs_combat::Team, bool)> = keeps.iter().map(|(p, k)| (p, team_of(&config, p), k.destroyed())).collect();
    let versus = keeps.len() > 1;
    // Players' buildings in NetId order: whose side, where, and their blocks still standing
    // (turrets are fought by their pillars, above).
    let structures_scope = vs_core::profile::scope("soldiers: rival structures");
    let mut structures: Vec<(vs_core::NetId, vs_combat::Team, Vec3, Vec<vs_core::glam::IVec3>)> = if versus {
        buildings
            .iter()
            .filter(|(b, ..)| !matches!(b.kind, crate::buildings::BuildingKind::Turret(_)))
            .map(|(b, id, o)| (*id, team_of(&config, o.0), b.center(), b.blocks.iter().filter(|(p, blk)| world.get(*p) == *blk && *blk != vs_voxel::BlockId::AIR).map(|(p, _)| *p).collect::<Vec<_>>()))
            .filter(|(.., standing)| !standing.is_empty())
            .collect()
    } else {
        Vec::new()
    };
    structures.sort_by_key(|(id, ..)| *id);
    drop(structures_scope);
    // Foes any soldier could go for (wave enemies; rival units only in a game with rivals),
    // by 8-block cell: a soldier looks in the cells round it, not at every unit on the map
    // (thousands of workers have a team). Lookups only, never gone through.
    let mut foe_cells: vs_core::hash::FastHashMap<vs_core::glam::IVec2, Vec<u32>> = Default::default();
    for (i, f) in foes.iter().enumerate() {
        if f.wave || versus && f.team.is_some() {
            foe_cells.entry(foe_cell(f.at)).or_default().push(i as u32);
        }
    }
    let mut nearby: Vec<u32> = Vec::new();
    let mut hits: Vec<(vs_core::NetId, vs_core::NetId, Entity, f32)> = Vec::new();
    let mut keep_hits: Vec<(PlayerId, f32)> = Vec::new();
    let mut digs: Vec<vs_core::glam::IVec3> = Vec::new();
    // Where every soldier stands, in id order (they keep a little room between them).
    let crowd = crate::workers::Crowd::new(set.p0().iter().map(|(.., b, _, _, id, _)| (id.0 as u64, b.position)));
    let mut close_by = Vec::new();
    // Marches' next legs to search, all at once after the soldiers have moved: (who, the
    // search, straight there if it finds nothing).
    let mut legs: Vec<(vs_core::NetId, crate::navigation::PathRequest, Vec3)> = Vec::new();
    for (me, mut s, mut body, mut position, mut health, my_id, my_team) in set.p0().iter_mut() {
        let my_team = my_team.copied();
        let archer = s.archer;
        // Its kind's numbers (the game's rules).
        let kind = book.kind(s.kind);
        let (atk, speed) = (kind.attack(), kind.speed);
        s.calm = if health.hp < s.last_hp { 0.0 } else { s.calm + dt };
        if let Some(heal) = kind.heal
            && s.calm > heal.delay
        {
            health.hp = (health.hp + heal.rate * dt).min(health.max);
        }
        s.last_hp = health.hp;
        s.attack_cooldown -= dt;

        let center = body.aabb().center();
        // Guards fight what comes near their post; others what comes near them.
        let guard = s.guard;
        let near = |at: Vec3| match guard {
            Some(post) => Vec2::new(at.x - post.x, at.z - post.z).length() < DEFEND_RADIUS,
            None => at.distance(center) < AGGRO_RANGE,
        };
        let rival = |team: Option<vs_combat::Team>| versus && vs_combat::is_target(my_team, false, team);
        // The nearest wave enemy or rival unit (ties: lowest NetId), else a rival turret, else a
        // rival keep.
        // (Everything `near` allows is in the cells round the post or the soldier.)
        let (around, reach) = match guard {
            Some(post) => (post, DEFEND_RADIUS),
            None => (center, AGGRO_RANGE),
        };
        nearby.clear();
        let (lo, hi) = (foe_cell(around - Vec3::splat(reach)), foe_cell(around + Vec3::splat(reach)));
        for cz in lo.y..=hi.y {
            for cx in lo.x..=hi.x {
                if let Some(c) = foe_cells.get(&vs_core::glam::IVec2::new(cx, cz)) {
                    nearby.extend_from_slice(c);
                }
            }
        }
        let unit = nearby
            .iter()
            .map(|&i| &foes[i as usize])
            .filter(|f| f.entity != me && (f.wave || rival(f.team)) && near(f.at))
            .min_by(|a, b| a.at.distance(center).total_cmp(&b.at.distance(center)).then(a.id.cmp(&b.id)))
            .map(|f| Aim::Unit(f.entity, f.at));
        let pillar = || {
            pillar_blocks
                .iter()
                .filter(|(_, team, b)| rival(*team) && near(b.as_vec3() + Vec3::splat(0.5)))
                .min_by(|a, b| (a.2.as_vec3() + Vec3::splat(0.5)).distance(center).total_cmp(&(b.2.as_vec3() + Vec3::splat(0.5)).distance(center)))
                .map(|(.., b)| Aim::Pillar(*b))
        };
        let keep = keep_teams
            .iter()
            .filter(|(_, team, fallen)| !fallen && rival(Some(*team)))
            .map(|(p, ..)| (*p, keeps[*p].distance_xz(center), keeps[*p].center()))
            // (Archers: whenever it's in bowshot.)
            .filter(|(_, d, at)| *d < AGGRO_RANGE && near(*at) || *d < KEEP_REACH || archer && *d < atk.range - 2.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(p, d, at)| (d, Aim::Keep(p, at)));
        // A rival's building: its nearest block within reach of the ground it stands on (low
        // blocks first: the roof comes down once the walls go).
        let building = structures
            .iter()
            .filter(|(_, team, at, _)| rival(Some(*team)) && Vec2::new(at.x - center.x, at.z - center.z).length() < AGGRO_RANGE + 3.0 && near(*at))
            .flat_map(|(.., standing)| standing.iter())
            .map(|b| {
                let at = b.as_vec3() + Vec3::splat(0.5);
                let flat = Vec2::new(at.x - center.x, at.z - center.z).length();
                (flat + 2.0 * (at.y - here_y(&body) - 1.0).abs(), flat, *b)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.2.to_array().cmp(&b.2.to_array())))
            .filter(|(_, flat, _)| *flat < AGGRO_RANGE)
            .map(|(_, flat, b)| (flat, Aim::Pillar(b)));
        // Whichever rival structure is nearer: a building, or the keep.
        let structure = match (keep, building) {
            (Some(k), Some(b)) => Some(if b.0 < k.0 { b.1 } else { k.1 }),
            (k, b) => k.or(b).map(|x| x.1),
        };
        // (Archers leave pillars, walls and buildings to the swordsmen: arrows don't break blocks.)
        let aim = if s.archer { unit.or(structure.filter(|a| matches!(a, Aim::Keep(..)))) } else { unit.or_else(pillar).or(structure) };

        let here = body.position;
        let mut wish = Vec2::ZERO;
        s.engaged = aim.is_some();
        let ready = s.attack_cooldown <= 0.0;
        let mut struck = false;
        // An archer shoots from where it stands at anything in range it can see.
        let eye = center + Vec3::Y * 0.5;
        let in_sight = |at: Vec3| at.distance(eye) < atk.range && crate::enemy::line_clear(&world, &reg, eye, at);
        match aim {
            Some(Aim::Unit(target, at)) if s.archer => {
                if in_sight(at) {
                    if ready {
                        let id = foes.iter().find(|f| f.entity == target).map_or(vs_core::NetId(u32::MAX), |f| f.id);
                        hits.push((id, *my_id, target, atk.damage * atk.against.units));
                        fx.arrow(eye, at);
                        struck = true;
                    }
                } else {
                    wish = Vec2::new(at.x - here.x, at.z - here.z).normalize_or_zero() * speed;
                }
            }
            Some(Aim::Keep(p, at)) if s.archer => {
                if keeps[p].distance_xz(center) < atk.range - 2.0 {
                    if ready {
                        keep_hits.push((p, atk.damage * atk.against.keep));
                        fx.arrow(eye, at + Vec3::Y * 2.0);
                        struck = true;
                    }
                } else {
                    wish = Vec2::new(at.x - here.x, at.z - here.z).normalize_or_zero() * speed;
                }
            }
            Some(Aim::Unit(target, at)) => {
                if at.distance(center) < atk.range {
                    if ready {
                        let id = foes.iter().find(|f| f.entity == target).map_or(vs_core::NetId(u32::MAX), |f| f.id);
                        hits.push((id, *my_id, target, atk.damage * atk.against.units));
                        struck = true;
                    }
                } else {
                    wish = Vec2::new(at.x - here.x, at.z - here.z).normalize_or_zero() * speed;
                }
            }
            Some(Aim::Pillar(b)) => {
                let at = b.as_vec3() + Vec3::splat(0.5);
                if Vec2::new(at.x - center.x, at.z - center.z).length() < atk.range + 0.3 {
                    if ready {
                        digs.push(b);
                        struck = true;
                    }
                } else {
                    wish = Vec2::new(at.x - here.x, at.z - here.z).normalize_or_zero() * speed;
                }
            }
            Some(Aim::Keep(p, at)) => {
                if keeps[p].distance_xz(center) < KEEP_REACH {
                    if ready {
                        keep_hits.push((p, atk.damage * atk.against.keep));
                        struck = true;
                    }
                } else {
                    wish = Vec2::new(at.x - here.x, at.z - here.z).normalize_or_zero() * speed;
                }
            }
            None => {
                // A long march: the next leg once this one is walked (a short search toward the
                // destination; failing that, straight on, swimming what's in the way).
                if let (true, Some(to)) = (s.path.is_empty(), s.march) {
                    let dest = Vec2::new(to.x as f32 + 0.5, to.y as f32 + 0.5);
                    let off = dest - Vec2::new(here.x, here.z);
                    if off.length() <= 3.0 {
                        s.march = None;
                    } else {
                        // Blocked last time: veer left, right, further left, further right…
                        let veer = [0.0f32, 0.7, -0.7, 1.4, -1.4][s.detours as usize % 5];
                        let (c, sn) = (vs_core::dmath::cos(veer), vs_core::dmath::sin(veer));
                        let dir = off.normalize();
                        let dir = Vec2::new(dir.x * c - dir.y * sn, dir.x * sn + dir.y * c);
                        let step = Vec2::new(here.x, here.z) + dir * off.length().min(LEG);
                        let c = vs_core::glam::IVec2::new(step.x.floor() as i32, step.y.floor() as i32);
                        let last = off.length() <= LEG && s.detours == 0;
                        let goal = if last { to } else { c };
                        // (Searched with everyone else's legs after this loop: see below.)
                        let y = nav.surface_at(goal).map_or(here.y, |p| p.y as f32);
                        let straight = Vec3::new(goal.x as f32 + 0.5, y, goal.y as f32 + 0.5);
                        legs.push((*my_id, crate::navigation::PathRequest { from: here, goal: crate::navigation::Goal::Near { column: goal, radius: if last { 1 } else { 4 }, level: None }, budget: LEG_SEARCH }, straight));
                    }
                }
                let laddered = crate::navigation::ladders::on_ladder(&world, &reg, &body);
                let afloat = crate::water::swimming(&world, &reg, &body);
                while let Some(&wp) = s.path.first() {
                    let d = Vec2::new(wp.x - here.x, wp.z - here.z);
                    if (d.length() < 0.3 || (s.path.len() > 1 && d.length() < 0.6)) && crate::navigation::ladders::reached(laddered, afloat || reg.is_liquid(world.get(wp.floor().as_ivec3())) || nav.graph.node_at(vs_core::glam::IVec2::new(wp.x.floor() as i32, wp.z.floor() as i32), wp.y.round() as i32).is_none(), here, wp) {
                        s.path.remove(0);
                        continue;
                    }
                    wish = d.normalize_or_zero() * speed;
                    break;
                }
                // Back to the post after a fight (straight there: fights stay close to it).
                if let (true, Some(post)) = (s.path.is_empty(), guard) {
                    let d = Vec2::new(post.x - here.x, post.z - here.z);
                    if d.length() > 1.0 {
                        wish = d.normalize() * speed;
                    }
                }
            }
        }
        if struck {
            s.attack_cooldown = atk.interval;
        }

        // Standing still: don't stand on top of another soldier.
        if wish == Vec2::ZERO {
            crowd.near(body.position, &mut close_by);
            let push = crate::workers::safe_push(&nav, body.position, crate::workers::personal_space(my_id.0 as u64, body.position, &close_by));
            if push.length() > 0.02 {
                wish = push.normalize() * speed * 0.35;
            }
        }
        // A kind that doesn't move stays where it stands (it still fights what comes in reach).
        if !kind.mobile {
            wish = Vec2::ZERO;
            s.path.clear();
            s.march = None;
        }
        let geo = VoxelGeometry { world: &world, registry: &reg, passable: &[blocks.door] };
        let climbing = crate::physics::walk(&mut body, &mut wish, s.path.first().copied(), &GAIT, &geo, physics.gravity, dt, &mut scratch).climbing;
        let moved = Vec2::new(body.position.x - here.x, body.position.z - here.z).length();
        // (Climbing counts as getting somewhere.)
        s.stuck = if wish != Vec2::ZERO && moved < speed * dt * 0.25 && !climbing { s.stuck + dt } else { 0.0 };
        // Held up on the way (to a march's end, or a foe behind it) by a wall a player built
        // nearer a rival's keep than its own side's: break through it (the block ahead, or the
        // one above it to climb over).
        if versus && !s.archer && s.stuck > BREACH_AFTER && s.attack_cooldown <= 0.0 {
            let dir = wish.normalize_or_zero();
            let feet = body.position.floor().as_ivec3();
            let ahead = (body.position + Vec3::new(dir.x, 0.0, dir.y) * (body.half_extents.x + 0.45)).floor().as_ivec3();
            let ahead = vs_core::glam::IVec3::new(ahead.x, feet.y, ahead.z);
            let theirs = |b: vs_core::glam::IVec3| {
                let d = |own: bool| {
                    keep_teams
                        .iter()
                        .filter(|(_, team, fallen)| !fallen && (rival(Some(*team)) != own))
                        .map(|(p, ..)| keeps[*p].distance_xz(b.as_vec3()))
                        .fold(f32::MAX, f32::min)
                };
                blocks.is_player_built(world.get(b)) && d(false) < d(true)
            };
            if let Some(b) = [ahead, ahead + vs_core::glam::IVec3::Y].into_iter().find(|&b| theirs(b)) {
                digs.push(b);
                // (Breaking through goes at a swordsman's pace, archers too.)
                s.attack_cooldown = book.soldier.attack().interval;
                s.stuck = BREACH_AFTER * 0.5;
            }
        }
        // A march that's run into something it can't get past: plan the leg again, veering.
        if s.stuck > 2.0 && s.march.is_some() {
            s.stuck = 0.0;
            s.detours = s.detours.wrapping_add(1);
            s.path.clear();
        } else if moved > speed * dt * 0.5 && s.path.is_empty() {
            s.detours = 0;
        }
        position.0 = body.aabb().center();
    }
    // The marches' legs (see `Navigation::find_paths`).
    if !legs.is_empty() {
        let requests: Vec<crate::navigation::PathRequest> = legs.iter().map(|l| l.1).collect();
        let _p = vs_core::profile::scope("soldiers: march legs");
        let mut found: std::collections::BTreeMap<vs_core::NetId, Vec<Vec3>> =
            legs.iter().zip(nav.find_paths(&requests)).map(|((id, _, straight), p)| (*id, p.unwrap_or_else(|| vec![*straight]))).collect();
        for (.., mut s, _, _, _, id, _) in set.p0().iter_mut() {
            if let Some(path) = found.remove(id) {
                s.path = path;
            }
        }
    }
    // Blows land after everyone has chosen, in a fixed order (target, then attacker) so every
    // machine subtracts them the same way.
    hits.sort_by_key(|(target, attacker, ..)| (*target, *attacker));
    let mut healths = set.p2();
    for (.., target, amount) in hits {
        if let Ok(mut h) = healths.get_mut(target) {
            h.damage(amount);
        }
    }
    for (p, amount) in keep_hits {
        let k = &mut keeps[p];
        k.hp = (k.hp - amount).max(0.0);
    }
    for b in digs {
        let def = reg.get(world.get(b));
        if def.hardness == 0 {
            continue;
        }
        damage.hit(b, PILLAR_HITS);
        if damage.hits(b) >= def.hardness {
            damage.clear(b);
            world.set(b, vs_voxel::BlockId::AIR);
        }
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
