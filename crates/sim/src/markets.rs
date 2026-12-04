//! Neutral markets and trade carts (keep level 4).
//!
//! World generation puts a few markets out in the wilds (generation 4 worlds): stalls of
//! traders who belong to nobody. A trading post can send trade carts to one; each cart goes
//! there and back for ever, bringing home gold on every trip. The farther the market, the more
//! gold a trip brings (with the square of the distance, so far markets pay better per minute
//! even though the trip takes longer), as long as there is a road: carts can't wade, so a
//! market across a river needs a bridge.

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, Vec3};
use vs_economy::Cost;
use vs_voxel::terrain::TerrainGen;
use vs_voxel::VoxelWorld;

use crate::resources::{GOLD, WOOD};
use crate::world::{Blocks, WorldBounds};

/// A market's stall is this many blocks across.
pub const STALL: i32 = 5;
/// Trade carts stop within this many columns of a market's middle (or a trading post's).
pub const STOP_RADIUS: i32 = 4;
/// Path search budget for a trade cart's trip (nodes): far bigger than a worker's.
pub const TRIP_SEARCH: usize = 900_000;
/// A trade cart without a road waits this many seconds before looking again.
pub const RETRY_SECS: f32 = 20.0;
/// Most markets on a map.
const MAX_MARKETS: usize = 5;
/// Markets stay this far apart, and this far from the keep.
const SPACING: f32 = 200.0;
const MIN_DISTANCE: f32 = 230.0;

const NAMES: [&str; MAX_MARKETS] = ["Saltmarsh Fair", "Copperbridge", "Thornwick Market", "Highfold Bazaar", "Ravensgate"];

/// A neutral market.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MarketSite {
    pub name: String,
    /// Middle of the stall, on its floor (the floor block is just below).
    pub center: IVec3,
}

/// The markets world generation placed (none on older worlds).
#[derive(Resource, Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NeutralMarkets(pub Vec<MarketSite>);

/// A cart trading between a trading post and a market.
#[derive(Component, Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Trader {
    /// The trading post it belongs to.
    pub post: vs_core::NetId,
    /// Index into [`NeutralMarkets`].
    pub market: u8,
    /// On the way to the market (else home to the post).
    pub outbound: bool,
    /// No road there right now (it waits and looks again).
    pub blocked: bool,
    /// Seconds before it looks for a road again.
    #[serde(default)]
    pub wait: f32,
}

/// What a trade cart costs.
pub fn trade_cart_cost() -> Cost {
    Cost::of(&[(WOOD, 30), (GOLD, 3)])
}

/// Gold one trip brings, for a market this far (blocks, in a straight line) from the post.
pub fn trip_gold(distance: f32) -> u32 {
    ((distance * distance / 6000.0).round() as u32).max(2)
}

/// Straight-line distance between a post at `post` and a market.
pub fn distance(post: Vec3, market: &MarketSite) -> f32 {
    let c = market.center.as_vec3();
    ((c.x - post.x) * (c.x - post.x) + (c.z - post.z) * (c.z - post.z)).sqrt()
}

/// Find spots for the markets and build their stalls into `world` (world generation: the same
/// world always gets the same markets).
pub fn place_markets(world: &mut VoxelWorld, terrain: &TerrainGen, bounds: &WorldBounds, blocks: &Blocks) -> NeutralMarkets {
    let half = (bounds.half_chunks * vs_voxel::CHUNK_SIZE) as f32;
    let corners = crate::enemy::spawn_corners(bounds);
    let mut sites: Vec<IVec2> = Vec::new();
    // Rings outward from the keep, sixteen directions each, a few markets per ring: near ones
    // for a quick start, far ones that pay more a trip.
    for (ring, most) in [(260.0f32, 2), (340.0, 1), (420.0, 1), (500.0, 1)] {
        if ring > half - 40.0 {
            break;
        }
        let before = sites.len();
        for k in 0..16 {
            if sites.len() >= MAX_MARKETS || sites.len() - before >= most {
                break;
            }
            let a = (k as f32 * 7.0 + ring) * std::f32::consts::TAU / 16.0;
            let c = IVec2::new((vs_core::dmath::cos(a) * ring) as i32, (vs_core::dmath::sin(a) * ring) as i32);
            let far_from = |p: IVec2, d: f32| (p - c).as_vec2().length() >= d;
            // (Away from every keep: several in a multiplayer match.)
            if terrain.keep_distance(c.x as f32, c.y as f32) < MIN_DISTANCE * 0.65 {
                continue;
            }
            if c.as_vec2().length() < MIN_DISTANCE || !sites.iter().all(|&s| far_from(s, SPACING)) || !corners.iter().all(|k| (k.as_ivec2() - c).as_vec2().length() >= 90.0) {
                continue;
            }
            if suitable(terrain, c) {
                sites.push(c);
            }
        }
    }
    let markets = sites
        .iter()
        .zip(NAMES)
        .map(|(&c, name)| {
            let floor = terrain.column(c.x, c.y).height;
            build_stall(world, blocks, IVec3::new(c.x, floor, c.y));
            MarketSite { name: name.to_string(), center: IVec3::new(c.x, floor + 1, c.y) }
        })
        .collect();
    NeutralMarkets(markets)
}

/// Dry, open, level ground for a stall and room round it: no water, mesas or rock bridges
/// nearby, and its ground within two blocks of level.
fn suitable(terrain: &TerrainGen, c: IVec2) -> bool {
    let r = STALL / 2 + 3;
    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
    for z in -r..=r {
        for x in -r..=r {
            let col = terrain.column(c.x + x, c.y + z);
            if col.river || col.beach || col.strata || col.band.is_some() || col.rock || col.height <= terrain.water_level {
                return false;
            }
            lo = lo.min(col.height);
            hi = hi.max(col.height);
        }
    }
    hi - lo <= 2
}

/// A market stall on the ground at `floor` (its middle): a cobbled floor, timber posts, a
/// striped awning and a tall flag pole, the ground levelled round it.
fn build_stall(world: &mut VoxelWorld, b: &Blocks, floor: IVec3) {
    let h = STALL / 2;
    // Level the ground: a cobbled floor, air above it.
    for z in -h - 1..=h + 1 {
        for x in -h - 1..=h + 1 {
            let edge = x.abs() > h || z.abs() > h;
            let top = if edge { b.grass } else { b.cobblestone };
            for y in floor.y - 3..=floor.y {
                world.set(floor + IVec3::new(x, y - floor.y, z), if y == floor.y { top } else { b.dirt });
            }
            for y in 1..8 {
                world.set(floor + IVec3::new(x, y, z), vs_voxel::BlockId::AIR);
            }
        }
    }
    // Corner posts and the awning over them.
    for (x, z) in [(-h, -h), (h, -h), (-h, h), (h, h)] {
        for y in 1..=3 {
            world.set(floor + IVec3::new(x, y, z), b.beam);
        }
    }
    for z in -h..=h {
        for x in -h..=h {
            let stripe = if x.rem_euclid(2) == 0 { b.roof_tiles } else { b.birch_planks };
            world.set(floor + IVec3::new(x, 4, z), stripe);
        }
    }
    // A counter of crates along the back, and the flag pole above the middle.
    for x in -1..=1 {
        world.set(floor + IVec3::new(x, 1, h - 1), b.planks);
    }
    for y in 5..=8 {
        world.set(floor + IVec3::new(0, y, 0), b.beam);
    }
    world.set(floor + IVec3::new(1, 8, 0), b.roof_tiles);
    world.set(floor + IVec3::new(1, 7, 0), b.roof_tiles);
}

/// Command handler: order a trade cart at trading post `post` for market `market` (keep level
/// 4; its goods are brought to the post first, then it rolls out).
pub fn send_cart(world: &mut World, player: crate::players::PlayerId, post: vs_core::NetId, market: u8) -> crate::commands::Outcome {
    use crate::commands::{RefusalCode, refuse};
    if world.resource::<crate::players::PerPlayer<crate::keep::Keep>>()[player].level < crate::keep::INDUSTRY_LEVEL {
        return refuse(RefusalCode::Locked, format!("Trade carts need keep level {}", crate::keep::INDUSTRY_LEVEL));
    }
    if world.resource::<NeutralMarkets>().0.get(market as usize).is_none() {
        return refuse(RefusalCode::NotFound, "No such market");
    }
    let Some((_, b)) = crate::buildings::find(world, post) else { return refuse(RefusalCode::NotFound, "That building isn't there any more") };
    if b.kind != crate::buildings::BuildingKind::TradingPost {
        return refuse(RefusalCode::Invalid, "Trade carts leave from a trading post");
    }
    if !b.complete {
        return refuse(RefusalCode::Busy, "The trading post isn't finished");
    }
    let radius = b.kind.footprint().max_element() / 2 + 1;
    crate::storage::request_or_refuse(world, player, &trade_cart_cost(), b.origin, radius, crate::storage::DemandAction::BuildTradeCart(post.0, market))
}

/// A trade cart's goods have arrived at its post: it rolls out toward its market.
pub fn trade_cart_built(world: &mut World, post: vs_core::NetId, market: u8) {
    let Some((_, b)) = crate::buildings::find(world, post) else { return };
    let c = b.center();
    let ground = world.resource::<crate::navigation::Navigation>().ground(c.x + 2.0, c.z).unwrap_or(c.y as i32) as f32;
    let pos = Vec3::new(c.x + 2.0, ground + 0.05, c.z);
    let owner = crate::players::owner_of(world, post).unwrap_or_default();
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    spawn_trader(world, owner, id, pos, None, Trader { post, market, outbound: true, blocked: false, wait: 0.0 });
}

/// Put a trade cart in the world (built, or loaded from a save).
pub fn spawn_trader(world: &mut World, owner: crate::players::PlayerId, id: vs_core::NetId, pos: Vec3, cargo: Option<(vs_economy::ResourceId, u32)>, trader: Trader) {
    world.spawn((crate::transport::Cart::new(cargo), id, vs_physics::CharacterBody::new(pos, crate::transport::CART_HALF), vs_core::Position(pos), trader, crate::players::Owner(owner)));
}
