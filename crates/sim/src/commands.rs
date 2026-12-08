//! Player commands: the only way player intent enters the simulation.
//!
//! Controls/UI push [`PlayerCommand`]s into the [`CommandQueue`]; they are applied at the start
//! of the next fixed tick. Because the simulation is deterministic, a recorded command stream
//! replays exactly. In multiplayer, clients send the server their commands and it runs them.
//!
//! Every command gets an answer: done, or refused with a [`Refusal`] saying why. Commands
//! pushed with a sequence number have their [`Answer`] recorded in [`CommandAnswers`] for the
//! host to pass on (the server to the player who sent it, the browser worker to the page).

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
    /// Where fighters trained at the keep go and stand guard (`None`: by the keep).
    SetMuster { at: Option<IVec2> },
    /// Start the next keep upgrade (see [`crate::keep::Keep::next_upgrade`]).
    UpgradeKeep,
    /// Build a cart at this cart depot, or a boat at this dock.
    BuildVehicle { at: NetId },
    /// Place a 1×1 building (pallets) at each of these columns, as one order.
    PlaceMany { kind: BuildingKind, columns: Vec<IVec2> },
    /// Mark work in the world-space column rectangle `min..=max` (x, z).
    Designate { kind: DesignationKind, min: IVec2, max: IVec2 },
    /// Excavate the rectangle down to height `floor`, leaving an access ramp for deep pits.
    /// (`steps`: leave a staircase down into a deep pit.)
    DigArea { min: IVec2, max: IVec2, floor: i32, steps: bool },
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
    /// A blueprint of the rules' structure kind `id` centred on `column`.
    PlaceStructure { id: String, column: IVec2 },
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
    /// Train or recruit a unit of the rules' kind `kind` (by id) at the keep, or at this town
    /// center of the player's (the game's own kinds have their commands above).
    Train { kind: String, at: Option<NetId> },
    /// Set an order's priority (its place in the list, 0 at the top), the workers assigned to it
    /// and its most workers (`Some(None)`: no max). Fields left `None` stay as they are.
    SetOrder { order: u32, priority: Option<u32>, workers: Option<u32>, max: Option<Option<u32>> },
    /// Set the number of smiths at a blacksmith.
    SetSmiths { building: NetId, count: u8 },
}

/// Why a command did nothing: a code for programs, and a sentence for the player.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Refusal {
    pub code: RefusalCode,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum RefusalCode {
    /// Not enough goods (the text says which).
    NotEnough,
    /// No room for more: population, charges, offers.
    NoRoom,
    /// It can't go there: something in the way, water, uneven ground, too close to a keep,
    /// out of the map.
    Blocked,
    /// Needs a higher keep level (or is no longer built).
    Locked,
    /// No such unit, building, order or offer (gone, or never was).
    NotFound,
    /// Someone else's.
    NotYours,
    /// Already under way, or already done.
    Busy,
    /// The order covers nothing that needs doing.
    NothingToDo,
    /// The command makes no sense (giving to yourself, nothing at all).
    Invalid,
}

impl Refusal {
    pub fn new(code: RefusalCode, text: impl Into<String>) -> Self {
        Self { code, text: text.into() }
    }
}

/// What came of a command: done, or refused and why.
pub type Outcome = Result<(), Refusal>;

/// A refused [`Outcome`].
pub fn refuse(code: RefusalCode, text: impl Into<String>) -> Outcome {
    Err(Refusal::new(code, text))
}

/// The answer to the command with sequence number `seq`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Answer {
    Done { seq: u32 },
    Refused { seq: u32, reason: Refusal },
}

impl Answer {
    pub fn new(seq: u32, outcome: Outcome) -> Self {
        match outcome {
            Ok(()) => Answer::Done { seq },
            Err(reason) => Answer::Refused { seq, reason },
        }
    }

    pub fn seq(&self) -> u32 {
        match self {
            Answer::Done { seq } | Answer::Refused { seq, .. } => *seq,
        }
    }
}

/// Answers to the commands that asked for one (a sequence number), by player, oldest first.
/// The host takes them ([`CommandAnswers::take`]); nothing in the simulation reads them.
#[derive(Resource, Debug, Default)]
pub struct CommandAnswers(Vec<(PlayerId, Answer)>);

impl CommandAnswers {
    /// Most answers kept when nobody takes them (a test, a replay).
    const MAX: usize = 256;

    fn push(&mut self, player: PlayerId, answer: Answer) {
        if self.0.len() >= Self::MAX {
            self.0.remove(0);
        }
        self.0.push((player, answer));
    }

    /// Every answer since the last call.
    pub fn take(&mut self) -> Vec<(PlayerId, Answer)> {
        std::mem::take(&mut self.0)
    }
}

/// Commands waiting for the next tick, each with the player who issued it and its sequence
/// number (0: no answer wanted).
#[derive(Resource, Debug, Default)]
pub struct CommandQueue {
    cmds: Vec<(PlayerId, u32, PlayerCommand)>,
    /// Who [`CommandQueue::push`] issues commands as: this client's player (see
    /// `players::set_local`).
    pub local: PlayerId,
    /// The last sequence number [`CommandQueue::push`] handed out.
    last_seq: u32,
}

impl CommandQueue {
    /// Take every queued command, with its sequence number (e.g. to send it to the server, or
    /// to the simulation worker, instead of applying it).
    pub fn drain(&mut self) -> Vec<(u32, PlayerCommand)> {
        std::mem::take(&mut self.cmds).into_iter().map(|(_, seq, c)| (seq, c)).collect()
    }

    /// Issue a command as the local player, numbered for its [`Answer`] (see
    /// [`CommandQueue::last_seq`]).
    pub fn push(&mut self, c: PlayerCommand) {
        self.last_seq = self.last_seq.wrapping_add(1).max(1);
        self.cmds.push((self.local, self.last_seq, c));
    }

    /// The sequence number of the command [`CommandQueue::push`]ed last.
    pub fn last_seq(&self) -> u32 {
        self.last_seq
    }

    /// Issue a command as `player`, wanting no answer (tests, scripted sessions).
    pub fn push_as(&mut self, player: PlayerId, c: PlayerCommand) {
        self.cmds.push((player, 0, c));
    }

    /// Issue a command as `player` with the sequence number it came with (from a client): its
    /// answer is recorded under it.
    pub fn push_seq(&mut self, player: PlayerId, seq: u32, c: PlayerCommand) {
        self.cmds.push((player, seq, c));
    }

    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }
}

pub struct CommandsPlugin;

impl Plugin for CommandsPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<CommandQueue>();
        app.world.init_resource::<CommandAnswers>();
        app.world.init_resource::<crate::actions::ActionQueue>();
        app.fixed.add_systems(apply_commands.in_set(SimSet::Commands));
    }
}

/// Run every queued command for the player who issued it, recording the answers asked for.
pub fn apply_commands(world: &mut World) {
    let _profile = vs_core::profile::scope("apply_commands");
    // The local player's actions (single player: the page's controls give actions).
    let actions = world.resource_mut::<crate::actions::ActionQueue>().drain();
    let local = world.resource::<CommandQueue>().local;
    let mut cmds = std::mem::take(&mut world.resource_mut::<CommandQueue>().cmds);
    cmds.extend(actions.into_iter().map(|(seq, a)| (local, seq, a.command())));
    for (p, seq, cmd) in cmds {
        if p.index() >= crate::players::count(world) {
            continue;
        }
        let outcome = apply(world, p, cmd);
        if seq != 0 {
            world.resource_mut::<CommandAnswers>().push(p, Answer::new(seq, outcome));
        }
    }
}

/// `id` is a unit or building of player `p`'s.
fn own(world: &mut World, p: PlayerId, id: NetId) -> Outcome {
    match crate::players::owner_of(world, id) {
        Some(o) if o == p => Ok(()),
        Some(_) => refuse(RefusalCode::NotYours, "That isn't yours"),
        None => refuse(RefusalCode::NotFound, "That isn't there any more"),
    }
}

/// Order `order` of player `p`'s exists.
fn order_exists(world: &World, p: PlayerId, order: u32) -> Outcome {
    match world.resource::<PerPlayer<Orders>>()[p].get(order) {
        Some(_) => Ok(()),
        None => refuse(RefusalCode::NotFound, "That order is finished or cancelled"),
    }
}

/// Run one command for player `p`. Commands about units or buildings another player owns are
/// refused.
fn apply(world: &mut World, p: PlayerId, cmd: PlayerCommand) -> Outcome {
    match cmd {
        PlayerCommand::MoveUnits { units, to } => {
            let units = owned_units(world, p, &units)?;
            crate::workers::order_move(world, p, &units, to);
            Ok(())
        }
        PlayerCommand::DefendSpot { units, at } => {
            let units = owned_units(world, p, &units)?;
            crate::military::order_defend(world, p, &units, at)
        }
        PlayerCommand::UpgradeKeep => crate::keep::upgrade(world, p),
        PlayerCommand::BuildVehicle { at } => {
            own(world, p, at)?;
            crate::transport::build_vehicle(world, p, at)
        }
        PlayerCommand::PlaceMany { kind, columns } => crate::buildings::place_many(world, p, kind, &columns),
        PlayerCommand::Designate { kind, min, max } => crate::world_edits::designate(world, p, kind, min, max),
        PlayerCommand::DigArea { min, max, floor, steps } => crate::world_edits::dig_area(world, p, min, max, floor, steps),
        PlayerCommand::SetMuster { at } => crate::keep::set_muster(world, p, at),
        PlayerCommand::LevelArea { min, max, height } => crate::world_edits::level_area(world, p, min, max, height),
        PlayerCommand::TrainAt { building } => {
            own(world, p, building)?;
            crate::workers::train_at(world, p, building)
        }
        PlayerCommand::RecruitAt { building } => {
            own(world, p, building)?;
            crate::military::recruit_at(world, p, building)
        }
        PlayerCommand::SetRoute { from, to } => crate::routes::set_route(world, p, from, to),
        PlayerCommand::SetRouteCap { from, resource, cap } => crate::routes::set_cap(world, p, from, resource, cap),
        PlayerCommand::Cancel { min, max } => {
            crate::world_edits::cancel(world, p, min, max);
            Ok(())
        }
        PlayerCommand::BuildWall { from, to, height, material } => crate::world_edits::build_wall(world, p, from, to, height, material),
        PlayerCommand::BuildShaped { from, to, height, material, shape } => crate::world_edits::build_shaped(world, p, from, to, height, material, shape),
        PlayerCommand::BuildStairs { from, to } => crate::world_edits::build_stairs(world, p, from, to),
        PlayerCommand::BuildLadder { at, toward } => crate::world_edits::build_ladder(world, p, at, toward),
        PlayerCommand::RecruitArcher { at } => {
            if let Some(b) = at {
                own(world, p, b)?;
            }
            crate::military::recruit_archer(world, p, at)
        }
        PlayerCommand::Train { kind, at } => {
            if let Some(b) = at {
                own(world, p, b)?;
            }
            crate::military::train_kind(world, p, &kind, at)
        }
        PlayerCommand::BuildDoor { from, to } => crate::world_edits::build_door(world, p, from, to),
        PlayerCommand::BuildBridge { from, to } => crate::world_edits::build_bridge(world, p, from, to),
        PlayerCommand::BuildTunnel { from, to } => crate::world_edits::build_tunnel(world, p, from, to),
        PlayerCommand::PlaceBuilding { kind, column } => crate::buildings::place(world, p, kind, column),
        PlayerCommand::PlaceStructure { id, column } => crate::buildings::place_structure(world, p, &id, column),
        PlayerCommand::DestroyBuilding { id } => {
            own(world, p, id)?;
            crate::world_edits::destroy(world, id)
        }
        PlayerCommand::MoveBuilding { id, column } => {
            own(world, p, id)?;
            crate::buildings::relocate(world, id, column)
        }
        PlayerCommand::ShiftOrder { order, delta } => {
            order_exists(world, p, order)?;
            world.resource_mut::<PerPlayer<Orders>>()[p].shift(order, delta);
            Ok(())
        }
        PlayerCommand::CapOrder { order, delta } => {
            order_exists(world, p, order)?;
            let workers = crate::players::count_owned::<crate::workers::Worker>(world, p);
            world.resource_mut::<PerPlayer<Orders>>()[p].adjust_cap(order, delta, workers);
            Ok(())
        }
        PlayerCommand::StaffOrder { order, reserved, max } => {
            order_exists(world, p, order)?;
            world.resource_mut::<PerPlayer<Orders>>()[p].set_staff(order, reserved, max);
            Ok(())
        }
        PlayerCommand::AssignWorkers { order, workers } => {
            order_exists(world, p, order)?;
            world.resource_mut::<PerPlayer<Orders>>()[p].assign(order, workers);
            Ok(())
        }
        PlayerCommand::RepairBuilding { id } => {
            own(world, p, id)?;
            crate::turrets::repair(world, p, id)
        }
        PlayerCommand::RebuildBuilding { id } => {
            own(world, p, id)?;
            crate::turrets::rebuild(world, p, id)
        }
        PlayerCommand::CancelOrder { order } => crate::orders::cancel(world, p, order),
        PlayerCommand::TrainWorker => crate::workers::train(world, p),
        PlayerCommand::RecruitSoldier => crate::military::recruit(world, p),
        PlayerCommand::CallWave => {
            world.resource_mut::<PerPlayer<crate::enemy::Waves>>()[p].start_now();
            Ok(())
        }
        PlayerCommand::SetRecall(on) => {
            world.resource_mut::<PerPlayer<crate::workers::WorkerOrders>>()[p].recall = on;
            Ok(())
        }
        PlayerCommand::PlaceCharge { at } => crate::dynamite::place(world, p, at),
        PlayerCommand::Detonate => {
            crate::dynamite::detonate(world, p);
            Ok(())
        }
        PlayerCommand::Gift { to, resource, amount } => crate::exchange::gift(world, p, to, resource, amount),
        PlayerCommand::OfferTrade { to, give, want } => crate::exchange::offer(world, p, to, give, want),
        PlayerCommand::AcceptTrade { offer } => crate::exchange::accept(world, p, offer),
        PlayerCommand::WithdrawTrade { offer } => crate::exchange::withdraw(world, p, offer),
        PlayerCommand::Trade { post, resource, buy } => {
            own(world, p, post)?;
            crate::trade::trade(world, p, post, resource, buy)
        }
        PlayerCommand::Research { workshop, upgrade } => {
            own(world, p, workshop)?;
            crate::workshop::research(world, p, workshop, upgrade)
        }
        PlayerCommand::AdjustSmiths { building, delta } => {
            own(world, p, building)?;
            crate::forge::adjust_smiths(world, building, delta)
        }
        PlayerCommand::SendTradeCart { post, market } => {
            own(world, p, post)?;
            crate::markets::send_cart(world, p, post, market)
        }
        PlayerCommand::UpgradeBuilding { id } => {
            own(world, p, id)?;
            crate::buildings::upgrade(world, p, id)
        }
        PlayerCommand::SetOrder { order, priority, workers, max } => {
            order_exists(world, p, order)?;
            let mut all = world.resource_mut::<PerPlayer<Orders>>();
            let orders = &mut all[p];
            if let Some(rank) = priority {
                orders.move_to(order, rank);
            }
            match (workers, max) {
                (Some(w), Some(m)) => orders.set_staff(order, w, m),
                (Some(w), None) => orders.assign(order, w),
                (None, Some(m)) => orders.set_cap(order, m),
                (None, None) => {}
            }
            Ok(())
        }
        PlayerCommand::SetSmiths { building, count } => {
            own(world, p, building)?;
            crate::forge::set_smiths(world, building, count)
        }
    }
}

/// The units of `ids` that are player `p`'s (refused if none are).
fn owned_units(world: &mut World, p: PlayerId, ids: &[NetId]) -> Result<Vec<NetId>, Refusal> {
    if ids.is_empty() {
        return Err(Refusal::new(RefusalCode::Invalid, "No units chosen"));
    }
    let units = crate::players::owned(world, p, ids);
    if units.is_empty() {
        return Err(Refusal::new(RefusalCode::NotYours, "None of those units are yours"));
    }
    Ok(units)
}
