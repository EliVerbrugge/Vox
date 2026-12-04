//! Storage and logistics: resources live somewhere.
//!
//! - **Stores** hold goods: pallets (one resource each, stacked tall), the keep's cellar and
//!   the camps. Workers carry what they gather to the nearest store with room.
//! - **Demands** are how goods get spent. Placing a building, training a worker, recruiting a
//!   soldier or upgrading the keep creates a demand at the site; supply jobs send workers to
//!   fetch the goods from wherever they are stored and carry them there. When everything has
//!   arrived the demand's action happens (construction starts, the unit appears, …).
//! - [`Stockpile`] is kept up to date as "what can still be spent": everything stored (or
//!   being carried to a demand) minus what demands still need.

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec3, Vec3};
use vs_core::{App, NetId, Plugin, Position};
use vs_economy::{Cost, ResourceId, Stock};

use crate::SimSet;
use crate::orders::Orders;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::resources::{ALL, Stockpile};
use crate::workers::{Jobs, Task, WorkJob, Worker};

/// What one pallet holds (of a single resource).
pub const PALLET_CAPACITY: u32 = 200;
/// The keep's cellar: per resource.
pub const CELLAR_CAPACITY: u32 = 150;
/// What a worker carries per supply trip.
pub const LOAD: u32 = 5;

/// A place goods are kept. Its [`Position`] is where workers hand goods over.
#[derive(Component, Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Store {
    pub items: Stock,
    /// Single-resource stores (pallets): total capacity. Others: capacity per resource.
    pub capacity: u32,
    /// Holds one resource at a time.
    pub single: bool,
    /// Bitmask of resource ids it takes.
    pub accepts: u32,
    /// Half the footprint width, in blocks.
    pub half_extent: f32,
}

impl Store {
    pub fn pallet() -> Self {
        Self { items: Stock::default(), capacity: PALLET_CAPACITY, single: true, accepts: u32::MAX, half_extent: 0.5 }
    }

    /// A store for several resources, `capacity` of each.
    pub fn multi(accepts: u32, capacity: u32, half_extent: f32) -> Self {
        Self { items: Stock::default(), capacity, single: false, accepts, half_extent }
    }

    pub fn total(&self) -> u32 {
        ALL.iter().map(|(r, _)| self.items.get(*r)).sum()
    }

    /// The resource on a single-resource store, if any.
    pub fn resource(&self) -> Option<ResourceId> {
        ALL.iter().map(|(r, _)| *r).find(|r| self.items.get(*r) > 0)
    }

    pub fn space_for(&self, r: ResourceId) -> u32 {
        if self.accepts & (1 << r.0) == 0 {
            return 0;
        }
        if self.single {
            match self.resource() {
                Some(have) if have != r => 0,
                _ => self.capacity.saturating_sub(self.total()),
            }
        } else {
            self.capacity.saturating_sub(self.items.get(r))
        }
    }

    /// Store up to `n`; returns how many fit.
    pub fn put(&mut self, r: ResourceId, n: u32) -> u32 {
        let n = n.min(self.space_for(r));
        self.items.add(r, n);
        n
    }

    pub fn take(&mut self, r: ResourceId, n: u32) -> u32 {
        self.items.take(r, n)
    }

    /// Can a worker standing at `worker` hand goods to a store at `at`?
    /// Takes this resource at all (ignoring how full it is): it accepts it, and a pallet isn't
    /// holding something else.
    pub fn takes(&self, r: ResourceId) -> bool {
        self.accepts & (1 << r.0) != 0 && (!self.single || self.resource().is_none_or(|have| have == r))
    }

    pub fn in_reach(&self, at: Vec3, worker: Vec3) -> bool {
        let d = (worker - at).abs();
        d.x.max(d.z) - self.half_extent <= 2.0
    }

    /// Path-finding radius of the ring right outside the footprint, where workers stand.
    pub fn path_radius(&self) -> i32 {
        (self.half_extent - 0.5).round() as i32 + 1
    }
}

/// Goods wanted at a site, and what happens once they've all arrived.
#[derive(Component, Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Demand {
    /// Workers bring goods to the ring around this column.
    pub site: IVec3,
    pub radius: i32,
    /// Still to be delivered.
    pub needs: Stock,
    /// Everything it asked for (to refund what was delivered if it's cancelled).
    pub total: Stock,
    pub action: DemandAction,
    /// The order its supply jobs belong to (0 = none).
    pub group: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DemandAction {
    /// The building blueprint with this id can be built.
    Building(u32),
    TrainWorker,
    RecruitSoldier,
    UpgradeKeep,
    /// A unit of the rules' kind `kind` (its place in `rules::RuleBook::kinds`), at the keep
    /// (`at` 0) or the town center with id `at`.
    Train { kind: u16, at: u32 },
    /// A cart at the depot with this id.
    BuildCart(u32),
    /// A boat at the dock with this id.
    BuildBoat(u32),
    /// Repair the turret (building) with this id: its damage is cleared.
    Repair(u32),
    /// A batch of iron and wood for the blacksmith with this id.
    Smelt(u32),
    /// A trade cart at the trading post with this id, for the market with this index.
    BuildTradeCart(u32, u8),
    /// The upgrade of the building with this id can be built.
    UpgradeBuilding(u32),
    /// A worker trained at the town center with this id.
    TrainAt(u32),
    /// A soldier recruited at the town center with this id.
    RecruitAt(u32),
    /// The dynamite charge with this id can be armed.
    ArmCharge(u32),
    /// An archer, at the keep (0) or the town center with this id.
    RecruitArcher(u32),
}

impl DemandAction {
    pub fn label(self) -> &'static str {
        match self {
            DemandAction::Building(_) => "Bring materials",
            DemandAction::TrainWorker => "Train worker",
            DemandAction::RecruitSoldier => "Recruit soldier",
            DemandAction::UpgradeKeep => "Upgrade keep",
            DemandAction::BuildCart(_) => "Build cart",
            DemandAction::BuildBoat(_) => "Build boat",
            DemandAction::Repair(_) => "Repair",
            DemandAction::Smelt(_) => "Iron and wood for the forge",
            DemandAction::BuildTradeCart(..) => "Build trade cart",
            DemandAction::UpgradeBuilding(_) => "Bring materials for the upgrade",
            DemandAction::TrainAt(_) => "Train worker",
            DemandAction::RecruitAt(_) => "Recruit soldier",
            DemandAction::ArmCharge(_) => "Dynamite",
            DemandAction::RecruitArcher(_) => "Recruit archer",
            DemandAction::Train { .. } => "Train unit",
        }
    }
}

pub struct StoragePlugin;

impl Plugin for StoragePlugin {
    fn build(&self, app: &mut App) {
        app.fixed.add_systems(refresh_stockpile.in_set(SimSet::Commands).before(crate::commands::apply_commands));
        app.fixed.add_systems((fulfil_demands, refresh_stockpile).chain().in_set(SimSet::Cleanup));
    }
}

/// Recompute what each player can still spend.
pub fn refresh_stockpile(
    jobs: Res<PerPlayer<Jobs>>,
    mut stock: ResMut<PerPlayer<Stockpile>>,
    stores: Query<(&Store, &Owner)>,
    demands: Query<(&Demand, &Owner)>,
    workers: Query<(&Worker, &Owner)>,
) {
    for (p, stock) in stock.iter_mut() {
        let mut have = Stock::default();
        for (s, _) in stores.iter().filter(|(_, o)| o.0 == p) {
            for (r, _) in ALL {
                have.add(r, s.items.get(r));
            }
        }
        // Goods on their way to a demand still count (the demand's needs include them).
        for (w, _) in workers.iter().filter(|(_, o)| o.0 == p) {
            if let (Task::Work(id), Some((r, n))) = (w.task, w.carrying)
                && jobs[p].board.get(id).is_some_and(|j| matches!(j.data, WorkJob::Supply(..)))
            {
                have.add(r, n);
            }
        }
        for (d, _) in demands.iter().filter(|(_, o)| o.0 == p) {
            for (r, _) in ALL {
                have.take(r, d.needs.get(r));
            }
        }
        stock.0 = have;
    }
}

/// Everything `player` has stored, ignoring demands (what supply jobs can actually pick up).
pub fn stored(world: &mut World, player: PlayerId) -> Stock {
    let mut have = Stock::default();
    let mut q = world.query::<(&Store, &Owner)>();
    for (s, _) in q.iter(world).filter(|(_, o)| o.0 == player) {
        for (r, _) in ALL {
            have.add(r, s.items.get(r));
        }
    }
    have
}

/// Put goods into the player's store nearest `at` that has room (spilling over to the next
/// nearest). Returns what didn't fit anywhere.
pub fn deposit_near(world: &mut World, player: PlayerId, at: Vec3, r: ResourceId, mut n: u32) -> u32 {
    let mut q = world.query::<(&mut Store, &Position, &NetId, &Owner)>();
    let mut stores: Vec<_> = q.iter_mut(world).filter(|(s, _, _, o)| o.0 == player && s.space_for(r) > 0).collect();
    stores.sort_by(|a, b| a.1.0.distance_squared(at).total_cmp(&b.1.0.distance_squared(at)).then(a.2.cmp(b.2)));
    for (mut s, ..) in stores {
        n -= s.put(r, n);
        if n == 0 {
            break;
        }
    }
    n
}

/// Give goods back to `player` (a refund): into the stores near `at` with room, and whatever
/// doesn't fit into their keep's cellar regardless of its capacity, so a refund never vanishes.
pub fn refund(world: &mut World, player: PlayerId, at: Vec3, r: ResourceId, n: u32) {
    let left = deposit_near(world, player, at, r, n);
    if left > 0 {
        add_to_keep_of(world, player, r, left);
    }
}

/// Add goods straight into a player's keep cellar, ignoring its capacity (starting stock, tests).
pub fn add_to_keep_of(world: &mut World, player: PlayerId, r: ResourceId, n: u32) {
    let mut q = world.query_filtered::<(&mut Store, &Owner), With<crate::keep::KeepBuilding>>();
    if let Some((mut s, _)) = q.iter_mut(world).find(|(_, o)| o.0 == player) {
        s.items.add(r, n);
    }
    if let Some(stock) = world.resource_mut::<PerPlayer<Stockpile>>().get_mut(player) {
        stock.0.add(r, n);
    }
}

/// [`add_to_keep_of`] for player 0 (single player, tests).
pub fn add_to_keep(world: &mut World, r: ResourceId, n: u32) {
    add_to_keep_of(world, PlayerId(0), r, n);
}

/// Start a demand: check the player has the goods, take what's already in their keep's cellar
/// if the site is the keep, and post supply jobs for the rest. Returns false (and does nothing)
/// if the goods can't be afforded.
/// Player `player` has the goods for `cost` (refused with the first one short).
pub fn afford(world: &World, player: PlayerId, cost: &Cost) -> crate::commands::Outcome {
    let Some(stock) = world.resource::<PerPlayer<Stockpile>>().get(player) else { return crate::commands::refuse(crate::commands::RefusalCode::NotFound, "No such player") };
    match cost.0.iter().find(|&&(r, n)| stock.0.get(r) < n) {
        Some(&(r, n)) => crate::commands::refuse(crate::commands::RefusalCode::NotEnough, format!("Not enough {}: needs {n}, have {}", crate::resources::name(r).to_lowercase(), stock.0.get(r))),
        None => Ok(()),
    }
}

/// [`request`], refused (with what's short) when the player can't afford it.
pub fn request_or_refuse(world: &mut World, player: PlayerId, cost: &Cost, site: IVec3, radius: i32, action: DemandAction) -> crate::commands::Outcome {
    afford(world, player, cost)?;
    request(world, player, cost, site, radius, action);
    Ok(())
}

pub fn request(world: &mut World, player: PlayerId, cost: &Cost, site: IVec3, radius: i32, action: DemandAction) -> bool {
    request_in(world, player, cost, site, radius, action, None)
}

/// Like [`request`], with the supply trips going into an existing order (`group`) instead of a
/// new one, e.g. so a row of pallets is one entry in the job panel.
pub fn request_in(world: &mut World, player: PlayerId, cost: &Cost, site: IVec3, radius: i32, action: DemandAction, group: Option<u32>) -> bool {
    if !world.resource::<PerPlayer<Stockpile>>().get(player).is_some_and(|s| s.0.can_afford(cost)) {
        return false;
    }
    // Reserve at once, so later commands this tick see the goods as spent.
    {
        let mut stock = world.resource_mut::<PerPlayer<Stockpile>>();
        for &(r, n) in &cost.0 {
            stock[player].0.take(r, n);
        }
    }
    let mut needs = Stock::default();
    needs.add_cost(cost);
    let at_keep = matches!(action, DemandAction::TrainWorker | DemandAction::RecruitSoldier | DemandAction::UpgradeKeep | DemandAction::RecruitArcher(0) | DemandAction::Train { at: 0, .. });
    if at_keep {
        // Goods already in the keep don't need carrying.
        let mut q = world.query_filtered::<(&mut Store, &Owner), With<crate::keep::KeepBuilding>>();
        if let Some((mut cellar, _)) = q.iter_mut(world).find(|(_, o)| o.0 == player) {
            for &(r, _) in &cost.0 {
                let n = cellar.take(r, needs.get(r));
                needs.take(r, n);
            }
        }
    }
    let loads: Vec<(ResourceId, u32)> = ALL
        .iter()
        .flat_map(|(r, _)| {
            let mut left = needs.get(*r);
            let mut out = Vec::new();
            while left > 0 {
                let n = left.min(LOAD);
                out.push((*r, n));
                left -= n;
            }
            out
        })
        .collect();
    let group = match group {
        Some(g) => {
            world.resource_mut::<PerPlayer<Orders>>()[player].ensure(g, action.label(), loads.len() as u32);
            g
        }
        None if loads.is_empty() => 0,
        None => world.resource_mut::<PerPlayer<Orders>>()[player].create(action.label(), loads.len() as u32),
    };
    let id = world.resource_mut::<vs_core::NetIds>().allocate();
    {
        let mut jobs = world.resource_mut::<PerPlayer<Jobs>>();
        let spot = site.as_vec3() + Vec3::splat(0.5);
        for (r, n) in loads {
            jobs[player].board.post_in(group, WorkJob::Supply(id, r, n), spot);
        }
    }
    let mut total = Stock::default();
    total.add_cost(cost);
    world.spawn((Demand { site, radius, needs, total, action, group }, id, Owner(player)));
    true
}

/// Drop a demand (e.g. its order was cancelled): goods already delivered go back into its
/// owner's storage near the site.
pub fn cancel_demand(world: &mut World, id: NetId) {
    let mut q = world.query::<(Entity, &Demand, &NetId, &Owner)>();
    let Some((e, d, owner)) = q.iter(world).find(|(_, _, n, _)| **n == id).map(|(e, d, _, o)| (e, d.clone(), o.0)) else { return };
    world.despawn(e);
    let at = d.site.as_vec3() + Vec3::splat(0.5);
    for (r, _) in ALL {
        let delivered = d.total.get(r).saturating_sub(d.needs.get(r));
        if delivered > 0 {
            refund(world, owner, at, r, delivered);
        }
    }
}

/// Cancel every demand of `player` whose supply jobs belong to `group` (the order was cancelled).
pub fn cancel_group(world: &mut World, player: PlayerId, group: u32) {
    let ids: Vec<NetId> = {
        let mut q = world.query::<(&Demand, &NetId, &Owner)>();
        q.iter(world).filter(|(d, _, o)| o.0 == player && d.group == group && group != 0).map(|(_, n, _)| *n).collect()
    };
    for id in ids {
        cancel_demand(world, id);
    }
}

/// Demands whose goods have all arrived: do what they were for.
fn fulfil_demands(world: &mut World) {
    let _profile = vs_core::profile::scope("fulfil_demands");
    let done: Vec<(Entity, Demand, PlayerId)> = {
        let mut q = world.query::<(Entity, &Demand, &Owner)>();
        q.iter(world).filter(|(_, d, _)| d.needs.is_empty()).map(|(e, d, o)| (e, d.clone(), o.0)).collect()
    };
    for (e, d, p) in done {
        world.despawn(e);
        match d.action {
            DemandAction::Building(id) => crate::buildings::supplied(world, NetId(id), d.group),
            DemandAction::TrainWorker => crate::workers::spawn_trained(world, p),
            DemandAction::RecruitSoldier => crate::military::spawn_recruit(world, p),
            DemandAction::UpgradeKeep => crate::keep::start_upgrade(world, p),
            DemandAction::BuildCart(depot) => crate::transport::cart_built(world, NetId(depot)),
            DemandAction::BuildBoat(dock) => crate::transport::boat_built(world, NetId(dock)),
            DemandAction::Repair(id) => crate::turrets::repaired(world, NetId(id)),
            DemandAction::Smelt(id) => crate::forge::batch_delivered(world, NetId(id)),
            DemandAction::ArmCharge(id) => crate::dynamite::arm(world, NetId(id)),
            DemandAction::BuildTradeCart(post, market) => crate::markets::trade_cart_built(world, NetId(post), market),
            DemandAction::UpgradeBuilding(id) => crate::buildings::upgrade_supplied(world, NetId(id), d.group),
            DemandAction::TrainAt(id) => crate::workers::spawn_trained_at(world, p, NetId(id)),
            DemandAction::RecruitAt(id) => crate::military::spawn_recruit_at(world, p, NetId(id)),
            DemandAction::RecruitArcher(center) => crate::military::spawn_archer(world, p, center),
            DemandAction::Train { kind, at } => crate::military::spawn_trained_kind(world, p, kind, at),
        }
    }
}

/// The ring around a player's keep-site demands.
pub fn keep_site(world: &World, player: PlayerId) -> (IVec3, i32) {
    let k = &world.resource::<PerPlayer<crate::keep::Keep>>()[player];
    (k.base, k.half + 1)
}
