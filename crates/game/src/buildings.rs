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
use vs_economy::{Cost, ResourceId};
use vs_power::{PowerNode, PowerSet, Powered};
use vs_voxel::{BlockId, VoxelWorld};

use crate::SimSet;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::storage::Store;
use crate::resources::{FOOD, GOLD, IRON, STONE, Stockpile, WOOD};
use crate::turrets::{TurretKind, TurretMount};
use crate::workers::{Jobs, Planner, WorkJob};
use crate::world::Blocks;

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
            Self::Workshop => "🔧",
            Self::Lamp => "💡",
            Self::Blacksmith => "🔨",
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
            Self::Pallet => "Stores up to 200 of one resource",
            Self::CartDepot => "Builds carts: 40 goods per trip, hauled automatically",
            Self::Dock => "On the shore: stores goods; builds boats that ferry 200 at a time",
            Self::House => "Room for 5 more workers or soldiers",
            Self::TradingPost => "Merchants buy and sell wood, stone, food, iron and metal bars for gold",
            Self::Workshop => "Buy turret upgrades with gold (the top levels with metal bars): damage, range and fire rate",
            Self::Lamp => "Lights up the night around it; needs power",
            Self::Blacksmith => "Assign smiths to forge metal bars from iron and wood",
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
            Self::Blacksmith | Self::Turret(TurretKind::Blast) => crate::keep::INDUSTRY_LEVEL,
            Self::Turret(k) if k.power_need() > 0.0 => crate::keep::ELECTRICITY_LEVEL,
            Self::CartDepot | Self::Dock => crate::keep::LOGISTICS_LEVEL,
            _ => 1,
        }
    }

    /// Footprint in columns (x, z).
    pub fn footprint(self) -> IVec2 {
        match self {
            Self::LumberCamp | Self::MiningCamp | Self::TradingPost => IVec2::new(3, 3),
            Self::Farm => IVec2::new(4, 4),
            Self::Windmill | Self::Turret(_) | Self::Pallet | Self::Lamp => IVec2::ONE,
            Self::CartDepot | Self::Dock | Self::Workshop => IVec2::new(2, 2),
            Self::House | Self::Blacksmith => IVec2::new(3, 3),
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
            Self::CartDepot | Self::Dock => {
                // Two posts on opposite corners holding up a plank roof (depot) or deck (dock).
                // Nothing solid fills the floor, so workers can always reach every block.
                let post = if self == Self::Dock { b.beam } else { b.planks };
                out.push((IVec3::new(0, 0, 0), post));
                out.push((IVec3::new(1, 0, 1), post));
                for z in 0..2 {
                    for x in 0..2 {
                        out.push((IVec3::new(x, 1, z), b.planks));
                    }
                }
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
                // middle). Builders reach the roof's middle and the ridge from the doorway.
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
}

impl Building {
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

pub const FARM_GROW_SECS: f32 = 80.0;
pub const FARM_YIELD: u32 = 10;
const WINDMILL_POWER: f32 = 5.0;
const WINDMILL_RANGE: f32 = 16.0;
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
            if p.keep.distance_xz(s.as_vec3() + Vec3::splat(0.5)) < 1.0 {
                return Err("Too close to the keep");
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
        if !(existing.is_air() || existing == p.blocks.leaves) || p.jobs.is_reserved(*q) {
            return Err("Something is in the way");
        }
    }
    if !builders_can_reach(&blocks, floor, p) {
        return Err("Builders can't reach all of it from dry ground");
    }
    Ok(Placement { origin, blocks, columns })
}

/// Can every block be built by a worker standing on dry ground beside it (the way workers
/// build: from a neighbouring column, feet at most 3 below the block and 2 above it)? The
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
    blocks.iter().all(|(q, _)| {
        (-1..=1).any(|dz| {
            (-1..=1).any(|dx| {
                if dx == 0 && dz == 0 {
                    return false;
                }
                let c = IVec2::new(q.x + dx, q.z + dz);
                let feet = *cache.entry((c.x, c.y)).or_insert_with(|| stand(c));
                feet.is_some_and(|f| (-3..=2).contains(&(f - q.y)))
            })
        })
    })
}

/// Footprints of all buildings (finished or not).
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
    let (site, radius) = (placement.origin, kind.footprint().max_element() / 2 + 1);
    let id = spawn_blueprint(world, player, kind, placement, false);
    let group = group.unwrap_or_else(|| world.resource_mut::<PerPlayer<crate::orders::Orders>>()[player].create(kind.name(), 0));
    crate::storage::request_in(world, player, &kind.cost(), site, radius, crate::storage::DemandAction::Building(id.0), Some(group))
}

/// All of a blueprint's materials have arrived: workers can start building it, in the same
/// order that brought its materials.
pub fn supplied(world: &mut World, id: NetId, group: u32) {
    let Some((e, b)) = find(world, id) else { return };
    if b.supplied {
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
        let leaves = world.resource::<Blocks>().leaves;
        let mut vw = world.resource_mut::<VoxelWorld>();
        for (q, _) in &placement.blocks {
            if vw.get(*q) == leaves {
                vw.set(*q, BlockId::AIR);
            }
        }
    }
    if supplied {
        crate::workers::post_construction(world, owner, kind.name(), &placement.blocks);
    }
    let building = Building { kind, origin: placement.origin, blocks: placement.blocks, complete: false, supplied };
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
    let cells: Vec<IVec3> = b.blocks.iter().map(|(p, _)| *p).collect();
    crate::workers::cancel_blocks(world, owner, &cells);
    let ruined = world.get::<crate::turrets::Ruin>(e).is_some();
    if ruined {
        world.despawn(e);
    }
    if b.complete || ruined {
        let built: Vec<IVec3> = {
            let (vw, blocks) = (world.resource::<VoxelWorld>(), world.resource::<Blocks>());
            b.blocks.iter().map(|(p, _)| *p).filter(|p| blocks.is_player_built(vw.get(*p))).collect()
        };
        crate::workers::dig_blocks(world, owner, &format!("Take down {}", b.kind.name()), built);
    }
}

/// Command handler: move a 1×1 building (turret) to a new column. The old one is removed at
/// once and a free blueprint is placed at the new spot for workers to build.
pub fn relocate(world: &mut World, id: NetId, column: IVec2) {
    let Some((entity, b)) = find(world, id) else { return };
    if b.kind.footprint() != IVec2::ONE {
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
                crate::storage::deposit_near(world, owner, b.center(), r, n);
            }
        }
    }
}

pub struct BuildingsPlugin;

impl Plugin for BuildingsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugin(vs_power::PowerPlugin);
        app.fixed.configure_sets(PowerSet.after(SimSet::Act).before(vs_combat::CombatSet));
        app.fixed.add_systems(grow_farms.in_set(SimSet::Act));
        app.fixed.add_systems(power_turrets.after(PowerSet).before(vs_combat::CombatSet));
        app.fixed.add_systems(update_buildings.in_set(SimSet::Cleanup));
    }
}

fn update_buildings(
    mut commands: Commands,
    time: Res<Time>,
    world: Res<VoxelWorld>,
    jobs: Res<PerPlayer<Jobs>>,
    mut stats: ResMut<PerPlayer<crate::stats::GameStats>>,
    mut q: Query<(Entity, &mut Building, &NetId, Has<crate::turrets::Ruin>, &Owner)>,
    demands: Query<&crate::storage::Demand>,
) {
    if !time.tick.is_multiple_of(10) {
        return;
    }
    for (e, mut b, id, ruined, owner) in &mut q {
        let owner = owner.0;
        // A ruined turret waits for the player to rebuild or clear it.
        if ruined {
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
            activate(&mut commands, e, &b);
            continue;
        }
        // Blueprint cancelled (its jobs are gone): refund what wasn't built.
        let cells: BTreeSet<(i32, i32, i32)> = b.blocks.iter().map(|(p, _)| (p.x, p.y, p.z)).collect();
        let pending = jobs[owner].board.contains_where(|j| matches!(j, WorkJob::Construct(p, _) if cells.contains(&(p.x, p.y, p.z))));
        if !pending {
            // The unbuilt share of its materials goes back into storage nearby.
            let missing = (b.blocks.len() - placed) as u32;
            let refund: Vec<(ResourceId, u32)> = b.kind.cost().0.iter().map(|&(r, n)| (r, n * missing / b.blocks.len() as u32)).collect();
            let at = b.center();
            commands.queue(move |world: &mut World| {
                for (r, n) in refund {
                    crate::storage::deposit_near(world, owner, at, r, n);
                }
            });
            commands.entity(e).despawn();
        }
    }
}

pub(crate) fn activate(commands: &mut Commands, e: Entity, b: &Building) {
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
        // Trading and upgrades happen through commands (see `trade.rs`, `workshop.rs`).
        BuildingKind::TradingPost | BuildingKind::Workshop => {}
        BuildingKind::Lamp => {
            ent.insert((PowerNode { produce: 0.0, consume: LAMP_POWER, radius: 0.0 }, Powered(false)));
        }
        BuildingKind::Windmill => {
            ent.insert((Windmill, PowerNode { produce: WINDMILL_POWER, consume: 0.0, radius: WINDMILL_RANGE }));
        }
        BuildingKind::Turret(kind) => {
            let base = b.origin;
            let head = base.as_vec3() + Vec3::new(0.5, 2.5, 0.5);
            let mut turret = Turret::new(kind.stats());
            let need = kind.power_need();
            turret.enabled = need <= 0.0;
            ent.insert((turret, TurretMount { kind, blocks: [base, base + IVec3::Y] }, Position(head)));
            if need > 0.0 {
                ent.insert((PowerNode { produce: 0.0, consume: need, radius: 0.0 }, Powered(false)));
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
