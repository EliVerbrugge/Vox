//! Buildings: multi-block structures that workers construct from a blueprint.
//!
//! Placing one pays its cost up front and posts a construction job per block (no hauling
//! needed). When every block is in place the building comes alive and gains its role:
//! drop-off camp, farm, windmill (power) or turret. If it loses too many blocks it stops working.

use std::collections::BTreeSet;

use bevy_ecs::prelude::*;
use vs_combat::Turret;
use vs_core::glam::{IVec2, IVec3, Vec3};
use vs_core::{App, NetId, Plugin, Position, Time};
use vs_economy::{Cost, ResourceId, Stock};
use vs_power::{PowerNode, PowerSet, Powered};
use vs_voxel::{BlockId, VoxelWorld};

use crate::SimSet;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::storage::Store;
use crate::resources::{BARS, FOOD, GOLD, IRON, STONE, Stockpile, WOOD};
use crate::turrets::{TurretKind, TurretMount};
use crate::workers::{Jobs, Planner, WorkJob};
use crate::world::Blocks;

/// A building being taken down: its blocks are dug out (yielding nothing) and what it's worth
/// comes back as they go: three quarters of what it cost when it's destroyed (its upgrade too;
/// of a ruin, of the share still standing), all of what was built when a blueprint is cancelled.
#[derive(Component, Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Demolishing {
    /// 75% of the cost, scaled by the standing share.
    pub basis: Stock,
    /// Standing blocks when the job started.
    pub total: u32,
    /// Already refunded.
    pub paid: Stock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum BuildingKind {
    /// Drop-off for wood.
    LumberCamp,
    /// Drop-off for stone, iron and gold.
    MiningCamp,
    /// Grows food for workers to harvest.
    Farm,
    /// Produces power for nearby turrets.
    Windmill,
    Turret(TurretKind),
    /// Stores one resource, stacked tall.
    Pallet,
    /// Builds carts that haul goods in bulk.
    CartDepot,
    /// On the shore: stores goods and builds boats that ferry them along the water.
    Dock,
    /// Room for more workers and soldiers (raises the population cap).
    House,
    /// Merchants buy and sell goods for gold here.
    TradingPost,
    /// Turret upgrades are bought here, for gold.
    Workshop,
    /// Lights up the ground around it at night; needs power.
    Lamp,
    /// Smiths forge metal bars from iron and wood (keep level 4).
    Blacksmith,
    /// A second hub (keep level 3): trains workers and soldiers, takes goods, shelters recalled
    /// workers, and has room for 10.
    TownCenter,
    /// A walled stronghold (keep level 4) with a heavy gun on each corner tower: a bolt
    /// thrower, a frost cannon, a mortar and a great bow, stronger than any turret.
    Fortress,
}

impl BuildingKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::LumberCamp => "Lumber camp",
            Self::MiningCamp => "Mining camp",
            Self::Farm => "Farm",
            Self::Windmill => "Windmill",
            Self::Turret(k) => k.name(),
            Self::Pallet => "Pallet",
            Self::CartDepot => "Cart depot",
            Self::Dock => "Dock",
            Self::House => "House",
            Self::TradingPost => "Trading post",
            Self::Workshop => "Tinkerer's workshop",
            Self::Lamp => "Lamp post",
            Self::Blacksmith => "Blacksmith",
            Self::TownCenter => "Town center",
            Self::Fortress => "Fortress",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::LumberCamp => "🪵",
            Self::MiningCamp => "⚒️",
            Self::Farm => "🌾",
            Self::Windmill => "🌬️",
            Self::Turret(TurretKind::Frost) => "❄️",
            Self::Turret(TurretKind::Blast) => "💥",
            Self::Turret(TurretKind::Sniper) => "🎯",
            Self::Pallet => "📦",
            Self::CartDepot => "🛒",
            Self::Dock => "⚓",
            Self::House => "🏠",
            Self::TradingPost => "⚖️",
            Self::Turret(TurretKind::Bolt) => "🏹",
            Self::Turret(TurretKind::Naval) => "⚓",
            Self::Workshop => "🔧",
            Self::Lamp => "💡",
            Self::Blacksmith => "🔨",
            Self::TownCenter => "🏛️",
            Self::Fortress => "🏰",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::LumberCamp => "Workers drop off wood here",
            Self::MiningCamp => "Workers drop off stone, iron and gold here",
            Self::Farm => "Grows food; workers harvest it",
            Self::Windmill => "Powers turrets within range",
            Self::Turret(TurretKind::Frost) => "Slows enemies; needs power",
            Self::Turret(TurretKind::Blast) => "Splash + poison; needs power",
            Self::Turret(TurretKind::Sniper) => "Huge range, very slow, heavy shots; needs power",
            Self::Turret(TurretKind::Bolt) => "Hand-cranked: needs no power, but fires slowly",
            Self::Turret(TurretKind::Naval) => "Floats on the water near one of your docks; guards rivers and shores, needs no power",
            Self::Pallet => "Stores up to 200 of one resource",
            Self::CartDepot => "Builds carts: 40 goods per trip, hauled automatically",
            Self::Dock => "On the shore: stores goods; builds boats that ferry 200 at a time",
            Self::House => "Room for 5 more workers or soldiers",
            Self::TradingPost => "Merchants buy and sell wood, stone, food, iron and metal bars for gold",
            Self::Workshop => "Buy turret upgrades with gold (the top levels with metal bars): damage, range and fire rate",
            Self::Lamp => "Lights up the night around it; needs power",
            Self::Blacksmith => "Assign smiths to forge metal bars from iron and wood",
            Self::TownCenter => "Trains workers and soldiers, takes goods, shelters recalled workers; room for 10",
            Self::Fortress => "Four heavy guns (bolts, frost, mortar, great bow) on stone towers; needs no power",
        }
    }

    pub fn cost(self) -> Cost {
        match self {
            Self::LumberCamp => Cost::of(&[(WOOD, 25)]),
            Self::MiningCamp => Cost::of(&[(WOOD, 20), (STONE, 10)]),
            Self::Farm => Cost::of(&[(WOOD, 20)]),
            Self::Windmill => Cost::of(&[(WOOD, 25), (STONE, 10)]),
            Self::Turret(k) => k.cost(),
            Self::Pallet => Cost::of(&[(WOOD, 5)]),
            Self::CartDepot => Cost::of(&[(WOOD, 40), (STONE, 10)]),
            Self::Dock => Cost::of(&[(WOOD, 30), (STONE, 10)]),
            Self::House => Cost::of(&[(WOOD, 20), (STONE, 5)]),
            Self::TradingPost => Cost::of(&[(WOOD, 40), (STONE, 15)]),
            Self::Workshop => Cost::of(&[(WOOD, 30), (STONE, 20), (IRON, 4)]),
            Self::Lamp => Cost::of(&[(WOOD, 4), (IRON, 1)]),
            Self::Blacksmith => Cost::of(&[(WOOD, 40), (STONE, 30), (IRON, 6)]),
            Self::TownCenter => Cost::of(&[(WOOD, 120), (STONE, 150), (IRON, 20), (GOLD, 10)]),
            Self::Fortress => Cost::of(&[(STONE, 420), (WOOD, 80), (IRON, 30), (BARS, 12)]),
        }
    }

    /// Drop-off camps are no longer built (pallets store goods now); old saves keep theirs.
    pub fn retired(self) -> bool {
        matches!(self, Self::LumberCamp | Self::MiningCamp)
    }

    /// Keep level needed before this can be built.
    pub fn keep_level(self) -> u8 {
        match self {
            Self::Windmill | Self::TradingPost | Self::Workshop | Self::Lamp => crate::keep::ELECTRICITY_LEVEL,
            Self::Blacksmith | Self::Fortress | Self::Turret(TurretKind::Blast) => crate::keep::INDUSTRY_LEVEL,
            Self::Turret(k) if k.power_need() > 0.0 => crate::keep::ELECTRICITY_LEVEL,
            Self::CartDepot | Self::Dock | Self::TownCenter | Self::Turret(TurretKind::Naval) => crate::keep::LOGISTICS_LEVEL,
            _ => 1,
        }
    }

    /// Footprint in columns (x, z).
    pub fn footprint(self) -> IVec2 {
        match self {
            Self::LumberCamp | Self::MiningCamp | Self::TradingPost => IVec2::new(3, 3),
            Self::Farm => IVec2::new(4, 4),
            Self::Windmill | Self::Turret(_) | Self::Pallet | Self::Lamp => IVec2::ONE,
            Self::CartDepot | Self::Workshop => IVec2::new(2, 2),
            Self::Dock => IVec2::new(4, 4),
            Self::House | Self::Blacksmith => IVec2::new(3, 3),
            Self::TownCenter => IVec2::new(5, 5),
            Self::Fortress => IVec2::new(7, 7),
        }
    }

    /// What upgrading a finished building costs (`None`: it has no upgrade).
    pub fn upgrade_cost(self) -> Option<Cost> {
        match self {
            Self::House => Some(Cost::of(&[(WOOD, 20), (STONE, 20)])),
            Self::Windmill => Some(Cost::of(&[(WOOD, 20), (STONE, 10), (IRON, 5)])),
            _ => None,
        }
    }

    /// What the upgrade does, for its button and the tech tree.
    pub fn upgrade_effect(self) -> &'static str {
        match self {
            Self::House => "A raised roof and a chimney: room for 5 more",
            Self::Windmill => "Taller, with bigger sails: twice the power, wider reach",
            _ => "",
        }
    }

    /// The keep level upgrades need.
    pub const UPGRADE_LEVEL: u8 = crate::keep::LOGISTICS_LEVEL;

    /// The blocks an upgrade adds, relative to the footprint's minimum corner at floor level.
    /// They go where the building has nothing yet (workers build into empty cells).
    fn upgrade_layout(self, b: &Blocks) -> Vec<(IVec3, BlockId)> {
        match self {
            // A brick chimney at the back corner and the roof's peak raised a step.
            Self::House => vec![(IVec3::new(2, 3, 2), b.stone_bricks), (IVec3::new(2, 4, 2), b.stone_bricks), (IVec3::new(1, 4, 1), b.roof_tiles)],
            // Two more storeys of tower: the sails turn higher up.
            Self::Windmill => vec![(IVec3::new(0, 4, 0), b.planks), (IVec3::new(0, 5, 0), b.planks)],
            _ => Vec::new(),
        }
    }

    /// Blocks relative to the footprint's minimum corner at floor level.
    fn layout(self, b: &Blocks) -> Vec<(IVec3, BlockId)> {
        let mut out = Vec::new();
        match self {
            Self::LumberCamp | Self::MiningCamp => {
                let post = if self == Self::LumberCamp { b.beam } else { b.wall };
                for (x, z) in [(0, 0), (2, 0), (0, 2), (2, 2)] {
                    for y in 0..2 {
                        out.push((IVec3::new(x, y, z), post));
                    }
                }
                for z in 0..3 {
                    for x in 0..3 {
                        out.push((IVec3::new(x, 2, z), b.planks));
                    }
                }
            }
            Self::Farm => {
                for z in 0..4 {
                    for x in 0..4 {
                        out.push((IVec3::new(x, 0, z), b.crop_bed));
                    }
                }
            }
            Self::Pallet => out.push((IVec3::ZERO, b.pallet)),
            Self::Windmill => {
                for y in 0..4 {
                    out.push((IVec3::new(0, y, 0), b.planks));
                }
            }
            Self::CartDepot => {
                // Two posts on opposite corners holding up a plank roof.
                // Nothing solid fills the floor, so workers can always reach every block.
                out.push((IVec3::new(0, 0, 0), b.planks));
                out.push((IVec3::new(1, 0, 1), b.planks));
                for z in 0..2 {
                    for x in 0..2 {
                        out.push((IVec3::new(x, 1, z), b.planks));
                    }
                }
            }
            Self::Dock => {
                // A plank deck on four timber corner posts, with room on it for pallets of goods.
                for (x, z) in [(0, 0), (3, 0), (0, 3), (3, 3)] {
                    out.push((IVec3::new(x, 0, z), b.beam));
                }
                for z in 0..4 {
                    for x in 0..4 {
                        out.push((IVec3::new(x, 1, z), b.planks));
                    }
                }
            }
            // A plank raft at the water's surface round the gun's two-block mount.
            Self::Turret(TurretKind::Naval) => {
                out.push((IVec3::ZERO, b.turret_base));
                for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
                    out.push((d, b.planks));
                }
                out.push((IVec3::Y, b.turret_base));
            }
            Self::Turret(_) => {
                out.push((IVec3::ZERO, b.turret_base));
                out.push((IVec3::Y, b.turret_base));
            }
            Self::Lamp => {
                // A timber post with the lamp on top.
                out.push((IVec3::ZERO, b.beam));
                out.push((IVec3::Y, b.beam));
                out.push((IVec3::new(0, 2, 0), b.lamp));
            }
            Self::Workshop => {
                // A stone-footed shed with dark plank walls, a timber roof and a brick chimney.
                for z in 0..2 {
                    for x in 0..2 {
                        out.push((IVec3::new(x, 0, z), b.stone_bricks));
                        out.push((IVec3::new(x, 1, z), b.dark_planks));
                        out.push((IVec3::new(x, 2, z), b.beam));
                    }
                }
                out.push((IVec3::new(0, 3, 0), b.dark_bricks));
            }
            Self::House => {
                // A cottage: plank walls two high round a room, timber corners, a doorway in the
                // front, and a stepped red roof (eaves over the whole house, the ridge along the
                // middle). Builders reach the roof's middle and the ridge from the doorway or over the walls.
                for z in 0..3 {
                    for x in 0..3 {
                        let edge = x != 1 || z != 1;
                        let doorway = x == 1 && z == 0;
                        if edge && !doorway {
                            let corner = (x == 0 || x == 2) && (z == 0 || z == 2);
                            let wall = if corner { b.beam } else { b.planks };
                            out.push((IVec3::new(x, 0, z), wall));
                            out.push((IVec3::new(x, 1, z), wall));
                        }
                        out.push((IVec3::new(x, 2, z), b.roof_tiles));
                    }
                }
                for x in 0..3 {
                    out.push((IVec3::new(x, 3, 1), b.roof_tiles));
                }
            }
            Self::TownCenter => {
                // A hall: brick footing, timber-framed plank walls with a doorway in the front, a
                // tiled roof over it all, and a bell tower with a lamp in the middle.
                for z in 0..5 {
                    for x in 0..5 {
                        let edge = x == 0 || x == 4 || z == 0 || z == 4;
                        let doorway = x == 2 && z == 0;
                        let corner = (x == 0 || x == 4) && (z == 0 || z == 4);
                        if edge && !doorway {
                            out.push((IVec3::new(x, 0, z), b.stone_bricks));
                            out.push((IVec3::new(x, 1, z), if corner { b.beam } else { b.planks }));
                        }
                        if edge {
                            out.push((IVec3::new(x, 2, z), if corner { b.beam } else { b.planks }));
                        }
                        out.push((IVec3::new(x, 3, z), b.roof_tiles));
                    }
                }
                out.push((IVec3::new(2, 4, 2), b.beam));
                out.push((IVec3::new(2, 5, 2), b.lamp));
            }
            Self::Fortress => {
                // Stone walls four high round an open yard, battlements along the top, and a
                // tower three higher on each corner for the guns.
                for z in 0..7 {
                    for x in 0..7 {
                        let edge = x == 0 || x == 6 || z == 0 || z == 6;
                        if !edge {
                            continue;
                        }
                        for y in 0..4 {
                            out.push((IVec3::new(x, y, z), b.stone_bricks));
                        }
                        let corner = (x == 0 || x == 6) && (z == 0 || z == 6);
                        if corner {
                            for y in 4..6 {
                                out.push((IVec3::new(x, y, z), b.dark_bricks));
                            }
                        } else if (x + z) % 2 == 0 {
                            out.push((IVec3::new(x, 4, z), b.wall));
                        }
                    }
                }
            }
            Self::Blacksmith => {
                // An open-fronted smithy: a brick forge along the back with a chimney in one corner,
                // two timber posts at the front, a plank roof over the front two rows. The middle
                // of the floor stays open: the smith works there.
                for (x, z) in [(0, 0), (2, 0)] {
                    for y in 0..2 {
                        out.push((IVec3::new(x, y, z), b.beam));
                    }
                }
                for x in 0..2 {
                    for y in 0..2 {
                        out.push((IVec3::new(x, y, 2), b.dark_bricks));
                    }
                }
                for y in 0..4 {
                    out.push((IVec3::new(2, y, 2), b.dark_bricks));
                }
                for z in 0..2 {
                    for x in 0..3 {
                        out.push((IVec3::new(x, 2, z), b.dark_planks));
                    }
                }
            }
            Self::TradingPost => {
                // A market stall: four timber posts under a striped awning (the floor stays open
                // so workers can reach every block).
                for (x, z) in [(0, 0), (2, 0), (0, 2), (2, 2)] {
                    for y in 0..2 {
                        out.push((IVec3::new(x, y, z), b.beam));
                    }
                }
                for z in 0..3 {
                    for x in 0..3 {
                        out.push((IVec3::new(x, 2, z), if x == 1 { b.dark_planks } else { b.birch_planks }));
                    }
                }
            }
        }
        out
    }

    fn foundation(self, b: &Blocks) -> BlockId {
        match self {
            Self::Farm => b.dirt,
            _ => b.stone,
        }
    }
}

#[derive(Component, Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Building {
    pub kind: BuildingKind,
    /// Footprint minimum corner, at floor level.
    pub origin: IVec3,
    /// Every block it consists of (foundation included), absolute.
    pub blocks: Vec<(IVec3, BlockId)>,
    pub complete: bool,
    /// Its materials have all been delivered (construction can start).
    pub supplied: bool,
    /// Upgraded (houses and windmills, keep level 3): its additions are built.
    #[serde(default)]
    pub upgraded: bool,
    /// An upgrade is under way: materials on their way, or the additions being built.
    #[serde(default)]
    pub upgrading: bool,
    /// A fortress's guns (one entity each), given ids when it's finished.
    #[serde(default)]
    pub guns: Vec<NetId>,
}

impl Building {
    /// The blocks its upgrade adds, absolute.
    pub fn upgrade_blocks(&self, b: &Blocks) -> Vec<(IVec3, BlockId)> {
        self.kind.upgrade_layout(b).into_iter().map(|(r, blk)| (self.origin + r, blk)).collect()
    }

    pub fn footprint(&self) -> (IVec2, IVec2) {
        let lo = IVec2::new(self.origin.x, self.origin.z);
        (lo, lo + self.kind.footprint() - IVec2::ONE)
    }

    pub fn center(&self) -> Vec3 {
        let f = self.kind.footprint().as_vec2();
        self.origin.as_vec3() + Vec3::new(f.x * 0.5, 0.0, f.y * 0.5)
    }

    fn intact_fraction(&self, world: &VoxelWorld) -> f32 {
        let ok = self.blocks.iter().filter(|(p, b)| world.get(*p) == *b).count();
        ok as f32 / self.blocks.len().max(1) as f32
    }
}

/// Crop growth on a finished farm.
#[derive(Component, Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct Farm {
    /// 0 = just planted, 1 = ripe.
    pub growth: f32,
    pub harvest_posted: bool,
}

#[derive(Component, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Windmill;

/// Marks a finished town center: a store, a place to train units and a shelter.
#[derive(Component, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TownCenter;

/// What a town center stores, per resource.
pub const TOWN_CENTER_CAPACITY: u32 = 300;

pub const FARM_GROW_SECS: f32 = 80.0;
pub const FARM_YIELD: u32 = 10;
const WINDMILL_POWER: f32 = 5.0;
const WINDMILL_RANGE: f32 = 16.0;
/// An upgraded windmill: power and range.
const WINDMILL_UPGRADED_POWER: f32 = 10.0;
const WINDMILL_UPGRADED_RANGE: f32 = 24.0;
/// Power a lamp post draws.
pub const LAMP_POWER: f32 = 0.5;
/// A finished building with less than this fraction of its blocks stops working.
const RUIN_THRESHOLD: f32 = 0.6;
/// What a camp stores, per resource it takes.
pub const CAMP_CAPACITY: u32 = 100;
/// What a dock stores, per resource.
pub const DOCK_CAPACITY: u32 = 200;

pub fn resource_mask(rs: &[ResourceId]) -> u32 {
    rs.iter().fold(0, |m, r| m | 1 << r.0)
}

/// Where a building would go and what it would take.
#[derive(Debug, Clone)]
pub struct Placement {
    pub origin: IVec3,
    pub blocks: Vec<(IVec3, BlockId)>,
    /// Columns covered, for previews.
    pub columns: Vec<IVec2>,
}

/// Work out a placement centred on `column`, or say why it can't go there.
pub fn plan(kind: BuildingKind, column: IVec2, p: &Planner, taken: &[(IVec2, IVec2)]) -> Result<Placement, &'static str> {
    if kind == BuildingKind::Turret(TurretKind::Naval) {
        return plan_naval(column, p, taken);
    }
    let size = kind.footprint();
    let lo = column - (size - IVec2::ONE) / 2;
    let hi = lo + size - IVec2::ONE;
    let mut columns = Vec::new();
    let (mut floor, mut lowest) = (i32::MIN, i32::MAX);
    for z in lo.y..=hi.y {
        for x in lo.x..=hi.x {
            let c = IVec2::new(x, z);
            columns.push(c);
            let s = p.nav.surface_at(c).ok_or("Outside the map")?;
            if p.nav.is_water(c) {
                return Err("Can't build on water");
            }
            if p.near_keep(c) {
                return Err("Too close to a keep: keep 4 blocks clear round it");
            }
            if taken.iter().any(|(a, b)| c.cmpge(*a).all() && c.cmple(*b).all()) {
                return Err("Another building is in the way");
            }
            floor = floor.max(s.y);
            lowest = lowest.min(s.y);
        }
    }
    if kind == BuildingKind::Dock && !columns.iter().any(|c| (-2..=2).any(|dz| (-2..=2).any(|dx| p.nav.is_water(*c + IVec2::new(dx, dz))))) {
        return Err("Docks go on the shore, next to water");
    }
    if floor - lowest > 2 {
        return Err("Ground too uneven");
    }
    let origin = IVec3::new(lo.x, floor, lo.y);
    let mut blocks = Vec::new();
    for &c in &columns {
        let s = p.nav.surface_at(c).unwrap();
        for y in s.y..floor {
            blocks.push((IVec3::new(c.x, y, c.y), kind.foundation(p.blocks)));
        }
    }
    blocks.extend(kind.layout(p.blocks).into_iter().map(|(r, b)| (origin + r, b)));
    for (q, _) in &blocks {
        let existing = p.world.get(*q);
        if !(existing.is_air() || p.blocks.is_leaves(existing)) || p.jobs.is_reserved(*q) {
            return Err("Something is in the way");
        }
    }
    if !builders_can_reach(&blocks, floor, p) {
        return Err("Builders can't reach all of it from dry ground");
    }
    Ok(Placement { origin, blocks, columns })
}

/// A naval turret: on open water (the raft at the surface), near one of the player's docks.
/// Docks build it and float it out, so nobody has to reach it.
fn plan_naval(column: IVec2, p: &Planner, taken: &[(IVec2, IVec2)]) -> Result<Placement, &'static str> {
    let kind = BuildingKind::Turret(TurretKind::Naval);
    if !p.docks.iter().any(|d| (*d - column).abs().max_element() <= NAVAL_DOCK_RANGE) {
        return Err("Naval turrets go on the water near one of your docks");
    }
    if p.nav.surface_at(column).is_none() {
        return Err("Outside the map");
    }
    // The raft's cross must all be on water, clear of other buildings.
    let cross = [IVec2::ZERO, IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y].map(|d| column + d);
    if !cross.iter().all(|c| p.nav.is_water(*c)) {
        return Err("Needs open water all round");
    }
    if cross.iter().any(|c| taken.iter().any(|(a, b)| c.cmpge(*a).all() && c.cmple(*b).all())) {
        return Err("Another building is in the way");
    }
    // The surface: the top water cell of the column.
    let mut top = p.nav.surface_at(column).unwrap().y;
    while p.reg.is_liquid(p.world.get(IVec3::new(column.x, top + 1, column.y))) {
        top += 1;
    }
    let origin = IVec3::new(column.x, top, column.y);
    let blocks: Vec<(IVec3, BlockId)> = kind.layout(p.blocks).into_iter().map(|(r, b)| (origin + r, b)).collect();
    for (q, _) in &blocks {
        let existing = p.world.get(*q);
        if !(existing.is_air() || p.reg.is_liquid(existing)) || p.jobs.is_reserved(*q) {
            return Err("Something is in the way");
        }
    }
    Ok(Placement { origin, blocks, columns: vec![column] })
}

/// Where a blueprint's materials are brought: around the site, or (a naval turret, out on the
/// water) to the nearest dock.
pub(crate) fn supply_site(world: &mut World, player: PlayerId, kind: BuildingKind, origin: IVec3) -> (IVec3, i32) {
    if kind == BuildingKind::Turret(TurretKind::Naval) {
        let at = IVec2::new(origin.x, origin.z);
        if let Some(d) = dock_centres(world, player).into_iter().min_by_key(|d| ((*d - at).length_squared(), d.x, d.y)) {
            return (IVec3::new(d.x, origin.y, d.y), BuildingKind::Dock.footprint().max_element() / 2 + 1);
        }
    }
    (origin, kind.footprint().max_element() / 2 + 1)
}

/// Can every block be built by a worker standing on dry ground beside it (the way workers
/// build: from up to two columns away, feet at most 5 below the block and 2 above it)? The
/// building's own solid blocks count: they fill standing spots and take away headroom. A quick
/// local check (not a full path search): it catches spits and corners only reachable by
/// wading, which workers won't do.
fn builders_can_reach(blocks: &[(IVec3, BlockId)], floor: i32, p: &Planner) -> bool {
    let solid: BTreeSet<(i32, i32, i32)> = blocks.iter().filter(|(_, b)| p.reg.is_solid(*b)).map(|(q, _)| (q.x, q.y, q.z)).collect();
    let is_solid = |x: i32, y: i32, z: i32| solid.contains(&(x, y, z));
    // Where a worker would stand in column `c` once the building is up (None: nowhere usable).
    let stand = |c: IVec2| -> Option<i32> {
        let s = p.nav.surface_at(c)?;
        if p.nav.is_water(c) {
            return None;
        }
        // On top of the building's own foundation (it levels the ground to the floor), not on
        // its walls or decks.
        let mut feet = s.y;
        while is_solid(c.x, feet, c.y) {
            feet += 1;
        }
        (feet <= floor.max(s.y) && !is_solid(c.x, feet + 1, c.y)).then_some(feet)
    };
    let mut cache: std::collections::BTreeMap<(i32, i32), Option<i32>> = std::collections::BTreeMap::new();
    // (The way builders work, see `nav::Goal::ReachOver`: from up to two columns away, within
    // arm's length, feet at most five below the block and two above it.)
    blocks.iter().all(|(q, _)| {
        (-2..=2).any(|dz: i32| {
            (-2..=2).any(|dx: i32| {
                if dx == 0 && dz == 0 || dx * dx + dz * dz > 5 {
                    return false;
                }
                let c = IVec2::new(q.x + dx, q.z + dz);
                let feet = *cache.entry((c.x, c.y)).or_insert_with(|| stand(c));
                feet.is_some_and(|f| (-5..=2).contains(&(f - q.y)))
            })
        })
    })
}

/// Footprints of all buildings (finished or not).
/// The column at the middle of a building's footprint.
pub fn footprint_centre(b: &Building) -> IVec2 {
    let (lo, hi) = b.footprint();
    (lo + hi) / 2
}

/// Centres of a player's finished docks.
pub fn dock_centres(world: &mut World, player: PlayerId) -> Vec<IVec2> {
    let mut q = world.query::<(&Building, &Owner)>();
    q.iter(world).filter(|(b, o)| o.0 == player && b.kind == BuildingKind::Dock && b.complete).map(|(b, _)| footprint_centre(b)).collect()
}

/// How far from a dock (in columns) a naval turret may float.
pub const NAVAL_DOCK_RANGE: i32 = 10;

pub fn footprints(world: &mut World) -> Vec<(IVec2, IVec2)> {
    let mut q = world.query::<&Building>();
    q.iter(world).map(Building::footprint).collect()
}

/// Command handler: place a building blueprint if it's unlocked, fits and is affordable.
pub fn place(world: &mut World, player: PlayerId, kind: BuildingKind, column: IVec2) {
    place_in(world, player, kind, column, None);
}

/// Command handler: place a 1×1 building (pallets) at each column, skipping the ones that
/// don't fit or can't be afforded. They share one entry in the job panel.
pub fn place_many(world: &mut World, player: PlayerId, kind: BuildingKind, columns: &[IVec2]) {
    if kind.footprint() != IVec2::ONE || columns.is_empty() {
        return;
    }
    let label = if columns.len() == 1 { kind.name().to_string() } else { format!("{} ×{}", kind.name(), columns.len()) };
    let group = world.resource_mut::<PerPlayer<crate::orders::Orders>>()[player].create(label, 0);
    let max = (crate::workers::MAX_AREA * crate::workers::MAX_AREA) as usize;
    for &c in columns.iter().take(max) {
        place_in(world, player, kind, c, Some(group));
    }
}

/// Place one blueprint; its supply and construction go into order `group` (or a new one).
fn place_in(world: &mut World, player: PlayerId, kind: BuildingKind, column: IVec2, group: Option<u32>) -> bool {
    if kind.retired() {
        return false;
    }
    if world.resource::<PerPlayer<crate::keep::Keep>>()[player].level < kind.keep_level() {
        return false;
    }
    let taken = footprints(world);
    let placement = crate::workers::with_planner(world, player, |p| plan(kind, column, p, &taken));
    let Ok(placement) = placement else { return false };
    if !world.resource::<PerPlayer<Stockpile>>()[player].0.can_afford(&kind.cost()) {
        return false;
    }
    // The blueprint waits for its materials; workers fetch them from storage.
    let (site, radius) = supply_site(world, player, kind, placement.origin);
    let id = spawn_blueprint(world, player, kind, placement, false);
    let group = group.unwrap_or_else(|| world.resource_mut::<PerPlayer<crate::orders::Orders>>()[player].create(kind.name(), 0));
    crate::storage::request_in(world, player, &kind.cost(), site, radius, crate::storage::DemandAction::Building(id.0), Some(group))
}

/// A finished town center's demand site (where goods for training go) and its ring radius.
pub fn town_center_site(world: &mut World, id: NetId) -> Option<(IVec3, i32)> {
    let (_, b) = find(world, id)?;
    (b.kind == BuildingKind::TownCenter && b.complete).then(|| (b.origin + IVec3::new(2, 0, 2), b.kind.footprint().max_element() / 2 + 1))
}

/// Where units trained at a town center appear: just outside its doorway.
pub fn town_center_door(world: &mut World, id: NetId) -> Option<Vec3> {
    let (_, b) = find(world, id)?;
    (b.kind == BuildingKind::TownCenter).then(|| b.origin.as_vec3() + Vec3::new(2.5, 0.0, -0.6))
}

/// Command handler: upgrade a finished house or windmill. The materials are reserved now;
/// workers bring them, then build the additions (one order in the job panel).
pub fn upgrade(world: &mut World, player: PlayerId, id: NetId) {
    let Some((e, b)) = find(world, id) else { return };
    let Some(cost) = b.kind.upgrade_cost() else { return };
    if !b.complete || b.upgraded || b.upgrading || world.get::<crate::turrets::Ruin>(e).is_some() {
        return;
    }
    if world.resource::<PerPlayer<crate::keep::Keep>>()[player].level < BuildingKind::UPGRADE_LEVEL {
        return;
    }
    if !upgrade_fits(world, &b) {
        return;
    }
    let (site, radius) = (b.origin, b.kind.footprint().max_element() / 2 + 1);
    if !world.resource::<PerPlayer<Stockpile>>()[player].0.can_afford(&cost) {
        return;
    }
    let group = world.resource_mut::<PerPlayer<crate::orders::Orders>>()[player].create(format!("Upgrade {}", b.kind.name()), 0);
    if crate::storage::request_in(world, player, &cost, site, radius, crate::storage::DemandAction::UpgradeBuilding(id.0), Some(group))
        && let Some(mut b) = world.get_mut::<Building>(e)
    {
        b.upgrading = true;
    }
}

/// Is there room for the building's upgrade? Its additions go into empty cells (something
/// built in the way blocks it).
pub fn upgrade_fits(world: &World, b: &Building) -> bool {
    let (vw, reg, blocks) = (world.resource::<VoxelWorld>(), world.resource::<vs_voxel::BlockRegistry>(), world.resource::<Blocks>());
    b.upgrade_blocks(blocks).iter().all(|(p, _)| {
        let blk = vw.get(*p);
        blk.is_air() || blocks.is_leaves(blk) || reg.is_liquid(blk)
    })
}

/// An upgrade's materials have arrived: workers build the additions.
pub fn upgrade_supplied(world: &mut World, id: NetId, group: u32) {
    let Some((e, b)) = find(world, id) else { return };
    let owner = world.get::<Owner>(e).map_or(PlayerId(0), |o| o.0);
    let extra = b.upgrade_blocks(world.resource::<Blocks>());
    {
        // Clear foliage in the way.
        let blocks = *world.resource::<Blocks>();
        let mut vw = world.resource_mut::<VoxelWorld>();
        for (q, _) in &extra {
            if blocks.is_leaves(vw.get(*q)) {
                vw.set(*q, BlockId::AIR);
            }
        }
    }
    crate::workers::post_construction_in(world, owner, Some(group), &format!("Upgrade {}", b.kind.name()), &extra);
}

/// All of a blueprint's materials have arrived: workers can start building it, in the same
/// order that brought its materials.
pub fn supplied(world: &mut World, id: NetId, group: u32) {
    let Some((e, b)) = find(world, id) else { return };
    if b.supplied {
        return;
    }
    if b.kind == BuildingKind::Turret(TurretKind::Naval) {
        // The dock builds the raft and floats it out: in place at once.
        {
            let mut vw = world.resource_mut::<VoxelWorld>();
            for &(p, blk) in &b.blocks {
                vw.set(p, blk);
            }
        }
        if let Some(mut b) = world.get_mut::<Building>(e) {
            b.supplied = true;
        }
        return;
    }
    let owner = world.get::<Owner>(e).map_or(PlayerId(0), |o| o.0);
    crate::workers::post_construction_in(world, owner, Some(group), b.kind.name(), &b.blocks);
    if let Some(mut b) = world.get_mut::<Building>(e) {
        b.supplied = true;
    }
}

/// Put down a blueprint: clear foliage and spawn the entity. Construction is posted now if
/// it's already `supplied` (paid for), otherwise when its materials arrive.
fn spawn_blueprint(world: &mut World, owner: PlayerId, kind: BuildingKind, placement: Placement, supplied: bool) -> NetId {
    {
        // Clear foliage in the way.
        let blocks = *world.resource::<Blocks>();
        let mut vw = world.resource_mut::<VoxelWorld>();
        for (q, _) in &placement.blocks {
            if blocks.is_leaves(vw.get(*q)) {
                vw.set(*q, BlockId::AIR);
            }
        }
    }
    if supplied {
        crate::workers::post_construction(world, owner, kind.name(), &placement.blocks);
    }
    let building = Building { kind, origin: placement.origin, blocks: placement.blocks, complete: false, supplied, upgraded: false, upgrading: false, guns: Vec::new() };
    let pos = building.center();
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    world.spawn((building, id, Position(pos), Owner(owner)));
    id
}

/// The building entity with this id.
pub fn find(world: &mut World, id: NetId) -> Option<(Entity, Building)> {
    let mut q = world.query::<(Entity, &Building, &NetId)>();
    q.iter(world).find(|(_, _, n)| **n == id).map(|(e, b, _)| (e, b.clone()))
}

/// Command handler: take a building down. Finished ones are deconstructed by workers (block
/// refunds); unfinished blueprints are cancelled (unbuilt part refunded).
pub fn destroy(world: &mut World, id: NetId) {
    let Some((e, b)) = find(world, id) else { return };
    let owner = world.get::<Owner>(e).map_or(PlayerId(0), |o| o.0);
    if b.kind == BuildingKind::Turret(TurretKind::Naval) {
        // Nobody can reach a raft to take it apart: it's towed back to the dock at once, and
        // its materials go back into storage.
        let (water, mut vw) = (world.resource::<Blocks>().water, world.resource_mut::<VoxelWorld>());
        for &(p, blk) in &b.blocks {
            if vw.get(p) == blk {
                vw.set(p, if p.y == b.origin.y { water } else { BlockId::AIR });
            }
        }
        world.despawn(e);
        if b.complete {
            let (site, _) = supply_site(world, owner, b.kind, b.origin);
            for &(r, n) in &b.kind.cost().0 {
                crate::storage::refund(world, owner, site.as_vec3(), r, n * crate::storage::DESTROY_REFUND_PERCENT / 100);
            }
        }
        return;
    }
    let cells: Vec<IVec3> = b.blocks.iter().map(|(p, _)| *p).collect();
    crate::workers::cancel_blocks(world, owner, &cells);
    // Still waiting for its materials: the delivery goes too (what was brought comes back),
    // and with it the blueprint.
    if !b.complete && !b.supplied {
        let mut q = world.query::<(&crate::storage::Demand, &NetId)>();
        let waiting: Vec<NetId> = q.iter(world).filter(|(d, _)| d.action == crate::storage::DemandAction::Building(id.0)).map(|(_, n)| *n).collect();
        for d in waiting {
            crate::storage::cancel_demand(world, d);
        }
    }
    let ruined = world.get::<crate::turrets::Ruin>(e).is_some();
    if b.complete || ruined {
        // Taken down by workers: its built blocks dug out (they give nothing back of their own);
        // three quarters of what it cost (its upgrade too; of a ruin, of the share of it still
        // standing) comes back as they go (see `Demolishing`).
        let blocks = *world.resource::<Blocks>();
        let total = b.blocks.len().max(1) as u32;
        let standing: Vec<IVec3> = {
            let vw = world.resource::<VoxelWorld>();
            b.blocks.iter().filter(|(p, blk)| vw.get(*p) == *blk && blocks.is_player_built(*blk)).map(|(p, _)| *p).collect()
        };
        let mut cost = vs_economy::Stock::default();
        cost.add_cost(&b.kind.cost());
        if b.upgraded
            && let Some(up) = b.kind.upgrade_cost()
        {
            cost.add_cost(&up);
        }
        let part = if ruined { standing.len() as u32 } else { total };
        let mut basis = vs_economy::Stock::default();
        for (r, _) in crate::resources::ALL {
            basis.add(r, cost.get(r) * crate::storage::DESTROY_REFUND_PERCENT / 100 * part / total);
        }
        world.entity_mut(e).insert(Demolishing { basis, total: standing.len() as u32, paid: vs_economy::Stock::default() });
        crate::workers::dig_blocks(world, owner, &format!("Take down {}", b.kind.name()), standing);
    }
}

/// Command handler: move a 1×1 building (turret) to a new column. The old one is removed at
/// once and a free blueprint is placed at the new spot for workers to build.
pub fn relocate(world: &mut World, id: NetId, column: IVec2) {
    let Some((entity, b)) = find(world, id) else { return };
    if b.kind.footprint() != IVec2::ONE || b.kind == BuildingKind::Turret(TurretKind::Naval) {
        return;
    }
    let owner = world.get::<Owner>(entity).map_or(PlayerId(0), |o| o.0);
    let mut q = world.query::<(&Building, &NetId)>();
    let taken: Vec<(IVec2, IVec2)> = q.iter(world).filter(|(_, n)| **n != id).map(|(b, _)| b.footprint()).collect();
    let cells: Vec<IVec3> = b.blocks.iter().map(|(p, _)| *p).collect();
    crate::workers::cancel_blocks(world, owner, &cells);
    {
        let blocks = *world.resource::<Blocks>();
        let mut vw = world.resource_mut::<VoxelWorld>();
        for p in &cells {
            if blocks.is_player_built(vw.get(*p)) {
                vw.set(*p, BlockId::AIR);
            }
        }
    }
    let placement = crate::workers::with_planner(world, owner, |p| plan(b.kind, column, p, &taken));
    world.despawn(entity);
    match placement {
        // Already paid for: workers just rebuild it.
        Ok(pl) => {
            spawn_blueprint(world, owner, b.kind, pl, true);
        }
        // Couldn't fit there after all: its materials go back into storage.
        Err(_) => {
            for &(r, n) in &b.kind.cost().0 {
                crate::storage::refund(world, owner, b.center(), r, n);
            }
        }
    }
}

/// Pays the demolition refund out a little as each block comes out (the blocks themselves yield
/// nothing, so workers don't carry the material home), then, once its blocks are all gone,
/// returns what was stored in it and despawns it. If the take-down is called off (its order
/// cancelled) it stays as it is, keeping what was paid.
fn demolish_system(
    mut commands: Commands,
    world: Res<VoxelWorld>,
    blocks: Res<Blocks>,
    jobs: Res<PerPlayer<Jobs>>,
    mut q: Query<(Entity, &mut Demolishing, &Building, &Owner, Option<&crate::storage::Store>)>,
) {
    for (e, mut d, b, owner, store) in &mut q {
        let vw = &world;
        let remaining = b
            .blocks
            .iter()
            .filter(|(p, blk)| vw.get(*p) == *blk && blocks.is_player_built(*blk))
            .count() as u32;
        let dug = d.total.saturating_sub(remaining);
        let owner = owner.0;
        let mut refund: Vec<(ResourceId, u32)> = Vec::new();
        for &(r, _) in &crate::resources::ALL {
            let target = d.basis.get(r) * dug / d.total.max(1);
            let delta = target.saturating_sub(d.paid.get(r));
            if delta > 0 {
                refund.push((r, delta));
            }
        }
        if !refund.is_empty() {
            let at = b.center();
            for &(r, n) in &refund {
                d.paid.add(r, n);
            }
            commands.queue(move |world: &mut World| {
                for (r, n) in refund {
                    crate::storage::refund(world, owner, at, r, n);
                }
            });
        }
        if remaining == 0 {
            commands.entity(e).despawn();
            if let Some(items) = store.map(|s| s.items.clone()) {
                let at = b.center();
                commands.queue(move |world: &mut World| {
                    for (r, _) in crate::resources::ALL {
                        let n = items.get(r);
                        if n > 0 {
                            crate::storage::refund(world, owner, at, r, n);
                        }
                    }
                });
            }
        } else {
            let cells: std::collections::BTreeSet<(i32, i32, i32)> = b.blocks.iter().map(|(p, _)| (p.x, p.y, p.z)).collect();
            let digging = jobs[owner].board.contains_where(|j| matches!(j, WorkJob::Dig(p) if cells.contains(&(p.x, p.y, p.z))));
            if !digging {
                commands.entity(e).remove::<Demolishing>();
            }
        }
    }
}

/// Every building, whether it's a ruin and whether it's being taken down, and whose.
type BuildingsQuery<'w, 's> = Query<'w, 's, (Entity, &'static mut Building, &'static NetId, Has<crate::turrets::Ruin>, Has<Demolishing>, &'static Owner)>;

pub struct BuildingsPlugin;

impl Plugin for BuildingsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugin(vs_power::PowerPlugin);
        app.fixed.configure_sets(PowerSet.after(SimSet::Act).before(vs_combat::CombatSet));
        app.fixed.add_systems(grow_farms.in_set(SimSet::Act));
        app.fixed.add_systems(power_turrets.after(PowerSet).before(vs_combat::CombatSet));
        app.fixed.add_systems(update_buildings.in_set(SimSet::Cleanup));
        app.fixed.add_systems(demolish_system.in_set(SimSet::Cleanup));
    }
}

#[allow(clippy::too_many_arguments)]
fn update_buildings(
    mut commands: Commands,
    time: Res<Time>,
    world: Res<VoxelWorld>,
    registry: Res<vs_voxel::BlockRegistry>,
    jobs: Res<PerPlayer<Jobs>>,
    mut stats: ResMut<PerPlayer<crate::stats::GameStats>>,
    mut ids: ResMut<vs_core::NetIds>,
    blocks: Res<Blocks>,
    mut q: BuildingsQuery,
    demands: Query<&crate::storage::Demand>,
) {
    let _profile = vs_core::profile::scope("update_buildings");
    if !time.tick.is_multiple_of(10) {
        return;
    }
    for (e, mut b, id, ruined, demolishing, owner) in &mut q {
        let owner = owner.0;
        // A ruined turret waits for the player to rebuild or clear it.
        if ruined {
            continue;
        }
        // A building being taken down is left alone: its blocks are dug by workers and its refund
        // is paid out by `Demolishing` as they come out.
        if demolishing {
            continue;
        }
        if !b.complete && !b.supplied {
            // Waiting for materials. If its demand is gone (cancelled), so is the blueprint;
            // cancelling already returned what had been delivered.
            if !demands.iter().any(|d| d.action == crate::storage::DemandAction::Building(id.0)) {
                commands.entity(e).despawn();
            }
            continue;
        }
        if b.complete && b.upgrading {
            let extra = b.upgrade_blocks(&blocks);
            let placed = extra.iter().filter(|(p, blk)| world.get(*p) == *blk).count();
            if placed == extra.len() {
                // Done: the additions are part of it from now on.
                b.upgraded = true;
                b.upgrading = false;
                b.blocks.extend(extra);
                activate(&mut commands, e, &b, owner);
                continue;
            }
            let waiting = demands.iter().any(|d| d.action == crate::storage::DemandAction::UpgradeBuilding(id.0));
            let cells: BTreeSet<(i32, i32, i32)> = extra.iter().map(|(p, _)| (p.x, p.y, p.z)).collect();
            let building = jobs[owner].board.contains_where(|j| matches!(j, WorkJob::Construct(p, _) if cells.contains(&(p.x, p.y, p.z))));
            if !waiting && !building {
                // Cancelled: the unbuilt share of the materials goes back into storage.
                b.upgrading = false;
                let cost = b.kind.upgrade_cost().unwrap_or_default();
                let missing = (extra.len() - placed) as u32;
                let refund: Vec<(ResourceId, u32)> = cost.0.iter().map(|&(r, n)| (r, n * missing / extra.len().max(1) as u32)).collect();
                let at = b.center();
                commands.queue(move |world: &mut World| {
                    for (r, n) in refund {
                        crate::storage::refund(world, owner, at, r, n);
                    }
                });
            }
        }
        if b.complete {
            // (Turrets fall into ruins of their own when their pillar breaks: see `turrets`.)
            if !matches!(b.kind, BuildingKind::Turret(_)) && b.intact_fraction(&world) < RUIN_THRESHOLD {
                log::info!("{} ruined", b.kind.name());
                commands.entity(e).despawn();
            }
            continue;
        }
        let placed = b.blocks.iter().filter(|(p, blk)| world.get(*p) == *blk).count();
        if placed == b.blocks.len() {
            b.complete = true;
            stats[owner].buildings_built += 1;
            if b.kind == BuildingKind::Fortress && b.guns.is_empty() {
                b.guns = (0..crate::turrets::FORTRESS_GUNS.len()).map(|_| ids.allocate()).collect();
            }
            activate(&mut commands, e, &b, owner);
            continue;
        }
        // Blueprint cancelled (its jobs are gone): refund what wasn't built.
        let cells: BTreeSet<(i32, i32, i32)> = b.blocks.iter().map(|(p, _)| (p.x, p.y, p.z)).collect();
        let pending = jobs[owner].board.contains_where(|j| matches!(j, WorkJob::Construct(p, _) if cells.contains(&(p.x, p.y, p.z))));
        if !pending {
            // The unbuilt share of its materials goes back into storage nearby; what was built
            // is taken down (its materials come back as it's dug out), so the spot is free again.
            // (Beds and boards that aren't solid can't be dug: they're lifted at once, refunded
            // with the unbuilt share.)
            let built: Vec<(IVec3, BlockId)> = b.blocks.iter().filter(|(p, blk)| world.get(*p) == *blk && blocks.is_player_built(*blk)).copied().collect();
            let (solid, loose): (Vec<_>, Vec<_>) = built.into_iter().partition(|(_, blk)| registry.is_solid(*blk));
            let missing = (b.blocks.len() - placed + loose.len()) as u32;
            let refund: Vec<(ResourceId, u32)> = b.kind.cost().0.iter().map(|&(r, n)| (r, n * missing / b.blocks.len() as u32)).collect();
            let at = b.center();
            let label = format!("Clear {}", b.kind.name());
            // What was built is taken down by workers and paid back in full as it comes out (it
            // wasn't finished: nothing is lost); the blueprint stays until it's cleared.
            let nothing_to_clear = solid.is_empty();
            if !solid.is_empty() {
                // (The rest of the cost: with the unbuilt share it comes to all of it, exactly.)
                let mut basis = Stock::default();
                for &(r, n) in &b.kind.cost().0 {
                    basis.add(r, n - n * missing / b.blocks.len() as u32);
                }
                commands.entity(e).insert(Demolishing { basis, total: solid.len() as u32, paid: Stock::default() });
            }
            commands.queue(move |world: &mut World| {
                for (r, n) in refund {
                    crate::storage::refund(world, owner, at, r, n);
                }
                {
                    let mut vw = world.resource_mut::<VoxelWorld>();
                    for (p, _) in &loose {
                        vw.set(*p, BlockId::AIR);
                    }
                }
                if !solid.is_empty() {
                    crate::workers::dig_blocks(world, owner, &label, solid.into_iter().map(|(p, _)| p).collect());
                }
            });
            if nothing_to_clear {
                commands.entity(e).despawn();
            }
        }
    }
}

pub(crate) fn activate(commands: &mut Commands, e: Entity, b: &Building, owner: PlayerId) {
    let center = b.center() + Vec3::Y * 1.0;
    let half = (b.kind.footprint().max_element() as f32) * 0.5;
    let mut ent = commands.entity(e);
    match b.kind {
        BuildingKind::LumberCamp => {
            ent.insert((Store::multi(resource_mask(&[WOOD]), CAMP_CAPACITY, half), Position(center)));
        }
        BuildingKind::MiningCamp => {
            ent.insert((Store::multi(resource_mask(&[STONE, IRON, GOLD]), CAMP_CAPACITY, half), Position(center)));
        }
        BuildingKind::CartDepot => {
            ent.insert(crate::transport::Depot);
        }
        BuildingKind::Dock => {
            ent.insert((Store::multi(u32::MAX, DOCK_CAPACITY, half), crate::transport::Dock { berth: None }, Position(center)));
        }
        BuildingKind::Pallet => {
            ent.insert((Store::pallet(), Position(b.origin.as_vec3() + Vec3::new(0.5, 1.0, 0.5))));
        }
        BuildingKind::Farm => {
            ent.insert(Farm::default());
        }
        // Houses only count (see `population_cap`).
        BuildingKind::House => {}
        BuildingKind::Blacksmith => {
            ent.insert((crate::forge::Forge::default(), crate::forge::forge_store(half), Position(center)));
        }
        BuildingKind::TownCenter => {
            ent.insert((TownCenter, Store::multi(u32::MAX, TOWN_CENTER_CAPACITY, half), Position(center)));
        }
        BuildingKind::Fortress => {
            // A gun on each corner tower (its id was handed out when the fortress was finished).
            let corners = [IVec3::new(0, 6, 0), IVec3::new(6, 6, 0), IVec3::new(6, 6, 6), IVec3::new(0, 6, 6)];
            for ((&kind, corner), id) in crate::turrets::FORTRESS_GUNS.iter().zip(corners).zip(&b.guns) {
                let head = (b.origin + corner).as_vec3() + Vec3::new(0.5, 0.6, 0.5);
                commands.spawn((Turret::new(crate::turrets::fortress_stats(kind)), crate::turrets::FortressGun { kind }, Position(head), *id, Owner(owner)));
            }
        }
        // Trading and upgrades happen through commands (see `trade.rs`, `workshop.rs`).
        BuildingKind::TradingPost | BuildingKind::Workshop => {}
        BuildingKind::Lamp => {
            ent.insert((PowerNode { produce: 0.0, consume: LAMP_POWER, radius: 0.0, grid: owner.0 as u32 }, Powered(false)));
        }
        BuildingKind::Windmill => {
            let (produce, radius) = if b.upgraded { (WINDMILL_UPGRADED_POWER, WINDMILL_UPGRADED_RANGE) } else { (WINDMILL_POWER, WINDMILL_RANGE) };
            ent.insert((Windmill, PowerNode { produce, consume: 0.0, radius, grid: owner.0 as u32 }));
        }
        BuildingKind::Turret(kind) => {
            let base = b.origin;
            let head = base.as_vec3() + Vec3::new(0.5, 2.5, 0.5);
            let mut turret = Turret::new(kind.stats());
            let need = kind.power_need();
            turret.enabled = need <= 0.0;
            ent.insert((turret, TurretMount { kind, blocks: [base, base + IVec3::Y] }, Position(head)));
            if need > 0.0 {
                ent.insert((PowerNode { produce: 0.0, consume: need, radius: 0.0, grid: owner.0 as u32 }, Powered(false)));
            }
        }
    }
}

fn grow_farms(time: Res<Time>, mut jobs: ResMut<PerPlayer<Jobs>>, mut q: Query<(&Building, &mut Farm, &Owner)>) {
    for (b, mut f, owner) in &mut q {
        f.growth = (f.growth + time.fixed_dt / FARM_GROW_SECS).min(1.0);
        if f.growth >= 1.0 && !f.harvest_posted {
            f.harvest_posted = true;
            crate::workers::post_harvest(&mut jobs[owner.0], b.origin, b.center());
        }
    }
}

fn power_turrets(mut q: Query<(&mut Turret, &Powered)>) {
    for (mut t, p) in &mut q {
        t.enabled = p.0;
    }
}

/// What a harvest gives.
pub fn harvest_yield() -> (ResourceId, u32) {
    (FOOD, FARM_YIELD)
}
