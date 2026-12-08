//! Combat: health, status effects, turrets and projectiles.
//!
//! Works purely on [`Position`] + components defined here, so it doesn't care whether targets
//! walk on voxels, navmeshes or anything else. Turrets fire at entities marked [`Hostile`], and
//! at entities on another [`Team`] than their own (sides in a versus match).
//! Modifiers compose: a turret has base damage, an optional area-of-effect radius, and any list
//! of [`Effect`]s applied on hit.
//!
//! Systems run in [`CombatSet`] in the fixed schedule; order your movement systems before it.
//! Removing dead entities is left to the game (it decides about loot, score, etc.).
//!
//! What a turret can see is the game's business: give the plugin a [`Sightline`] (the default,
//! `()`, sees everything in range).

use std::marker::PhantomData;

use bevy_ecs::prelude::*;
use bevy_ecs::system::{StaticSystemParam, SystemParam, SystemParamItem};
use vs_core::glam::Vec3;
use vs_core::{App, NetId, Plugin, Position, Time};

#[derive(Component, Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Health {
    pub hp: f32,
    pub max: f32,
}

impl Health {
    pub fn new(max: f32) -> Self {
        Self { hp: max, max }
    }
    pub fn dead(&self) -> bool {
        self.hp <= 0.0
    }
    pub fn damage(&mut self, amount: f32) {
        self.hp = (self.hp - amount).max(0.0);
    }
}

/// Turrets shoot at entities with this marker.
#[derive(Component, Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct Hostile;

/// Which side something is on. Turrets fire at anything on another team (as well as at
/// [`Hostile`]s); a turret without a team only fires at hostiles.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub struct Team(pub u8);

/// Is something on team `them` (and `hostile` or not) a target for a shooter on team `us`?
pub fn is_target(us: Option<Team>, hostile: bool, them: Option<Team>) -> bool {
    hostile || matches!((us, them), (Some(a), Some(b)) if a != b)
}

/// An on-hit modifier.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Effect {
    /// Multiply movement speed by `factor` (0..1) for `secs`.
    Slow { factor: f32, secs: f32 },
    /// Deal `dps` damage per second for `secs`.
    Poison { dps: f32, secs: f32 },
}

/// Active effects on an entity. Re-applying an effect refreshes it, keeping the strongest.
#[derive(Component, Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Status {
    slow_factor: f32,
    slow_left: f32,
    poison_dps: f32,
    poison_left: f32,
}

impl Status {
    pub fn apply(&mut self, e: Effect) {
        match e {
            Effect::Slow { factor, secs } => {
                self.slow_factor = if self.slow_left > 0.0 { self.slow_factor.min(factor) } else { factor };
                self.slow_left = self.slow_left.max(secs);
            }
            Effect::Poison { dps, secs } => {
                self.poison_dps = if self.poison_left > 0.0 { self.poison_dps.max(dps) } else { dps };
                self.poison_left = self.poison_left.max(secs);
            }
        }
    }

    /// Multiplier for movement speed.
    pub fn speed_multiplier(&self) -> f32 {
        if self.slow_left > 0.0 { self.slow_factor } else { 1.0 }
    }

    pub fn slowed(&self) -> bool {
        self.slow_left > 0.0
    }

    pub fn poisoned(&self) -> bool {
        self.poison_left > 0.0
    }

    fn tick(&mut self, dt: f32, health: &mut Health) {
        if self.poison_left > 0.0 {
            health.damage(self.poison_dps * dt.min(self.poison_left));
        }
        self.slow_left = (self.slow_left - dt).max(0.0);
        self.poison_left = (self.poison_left - dt).max(0.0);
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TurretStats {
    pub range: f32,
    pub fire_interval: f32,
    pub damage: f32,
    pub projectile_speed: f32,
    /// 0 = single target; otherwise everything hostile within this radius of impact is hit.
    pub aoe_radius: f32,
    pub effects: Vec<Effect>,
}

#[derive(Component, Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Turret {
    pub stats: TurretStats,
    pub cooldown: f32,
    /// Direction the turret last aimed, for presentation.
    pub aim: Vec3,
    #[serde(skip)]
    pub target: Option<Entity>,
    /// When false the turret tracks targets but holds fire (e.g. no power). Set by the game.
    pub enabled: bool,
}

impl Turret {
    pub fn new(stats: TurretStats) -> Self {
        Self { stats, cooldown: 0.0, aim: Vec3::X, target: None, enabled: true }
    }
}

#[derive(Component, Debug, Clone)]
pub struct Projectile {
    /// The shooter's team: an area hit spares its own side.
    pub team: Option<Team>,
    /// Where it was fired from (the game may stop it on the way, e.g. at a wall).
    pub origin: Vec3,
    pub target: Entity,
    pub target_pos: Vec3,
    pub speed: f32,
    pub damage: f32,
    pub aoe_radius: f32,
    pub effects: Vec<Effect>,
}

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CombatSet;

/// Whether a turret at `from` can see a target at `to`: the world it stands in (terrain,
/// walls, …) is the game's, which reads it through this system parameter.
pub trait Sightline: SystemParam + 'static {
    fn clear(params: &SystemParamItem<Self>, from: Vec3, to: Vec3) -> bool;
}

/// Nothing ever blocks the view.
impl Sightline for () {
    fn clear(_: &(), _: Vec3, _: Vec3) -> bool {
        true
    }
}

/// Installs combat; turrets see through `S` (see [`Sightline`]).
pub struct CombatPlugin<S: Sightline = ()>(PhantomData<fn() -> S>);

impl<S: Sightline> Default for CombatPlugin<S> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

impl<S: Sightline> Plugin for CombatPlugin<S> {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems((tick_status, turret_fire::<S>, move_projectiles).chain().in_set(CombatSet));
    }
}

fn tick_status(time: Res<Time>, mut q: Query<(&mut Status, &mut Health)>) {
    for (mut s, mut h) in &mut q {
        s.tick(time.fixed_dt, &mut h);
    }
}

/// What turrets and projectiles can hit: hostiles, and things on a team.
type Targets<'w, 's> = Query<'w, 's, (Entity, &'static Position, &'static Health, Option<&'static NetId>, Has<Hostile>, Option<&'static Team>), Or<(With<Hostile>, With<Team>)>>;

fn turret_fire<S: Sightline>(mut commands: Commands, time: Res<Time>, mut turrets: Query<(&mut Turret, &Position, Option<&Team>)>, targets: Targets, sight: StaticSystemParam<S>) {
    let mut candidates: Vec<(f32, u32, Entity)> = Vec::new();
    for (mut turret, tp, team) in &mut turrets {
        let team = team.copied();
        turret.cooldown -= time.fixed_dt;
        let range2 = turret.stats.range * turret.stats.range;
        let sees = |to: Vec3| S::clear(&sight, tp.0, to);

        // Keep the current target while it's valid and in sight, otherwise take the nearest one
        // in sight.
        let current = turret
            .target
            .and_then(|e| targets.get(e).ok())
            .filter(|(.., hostile, them)| is_target(team, *hostile, them.copied()))
            .filter(|(_, p, h, ..)| !h.dead() && p.0.distance_squared(tp.0) <= range2 && sees(p.0));
        // Nearest in range and in sight; equal distances go to the lowest NetId so every machine
        // agrees. (Sight is the costly test: nearest first, until one is in view.)
        let target = current.or_else(|| {
            candidates.clear();
            candidates.extend(
                targets
                    .iter()
                    .filter(|(.., hostile, them)| is_target(team, *hostile, them.copied()))
                    .filter(|(_, p, h, ..)| !h.dead() && p.0.distance_squared(tp.0) <= range2)
                    .map(|(e, p, _, id, ..)| (p.0.distance_squared(tp.0), id.map_or(u32::MAX, |n| n.0), e)),
            );
            candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            candidates.iter().filter_map(|c| targets.get(c.2).ok()).find(|(_, p, ..)| sees(p.0))
        });

        turret.target = target.map(|t| t.0);
        let Some((entity, pos, ..)) = target else { continue };
        turret.aim = (pos.0 - tp.0).normalize_or(turret.aim);
        if turret.cooldown > 0.0 || !turret.enabled {
            continue;
        }
        turret.cooldown = turret.stats.fire_interval;
        let s = &turret.stats;
        commands.spawn((
            Position(tp.0),
            Projectile {
                team,
                origin: tp.0,
                target: entity,
                target_pos: pos.0,
                speed: s.projectile_speed,
                damage: s.damage,
                aoe_radius: s.aoe_radius,
                effects: s.effects.clone(),
            },
        ));
    }
}

#[allow(clippy::type_complexity)]
fn move_projectiles(
    mut commands: Commands,
    time: Res<Time>,
    mut projectiles: Query<(Entity, &mut Projectile, &mut Position), (Without<Hostile>, Without<Team>)>,
    mut hostiles: Query<(Entity, &Position, &mut Health, Option<&mut Status>, Has<Hostile>, Option<&Team>), Or<(With<Hostile>, With<Team>)>>,
) {
    let dt = time.fixed_dt;
    for (pe, mut proj, mut pos) in &mut projectiles {
        if let Ok((_, tp, ..)) = hostiles.get(proj.target) {
            proj.target_pos = tp.0;
        }
        let to = proj.target_pos - pos.0;
        let step = proj.speed * dt;
        if to.length() > step {
            pos.0 += to.normalize() * step;
            continue;
        }

        // Impact.
        let impact = proj.target_pos;
        commands.entity(pe).despawn();
        let r2 = proj.aoe_radius * proj.aoe_radius;
        for (e, p, mut h, status, hostile, them) in &mut hostiles {
            if !is_target(proj.team, hostile, them.copied()) {
                continue;
            }
            let hit = if proj.aoe_radius > 0.0 { p.0.distance_squared(impact) <= r2 } else { e == proj.target };
            if !hit || h.dead() {
                continue;
            }
            h.damage(proj.damage);
            if let Some(mut s) = status {
                for &fx in &proj.effects {
                    s.apply(fx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_stack_and_expire() {
        let mut s = Status::default();
        let mut h = Health::new(10.0);
        s.apply(Effect::Slow { factor: 0.5, secs: 1.0 });
        s.apply(Effect::Slow { factor: 0.7, secs: 2.0 });
        assert_eq!(s.speed_multiplier(), 0.5, "strongest slow wins");
        s.apply(Effect::Poison { dps: 2.0, secs: 1.0 });
        for _ in 0..30 {
            s.tick(0.1, &mut h);
        }
        assert!((h.hp - 8.0).abs() < 1e-3, "poison deals dps * secs, got {}", h.hp);
        assert_eq!(s.speed_multiplier(), 1.0);
    }

    #[test]
    fn turret_kills_with_aoe() {
        let mut app = App::new(60.0);
        app.add_plugin(CombatPlugin::<()>::default());
        let stats = TurretStats {
            range: 10.0,
            fire_interval: 0.5,
            damage: 1.0,
            projectile_speed: 30.0,
            aoe_radius: 2.0,
            effects: vec![Effect::Slow { factor: 0.5, secs: 1.0 }],
        };
        app.world.spawn((Turret::new(stats), Position(Vec3::ZERO)));
        let a = app.world.spawn((Hostile, Position(Vec3::new(5.0, 0.0, 0.0)), Health::new(3.0), Status::default())).id();
        let b = app.world.spawn((Hostile, Position(Vec3::new(5.0, 0.0, 1.0)), Health::new(3.0), Status::default())).id();
        let far = app.world.spawn((Hostile, Position(Vec3::new(50.0, 0.0, 0.0)), Health::new(3.0))).id();
        for _ in 0..60 {
            app.update(1.0 / 60.0);
        }
        assert!(app.world.get::<Health>(a).unwrap().hp < 3.0);
        assert!(app.world.get::<Health>(b).unwrap().hp < 3.0, "splash hits the neighbour");
        assert!(app.world.get::<Status>(b).unwrap().slowed());
        assert_eq!(app.world.get::<Health>(far).unwrap().hp, 3.0);
    }

    #[test]
    fn a_turret_on_a_team_fires_at_rivals_and_spares_its_own_side() {
        let mut app = App::new(60.0);
        app.add_plugin(CombatPlugin::<()>::default());
        let stats = TurretStats { range: 10.0, fire_interval: 0.3, damage: 1.0, projectile_speed: 30.0, aoe_radius: 3.0, effects: Vec::new() };
        app.world.spawn((Turret::new(stats.clone()), Position(Vec3::ZERO), Team(0)));
        let friend = app.world.spawn((Team(0), Position(Vec3::new(4.0, 0.0, 0.2)), Health::new(5.0))).id();
        let rival = app.world.spawn((Team(1), Position(Vec3::new(4.0, 0.0, 0.0)), Health::new(5.0))).id();
        // A turret with no team (single player) ignores teams altogether.
        app.world.spawn((Turret::new(stats), Position(Vec3::new(100.0, 0.0, 0.0))));
        let bystander = app.world.spawn((Team(1), Position(Vec3::new(104.0, 0.0, 0.0)), Health::new(5.0))).id();
        for _ in 0..60 {
            app.update(1.0 / 60.0);
        }
        assert!(app.world.get::<Health>(rival).unwrap().hp < 5.0, "the rival is shot");
        assert_eq!(app.world.get::<Health>(friend).unwrap().hp, 5.0, "the splash spares its own side");
        assert_eq!(app.world.get::<Health>(bystander).unwrap().hp, 5.0, "no team, no rivals");
    }

    /// A wall along x = 3 for the test below: nothing on the far side can be seen.
    #[derive(Resource)]
    struct WallAt(f32);

    impl Sightline for Res<'static, WallAt> {
        fn clear(wall: &Res<WallAt>, from: Vec3, to: Vec3) -> bool {
            (from.x < wall.0) == (to.x < wall.0)
        }
    }

    #[test]
    fn a_turret_shoots_only_what_it_can_see() {
        let mut app = App::new(60.0);
        app.world.insert_resource(WallAt(3.0));
        app.add_plugin(CombatPlugin::<Res<'static, WallAt>>::default());
        let stats = TurretStats { range: 10.0, fire_interval: 0.3, damage: 1.0, projectile_speed: 30.0, aoe_radius: 0.0, effects: Vec::new() };
        app.world.spawn((Turret::new(stats), Position(Vec3::ZERO)));
        // The hidden one is nearer, but behind the wall.
        let hidden = app.world.spawn((Hostile, NetId(1), Position(Vec3::new(4.0, 0.0, 0.0)), Health::new(5.0))).id();
        let seen = app.world.spawn((Hostile, NetId(2), Position(Vec3::new(-6.0, 0.0, 0.0)), Health::new(5.0))).id();
        for _ in 0..60 {
            app.update(1.0 / 60.0);
        }
        assert_eq!(app.world.get::<Health>(hidden).unwrap().hp, 5.0, "nothing is shot through the wall");
        assert!(app.world.get::<Health>(seen).unwrap().hp < 5.0, "the one in sight is shot");
    }
}
