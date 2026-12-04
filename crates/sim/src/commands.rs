//! Player commands: the only way player intent enters the simulation.
//!
//! Controls/UI push [`PlayerCommand`]s into the [`CommandQueue`]; they are applied at the start
//! of the next fixed tick. Because the simulation is deterministic, a recorded command stream
//! replays exactly. In multiplayer, clients send the server their commands and it runs them.

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3};
use vs_core::{App, NetId, Plugin};

use crate::SimSet;
use crate::buildings::BuildingKind;
use crate::orders::Orders;
use crate::players::{PerPlayer, PlayerId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DesignationKind {
    /// Fell trees.
    Chop,
    /// Take down player-built blocks (walls, turret mounts), refunding stone.
    Deconstruct,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum PlayerCommand {
    /// Send units to a world column. Their current jobs are dropped.
    MoveUnits { units: Vec<NetId>, to: IVec2 },
    /// Soldiers walk to a column and defend it: they fight anything that comes within range
    /// of the spot, then return to it. (Workers in the list just move.)
    DefendSpot { units: Vec<NetId>, at: IVec2 },
    /// Start the next keep upgrade (see [`crate::keep::Keep::next_upgrade`]).
    UpgradeKeep,
    /// Build a cart at this cart depot, or a boat at this dock.
    BuildVehicle { at: NetId },
    /// Place a 1×1 building (pallets) at each of these columns, as one order.
    PlaceMany { kind: BuildingKind, columns: Vec<IVec2> },
    /// Mark work in the world-space column rectangle `min..=max` (x, z).
    Designate { kind: DesignationKind, min: IVec2, max: IVec2 },
    /// Excavate the rectangle down to height `floor`, leaving an access ramp for deep pits.
    DigArea { min: IVec2, max: IVec2, floor: i32 },
    /// Remove designations and blueprints in the rectangle.
    Cancel { min: IVec2, max: IVec2 },
    /// Blueprint a shaped run of blocks (pillars, arches, battlements, windows) along the line
    /// `from -> to`, `height` blocks tall, out of `material`.
    BuildShaped {
        from: IVec2,
        to: IVec2,
        height: i32,
        material: crate::materials::Material,
        shape: crate::materials::Shape,
    },
    /// Blueprint a wall `height` blocks tall along the line `from -> to`, out of `material`.
    BuildWall {
        from: IVec2,
        to: IVec2,
        height: i32,
        #[serde(default)]
        material: crate::materials::Material,
    },
    /// Dig a tunnel along the line, deep under any water in between (steps down at each end).
    BuildTunnel { from: IVec2, to: IVec2 },
    /// Blueprint a bridge along the line (deck at the higher bank's level, parapets, piers, arches).
    BuildBridge { from: IVec2, to: IVec2 },
    /// Blueprint a doorway (workers pass, enemies must break it) along the line.
    BuildDoor { from: IVec2, to: IVec2 },
    /// Blueprint a staircase from the ground at `from` up to the top of whatever is at `to`.
    BuildStairs { from: IVec2, to: IVec2 },
    /// Blueprint a building (camp, farm, windmill, turret) centred on column. Paid up front.
    PlaceBuilding { kind: BuildingKind, column: IVec2 },
    /// Take a building down (workers deconstruct it; blueprints are cancelled and refunded).
    DestroyBuilding { id: NetId },
    /// Move a 1×1 building (turret) to another column.
    MoveBuilding { id: NetId, column: IVec2 },
    /// Raise (negative) or lower (positive) an order's priority.
    ShiftOrder { order: u32, delta: i32 },
    /// Change how many workers may work on an order at once.
    CapOrder { order: u32, delta: i32 },
    /// Set the workers kept on an order and the most it may have (`None`: no max).
    StaffOrder { order: u32, reserved: u32, max: Option<u32> },
    /// Assign this many workers to an order (the job panel slider; others give way by priority).
    AssignWorkers { order: u32, workers: u32 },
    /// Have workers bring stone to repair a damaged turret.
    RepairBuilding { id: NetId },
    /// Rebuild a ruined turret (like a new blueprint).
    RebuildBuilding { id: NetId },
    /// Drop an order and its remaining jobs.
    CancelOrder { order: u32 },
    TrainWorker,
    /// Recruit a soldier at the keep (iron + food).
    RecruitSoldier,
    /// Skip the rest of the build phase and start the next wave.
    CallWave,
    /// Send every worker into the keep to shelter (true), or back out to work (false).
    SetRecall(bool),
    /// Put a dynamite charge in this empty cell (against something solid).
    PlaceCharge { at: IVec3 },
    /// Light every charge you've placed.
    Detonate,
    /// Give goods to another player, at once.
    Gift { to: crate::players::PlayerId, resource: vs_economy::ResourceId, amount: u32 },
    /// Offer another player `give` for `want` (the goods given are held back until it's settled).
    OfferTrade { to: crate::players::PlayerId, give: (vs_economy::ResourceId, u32), want: (vs_economy::ResourceId, u32) },
    /// Take an offer made to you.
    AcceptTrade { offer: u32 },
    /// Withdraw your offer, or turn down one made to you.
    WithdrawTrade { offer: u32 },
    /// Trade at a trading post: one gold for goods (`buy`), or goods for one gold.
    Trade { post: NetId, resource: vs_economy::ResourceId, buy: bool },
    /// Buy the next level of a turret upgrade at a tinkerer's workshop.
    Research { workshop: NetId, upgrade: crate::workshop::Upgrade },
    /// One more (`delta` 1) or one fewer (-1) smith at a blacksmith.
    AdjustSmiths { building: NetId, delta: i8 },
    /// Order a trade cart at a trading post, for the neutral market with this index.
    SendTradeCart { post: NetId, market: u8 },
    /// Upgrade a finished house or windmill (keep level 3): workers bring the materials and
    /// build the additions.
    UpgradeBuilding { id: NetId },
    /// Level the rectangle to standing height `height`: dig what's above, fill what's below.
    LevelArea { min: IVec2, max: IVec2, height: i32 },
    /// Train a worker at a town center.
    TrainAt { building: NetId },
    /// Recruit a soldier at a town center.
    RecruitAt { building: NetId },
    /// Start or re-aim the supply route from store `from` to store `to`, or stop it (`None`).
    SetRoute { from: NetId, to: Option<NetId> },
    /// How much of `resource` the route from `from` keeps at its far end (0: not carried).
    SetRouteCap { from: NetId, resource: vs_economy::ResourceId, cap: u32 },
    /// A wooden ladder in the cell `at`, fixed to the block lying `toward` it (straight
    /// across), from the floor up that face (see `ladders::plan`).
    BuildLadder { at: IVec3, toward: IVec2 },
    /// Recruit an archer at the keep, or at this town center of the player's.
    RecruitArcher { at: Option<NetId> },
}

/// Commands waiting for the next tick, each with the player who issued it.
#[derive(Resource, Debug, Default)]
pub struct CommandQueue {
    cmds: Vec<(PlayerId, PlayerCommand)>,
    /// Who [`CommandQueue::push`] issues commands as: this client's player (see
    /// `players::set_local`).
    pub local: PlayerId,
}

impl CommandQueue {
    /// Take every queued command (e.g. to send it to the server instead of applying it).
    pub fn drain(&mut self) -> Vec<PlayerCommand> {
        std::mem::take(&mut self.cmds).into_iter().map(|(_, c)| c).collect()
    }

    /// Issue a command as the local player.
    pub fn push(&mut self, c: PlayerCommand) {
        self.cmds.push((self.local, c));
    }

    /// Issue a command as `player` (network turns, tests).
    pub fn push_as(&mut self, player: PlayerId, c: PlayerCommand) {
        self.cmds.push((player, c));
    }

    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }
}

pub struct CommandsPlugin;

impl Plugin for CommandsPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<CommandQueue>();
        app.fixed.add_systems(apply_commands.in_set(SimSet::Commands));
    }
}

/// Run every queued command for the player who issued it. Commands about units or buildings
/// another player owns do nothing.
pub fn apply_commands(world: &mut World) {
    let _profile = vs_core::profile::scope("apply_commands");
    let cmds = std::mem::take(&mut world.resource_mut::<CommandQueue>().cmds);
    for (p, cmd) in cmds {
        if p.index() >= crate::players::count(world) {
            continue;
        }
        let owns = |world: &mut World, id: NetId| crate::players::owner_of(world, id) == Some(p);
        match cmd {
            PlayerCommand::MoveUnits { units, to } => {
                let units = crate::players::owned(world, p, &units);
                crate::workers::order_move(world, p, &units, to)
            }
            PlayerCommand::DefendSpot { units, at } => {
                let units = crate::players::owned(world, p, &units);
                crate::military::order_defend(world, p, &units, at)
            }
            PlayerCommand::UpgradeKeep => crate::keep::upgrade(world, p),
            PlayerCommand::BuildVehicle { at } if owns(world, at) => crate::transport::build_vehicle(world, p, at),
            PlayerCommand::PlaceMany { kind, columns } => crate::buildings::place_many(world, p, kind, &columns),
            PlayerCommand::Designate { kind, min, max } => crate::world_edits::designate(world, p, kind, min, max),
            PlayerCommand::DigArea { min, max, floor } => crate::world_edits::dig_area(world, p, min, max, floor),
            PlayerCommand::LevelArea { min, max, height } => crate::world_edits::level_area(world, p, min, max, height),
            PlayerCommand::TrainAt { building } if owns(world, building) => crate::workers::train_at(world, p, building),
            PlayerCommand::RecruitAt { building } if owns(world, building) => crate::military::recruit_at(world, p, building),
            PlayerCommand::SetRoute { from, to } => crate::routes::set_route(world, p, from, to),
            PlayerCommand::SetRouteCap { from, resource, cap } => crate::routes::set_cap(world, p, from, resource, cap),
            PlayerCommand::Cancel { min, max } => crate::world_edits::cancel(world, p, min, max),
            PlayerCommand::BuildWall { from, to, height, material } => crate::world_edits::build_wall(world, p, from, to, height, material),
            PlayerCommand::BuildShaped { from, to, height, material, shape } => crate::world_edits::build_shaped(world, p, from, to, height, material, shape),
            PlayerCommand::BuildStairs { from, to } => crate::world_edits::build_stairs(world, p, from, to),
            PlayerCommand::BuildLadder { at, toward } => crate::world_edits::build_ladder(world, p, at, toward),
            PlayerCommand::RecruitArcher { at } if at.is_none_or(|b| owns(world, b)) => crate::military::recruit_archer(world, p, at),
            PlayerCommand::BuildDoor { from, to } => crate::world_edits::build_door(world, p, from, to),
            PlayerCommand::BuildBridge { from, to } => crate::world_edits::build_bridge(world, p, from, to),
            PlayerCommand::BuildTunnel { from, to } => crate::world_edits::build_tunnel(world, p, from, to),
            PlayerCommand::PlaceBuilding { kind, column } => crate::buildings::place(world, p, kind, column),
            PlayerCommand::DestroyBuilding { id } if owns(world, id) => crate::world_edits::destroy(world, id),
            PlayerCommand::MoveBuilding { id, column } if owns(world, id) => crate::buildings::relocate(world, id, column),
            PlayerCommand::ShiftOrder { order, delta } => world.resource_mut::<PerPlayer<Orders>>()[p].shift(order, delta),
            PlayerCommand::CapOrder { order, delta } => {
                let workers = crate::players::count_owned::<crate::workers::Worker>(world, p);
                world.resource_mut::<PerPlayer<Orders>>()[p].adjust_cap(order, delta, workers);
            }
            PlayerCommand::StaffOrder { order, reserved, max } => world.resource_mut::<PerPlayer<Orders>>()[p].set_staff(order, reserved, max),
            PlayerCommand::AssignWorkers { order, workers } => world.resource_mut::<PerPlayer<Orders>>()[p].assign(order, workers),
            PlayerCommand::RepairBuilding { id } if owns(world, id) => crate::turrets::repair(world, p, id),
            PlayerCommand::RebuildBuilding { id } if owns(world, id) => crate::turrets::rebuild(world, p, id),
            PlayerCommand::CancelOrder { order } => crate::orders::cancel(world, p, order),
            PlayerCommand::TrainWorker => crate::workers::train(world, p),
            PlayerCommand::RecruitSoldier => crate::military::recruit(world, p),
            PlayerCommand::CallWave => world.resource_mut::<PerPlayer<crate::enemy::Waves>>()[p].start_now(),
            PlayerCommand::SetRecall(on) => world.resource_mut::<PerPlayer<crate::workers::WorkerOrders>>()[p].recall = on,
            PlayerCommand::PlaceCharge { at } => crate::dynamite::place(world, p, at),
            PlayerCommand::Detonate => crate::dynamite::detonate(world, p),
            PlayerCommand::Gift { to, resource, amount } => crate::exchange::gift(world, p, to, resource, amount),
            PlayerCommand::OfferTrade { to, give, want } => crate::exchange::offer(world, p, to, give, want),
            PlayerCommand::AcceptTrade { offer } => crate::exchange::accept(world, p, offer),
            PlayerCommand::WithdrawTrade { offer } => crate::exchange::withdraw(world, p, offer),
            PlayerCommand::Trade { post, resource, buy } if owns(world, post) => crate::trade::trade(world, p, post, resource, buy),
            PlayerCommand::Research { workshop, upgrade } if owns(world, workshop) => crate::workshop::research(world, p, workshop, upgrade),
            PlayerCommand::AdjustSmiths { building, delta } if owns(world, building) => crate::forge::adjust_smiths(world, building, delta),
            PlayerCommand::SendTradeCart { post, market } if owns(world, post) => crate::markets::send_cart(world, p, post, market),
            PlayerCommand::UpgradeBuilding { id } if owns(world, id) => crate::buildings::upgrade(world, p, id),
            // Someone else's building.
            _ => {}
        }
    }
}
