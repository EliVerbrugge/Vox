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
//! A rule set has the game's own kinds (workers, soldiers, archers, enemies, enemy archers,
//! brutes, and the five turrets: their ids must all be there, with numbers of the host's
//! choosing) and any kinds of units of its own: a kind uses one of the simulation's behaviours
//! (its role) with its own numbers and attacks. Players train their side's kinds; the waves are
//! made of the enemy side's (see [`WaveRules`]).

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin};

use crate::buildings::BuildingKind;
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
    /// What each wave is made of (`None`: as the difficulty says, with its archers and brutes).
    #[serde(default)]
    pub waves: Option<WaveRules>,
    /// Neutral camps and roamers (none in the standard rules).
    #[serde(default)]
    pub neutrals: NeutralRules,
}

/// Units of the neutral side, out in the wilds: they fight every player (not the waves).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct NeutralRules {
    /// Camps, placed when the game starts.
    pub camps: Vec<CampRule>,
    /// Groups that set out to raid the nearest keep from time to time.
    pub roamers: Vec<RoamerRule>,
}

/// A kind of camp: who's in it, where camps of it are, how they guard, what clearing one gives.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CampRule {
    /// Neutral kinds and how many of each a camp has.
    pub units: Vec<(String, u32)>,
    pub places: Places,
    /// Anyone this close to the camp (blocks) is attacked …
    pub alert: f32,
    /// … and chased this far from it before its guards go back.
    pub leash: f32,
    /// Goods for the player who clears a camp (the one whose units are nearest when it falls).
    pub reward: Vec<(crate::actions::Resource, u32)>,
}

/// Where camps go.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Places {
    /// At these tiles, `[x, z]`.
    At(Vec<[i32; 2]>),
    /// This many, on open land at least `from_keeps` blocks from every keep (and well apart).
    Spread { count: u32, from_keeps: f32 },
}

/// Raiders who set out now and then.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RoamerRule {
    /// Neutral kinds and how many of each a group has.
    pub units: Vec<(String, u32)>,
    /// Seconds into the game the first group sets out, and between groups.
    pub start: f32,
    pub interval: f32,
}

/// What the enemy waves are made of. Each wave's size comes from the difficulty; each of its
/// enemies is the first kind in `mix` that picks it, else `base`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct WaveRules {
    /// The kind most of a wave is (an enemy-side kind).
    pub base: String,
    pub mix: Vec<WaveMix>,
}

/// Some enemies of a wave being another kind.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct WaveMix {
    /// An enemy-side kind.
    pub kind: String,
    /// From this wave on (1 is the first).
    pub from: u32,
    pub pick: Pick,
}

/// Which enemies of a wave a [`WaveMix`] takes.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Pick {
    /// Every `n`th one (the `n`th, the `2n`th, …).
    EveryNth { n: u32 },
    /// The last `count` of the wave, and one more every `more_every` waves after `from` (0:
    /// never more). These come before any `EveryNth`.
    Last { count: u32, more_every: u32 },
}

/// Which side a unit fights for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Side {
    /// A player's (trained or recruited).
    Player,
    /// Comes in the waves.
    Enemy,
    /// Out in the wilds: camps and roamers (see [`NeutralRules`]). Its health, speed and damage
    /// are multiples of a first-wave enemy's (the difficulty's), like an enemy kind's.
    Neutral,
}

/// The simulation's behaviour a kind of unit uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Role {
    /// Gathers, carries, digs and builds (player side only); doesn't fight.
    Worker,
    /// Fights with its attacks: hand to hand if its first attack is melee, else at range.
    Fighter,
}

/// How clients may draw a kind they don't know.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Look {
    /// Body colour, red, green and blue from 0 to 1.
    pub colour: [f32; 3],
}

/// A kind of unit.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UnitKind {
    /// "worker", "soldier", "archer", "enemy", "enemy_archer", "brute".
    pub id: String,
    pub side: Side,
    pub role: Role,
    /// Moves about (false: stays where it stands, fighting what comes in reach).
    pub mobile: bool,
    /// What training or recruiting one costs (player side).
    pub cost: Vec<(crate::actions::Resource, u32)>,
    /// How clients draw it (`None`: as the game's own kind it's most like).
    pub look: Option<Look>,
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
    /// How far it sees, blocks, for its player's fog of war (`None`: 8 for workers, 10 for
    /// fighters hand to hand, their range for those that shoot, at least 12).
    #[serde(default)]
    pub sight: Option<f32>,
    /// What it attacks with: its first attack is used (a fighter needs one).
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

/// A kind of structure: one of the game's buildings and turrets (by its id, see
/// [`structure_id`]) with the rules' numbers, or a kind of the rules' own built on one of them
/// (`base`): it behaves like its base, with its own numbers.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StructureKind {
    /// The game's own: "house", "farm", "bolt_turret", … ([`structure_id`]); or the rules' own.
    pub id: String,
    /// A kind of the rules' own: the game's structure it's built on (its id). The game's own
    /// kinds have none.
    #[serde(default)]
    pub base: Option<String>,
    /// What it costs to build (`None`: its base's).
    #[serde(default)]
    pub cost: Option<Vec<(crate::actions::Resource, u32)>>,
    /// Houses and town centers: units it has room for (`None`: its base's).
    #[serde(default)]
    pub room: Option<u32>,
    /// Camps, docks and town centers: goods it holds of each kind (`None`: its base's).
    #[serde(default)]
    pub capacity: Option<u32>,
    /// Farms: food a harvest gives, and seconds the crop takes to ripen (`None`: its base's).
    #[serde(default)]
    pub harvest: Option<u32>,
    #[serde(default)]
    pub grow_secs: Option<f32>,
    /// How far it sees, blocks, for its player's fog of war (`None`: its base's; a turret's
    /// range, 6 for other buildings).
    #[serde(default)]
    pub sight: Option<f32>,
    /// What it fires (a turret's first attack; buildings: none).
    #[serde(default)]
    pub attacks: Vec<Attack>,
    /// Power it needs to fire (0: none).
    #[serde(default)]
    pub power: f32,
    /// A building's footprint, tiles east-west and north-south (its layout is made to fit).
    #[serde(default)]
    pub footprint: Option<[u32; 2]>,
}

/// The buildings whose footprint the rules choose: their id, and the smallest and largest
/// footprint (both ways). The rest keep theirs (the one-block ones, and the blacksmith, whose
/// anvil's place its smiths know by heart).
pub const RESIZABLE: [(BuildingKind, &str, u32, u32); 10] = [
    (BuildingKind::LumberCamp, "lumber_camp", 2, 8),
    (BuildingKind::MiningCamp, "mining_camp", 2, 8),
    (BuildingKind::TradingPost, "trading_post", 2, 8),
    (BuildingKind::Farm, "farm", 2, 10),
    (BuildingKind::CartDepot, "cart_depot", 2, 6),
    (BuildingKind::Workshop, "workshop", 2, 6),
    (BuildingKind::Dock, "dock", 3, 8),
    (BuildingKind::House, "house", 3, 7),
    (BuildingKind::TownCenter, "town_center", 3, 9),
    (BuildingKind::Fortress, "fortress", 5, 11),
];

/// The id of a resizable building's structure kind.
pub fn building_id(kind: BuildingKind) -> Option<&'static str> {
    RESIZABLE.iter().find(|r| r.0 == kind).map(|r| r.1)
}

/// Every building and turret the game has.
pub const GAME_STRUCTURES: [BuildingKind; 19] = [
    BuildingKind::LumberCamp,
    BuildingKind::MiningCamp,
    BuildingKind::Farm,
    BuildingKind::Windmill,
    BuildingKind::Turret(TurretKind::Bolt),
    BuildingKind::Turret(TurretKind::Frost),
    BuildingKind::Turret(TurretKind::Blast),
    BuildingKind::Turret(TurretKind::Sniper),
    BuildingKind::Turret(TurretKind::Naval),
    BuildingKind::Pallet,
    BuildingKind::CartDepot,
    BuildingKind::Dock,
    BuildingKind::House,
    BuildingKind::TradingPost,
    BuildingKind::Workshop,
    BuildingKind::Lamp,
    BuildingKind::Blacksmith,
    BuildingKind::TownCenter,
    BuildingKind::Fortress,
];

/// The id of one of the game's structures in the rules.
pub fn structure_id(kind: BuildingKind) -> &'static str {
    match kind {
        BuildingKind::Turret(k) => turret_id(k),
        BuildingKind::LumberCamp => "lumber_camp",
        BuildingKind::MiningCamp => "mining_camp",
        BuildingKind::Farm => "farm",
        BuildingKind::Windmill => "windmill",
        BuildingKind::Pallet => "pallet",
        BuildingKind::CartDepot => "cart_depot",
        BuildingKind::Dock => "dock",
        BuildingKind::House => "house",
        BuildingKind::TradingPost => "trading_post",
        BuildingKind::Workshop => "workshop",
        BuildingKind::Lamp => "lamp",
        BuildingKind::Blacksmith => "blacksmith",
        BuildingKind::TownCenter => "town_center",
        BuildingKind::Fortress => "fortress",
    }
}

/// The game's structure with this id.
pub fn game_structure(id: &str) -> Option<BuildingKind> {
    GAME_STRUCTURES.into_iter().find(|&k| structure_id(k) == id)
}

/// The standard numbers of one of the game's structures: room, capacity, harvest, growing time.
fn standard_numbers(kind: BuildingKind) -> (u32, u32, u32, f32) {
    use crate::buildings::{CAMP_CAPACITY, DOCK_CAPACITY, FARM_GROW_SECS, FARM_YIELD, TOWN_CENTER_CAPACITY};
    use crate::players::population::HOUSE_ROOM;
    match kind {
        BuildingKind::House => (HOUSE_ROOM, 0, 0, 0.0),
        BuildingKind::TownCenter => (2 * HOUSE_ROOM, TOWN_CENTER_CAPACITY, 0, 0.0),
        BuildingKind::LumberCamp | BuildingKind::MiningCamp => (0, CAMP_CAPACITY, 0, 0.0),
        BuildingKind::Dock => (0, DOCK_CAPACITY, 0, 0.0),
        BuildingKind::Farm => (0, 0, FARM_YIELD, FARM_GROW_SECS),
        _ => (0, 0, 0, 0.0),
    }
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
                role: Role::Worker,
                mobile: true,
                cost: amounts(&workers::train_cost()),
                look: None,
                speed: workers::SPEED,
                health: workers::WORKER_HP,
                size: [workers::WORKER_HALF.x, workers::WORKER_HALF.y],
                heal: Some(Heal { delay: workers::HEAL_DELAY, rate: workers::HEAL_RATE }),
                sight: None,
                attacks: Vec::new(),
            },
            UnitKind {
                id: "soldier".into(),
                side: Side::Player,
                role: Role::Fighter,
                mobile: true,
                cost: amounts(&military::recruit_cost()),
                look: None,
                speed: military::SPEED,
                health: military::SOLDIER_HP,
                size: [military::SOLDIER_HALF.x, military::SOLDIER_HALF.y],
                heal: Some(Heal { delay: military::HEAL_DELAY, rate: military::HEAL_RATE }),
                sight: None,
                attacks: vec![melee(military::DAMAGE, military::MELEE_RANGE, military::ATTACK_INTERVAL, Against { units: 1.0, structures: 1.0, keep: military::KEEP_DAMAGE / military::DAMAGE })],
            },
            UnitKind {
                id: "archer".into(),
                side: Side::Player,
                role: Role::Fighter,
                mobile: true,
                cost: amounts(&military::archer_cost()),
                look: None,
                speed: military::SPEED,
                health: military::ARCHER_HP,
                size: [military::SOLDIER_HALF.x, military::SOLDIER_HALF.y],
                heal: Some(Heal { delay: military::HEAL_DELAY, rate: military::HEAL_RATE }),
                sight: None,
                attacks: vec![ranged(military::ARROW_DAMAGE, military::ARCHER_RANGE, military::ARCHER_INTERVAL, Against { units: 1.0, structures: 1.0, keep: military::KEEP_DAMAGE * military::ARROW_KEEP_FACTOR / military::ARROW_DAMAGE })],
            },
            UnitKind {
                id: "enemy".into(),
                side: Side::Enemy,
                role: Role::Fighter,
                mobile: true,
                cost: Vec::new(),
                look: None,
                speed: 1.0,
                health: 1.0,
                size: [enemy::ENEMY_HALF.x, enemy::ENEMY_HALF.y],
                heal: None,
                sight: None,
                attacks: vec![melee(1.0, enemy::MELEE_REACH, enemy::ATTACK_INTERVAL, Against { units: 1.0, structures: 1.0, keep: enemy::KEEP_DAMAGE_FACTOR })],
            },
            UnitKind {
                id: "enemy_archer".into(),
                side: Side::Enemy,
                role: Role::Fighter,
                mobile: true,
                cost: Vec::new(),
                look: None,
                speed: 1.0,
                health: enemy::ARCHER_HEALTH,
                size: [enemy::ENEMY_HALF.x, enemy::ENEMY_HALF.y],
                heal: None,
                sight: None,
                attacks: vec![ranged(1.0, enemy::ARCHER_RANGE, enemy::ARCHER_INTERVAL, Against { units: 1.0, structures: 1.0, keep: enemy::KEEP_DAMAGE_FACTOR })],
            },
            UnitKind {
                id: "brute".into(),
                side: Side::Enemy,
                role: Role::Fighter,
                mobile: true,
                cost: Vec::new(),
                look: None,
                speed: enemy::BRUTE_SPEED,
                health: 1.0,
                size: [enemy::BRUTE_HALF.x, enemy::BRUTE_HALF.y],
                heal: None,
                sight: None,
                attacks: vec![melee(enemy::BRUTE_DAMAGE, enemy::MELEE_REACH, enemy::ATTACK_INTERVAL, Against { units: 1.0, structures: 2.0, keep: enemy::KEEP_DAMAGE_FACTOR })],
            },
        ];
        let structures = GAME_STRUCTURES
            .into_iter()
            .map(|kind| {
                let (room, capacity, harvest, grow) = standard_numbers(kind);
                let some = |n: u32| (n > 0).then_some(n);
                let mut s = StructureKind {
                    id: structure_id(kind).into(),
                    base: None,
                    cost: Some(amounts(&kind.cost())),
                    room: some(room),
                    capacity: some(capacity),
                    harvest: some(harvest),
                    grow_secs: (grow > 0.0).then_some(grow),
                    sight: None,
                    attacks: Vec::new(),
                    power: 0.0,
                    footprint: building_id(kind).map(|_| {
                        let f = kind.footprint();
                        [f.x as u32, f.y as u32]
                    }),
                };
                if let BuildingKind::Turret(k) = kind {
                    let t = k.base_stats();
                    s.attacks = vec![Attack {
                        kind: if t.aoe_radius > 0.0 { AttackKind::Area } else { AttackKind::Ranged },
                        damage: t.damage,
                        range: t.range,
                        interval: t.fire_interval,
                        projectile_speed: t.projectile_speed,
                        radius: t.aoe_radius,
                        effects: t.effects.iter().map(|e| Effect::from_combat(*e)).collect(),
                        against: Against { units: 1.0, structures: 1.0, keep: 1.0 },
                    }];
                    s.power = k.power_need();
                }
                s
            })
            .collect();
        Rules { name: "standard".into(), units, structures, waves: None, neutrals: NeutralRules::default() }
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
        // Grand halls: roomier buildings (5x5 houses, 7x7 town centers, 6x6 farms, 4x4 camps).
        let mut grand = standard.clone();
        grand.name = "grand halls".into();
        for (id, f) in [("house", 5), ("town_center", 7), ("farm", 6), ("lumber_camp", 4), ("mining_camp", 4)] {
            if let Some(s) = grand.structures.iter_mut().find(|s| s.id == id) {
                s.footprint = Some([f, f]);
            }
        }
        vec![standard, glass, long, Self::skirmish(), Self::wilds(), grand, Self::outposts()]
    }

    /// Standard, with structures of its own: longhouses (4x6, room for 8), watchtowers (bolt
    /// turrets that see further) and granaries (6x6 farms that give 20 a harvest); farms that
    /// give 12 a harvest and town centers that hold 500 of each good.
    fn outposts() -> Rules {
        use crate::actions::Resource::{Stone, Wood};
        let mut r = Rules::standard();
        r.name = "outposts".into();
        let own = |id: &str, base: &str| StructureKind { id: id.into(), base: Some(base.into()), cost: None, room: None, capacity: None, harvest: None, grow_secs: None, sight: None, attacks: Vec::new(), power: 0.0, footprint: None };
        let longhouse = StructureKind { footprint: Some([4, 6]), room: Some(8), cost: Some(vec![(Wood, 40), (Stone, 10)]), ..own("longhouse", "house") };
        let mut bolt = r.structure("bolt_turret").expect("standard").attacks[0].clone();
        bolt.range = 20.0;
        bolt.damage = 2.0;
        let watchtower = StructureKind { attacks: vec![bolt], cost: Some(vec![(Stone, 14), (Wood, 10)]), ..own("watchtower", "bolt_turret") };
        let granary = StructureKind { footprint: Some([6, 6]), harvest: Some(20), cost: Some(vec![(Wood, 20), (Stone, 10)]), ..own("granary", "farm") };
        r.structures.extend([longhouse, watchtower, granary]);
        if let Some(f) = r.structures.iter_mut().find(|s| s.id == "farm") {
            f.harvest = Some(12);
        }
        if let Some(t) = r.structures.iter_mut().find(|s| s.id == "town_center") {
            t.capacity = Some(500);
        }
        r
    }

    /// Skirmish, with bandits in the wilds: four camps of swordsmen and archers guarding gold
    /// and iron, and a band of raiders setting out every few minutes.
    fn wilds() -> Rules {
        let mut r = Self::skirmish();
        r.name = "wilds".into();
        let mut bandit = r.unit("enemy").expect("standard").clone();
        bandit.id = "bandit".into();
        bandit.side = Side::Neutral;
        bandit.health = 1.5;
        bandit.look = Some(Look { colour: [0.45, 0.35, 0.25] });
        let mut archer = r.unit("enemy_archer").expect("standard").clone();
        archer.id = "bandit_archer".into();
        archer.side = Side::Neutral;
        archer.look = Some(Look { colour: [0.35, 0.3, 0.2] });
        r.units.extend([bandit, archer]);
        use crate::actions::Resource::{Gold, Iron};
        r.neutrals = NeutralRules {
            camps: vec![CampRule {
                units: vec![("bandit".into(), 3), ("bandit_archer".into(), 2)],
                places: Places::Spread { count: 4, from_keeps: 70.0 },
                alert: 12.0,
                leash: 24.0,
                reward: vec![(Gold, 6), (Iron, 8)],
            }],
            roamers: vec![RoamerRule { units: vec![("bandit".into(), 4)], start: 300.0, interval: 240.0 }],
        };
        r
    }

    /// Standard, plus kinds of its own: spearmen (reach further, hit slower), sentries (archers
    /// that hold their ground) and runners (fast, frail enemies in every wave).
    fn skirmish() -> Rules {
        let mut r = Rules::standard();
        r.name = "skirmish".into();
        let soldier = r.unit("soldier").expect("standard").clone();
        let archer = r.unit("archer").expect("standard").clone();
        let enemy = r.unit("enemy").expect("standard").clone();
        let mut spear = soldier.clone();
        spear.id = "spearman".into();
        spear.health = 30.0;
        spear.speed = 4.0;
        spear.cost = vec![(crate::actions::Resource::Wood, 6), (crate::actions::Resource::Iron, 2), (crate::actions::Resource::Food, 15)];
        spear.look = Some(Look { colour: [0.2, 0.55, 0.55] });
        spear.attacks[0].range = 2.6;
        spear.attacks[0].damage = 2.0;
        spear.attacks[0].interval = 0.9;
        let mut sentry = archer.clone();
        sentry.id = "sentry".into();
        sentry.mobile = false;
        sentry.health = 20.0;
        sentry.cost = vec![(crate::actions::Resource::Wood, 10), (crate::actions::Resource::Food, 10)];
        sentry.look = Some(Look { colour: [0.55, 0.5, 0.2] });
        sentry.attacks[0].range = 16.0;
        let mut runner = enemy.clone();
        runner.id = "runner".into();
        runner.speed = 1.6;
        runner.health = 0.5;
        runner.look = Some(Look { colour: [0.9, 0.75, 0.15] });
        runner.attacks[0].damage = 0.6;
        r.units.extend([spear, sentry, runner]);
        r.waves = Some(WaveRules {
            base: "enemy".into(),
            mix: vec![
                WaveMix { kind: "brute".into(), from: 8, pick: Pick::Last { count: 1, more_every: crate::maps::BRUTE_EVERY } },
                WaveMix { kind: "runner".into(), from: 1, pick: Pick::EveryNth { n: 2 } },
                WaveMix { kind: "enemy_archer".into(), from: 3, pick: Pick::EveryNth { n: 3 } },
            ],
        });
        r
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
            if u.role == Role::Fighter && u.attacks.is_empty() {
                return Err(format!("{}: needs an attack", u.id));
            }
            if u.role == Role::Worker && u.side != Side::Player {
                return Err(format!("{}: only a player's units can be workers", u.id));
            }
            if u.cost.len() > 6 || u.cost.iter().any(|&(_, n)| n > 10_000) {
                return Err(format!("{}: a cost of at most 10000 of each good", u.id));
            }
            if let Some(l) = u.look
                && l.colour.iter().any(|c| !c.is_finite() || !(0.0..=1.0).contains(c))
            {
                return Err(format!("{}: colours go from 0 to 1", u.id));
            }
        }
        // The game's own kinds keep their side and role (the game relies on them).
        for (id, side, role) in [("worker", Side::Player, Role::Worker), ("soldier", Side::Player, Role::Fighter), ("archer", Side::Player, Role::Fighter), ("enemy", Side::Enemy, Role::Fighter), ("enemy_archer", Side::Enemy, Role::Fighter), ("brute", Side::Enemy, Role::Fighter)] {
            let u = self.unit(id).expect("checked above");
            if u.side != side || u.role != role {
                return Err(format!("{id}: the game's own kind keeps its side ({side:?}) and role ({role:?})"));
            }
        }
        let neutral = |id: &str| self.unit(id).is_some_and(|u| u.side == Side::Neutral);
        let n = &self.neutrals;
        if n.camps.len() > 16 || n.roamers.len() > 8 {
            return Err("At most 16 kinds of camp and 8 of roamers".into());
        }
        let group = |what: &str, units: &[(String, u32)]| -> Result<(), String> {
            if units.is_empty() || units.len() > 8 || units.iter().map(|(_, c)| *c).sum::<u32>() > 40 {
                return Err(format!("{what}: 1 to 8 kinds, at most 40 units in all"));
            }
            match units.iter().find(|(id, _)| !neutral(id)) {
                Some((id, _)) => Err(format!("{what}: \"{id}\" isn't a neutral kind")),
                None => Ok(()),
            }
        };
        for c in &n.camps {
            group("Camps", &c.units)?;
            within("Camps: alert", c.alert, Limit { lo: 1.0, hi: 60.0 })?;
            within("Camps: leash", c.leash, Limit { lo: c.alert, hi: 120.0 })?;
            match &c.places {
                Places::At(at) if at.is_empty() || at.len() > 32 => return Err("Camps: 1 to 32 places".into()),
                Places::Spread { count, from_keeps } if *count == 0 || *count > 32 || !(0.0..=1000.0).contains(from_keeps) => return Err("Camps: 1 to 32 spread at least 0 to 1000 blocks from the keeps".into()),
                _ => {}
            }
            if c.reward.len() > 6 || c.reward.iter().any(|&(_, n)| n > 10_000) {
                return Err("Camps: a reward of at most 10000 of each good".into());
            }
        }
        for r in &n.roamers {
            group("Roamers", &r.units)?;
            within("Roamers: start", r.start, Limit { lo: 0.0, hi: 36_000.0 })?;
            within("Roamers: interval", r.interval, Limit { lo: 30.0, hi: 36_000.0 })?;
        }
        if let Some(w) = &self.waves {
            let enemy_kind = |id: &str| self.unit(id).is_some_and(|u| u.side == Side::Enemy);
            if !enemy_kind(&w.base) {
                return Err(format!("Waves: \"{}\" isn't an enemy kind", w.base));
            }
            if w.mix.len() > 16 {
                return Err("Waves: at most 16 kinds mixed in".into());
            }
            for m in &w.mix {
                if !enemy_kind(&m.kind) {
                    return Err(format!("Waves: \"{}\" isn't an enemy kind", m.kind));
                }
                let ok = match m.pick {
                    Pick::EveryNth { n } => (1..=100).contains(&n),
                    Pick::Last { count, more_every } => count <= 100 && more_every <= 100,
                };
                if !ok || m.from > 1000 {
                    return Err(format!("Waves: {}: every 1 to 100th, the last 0 to 100 (one more every 0 to 100 waves), from wave 0 to 1000", m.kind));
                }
            }
        }
        for s in &self.structures {
            // What it is: one of the game's, or built on one.
            let base = match (game_structure(&s.id), &s.base) {
                (Some(k), None) => k,
                (Some(_), Some(_)) => return Err(format!("{}: the game's own kinds have no base", s.id)),
                (None, Some(b)) => match game_structure(b) {
                    Some(k) if k.retired() => return Err(format!("{}: {b} are no longer built", s.id)),
                    Some(k) => k,
                    None => return Err(format!("{}: \"{b}\" isn't one of the game's structures to build on", s.id)),
                },
                (None, None) => return Err(format!("\"{}\" isn't one of the game's structures: give it a base", s.id)),
            };
            match RESIZABLE.iter().find(|r| r.0 == base) {
                Some(&(_, _, lo, hi)) => match s.footprint {
                    Some([x, z]) if (lo..=hi).contains(&x) && (lo..=hi).contains(&z) => {}
                    None if s.base.is_some() => {}
                    _ => return Err(format!("{}: a footprint from {lo}x{lo} to {hi}x{hi}", s.id)),
                },
                None if s.footprint.is_some() => return Err(format!("{}: its footprint is its base's", s.id)),
                None => {}
            }
            if let Some(cost) = &s.cost
                && (cost.len() > 6 || cost.iter().any(|&(_, n)| n > 10_000))
            {
                return Err(format!("{}: a cost of at most 10000 of each good", s.id));
            }
            if s.room.is_some_and(|n| n > 200) || s.capacity.is_some_and(|n| n > 100_000) || s.harvest.is_some_and(|n| n > 1000) {
                return Err(format!("{}: room up to 200, capacity up to 100000, a harvest up to 1000", s.id));
            }
            if let Some(g) = s.grow_secs {
                within(&format!("{}: growing time", s.id), g, Limit { lo: 1.0, hi: 3600.0 })?;
            }
            if let BuildingKind::Turret(_) = base {
                within(&format!("{}: power", s.id), s.power, POWER)?;
                check_attacks(&s.id, &s.attacks)?;
                if s.attacks.is_empty() {
                    return Err(format!("{}: needs an attack", s.id));
                }
                if s.attacks[0].kind == AttackKind::Melee {
                    return Err(format!("{}: a turret shoots (ranged or area)", s.id));
                }
            } else if !s.attacks.is_empty() {
                return Err(format!("{}: buildings don't attack", s.id));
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
            let Some(s) = std.structure(&t.id) else {
                out.push(format!("{}: a new kind ({})", t.id, t.base.as_deref().unwrap_or("?")));
                continue;
            };
            let opt = |out: &mut Vec<String>, what: &str, a: Option<u32>, b: Option<u32>| {
                if a != b {
                    out.push(format!("{}: {what} {} → {}", t.id, a.unwrap_or(0), b.unwrap_or(0)));
                }
            };
            opt(&mut out, "room", s.room, t.room);
            opt(&mut out, "capacity", s.capacity, t.capacity);
            opt(&mut out, "harvest", s.harvest, t.harvest);
            if t.cost.is_some() && s.cost != t.cost {
                out.push(format!("{}: another cost", t.id));
            }
            if let (Some([a, b]), Some([c, d])) = (s.footprint, t.footprint)
                && [a, b] != [c, d]
            {
                out.push(format!("{}: {a}x{b} → {c}x{d}", t.id));
            }
            if let (Some(a), Some(b)) = (s.attacks.first(), t.attacks.first()) {
                num(&mut out, format!("{}: damage", t.id), a.damage, b.damage);
                num(&mut out, format!("{}: range", t.id), a.range, b.range);
                num(&mut out, format!("{}: interval", t.id), a.interval, b.interval);
            }
        }
        out
    }
}

/// A cost as a rule set lists it.
fn amounts(c: &vs_economy::Cost) -> Vec<(crate::actions::Resource, u32)> {
    c.0.iter().filter_map(|&(r, n)| crate::actions::Resource::of(r).map(|r| (r, n))).collect()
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
    pub id: String,
    pub side: Side,
    pub role: Role,
    pub mobile: bool,
    /// Its first attack is ranged or area (it shoots rather than closing in).
    pub ranged: bool,
    pub cost: vs_economy::Cost,
    pub look: Option<Look>,
    pub speed: f32,
    pub health: f32,
    pub half: vs_core::glam::Vec3,
    pub heal: Option<Heal>,
    /// How far it sees (fog of war), blocks.
    pub sight: f32,
    /// Its first attack (a worker's: none).
    pub attack: Option<Attack>,
}

impl UnitStats {
    fn of(u: &UnitKind) -> Self {
        Self {
            id: u.id.clone(),
            side: u.side,
            role: u.role,
            mobile: u.mobile,
            ranged: u.attacks.first().is_some_and(|a| a.kind != AttackKind::Melee),
            cost: vs_economy::Cost(u.cost.iter().map(|&(r, n)| (r.id(), n)).collect()),
            look: u.look,
            speed: u.speed,
            health: u.health,
            half: vs_core::glam::Vec3::new(u.size[0], u.size[1], u.size[0]),
            heal: u.heal,
            sight: u.sight.unwrap_or_else(|| match (u.role, u.attacks.first()) {
                (Role::Worker, _) | (_, None) => 8.0,
                (_, Some(a)) if a.kind == AttackKind::Melee => 10.0,
                (_, Some(a)) => a.range.max(12.0),
            }),
            attack: u.attacks.first().cloned(),
        }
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
    /// Every kind of unit, in the rules' order: a unit's [`Kind`] is its place here.
    pub kinds: Vec<UnitStats>,
    /// Where the game's own kinds are in `kinds`.
    pub ids: OwnKinds,
    waves: Option<WaveRules>,
    /// Neutral camps and roamers.
    pub neutrals: NeutralRules,
    /// Every kind of structure: the game's own (one each, standard numbers where the rules
    /// don't say) and then the rules' own. A building's [`StructureId`] is its place here.
    pub structures: Vec<StructureStats>,
    pub worker: UnitStats,
    pub soldier: UnitStats,
    pub archer: UnitStats,
    pub enemy: UnitStats,
    pub enemy_archer: UnitStats,
    pub brute: UnitStats,
}

/// A structure kind's numbers as the systems read them.
#[derive(Debug, Clone)]
pub struct StructureStats {
    pub id: String,
    /// The game's building it behaves like (itself, for the game's own).
    pub base: BuildingKind,
    pub footprint: vs_core::glam::IVec2,
    pub cost: vs_economy::Cost,
    pub room: u32,
    pub capacity: u32,
    pub harvest: u32,
    pub grow_secs: f32,
    /// Turrets: what they fire and the power they need.
    pub turret: Option<(vs_combat::TurretStats, f32)>,
    /// How far it sees (fog of war), blocks.
    pub sight: f32,
}

/// A building's structure kind: its place in [`RuleBook::structures`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, serde::Serialize, serde::Deserialize)]
pub struct StructureId(pub u16);

impl StructureStats {
    /// From a structure kind of the rules, built on `base`, filling what it leaves out from
    /// `fallback` (its base's numbers).
    fn of(s: &StructureKind, base: BuildingKind, fallback: Option<&StructureStats>) -> Self {
        let std = || {
            let (room, capacity, harvest, grow) = standard_numbers(base);
            (base.cost(), room, capacity, harvest, grow)
        };
        let (cost, room, capacity, harvest, grow) = match fallback {
            Some(f) => (f.cost.clone(), f.room, f.capacity, f.harvest, f.grow_secs),
            None => std(),
        };
        let turret = s.attacks.first().map(|a| {
            let stats = vs_combat::TurretStats {
                range: a.range,
                fire_interval: a.interval,
                damage: a.damage,
                projectile_speed: a.projectile_speed,
                aoe_radius: if a.kind == AttackKind::Area { a.radius } else { 0.0 },
                effects: a.effects.iter().map(|e| e.to_combat()).collect(),
            };
            (stats, s.power)
        });
        Self {
            id: s.id.clone(),
            base,
            footprint: s.footprint.map_or_else(|| fallback.map_or_else(|| base.footprint(), |f| f.footprint), |[x, z]| vs_core::glam::IVec2::new(x as i32, z as i32)),
            cost: s.cost.as_ref().map_or(cost, |c| vs_economy::Cost(c.iter().map(|&(r, n)| (r.id(), n)).collect())),
            room: s.room.unwrap_or(room),
            capacity: s.capacity.unwrap_or(capacity),
            harvest: s.harvest.unwrap_or(harvest),
            grow_secs: s.grow_secs.unwrap_or(grow),
            turret: turret.clone().or_else(|| fallback.and_then(|f| f.turret.clone())),
            sight: s.sight.unwrap_or(match (&turret, fallback) {
                (Some((t, _)), _) => t.range,
                (None, Some(f)) => f.sight,
                (None, None) => 6.0,
            }),
        }
    }
}

impl RuleBook {
    /// From checked rules (anything missing falls back to the standard kind).
    pub fn new(rules: &Rules) -> Self {
        let std = Rules::standard();
        let unit = |id: &str| UnitStats::of(rules.unit(id).or_else(|| std.unit(id)).expect("standard has every kind"));
        // The game's own structures first, in a fixed order (the rules' numbers, else the
        // standard ones), then the rules' own on top of their bases.
        let mut structures: Vec<StructureStats> = GAME_STRUCTURES
            .into_iter()
            .map(|k| {
                let id = structure_id(k);
                let s = rules.structure(id).or_else(|| std.structure(id)).expect("standard has every kind");
                StructureStats::of(s, k, None)
            })
            .collect();
        for s in rules.structures.iter().filter(|s| s.base.is_some()) {
            let Some(base) = s.base.as_deref().and_then(game_structure) else { continue };
            let fallback = structures[GAME_STRUCTURES.iter().position(|&k| k == base).expect("every kind")].clone();
            structures.push(StructureStats::of(s, base, Some(&fallback)));
        }
        let kinds: Vec<UnitStats> = rules.units.iter().map(UnitStats::of).collect();
        let at = |id: &str| kinds.iter().position(|k| k.id == id).map_or(0, |i| i as u16);
        let ids = OwnKinds { worker: at("worker"), soldier: at("soldier"), archer: at("archer"), enemy: at("enemy"), enemy_archer: at("enemy_archer"), brute: at("brute") };
        Self {
            kinds,
            ids,
            waves: rules.waves.clone(),
            neutrals: rules.neutrals.clone(),
            structures,
            worker: unit("worker"),
            soldier: unit("soldier"),
            archer: unit("archer"),
            enemy: unit("enemy"),
            enemy_archer: unit("enemy_archer"),
            brute: unit("brute"),
        }
    }

    /// The kind at place `k` (out of range: an ordinary enemy's, never expected).
    pub fn kind(&self, k: Kind) -> &UnitStats {
        self.kinds.get(k.0 as usize).unwrap_or(&self.enemy)
    }

    /// The kind with this id.
    pub fn find(&self, id: &str) -> Option<Kind> {
        self.kinds.iter().position(|k| k.id == id).map(|i| Kind(i as u16))
    }

    /// What the `nth` enemy (from 0) of wave `wave` is: by the rules' wave table, or without
    /// one by the difficulty (`settings`: every third an archer from `archers_from`, brutes
    /// last from `brutes_from`).
    pub fn wave_kind(&self, settings: &crate::maps::EnemySettings, wave: u32, nth: u32) -> Kind {
        let Some(w) = &self.waves else {
            let big = settings.is_brute(wave, nth);
            return Kind(if big {
                self.ids.brute
            } else if settings.is_archer(wave, nth) {
                self.ids.enemy_archer
            } else {
                self.ids.enemy
            });
        };
        let id = |s: &str| self.find(s).unwrap_or(Kind(self.ids.enemy));
        let size = settings.wave_size(wave);
        let mut from_end = 0u32;
        for m in w.mix.iter().filter(|m| wave >= m.from) {
            if let Pick::Last { count, more_every } = m.pick {
                let more = (wave - m.from).checked_div(more_every).unwrap_or(0);
                let n = count + more;
                if nth + from_end + n >= size && nth + from_end < size {
                    return id(&m.kind);
                }
                from_end += n;
            }
        }
        for m in w.mix.iter().filter(|m| wave >= m.from) {
            if let Pick::EveryNth { n } = m.pick
                && n > 0
                && nth % n == n - 1
            {
                return id(&m.kind);
            }
        }
        id(&w.base)
    }

    /// The structure kind of one of the game's buildings.
    pub fn own(&self, kind: BuildingKind) -> StructureId {
        StructureId(GAME_STRUCTURES.iter().position(|&k| k == kind).expect("every kind is in GAME_STRUCTURES") as u16)
    }

    /// A structure kind's numbers.
    pub fn structure(&self, s: StructureId) -> &StructureStats {
        self.structures.get(s.0 as usize).unwrap_or(&self.structures[0])
    }

    /// The structure kind with this id.
    pub fn find_structure(&self, id: &str) -> Option<StructureId> {
        self.structures.iter().position(|s| s.id == id).map(|i| StructureId(i as u16))
    }

    /// A building's numbers: its own kind's (`structure`, a kind of the rules' own) or its game
    /// kind's.
    pub fn stats(&self, kind: BuildingKind, structure: Option<StructureId>) -> &StructureStats {
        match structure {
            Some(s) => self.structure(s),
            None => self.structure(self.own(kind)),
        }
    }

    /// The footprint a new building of `kind` gets.
    pub fn footprint(&self, kind: BuildingKind) -> vs_core::glam::IVec2 {
        self.stats(kind, None).footprint
    }

    /// What one of the game's buildings costs.
    pub fn cost(&self, kind: BuildingKind) -> vs_economy::Cost {
        self.stats(kind, None).cost.clone()
    }

    /// A turret kind's stats (before upgrades).
    pub fn turret(&self, kind: TurretKind) -> vs_combat::TurretStats {
        self.stats(BuildingKind::Turret(kind), None).turret.clone().map(|t| t.0).unwrap_or_else(|| kind.base_stats())
    }

    /// Power a turret kind needs (0: none).
    pub fn turret_power(&self, kind: TurretKind) -> f32 {
        self.stats(BuildingKind::Turret(kind), None).turret.as_ref().map_or(0.0, |t| t.1)
    }
}

/// Where the game's own kinds of unit are in [`RuleBook::kinds`].
#[derive(Debug, Clone, Copy)]
pub struct OwnKinds {
    pub worker: u16,
    pub soldier: u16,
    pub archer: u16,
    pub enemy: u16,
    pub enemy_archer: u16,
    pub brute: u16,
}

/// A unit's kind: its place in the rules' list of kinds ([`RuleBook::kinds`]). The same in
/// every copy of a game (the rules travel with it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, serde::Serialize, serde::Deserialize)]
pub struct Kind(pub u16);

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
        let outposts = Rules::preset("outposts").unwrap().differences();
        for want in ["longhouse: a new kind (house)", "farm: harvest 10 → 12", "town_center: capacity 300 → 500"] {
            assert!(outposts.iter().any(|d| d == want), "{want} in {outposts:?}");
        }
    }

    #[test]
    fn without_a_wave_table_waves_are_made_as_the_difficulty_says_and_with_one_by_it() {
        let settings = crate::maps::EnemySettings::default();
        let std = RuleBook::default();
        for wave in 1..30 {
            for nth in 0..settings.wave_size(wave) {
                let k = std.wave_kind(&settings, wave, nth);
                let want = if settings.is_brute(wave, nth) { std.ids.brute } else if settings.is_archer(wave, nth) { std.ids.enemy_archer } else { std.ids.enemy };
                assert_eq!(k.0, want, "wave {wave}, enemy {nth}");
            }
        }
        // The same schedule as a table gives the same waves.
        let mut table = Rules::standard();
        table.waves = Some(WaveRules {
            base: "enemy".into(),
            mix: vec![
                WaveMix { kind: "brute".into(), from: settings.brutes_from, pick: Pick::Last { count: 1, more_every: crate::maps::BRUTE_EVERY } },
                WaveMix { kind: "enemy_archer".into(), from: settings.archers_from, pick: Pick::EveryNth { n: 3 } },
            ],
        });
        let book = RuleBook::new(&table);
        for wave in 1..30 {
            for nth in 0..settings.wave_size(wave) {
                assert_eq!(book.wave_kind(&settings, wave, nth), std.wave_kind(&settings, wave, nth), "wave {wave}, enemy {nth}");
            }
        }
        // Skirmish: runners every other one from the first wave.
        let sk = RuleBook::new(&Rules::preset("skirmish").unwrap());
        let runner = sk.find("runner").unwrap();
        assert_eq!(sk.wave_kind(&settings, 1, 1), runner);
        assert_ne!(sk.wave_kind(&settings, 1, 0), runner);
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
        fn bolt(r: &mut Rules) -> &mut StructureKind {
            r.structures.iter_mut().find(|s| s.id == "bolt_turret").unwrap()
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
            ("bolt_turret: attack projectile speed", Box::new(|r| bolt(r).attacks[0].projectile_speed = 500.0)),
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
            ("bolt_turret: a turret shoots", Box::new(|r| bolt(r).attacks[0].kind = AttackKind::Melee)),
            ("bolt_turret: power", Box::new(|r| bolt(r).power = 1000.0)),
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
