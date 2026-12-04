//! Game rules: what kinds of units and structures there are and what they can do, as data the
//! host of a lobby chooses (`docs/rules-plan.md`). [`Rules::standard`] is the game as it has
//! always been, built from the simulation's own constants, so a standard match plays exactly
//! as before.
//!
//! A rule set travels in [`crate::maps::GameConfig`] (sent in the lobby, kept in saves). Every
//! number is checked against limits when it comes in ([`Rules::check`]), so a rule set can't
//! make the simulation do unbounded work. At the start of a game the rules are resolved into a
//! [`RuleBook`] resource, which the systems read.
//!
//! This first version (R1) gives the numbers of the game's own kinds: workers, soldiers,
//! archers, enemies, enemy archers, brutes, and the five turrets. Their ids must all be there;
//! kinds of your own come with R2.

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin};

use crate::turrets::TurretKind;

/// A rule set.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Rules {
    /// What to call it in the lobby ("standard", or the host's own).
    pub name: String,
    /// Every kind of unit, by id.
    pub units: Vec<UnitKind>,
    /// Every kind of structure, by id (in this version: the turrets).
    pub structures: Vec<StructureKind>,
}

/// Which side a unit fights for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Side {
    /// A player's (trained or recruited).
    Player,
    /// Comes in the waves.
    Enemy,
}

/// A kind of unit.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UnitKind {
    /// "worker", "soldier", "archer", "enemy", "enemy_archer", "brute".
    pub id: String,
    pub side: Side,
    /// Walking speed, blocks a second. For enemies: a multiple of their wave's speed (the
    /// difficulty's).
    pub speed: f32,
    /// Hit points. For enemies: a multiple of their wave's (the difficulty's; a brute's also of
    /// the difficulty's brute toughness).
    pub health: f32,
    /// Body size, blocks: half its width and half its height.
    pub size: [f32; 2],
    /// Heals when left alone (player units).
    pub heal: Option<Heal>,
    /// What it attacks with: in this version the first attack is used (none: it doesn't fight).
    pub attacks: Vec<Attack>,
}

/// Healing after a while out of harm's way.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Heal {
    /// Seconds without being hurt before healing starts.
    pub delay: f32,
    /// Hit points a second.
    pub rate: f32,
}

/// One way of attacking.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Attack {
    pub kind: AttackKind,
    /// Damage a hit. For enemies: a multiple of their wave's (the difficulty's).
    pub damage: f32,
    /// How far it reaches, blocks.
    pub range: f32,
    /// Seconds between hits.
    pub interval: f32,
    /// Ranged and area attacks: how fast the shot flies, blocks a second (turrets).
    pub projectile_speed: f32,
    /// Area attacks: everything within this many blocks of the impact is hit.
    pub radius: f32,
    /// What a hit does besides damage.
    pub effects: Vec<Effect>,
    /// How hard it hits each kind of target, as multiples of `damage`.
    pub against: Against,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum AttackKind {
    /// Hand to hand.
    Melee,
    /// A shot at one target.
    Ranged,
    /// A shot that hits everything round where it lands.
    Area,
}

/// Something a hit does besides damage.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Effect {
    /// Movement slowed to `factor` (0 to 1) of its speed for `secs`.
    Slow { factor: f32, secs: f32 },
    /// `dps` damage a second for `secs`.
    Poison { dps: f32, secs: f32 },
}

/// Damage multipliers by target.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Against {
    /// Units.
    pub units: f32,
    /// Structures (a turret's pillar, walls): for enemies, how many strikes a blow counts as.
    pub structures: f32,
    /// A keep.
    pub keep: f32,
}

/// A kind of structure (in this version: a turret).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StructureKind {
    /// "bolt_turret", "frost_turret", "blast_turret", "sniper_tower", "naval_turret".
    pub id: String,
    /// What it fires (a turret's first attack).
    pub attacks: Vec<Attack>,
    /// Power it needs to fire (0: none).
    pub power: f32,
}

/// The ids of the game's own unit kinds, which every rule set has (this version).
pub const UNIT_IDS: [&str; 6] = ["worker", "soldier", "archer", "enemy", "enemy_archer", "brute"];

/// The id of each turret kind's structure.
pub fn turret_id(kind: TurretKind) -> &'static str {
    match kind {
        TurretKind::Bolt => "bolt_turret",
        TurretKind::Frost => "frost_turret",
        TurretKind::Blast => "blast_turret",
        TurretKind::Sniper => "sniper_tower",
        TurretKind::Naval => "naval_turret",
    }
}

/// Most unit and structure kinds a rule set may have.
pub const MAX_KINDS: usize = 64;
/// Most attacks and effects a kind may have.
pub const MAX_ATTACKS: usize = 4;
pub const MAX_EFFECTS: usize = 4;
/// Longest id or name.
pub const MAX_ID: usize = 32;

/// A limit a number must keep to, with what it's for (for refusals).
struct Limit {
    lo: f32,
    hi: f32,
}

const SPEED: Limit = Limit { lo: 0.1, hi: 20.0 };
const HEALTH: Limit = Limit { lo: 0.1, hi: 10_000.0 };
const SIZE: Limit = Limit { lo: 0.1, hi: 4.0 };
const DELAY: Limit = Limit { lo: 0.0, hi: 600.0 };
const RATE: Limit = Limit { lo: 0.0, hi: 1_000.0 };
const DAMAGE: Limit = Limit { lo: 0.0, hi: 10_000.0 };
const RANGE: Limit = Limit { lo: 0.5, hi: 80.0 };
const INTERVAL: Limit = Limit { lo: 0.05, hi: 600.0 };
const PROJECTILE: Limit = Limit { lo: 1.0, hi: 200.0 };
const RADIUS: Limit = Limit { lo: 0.0, hi: 16.0 };
const FACTOR: Limit = Limit { lo: 0.0, hi: 1.0 };
const SECS: Limit = Limit { lo: 0.0, hi: 120.0 };
const MULTIPLIER: Limit = Limit { lo: 0.0, hi: 100.0 };
const POWER: Limit = Limit { lo: 0.0, hi: 100.0 };

fn within(what: &str, v: f32, l: Limit) -> Result<(), String> {
    if v.is_finite() && v >= l.lo && v <= l.hi { Ok(()) } else { Err(format!("{what} must be from {} to {} (is {v})", l.lo, l.hi)) }
}

impl Rules {
    /// The game as it has always been.
    pub fn standard() -> Self {
        use crate::{enemy, military, workers};
        let none = Vec::new;
        let melee = |damage: f32, range: f32, interval: f32, against: Against| Attack { kind: AttackKind::Melee, damage, range, interval, projectile_speed: 0.0, radius: 0.0, effects: none(), against };
        let ranged = |damage: f32, range: f32, interval: f32, against: Against| Attack { kind: AttackKind::Ranged, damage, range, interval, projectile_speed: 0.0, radius: 0.0, effects: none(), against };
        let units = vec![
            UnitKind {
                id: "worker".into(),
                side: Side::Player,
                speed: workers::SPEED,
                health: workers::WORKER_HP,
                size: [workers::WORKER_HALF.x, workers::WORKER_HALF.y],
                heal: Some(Heal { delay: workers::HEAL_DELAY, rate: workers::HEAL_RATE }),
                attacks: Vec::new(),
            },
            UnitKind {
                id: "soldier".into(),
                side: Side::Player,
                speed: military::SPEED,
                health: military::SOLDIER_HP,
                size: [military::SOLDIER_HALF.x, military::SOLDIER_HALF.y],
                heal: Some(Heal { delay: military::HEAL_DELAY, rate: military::HEAL_RATE }),
                attacks: vec![melee(military::DAMAGE, military::MELEE_RANGE, military::ATTACK_INTERVAL, Against { units: 1.0, structures: 1.0, keep: military::KEEP_DAMAGE / military::DAMAGE })],
            },
            UnitKind {
                id: "archer".into(),
                side: Side::Player,
                speed: military::SPEED,
                health: military::ARCHER_HP,
                size: [military::SOLDIER_HALF.x, military::SOLDIER_HALF.y],
                heal: Some(Heal { delay: military::HEAL_DELAY, rate: military::HEAL_RATE }),
                attacks: vec![ranged(military::ARROW_DAMAGE, military::ARCHER_RANGE, military::ARCHER_INTERVAL, Against { units: 1.0, structures: 1.0, keep: military::KEEP_DAMAGE * military::ARROW_KEEP_FACTOR / military::ARROW_DAMAGE })],
            },
            UnitKind {
                id: "enemy".into(),
                side: Side::Enemy,
                speed: 1.0,
                health: 1.0,
                size: [enemy::ENEMY_HALF.x, enemy::ENEMY_HALF.y],
                heal: None,
                attacks: vec![melee(1.0, enemy::MELEE_REACH, enemy::ATTACK_INTERVAL, Against { units: 1.0, structures: 1.0, keep: enemy::KEEP_DAMAGE_FACTOR })],
            },
            UnitKind {
                id: "enemy_archer".into(),
                side: Side::Enemy,
                speed: 1.0,
                health: enemy::ARCHER_HEALTH,
                size: [enemy::ENEMY_HALF.x, enemy::ENEMY_HALF.y],
                heal: None,
                attacks: vec![ranged(1.0, enemy::ARCHER_RANGE, enemy::ARCHER_INTERVAL, Against { units: 1.0, structures: 1.0, keep: enemy::KEEP_DAMAGE_FACTOR })],
            },
            UnitKind {
                id: "brute".into(),
                side: Side::Enemy,
                speed: enemy::BRUTE_SPEED,
                health: 1.0,
                size: [enemy::BRUTE_HALF.x, enemy::BRUTE_HALF.y],
                heal: None,
                attacks: vec![melee(enemy::BRUTE_DAMAGE, enemy::MELEE_REACH, enemy::ATTACK_INTERVAL, Against { units: 1.0, structures: 2.0, keep: enemy::KEEP_DAMAGE_FACTOR })],
            },
        ];
        let structures = TurretKind::ALL
            .into_iter()
            .map(|k| {
                let s = k.base_stats();
                let attack = Attack {
                    kind: if s.aoe_radius > 0.0 { AttackKind::Area } else { AttackKind::Ranged },
                    damage: s.damage,
                    range: s.range,
                    interval: s.fire_interval,
                    projectile_speed: s.projectile_speed,
                    radius: s.aoe_radius,
                    effects: s.effects.iter().map(|e| Effect::from_combat(*e)).collect(),
                    against: Against { units: 1.0, structures: 1.0, keep: 1.0 },
                };
                StructureKind { id: turret_id(k).into(), attacks: vec![attack], power: k.power_need() }
            })
            .collect();
        Rules { name: "standard".into(), units, structures }
    }

    /// Named rule sets for the lobby.
    pub fn presets() -> Vec<Rules> {
        let standard = Rules::standard();
        // Glass cannons: everyone hits twice as hard and has half the health.
        let mut glass = standard.clone();
        glass.name = "glass cannons".into();
        for u in &mut glass.units {
            u.health *= 0.5;
            for a in &mut u.attacks {
                a.damage *= 2.0;
            }
        }
        for s in &mut glass.structures {
            for a in &mut s.attacks {
                a.damage *= 2.0;
            }
        }
        // Long bows: every ranged attack reaches half as far again.
        let mut long = standard.clone();
        long.name = "long bows".into();
        for a in long.units.iter_mut().flat_map(|u| &mut u.attacks).chain(long.structures.iter_mut().flat_map(|s| &mut s.attacks)) {
            if a.kind != AttackKind::Melee {
                a.range = (a.range * 1.5).min(RANGE.hi);
            }
        }
        vec![standard, glass, long]
    }

    /// The preset with this name.
    pub fn preset(name: &str) -> Option<Rules> {
        Self::presets().into_iter().find(|r| r.name == name)
    }

    /// Is this rule set one the game can run? `Err`: the first thing wrong, as a sentence.
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.chars().count() > MAX_ID {
            return Err(format!("The rule set needs a name of 1 to {MAX_ID} characters"));
        }
        if self.units.len() > MAX_KINDS || self.structures.len() > MAX_KINDS {
            return Err(format!("At most {MAX_KINDS} unit kinds and {MAX_KINDS} structure kinds"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for id in self.units.iter().map(|u| &u.id).chain(self.structures.iter().map(|s| &s.id)) {
            if id.is_empty() || id.chars().count() > MAX_ID || !id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
                return Err(format!("Kind id \"{id}\": 1 to {MAX_ID} lowercase letters, digits or _"));
            }
            if !seen.insert(id.as_str()) {
                return Err(format!("Two kinds called \"{id}\""));
            }
        }
        for id in UNIT_IDS {
            if !self.units.iter().any(|u| u.id == id) {
                return Err(format!("The rules need a unit kind \"{id}\""));
            }
        }
        for k in TurretKind::ALL {
            if !self.structures.iter().any(|s| s.id == turret_id(k)) {
                return Err(format!("The rules need a structure kind \"{}\"", turret_id(k)));
            }
        }
        for u in &self.units {
            let w = |field: &str| format!("{}: {field}", u.id);
            within(&w("speed"), u.speed, SPEED)?;
            within(&w("health"), u.health, HEALTH)?;
            within(&w("width"), u.size[0], SIZE)?;
            within(&w("height"), u.size[1], SIZE)?;
            if let Some(h) = u.heal {
                within(&w("heal delay"), h.delay, DELAY)?;
                within(&w("heal rate"), h.rate, RATE)?;
            }
            check_attacks(&u.id, &u.attacks)?;
            let fights = !matches!(u.id.as_str(), "worker");
            if fights && u.attacks.is_empty() {
                return Err(format!("{}: needs an attack", u.id));
            }
        }
        for s in &self.structures {
            within(&format!("{}: power", s.id), s.power, POWER)?;
            check_attacks(&s.id, &s.attacks)?;
            if s.attacks.is_empty() {
                return Err(format!("{}: needs an attack", s.id));
            }
            if s.attacks[0].kind == AttackKind::Melee {
                return Err(format!("{}: a turret shoots (ranged or area)", s.id));
            }
        }
        Ok(())
    }

    pub fn unit(&self, id: &str) -> Option<&UnitKind> {
        self.units.iter().find(|u| u.id == id)
    }

    pub fn structure(&self, id: &str) -> Option<&StructureKind> {
        self.structures.iter().find(|s| s.id == id)
    }

    /// What differs from the standard rules, as short lines ("soldier: health 25 → 50").
    pub fn differences(&self) -> Vec<String> {
        let std = Rules::standard();
        let mut out = Vec::new();
        let num = |out: &mut Vec<String>, what: String, a: f32, b: f32| {
            if a != b {
                out.push(format!("{what} {a} → {b}"));
            }
        };
        for u in &self.units {
            let Some(s) = std.unit(&u.id) else {
                out.push(format!("{}: a new kind", u.id));
                continue;
            };
            num(&mut out, format!("{}: speed", u.id), s.speed, u.speed);
            num(&mut out, format!("{}: health", u.id), s.health, u.health);
            if let (Some(a), Some(b)) = (s.attacks.first(), u.attacks.first()) {
                num(&mut out, format!("{}: damage", u.id), a.damage, b.damage);
                num(&mut out, format!("{}: range", u.id), a.range, b.range);
                num(&mut out, format!("{}: interval", u.id), a.interval, b.interval);
            }
        }
        for t in &self.structures {
            let Some(s) = std.structure(&t.id) else { continue };
            if let (Some(a), Some(b)) = (s.attacks.first(), t.attacks.first()) {
                num(&mut out, format!("{}: damage", t.id), a.damage, b.damage);
                num(&mut out, format!("{}: range", t.id), a.range, b.range);
                num(&mut out, format!("{}: interval", t.id), a.interval, b.interval);
            }
        }
        out
    }
}

impl Default for Rules {
    fn default() -> Self {
        Rules::standard()
    }
}

fn check_attacks(id: &str, attacks: &[Attack]) -> Result<(), String> {
    if attacks.len() > MAX_ATTACKS {
        return Err(format!("{id}: at most {MAX_ATTACKS} attacks"));
    }
    for a in attacks {
        let w = |field: &str| format!("{id}: attack {field}");
        within(&w("damage"), a.damage, DAMAGE)?;
        within(&w("range"), a.range, RANGE)?;
        within(&w("interval"), a.interval, INTERVAL)?;
        if a.kind != AttackKind::Melee && a.projectile_speed != 0.0 {
            within(&w("projectile speed"), a.projectile_speed, PROJECTILE)?;
        }
        within(&w("radius"), a.radius, RADIUS)?;
        within(&w("damage against units"), a.against.units, MULTIPLIER)?;
        within(&w("damage against structures"), a.against.structures, MULTIPLIER)?;
        within(&w("damage against keeps"), a.against.keep, MULTIPLIER)?;
        if a.effects.len() > MAX_EFFECTS {
            return Err(format!("{id}: at most {MAX_EFFECTS} effects an attack"));
        }
        for e in &a.effects {
            match *e {
                Effect::Slow { factor, secs } => {
                    within(&w("slow factor"), factor, FACTOR)?;
                    within(&w("slow seconds"), secs, SECS)?;
                }
                Effect::Poison { dps, secs } => {
                    within(&w("poison damage"), dps, DAMAGE)?;
                    within(&w("poison seconds"), secs, SECS)?;
                }
            }
        }
    }
    Ok(())
}

impl Effect {
    fn from_combat(e: vs_combat::Effect) -> Self {
        match e {
            vs_combat::Effect::Slow { factor, secs } => Effect::Slow { factor, secs },
            vs_combat::Effect::Poison { dps, secs } => Effect::Poison { dps, secs },
        }
    }

    fn to_combat(self) -> vs_combat::Effect {
        match self {
            Effect::Slow { factor, secs } => vs_combat::Effect::Slow { factor, secs },
            Effect::Poison { dps, secs } => vs_combat::Effect::Poison { dps, secs },
        }
    }
}

/// A unit kind's numbers as the systems read them.
#[derive(Debug, Clone)]
pub struct UnitStats {
    pub speed: f32,
    pub health: f32,
    pub half: vs_core::glam::Vec3,
    pub heal: Option<Heal>,
    /// Its first attack (a worker's: none).
    pub attack: Option<Attack>,
}

impl UnitStats {
    fn of(u: &UnitKind) -> Self {
        Self { speed: u.speed, health: u.health, half: vs_core::glam::Vec3::new(u.size[0], u.size[1], u.size[0]), heal: u.heal, attack: u.attacks.first().cloned() }
    }

    /// Its attack (the systems only ask kinds that have one: `check` sees to it).
    pub fn attack(&self) -> &Attack {
        self.attack.as_ref().expect("fighting kinds have an attack")
    }
}

/// The rules of the game being played, resolved for the systems: each of the game's own kinds'
/// numbers, ready to read.
#[derive(Resource, Debug, Clone)]
pub struct RuleBook {
    pub worker: UnitStats,
    pub soldier: UnitStats,
    pub archer: UnitStats,
    pub enemy: UnitStats,
    pub enemy_archer: UnitStats,
    pub brute: UnitStats,
    turrets: [(vs_combat::TurretStats, f32); 5],
}

impl RuleBook {
    /// From checked rules (anything missing falls back to the standard kind).
    pub fn new(rules: &Rules) -> Self {
        let std = Rules::standard();
        let unit = |id: &str| UnitStats::of(rules.unit(id).or_else(|| std.unit(id)).expect("standard has every kind"));
        let turret = |k: TurretKind| {
            let s = rules.structure(turret_id(k)).or_else(|| std.structure(turret_id(k))).expect("standard has every kind");
            let a = &s.attacks[0];
            let stats = vs_combat::TurretStats {
                range: a.range,
                fire_interval: a.interval,
                damage: a.damage,
                projectile_speed: a.projectile_speed,
                aoe_radius: if a.kind == AttackKind::Area { a.radius } else { 0.0 },
                effects: a.effects.iter().map(|e| e.to_combat()).collect(),
            };
            (stats, s.power)
        };
        Self {
            worker: unit("worker"),
            soldier: unit("soldier"),
            archer: unit("archer"),
            enemy: unit("enemy"),
            enemy_archer: unit("enemy_archer"),
            brute: unit("brute"),
            turrets: TurretKind::ALL.map(turret),
        }
    }

    /// A turret kind's stats (before upgrades).
    pub fn turret(&self, kind: TurretKind) -> vs_combat::TurretStats {
        self.turrets[Self::index(kind)].0.clone()
    }

    /// Power a turret kind needs (0: none).
    pub fn turret_power(&self, kind: TurretKind) -> f32 {
        self.turrets[Self::index(kind)].1
    }

    fn index(kind: TurretKind) -> usize {
        TurretKind::ALL.iter().position(|&k| k == kind).expect("every kind is in ALL")
    }
}

impl Default for RuleBook {
    fn default() -> Self {
        RuleBook::new(&Rules::standard())
    }
}

/// Resolves the game's rules (from its config) into the [`RuleBook`]. Installed before the
/// plugins that read it.
pub struct RulesPlugin;

impl Plugin for RulesPlugin {
    fn build(&self, app: &mut App) {
        let book = app.world.get_resource::<crate::maps::GameConfig>().map_or_else(RuleBook::default, |c| RuleBook::new(&c.rules));
        app.world.insert_resource(book);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_rules_and_presets_pass_their_own_checks() {
        for r in Rules::presets() {
            assert_eq!(r.check(), Ok(()), "{}", r.name);
        }
        assert!(Rules::standard().differences().is_empty());
    }

    #[test]
    fn the_rule_book_of_standard_rules_has_the_game_s_own_numbers() {
        let b = RuleBook::default();
        assert_eq!(b.soldier.health, crate::military::SOLDIER_HP);
        assert_eq!(b.archer.attack().range, crate::military::ARCHER_RANGE);
        for k in TurretKind::ALL {
            let (a, s) = (b.turret(k), k.base_stats());
            assert_eq!((a.range, a.fire_interval, a.damage, a.projectile_speed, a.aoe_radius, a.effects.len()), (s.range, s.fire_interval, s.damage, s.projectile_speed, s.aoe_radius, s.effects.len()), "{k:?}");
            assert_eq!(b.turret_power(k), k.power_need());
        }
    }

    /// Drafted by the local model from the limits, checked against the real messages.
    #[test]
    fn check_refuses_rules_outside_the_limits() {
        fn soldier(r: &mut Rules) -> &mut UnitKind {
            r.units.iter_mut().find(|u| u.id == "soldier").unwrap()
        }
        type BreakIt = Box<dyn Fn(&mut Rules)>;
        let cases: Vec<(&str, BreakIt)> = vec![
            ("name", Box::new(|r| r.name = String::new())),
            ("name", Box::new(|r| r.name = "x".repeat(MAX_ID + 1))),
            ("Two kinds called \"worker\"", Box::new(|r| soldier(r).id = "worker".into())),
            ("Kind id \"bad id!\"", Box::new(|r| soldier(r).id = "bad id!".into())),
            ("unit kind \"archer\"", Box::new(|r| r.units.retain(|u| u.id != "archer"))),
            ("structure kind \"sniper_tower\"", Box::new(|r| r.structures.retain(|s| s.id != "sniper_tower"))),
            ("soldier: speed", Box::new(|r| soldier(r).speed = 0.0)),
            ("soldier: health", Box::new(|r| soldier(r).health = f32::NAN)),
            ("soldier: width", Box::new(|r| soldier(r).size = [1e6, 1e6])),
            ("soldier: heal delay", Box::new(|r| soldier(r).heal = Some(Heal { delay: -1.0, rate: 1.0 }))),
            ("soldier: attack range", Box::new(|r| soldier(r).attacks[0].range = 0.0)),
            ("soldier: attack interval", Box::new(|r| soldier(r).attacks[0].interval = 0.0)),
            ("bolt_turret: attack projectile speed", Box::new(|r| r.structures[0].attacks[0].projectile_speed = 500.0)),
            ("soldier: attack slow factor", Box::new(|r| soldier(r).attacks[0].effects.push(Effect::Slow { factor: 1.5, secs: 1.0 }))),
            (
                "at most",
                Box::new(|r| {
                    let s = soldier(r);
                    let a = s.attacks[0].clone();
                    s.attacks.resize(MAX_ATTACKS + 1, a);
                }),
            ),
            ("soldier: needs an attack", Box::new(|r| soldier(r).attacks.clear())),
            ("bolt_turret: a turret shoots", Box::new(|r| r.structures[0].attacks[0].kind = AttackKind::Melee)),
            ("bolt_turret: power", Box::new(|r| r.structures[0].power = 1000.0)),
        ];
        for (expected, break_it) in cases {
            let mut r = Rules::standard();
            break_it(&mut r);
            match r.check() {
                Err(why) => assert!(why.contains(expected), "expected an error with {expected:?}, got {why:?}"),
                Ok(()) => panic!("rules broken for {expected:?} passed the checks"),
            }
        }
    }
}
