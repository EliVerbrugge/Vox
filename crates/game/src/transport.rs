//! Bulk transport: carts on land and boats on rivers. Both haul automatically.
//!
//! - **Carts** (built at a cart depot) carry 40 goods at a time. An idle cart first takes
//!   over big supply runs (several workers' trips to the same demand at once); otherwise it
//!   brings goods from stores far from the keep to stores near it, so they're close at hand.
//! - **Boats** (built at a dock) carry 200 goods at a time along the water. They bring goods
//!   from outlying docks to the dock nearest the keep, where carts and workers take over.

use std::collections::{BTreeMap, VecDeque};

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, Vec2, Vec3};
use vs_core::{Aabb, App, NetId, Plugin, Position, Time};
use vs_economy::{Cost, ResourceId, Stock};
use vs_jobs::JobId;
use vs_physics::{CharacterBody, PhysicsConfig, move_and_slide};
use vs_voxel::{BlockRegistry, VoxelWorld};
use vs_voxel_adapters::VoxelGeometry;

use crate::SimSet;
use crate::buildings::Building;
use crate::keep::Keep;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::nav::{Goal, Navigation};
use crate::resources::{ALL, WOOD};
use crate::storage::{Demand, DemandAction, Store};
use crate::workers::{Jobs, WorkJob};
use crate::world::{Blocks, WATER_LEVEL};

pub const CART_CAPACITY: u32 = 40;
pub const BOAT_CAPACITY: u32 = 200;
/// Stores within this distance of the keep count as "home": carts fill them from further out.
pub const HOME_RADIUS: f32 = 24.0;
/// Not worth a cart trip below this many goods.
const MIN_CART_LOAD: u32 = 10;
const MIN_BOAT_LOAD: u32 = 20;
const CART_SPEED: f32 = 3.6;
const BOAT_SPEED: f32 = 5.0;
pub const CART_HALF: Vec3 = Vec3::new(0.45, 0.5, 0.45);
/// Idle vehicles look for work this often (ticks).
const PLAN_EVERY: u64 = 15;

pub fn cart_cost() -> Cost {
    Cost::of(&[(WOOD, 25)])
}

pub fn boat_cost() -> Cost {
    Cost::of(&[(WOOD, 40)])
}

/// Where a vehicle is going and what it'll do there.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Leg {
    Idle,
    /// Pick up `n` of `r` from this store, then go on to `then`.
    Pickup { store: NetId, r: ResourceId, n: u32, then: Drop },
    Drop(Drop),
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Drop {
    /// Deliver to a demand (the cart holds its supply jobs).
    Demand(NetId),
    /// Put into a store.
    Store(NetId),
}

#[derive(Component, Debug, serde::Serialize, serde::Deserialize)]
pub struct Cart {
    pub leg: Leg,
    pub cargo: Option<(ResourceId, u32)>,
    #[serde(skip)]
    path: Vec<Vec3>,
    /// Supply jobs this cart is doing.
    #[serde(skip)]
    claimed: Vec<JobId>,
    #[serde(skip)]
    stuck: f32,
}

impl Cart {
    pub fn new(cargo: Option<(ResourceId, u32)>) -> Self {
        Self { leg: Leg::Idle, cargo, path: Vec::new(), claimed: Vec::new(), stuck: 0.0 }
    }
}

#[derive(Component, Debug, serde::Serialize, serde::Deserialize)]
pub struct Boat {
    pub cargo: Stock,
    /// Heading, for drawing.
    pub heading: Vec2,
    #[serde(skip)]
    target: Option<NetId>,
    #[serde(skip)]
    path: VecDeque<Vec2>,
}

impl Boat {
    pub fn new(cargo: Stock) -> Self {
        Self { cargo, heading: Vec2::X, target: None, path: VecDeque::new() }
    }

    pub fn load(&self) -> u32 {
        ALL.iter().map(|(r, _)| self.cargo.get(*r)).sum()
    }
}

/// Marks a finished cart depot.
#[derive(Component, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Depot;

/// Marks a finished dock. `berth` is the water column boats moor at.
#[derive(Component, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Dock {
    pub berth: Option<IVec2>,
}

pub struct TransportPlugin;

impl Plugin for TransportPlugin {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems((assign_berths, cart_ai, boat_ai).chain().in_set(SimSet::Act).after(crate::workers::worker_ai));
    }
}

/// Command handler: build a cart at a depot, or a boat at a dock (goods brought there first).
pub fn build_vehicle(world: &mut World, player: PlayerId, at: NetId) {
    let mut q = world.query::<(&Building, &NetId, Option<&Depot>, Option<&Dock>)>();
    let Some((b, depot, dock)) = q.iter(world).find(|(_, n, ..)| **n == at).map(|(b, _, d, k)| (b.clone(), d.is_some(), k.copied())) else {
        return;
    };
    let radius = b.kind.footprint().max_element() / 2 + 1;
    if depot {
        crate::storage::request(world, player, &cart_cost(), b.origin, radius, DemandAction::BuildCart(at.0));
    } else if dock.is_some_and(|d| d.berth.is_some()) {
        crate::storage::request(world, player, &boat_cost(), b.origin, radius, DemandAction::BuildBoat(at.0));
    }
}

/// Put a cart in the world (built, or loaded from a save).
pub fn spawn_cart(world: &mut World, owner: PlayerId, id: NetId, pos: Vec3, cargo: Option<(ResourceId, u32)>) {
    world.spawn((Cart::new(cargo), id, Owner(owner), CharacterBody::new(pos, CART_HALF), Position(pos)));
}

/// Put a boat on the water (built, or loaded from a save).
pub fn spawn_boat(world: &mut World, owner: PlayerId, id: NetId, at: Vec2, cargo: Stock) {
    world.spawn((Boat::new(cargo), id, Owner(owner), Position(Vec3::new(at.x, WATER_LEVEL as f32 + 1.0, at.y))));
}

/// A cart's goods have arrived at the depot: roll it out beside it.
pub fn cart_built(world: &mut World, depot: NetId) {
    let Some((e, b)) = crate::buildings::find(world, depot) else { return };
    let owner = world.get::<Owner>(e).map_or(PlayerId(0), |o| o.0);
    let c = b.center();
    let ground = world.resource::<Navigation>().ground(c.x + 1.6, c.z).unwrap_or(c.y as i32) as f32;
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    spawn_cart(world, owner, id, Vec3::new(c.x + 1.6, ground + 0.05, c.z), None);
}

/// A boat's goods have arrived at the dock: launch it at the berth.
pub fn boat_built(world: &mut World, dock: NetId) {
    let mut q = world.query::<(&Dock, &NetId, &Owner)>();
    let Some((berth, owner)) = q.iter(world).find(|(_, n, _)| **n == dock).and_then(|(d, _, o)| d.berth.map(|b| (b, o.0))) else { return };
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    spawn_boat(world, owner, id, berth.as_vec2() + Vec2::splat(0.5), Stock::default());
}

/// The water column nearest a dock's footprint (within 3 blocks), where boats moor.
pub fn find_berth(nav: &Navigation, b: &Building) -> Option<IVec2> {
    let (lo, hi) = b.footprint();
    let mut best: Option<(i32, i32, i32)> = None;
    for z in lo.y - 3..=hi.y + 3 {
        for x in lo.x - 3..=hi.x + 3 {
            if nav.is_water(IVec2::new(x, z)) {
                let d = (lo.x - x).max(x - hi.x).max(0).max((lo.y - z).max(z - hi.y).max(0));
                if best.is_none_or(|b| (d, x, z) < b) {
                    best = Some((d, x, z));
                }
            }
        }
    }
    best.map(|(_, x, z)| IVec2::new(x, z))
}

/// Finished docks find where boats can moor (the water may have changed since).
fn assign_berths(time: Res<Time>, nav: Res<Navigation>, mut docks: Query<(&mut Dock, &Building)>) {
    if !time.tick.is_multiple_of(30) {
        return;
    }
    for (mut d, b) in &mut docks {
        if d.berth.is_none_or(|c| !nav.is_water(c)) {
            d.berth = find_berth(&nav, b);
        }
    }
}

type StoreQuery<'w, 's> = Query<'w, 's, (&'static mut Store, &'static Position, &'static NetId, &'static Owner), (Without<Cart>, Without<Boat>)>;
/// Carts, trade carts among them.
type CartQuery<'w, 's> = Query<'w, 's, (&'static mut Cart, &'static mut CharacterBody, &'static mut Position, &'static NetId, &'static Owner, Option<&'static mut crate::markets::Trader>), Without<Store>>;

#[allow(clippy::too_many_arguments)]
fn cart_ai(
    time: Res<Time>,
    physics: Res<PhysicsConfig>,
    world: Res<VoxelWorld>,
    reg: Res<BlockRegistry>,
    blocks: Res<Blocks>,
    nav: Res<Navigation>,
    keeps: Res<PerPlayer<Keep>>,
    mut all_jobs: ResMut<PerPlayer<Jobs>>,
    mut stores: StoreQuery,
    mut demands: Query<(&mut Demand, &NetId)>,
    mut carts: CartQuery,
    posts: Query<(&NetId, &Building)>,
    markets: Res<crate::markets::NeutralMarkets>,
    mut scratch: Local<Vec<Aabb>>,
) {
    let dt = time.fixed_dt;
    let plan_now = time.tick.is_multiple_of(PLAN_EVERY);
    // Each player's carts work for that player: their keep, stores and supply jobs.
    for pi in 0..all_jobs.len() {
    let player = PlayerId(pi as u8);
    let jobs = &mut all_jobs[player];
    let home = keeps[player].center();
    let is_home = |p: Vec3| Vec2::new(p.x - home.x, p.z - home.z).length() <= HOME_RADIUS;
    for (mut cart, mut body, mut position, id, owner, trader) in &mut carts {
        if owner.0 != player {
            continue;
        }
        let cart = &mut *cart;
        let agent = id.0 as u64;

        // --- Move. ---------------------------------------------------------------------------
        let here = body.position;
        let mut wish = Vec2::ZERO;
        while let Some(&wp) = cart.path.first() {
            let d = Vec2::new(wp.x - here.x, wp.z - here.z);
            if d.length() < 0.35 || (cart.path.len() > 1 && d.length() < 0.7) {
                cart.path.remove(0);
                continue;
            }
            wish = d.normalize() * CART_SPEED;
            break;
        }
        body.velocity.x = wish.x;
        body.velocity.z = wish.y;
        body.velocity += physics.gravity * dt;
        let geo = VoxelGeometry { world: &world, registry: &reg, passable: &[blocks.door] };
        let res = move_and_slide(&mut body, dt, &geo, &mut scratch);
        if (res.blocked[0] || res.blocked[2]) && body.grounded && wish != Vec2::ZERO {
            body.velocity.y = 8.5;
        }
        let moved = Vec2::new(body.position.x - here.x, body.position.z - here.z).length();
        cart.stuck = if wish != Vec2::ZERO && moved < CART_SPEED * dt * 0.25 { cart.stuck + dt } else { 0.0 };
        position.0 = body.aabb().center();
        let pos = body.position;
        if cart.stuck > 3.0 {
            // Give up on this leg; goods stay aboard and get dropped off somewhere.
            release(cart, jobs);
            cart.leg = Leg::Idle;
            cart.path.clear();
            cart.stuck = 0.0;
        }

        // --- Trade carts: back and forth between their post and a market. ----------------------
        if let Some(mut t) = trader
            && trade_leg(cart, player, &mut t, pos, dt, &nav, &posts, &markets, &mut stores)
        {
            continue;
        }

        // --- Legs. ---------------------------------------------------------------------------
        let store_at = |stores: &StoreQuery, s: NetId| stores.iter().find(|(_, _, n, _)| **n == s).map(|(st, p, ..)| (st.path_radius(), p.0, st.in_reach(p.0, pos)));
        match cart.leg {
            Leg::Idle => {
                if !plan_now {
                    continue;
                }
                if let Some((r, _)) = cart.cargo {
                    // Unload at the nearest home store with room (or any, if home is full).
                    let dest = stores
                        .iter()
                        .filter(|(s, .., o)| o.0 == player && s.space_for(r) > 0)
                        .min_by(|a, b| {
                            let key = |p: Vec3| (!is_home(p), p.distance_squared(pos));
                            let (ka, kb) = (key(a.1.0), key(b.1.0));
                            ka.0.cmp(&kb.0).then(ka.1.total_cmp(&kb.1)).then(a.2.cmp(b.2))
                        })
                        .map(|(_, _, n, _)| *n);
                    match dest {
                        Some(s) => go(cart, &nav, pos, Leg::Drop(Drop::Store(s)), store_at(&stores, s)),
                        None => cart.cargo = None, // nowhere at all: it's lost
                    }
                    continue;
                }
                if let Some(leg) = plan_supply(cart, agent, pos, player, jobs, &stores, &demands) {
                    let s = match leg {
                        Leg::Pickup { store, .. } => store,
                        _ => unreachable!(),
                    };
                    go(cart, &nav, pos, leg, store_at(&stores, s));
                } else if let Some(leg) = plan_haul_home(pos, player, &stores, &is_home) {
                    let s = match leg {
                        Leg::Pickup { store, .. } => store,
                        _ => unreachable!(),
                    };
                    go(cart, &nav, pos, leg, store_at(&stores, s));
                }
            }
            Leg::Pickup { store, r, n, then } => {
                if !cart.path.is_empty() {
                    continue;
                }
                let took = stores
                    .iter_mut()
                    .find(|(s, p, i, _)| **i == store && s.in_reach(p.0, pos))
                    .map_or(0, |(mut s, ..)| s.take(r, n));
                if took == 0 {
                    release(cart, jobs);
                    cart.leg = Leg::Idle;
                    continue;
                }
                cart.cargo = Some((r, took));
                let target = match then {
                    Drop::Demand(d) => demands.iter().find(|(_, i)| **i == d).map(|(dm, _)| (dm.radius, dm.site.as_vec3() + Vec3::splat(0.5), false)),
                    Drop::Store(s) => store_at(&stores, s),
                };
                if target.is_none() {
                    release(cart, jobs);
                    cart.leg = Leg::Idle;
                    continue;
                }
                go(cart, &nav, pos, Leg::Drop(then), target);
            }
            Leg::Drop(drop) => {
                if !cart.path.is_empty() {
                    continue;
                }
                let Some((r, n)) = cart.cargo else {
                    release(cart, jobs);
                    cart.leg = Leg::Idle;
                    continue;
                };
                let mut left = n;
                match drop {
                    Drop::Demand(d) => {
                        if let Some((mut dm, _)) = demands.iter_mut().find(|(_, i)| **i == d) {
                            for job in std::mem::take(&mut cart.claimed) {
                                let Some(j) = jobs.board.get(job) else { continue };
                                let (WorkJob::Supply(_, jr, jn), group, site) = (j.data, j.group, j.site) else { continue };
                                if jr != r || left == 0 {
                                    jobs.board.release(job, 0);
                                    continue;
                                }
                                let given = dm.needs.take(r, left.min(jn));
                                left -= given;
                                jobs.board.complete(job);
                                let short = jn.saturating_sub(given).min(dm.needs.get(r));
                                if short > 0 {
                                    jobs.board.post_in(group, WorkJob::Supply(d, r, short), site);
                                }
                            }
                        }
                    }
                    Drop::Store(s) => {
                        if let Some((mut st, ..)) = stores.iter_mut().find(|(st, p, i, _)| **i == s && st.in_reach(p.0, pos)) {
                            left -= st.put(r, left);
                        }
                    }
                }
                release(cart, jobs);
                cart.cargo = (left > 0).then_some((r, left));
                cart.leg = Leg::Idle;
            }
        }
    }
    }
}

/// Walk to a target `(radius, position, already in reach)` for `leg`, or give up.
fn go(cart: &mut Cart, nav: &Navigation, from: Vec3, leg: Leg, target: Option<(i32, Vec3, bool)>) {
    let Some((radius, at, in_reach)) = target else { return };
    let path = if in_reach {
        Some(Vec::new())
    } else {
        nav.find_path(from, Goal::Near { column: IVec2::new(at.x.floor() as i32, at.z.floor() as i32), radius, level: None })
    };
    match path {
        Some(p) => {
            cart.path = p;
            cart.leg = leg;
        }
        None => cart.leg = Leg::Idle,
    }
}


/// A trade cart's turn: go to the market, pick up its gold, bring it to the stores nearest the
/// trading post, and go again. Returns false if its post or market is gone (it then works as
/// an ordinary cart).
#[allow(clippy::too_many_arguments)]
fn trade_leg(
    cart: &mut Cart,
    player: PlayerId,
    trader: &mut crate::markets::Trader,
    pos: Vec3,
    dt: f32,
    nav: &Navigation,
    posts: &Query<(&NetId, &Building)>,
    markets: &crate::markets::NeutralMarkets,
    stores: &mut StoreQuery,
) -> bool {
    use crate::markets::{RETRY_SECS, STOP_RADIUS, TRIP_SEARCH, trip_gold};
    let post = posts
        .iter()
        .find(|(n, b)| **n == trader.post && b.kind == crate::buildings::BuildingKind::TradingPost && b.complete)
        .map(|(_, b)| b.center());
    let (Some(post), Some(market)) = (post, markets.0.get(trader.market as usize)) else { return false };
    if !cart.path.is_empty() {
        return true;
    }
    if trader.wait > 0.0 {
        trader.wait -= dt;
        return true;
    }
    let column = |p: Vec3| IVec2::new(p.x.floor() as i32, p.z.floor() as i32);
    let target = if trader.outbound { column(market.center.as_vec3()) } else { column(post) };
    let here = column(pos);
    if (here - target).abs().max_element() <= STOP_RADIUS + 1 {
        if trader.outbound {
            // The market pays for the trip.
            cart.cargo = Some((crate::resources::GOLD, trip_gold(crate::markets::distance(post, market))));
            trader.outbound = false;
        } else {
            // Home: the gold goes into the stores nearest the post (lowest id first on ties).
            if let Some((r, n)) = cart.cargo {
                let mut order: Vec<(f32, NetId)> = stores.iter().filter(|(s, .., o)| o.0 == player && s.space_for(r) > 0).map(|(_, p, id, _)| (p.0.distance_squared(post), *id)).collect();
                order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                let mut left = n;
                for (_, id) in order {
                    if left == 0 {
                        break;
                    }
                    if let Some((mut s, ..)) = stores.iter_mut().find(|(_, _, i, _)| **i == id) {
                        left -= s.put(r, left);
                    }
                }
                cart.cargo = (left > 0).then_some((r, left));
                if left > 0 {
                    // Nowhere to put it yet: try again in a while.
                    trader.wait = RETRY_SECS;
                    return true;
                }
            }
            trader.outbound = true;
        }
        return true;
    }
    match nav.find_path_within(pos, Goal::Near { column: target, radius: STOP_RADIUS, level: None }, TRIP_SEARCH) {
        Some(p) if !p.is_empty() => {
            cart.path = p;
            trader.blocked = false;
        }
        _ => {
            // No road (a river in the way?): look again later.
            trader.blocked = true;
            trader.wait = RETRY_SECS;
        }
    }
    true
}

fn release(cart: &mut Cart, jobs: &mut Jobs) {
    for job in cart.claimed.drain(..) {
        jobs.board.release(job, 0);
    }
}

/// Take over a big supply run: the demand/resource with the most unclaimed supply trips.
fn plan_supply(cart: &mut Cart, agent: u64, pos: Vec3, player: PlayerId, jobs: &mut Jobs, stores: &StoreQuery, demands: &Query<(&mut Demand, &NetId)>) -> Option<Leg> {
    let mut groups: BTreeMap<(NetId, u8), (u32, Vec<JobId>)> = BTreeMap::new();
    for (id, j) in jobs.board.iter() {
        if let WorkJob::Supply(d, r, n) = j.data
            && j.claimed_by.is_none()
        {
            let e = groups.entry((d, r.0)).or_default();
            e.0 += n;
            e.1.push(id);
        }
    }
    let ((demand, r), (_, ids)) = groups
        .into_iter()
        .filter(|((_, r), (n, _))| *n >= MIN_CART_LOAD && stores.iter().any(|(s, .., o)| o.0 == player && s.items.get(ResourceId(*r)) > 0))
        .filter(|((d, _), _)| demands.iter().any(|(_, i)| i == d))
        .max_by_key(|((d, _), (n, _))| (*n, std::cmp::Reverse(*d)))?;
    let r = ResourceId(r);
    // The store with the most of it, nearest first on ties.
    let (store, have) = stores
        .iter()
        .filter(|(s, .., o)| o.0 == player && s.items.get(r) > 0)
        .min_by(|a, b| b.0.items.get(r).min(CART_CAPACITY).cmp(&a.0.items.get(r).min(CART_CAPACITY)).then(a.1.0.distance_squared(pos).total_cmp(&b.1.0.distance_squared(pos))).then(a.2.cmp(b.2)))
        .map(|(s, _, n, _)| (*n, s.items.get(r)))?;
    let mut n = 0;
    for id in ids {
        let Some(WorkJob::Supply(_, _, jn)) = jobs.board.get(id).map(|j| j.data) else { continue };
        if n + jn > CART_CAPACITY.min(have) && n > 0 {
            break;
        }
        if jobs.board.claim(id, agent) {
            cart.claimed.push(id);
            n += jn;
        }
    }
    (n > 0).then_some(Leg::Pickup { store, r, n, then: Drop::Demand(demand) })
}

/// Bring goods from a store far from the keep to the nearest home store with room.
fn plan_haul_home(pos: Vec3, player: PlayerId, stores: &StoreQuery, is_home: &dyn Fn(Vec3) -> bool) -> Option<Leg> {
    let mut best: Option<(u32, NetId, ResourceId, Vec3)> = None;
    for (s, p, id, o) in stores.iter() {
        if o.0 != player || is_home(p.0) {
            continue;
        }
        for (r, _) in ALL {
            let n = s.items.get(r).min(CART_CAPACITY);
            if n >= MIN_CART_LOAD && best.is_none_or(|(bn, bid, ..)| (n, std::cmp::Reverse(*id)) > (bn, std::cmp::Reverse(bid))) {
                best = Some((n, *id, r, p.0));
            }
        }
    }
    let (n, from, r, at) = best?;
    let to = stores
        .iter()
        .filter(|(s, p, _, o)| o.0 == player && is_home(p.0) && s.space_for(r) > 0)
        .min_by(|a, b| a.1.0.distance_squared(at).total_cmp(&b.1.0.distance_squared(at)).then(a.2.cmp(b.2)))
        .map(|(_, _, id, _)| *id)?;
    let _ = pos;
    Some(Leg::Pickup { store: from, r, n, then: Drop::Store(to) })
}

#[allow(clippy::too_many_arguments)]
fn boat_ai(
    time: Res<Time>,
    nav: Res<Navigation>,
    keeps: Res<PerPlayer<Keep>>,
    mut docks: Query<(&Dock, &mut Store, &NetId, &Owner), Without<Boat>>,
    mut boats: Query<(&mut Boat, &mut Position, &Owner), Without<Store>>,
    mut water_paths: Local<BTreeMap<((i32, i32), (i32, i32)), Option<Vec<Vec2>>>>,
    water: Res<crate::water::WaterSim>,
    mut water_seen: Local<Option<u32>>,
) {
    // Routes go stale when the water changes (a canal dug, a river dammed).
    if *water_seen != Some(water.revision) {
        water_paths.clear();
        *water_seen = Some(water.revision);
    }
    let dt = time.fixed_dt;
    let plan_now = time.tick.is_multiple_of(PLAN_EVERY);
    // Each player's boats sail between that player's docks.
    for (player, keep) in keeps.iter() {
    let home_c = keep.center();
    // The home dock: nearest the keep.
    let berths: Vec<(NetId, IVec2)> = {
        let mut v: Vec<(NetId, IVec2)> = docks.iter().filter(|(.., o)| o.0 == player).filter_map(|(d, _, id, _)| d.berth.map(|b| (*id, b))).collect();
        v.sort_by_key(|(id, _)| *id);
        v
    };
    let home = berths
        .iter()
        .min_by(|a, b| {
            let d = |c: IVec2| Vec2::new(c.x as f32 - home_c.x, c.y as f32 - home_c.z).length_squared();
            d(a.1).total_cmp(&d(b.1)).then(a.0.cmp(&b.0))
        })
        .copied();
    for (mut boat, mut position, owner) in &mut boats {
        if owner.0 != player {
            continue;
        }
        let boat = &mut *boat;
        // --- Sail. ---------------------------------------------------------------------------
        let here = Vec2::new(position.0.x, position.0.z);
        if let Some(&wp) = boat.path.front() {
            let d = wp - here;
            let step = BOAT_SPEED * dt;
            if d.length() <= step {
                position.0.x = wp.x;
                position.0.z = wp.y;
                boat.path.pop_front();
            } else {
                let dir = d / d.length();
                boat.heading = dir;
                position.0.x += dir.x * step;
                position.0.z += dir.y * step;
            }
            continue;
        }
        let at = IVec2::new(position.0.x.floor() as i32, position.0.z.floor() as i32);
        // --- Arrived: load or unload. -------------------------------------------------------
        if let Some(target) = boat.target.take() {
            if let Some((_, mut store, ..)) = docks.iter_mut().find(|(_, _, id, _)| **id == target) {
                if Some(target) == home.map(|h| h.0) {
                    for (r, _) in ALL {
                        let n = boat.cargo.get(r);
                        let put = store.put(r, n);
                        boat.cargo.take(r, put);
                    }
                } else {
                    // Load the most plentiful goods first.
                    let mut kinds: Vec<ResourceId> = ALL.iter().map(|(r, _)| *r).collect();
                    kinds.sort_by_key(|r| (std::cmp::Reverse(store.items.get(*r)), r.0));
                    for r in kinds {
                        let room = BOAT_CAPACITY - boat.load();
                        let n = store.take(r, room);
                        boat.cargo.add(r, n);
                    }
                }
            }
        }
        if !plan_now {
            continue;
        }
        let Some((home_id, home_berth)) = home else { continue };
        // --- Plan: full (or anything aboard) -> home; empty -> the fullest other dock. -------
        let dest = if boat.load() > 0 {
            Some((home_id, home_berth))
        } else {
            berths
                .iter()
                .filter(|(id, _)| *id != home_id)
                .filter_map(|(id, b)| docks.iter().find(|(_, _, i, _)| *i == id).map(|(_, s, ..)| (s.total(), *id, *b)))
                .filter(|(n, ..)| *n >= MIN_BOAT_LOAD)
                .max_by_key(|(n, id, _)| (*n, std::cmp::Reverse(*id)))
                .map(|(_, id, b)| (id, b))
        };
        let Some((dest_id, dest_berth)) = dest else { continue };
        let key = ((at.x, at.y), (dest_berth.x, dest_berth.y));
        let route = water_paths.entry(key).or_insert_with(|| water_path(&nav, at, dest_berth)).clone();
        if let Some(route) = route {
            boat.path = route.into_iter().collect();
            boat.target = Some(dest_id);
        }
    }
    }
}

/// Breadth-first search over water columns (8-way, no corner cutting), from `a` to `b`.
fn water_path(nav: &Navigation, a: IVec2, b: IVec2) -> Option<Vec<Vec2>> {
    if a == b {
        return Some(Vec::new());
    }
    let (origin, size) = nav.extent();
    let inside = |c: IVec2| c.cmpge(origin).all() && c.cmplt(origin + size.as_ivec2()).all();
    let idx = |c: IVec2| ((c.x - origin.x) + (c.y - origin.y) * size.x as i32) as usize;
    let mut came: Vec<u32> = vec![u32::MAX; (size.x * size.y) as usize];
    let mut queue = VecDeque::new();
    came[idx(a)] = idx(a) as u32;
    queue.push_back(a);
    const DIRS: [IVec2; 8] = [
        IVec2::new(1, 0),
        IVec2::new(-1, 0),
        IVec2::new(0, 1),
        IVec2::new(0, -1),
        IVec2::new(1, 1),
        IVec2::new(-1, 1),
        IVec2::new(1, -1),
        IVec2::new(-1, -1),
    ];
    while let Some(c) = queue.pop_front() {
        if c == b {
            let mut out = Vec::new();
            let mut p = b;
            while p != a {
                out.push(p.as_vec2() + Vec2::splat(0.5));
                let i = came[idx(p)] as i32;
                p = IVec2::new(origin.x + i % size.x as i32, origin.y + i / size.x as i32);
            }
            out.reverse();
            return Some(out);
        }
        for d in DIRS {
            let n = c + d;
            let diagonal_ok = d.x == 0 || d.y == 0 || (nav.is_water(IVec2::new(c.x + d.x, c.y)) && nav.is_water(IVec2::new(c.x, c.y + d.y)));
            if inside(n) && came[idx(n)] == u32::MAX && nav.is_water(n) && diagonal_ok {
                came[idx(n)] = idx(c) as u32;
                queue.push_back(n);
            }
        }
    }
    None
}
