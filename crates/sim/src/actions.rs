//! The actions a client sends: the game's public command vocabulary (see
//! `docs/protocol-plan.md`). Every action becomes one [`PlayerCommand`] ([`Action::command`]),
//! so the simulation applies it, answers it and replays it like any other command; the actions
//! are what's stable and documented, the commands can change with the simulation.
//!
//! Coordinates are tiles (`[x, z]`, one block each) and heights in blocks. Values are absolute
//! (a priority, a number of smiths), never "one more", so an action sent twice does no harm.
//!
//! [`plan`] answers "what would this do?" without doing it: the cells it touches, what it costs,
//! and the problem if it can't be done. Any client can preview an order with it.
//!
//! The JSON Schema of these types (feature `schema`) is committed as
//! `docs/protocol/protocol.schema.json` (with the rest of the protocol); a test checks it's current.

use bevy_ecs::prelude::*;
use vs_core::NetId;
use vs_core::glam::{IVec2, IVec3};
use vs_economy::{Cost, ResourceId};

use crate::buildings::BuildingKind;
use crate::commands::{DesignationKind, PlayerCommand, Refusal, RefusalCode};
use crate::materials::{Material, Shape};
use crate::players::PlayerId;
use crate::workshop::Upgrade;

/// A column of the map: `[x, z]`.
pub type Tile = [i32; 2];

/// The tiles from `min` to `max`, both included (corners in any order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Rect {
    pub min: Tile,
    pub max: Tile,
}

/// A direction on the map: north is towards -z, east towards +x.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Dir {
    N,
    E,
    S,
    W,
}

impl Dir {
    pub fn step(self) -> IVec2 {
        match self {
            Dir::N => IVec2::NEG_Y,
            Dir::E => IVec2::X,
            Dir::S => IVec2::Y,
            Dir::W => IVec2::NEG_X,
        }
    }

    /// The direction of a one-tile step (`None` for anything else).
    pub fn of(step: IVec2) -> Option<Dir> {
        [Dir::N, Dir::E, Dir::S, Dir::W].into_iter().find(|d| d.step() == step)
    }
}

/// Goods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Resource {
    Stone,
    Wood,
    Iron,
    Gold,
    Food,
    Bars,
}

impl Resource {
    pub const ALL: [Resource; 6] = [Resource::Stone, Resource::Wood, Resource::Iron, Resource::Gold, Resource::Food, Resource::Bars];

    pub fn id(self) -> ResourceId {
        use crate::resources::*;
        match self {
            Resource::Stone => STONE,
            Resource::Wood => WOOD,
            Resource::Iron => IRON,
            Resource::Gold => GOLD,
            Resource::Food => FOOD,
            Resource::Bars => BARS,
        }
    }

    pub fn of(id: ResourceId) -> Option<Resource> {
        Resource::ALL.into_iter().find(|r| r.id() == id)
    }
}

/// What a [`Action::BuildLine`] builds along its line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum LineKind {
    /// A wall `height` blocks tall (1: a row of single blocks), of `material`.
    Wall,
    /// A wall with gaps: pillars, arches, battlements or windows.
    Shaped(Shape),
    /// A doorway: workers pass, enemies must break it.
    Door,
    /// Stairs from the ground at `from` up to the top of whatever is at `to`.
    Stairs,
    /// A bridge: deck at the higher bank's level, parapets, piers and arches.
    Bridge,
    /// A tunnel, deep under any water in between, with steps down at each end.
    Tunnel,
}

/// What an [`Action::Upgrade`] upgrades.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum UpgradeTarget {
    Keep,
    Building(u32),
}

/// Something a player wants done. Ids are the `id` of units and buildings in the state the
/// server sends; orders are the job panel's order ids.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Action {
    // --- Units
    /// Walk to a tile. Workers drop what they were doing.
    Move { units: Vec<u32>, to: Tile },
    /// Soldiers walk to a tile and defend it (workers in the list just move).
    Defend { units: Vec<u32>, at: Tile },
    /// Every worker into the keep (true), or back out to work (false).
    Shelter { on: bool },
    /// Where fighters trained at the keep go and stand guard (`None`: they stay by the keep).
    SetMuster { at: Option<Tile> },
    /// Train or recruit a unit of this kind (its id in the game's rules: "worker", "soldier",
    /// "archer", or a kind of the rules' own), at the keep or at this town center.
    Train { unit: String, at: Option<u32> },
    /// Build a cart at this depot, or a boat at this dock.
    BuildVehicle { at: u32 },

    // --- Buildings
    /// Blueprints of `kind` on each tile, as one order (several tiles: one-block kinds only).
    Place { kind: BuildingKind, tiles: Vec<Tile> },
    /// A blueprint of the rules' structure kind `structure` (by id: the game's own, like
    /// "house", or one of the rules' own) centred on tile `at`.
    PlaceStructure { structure: String, at: Tile },
    /// Start the keep's next upgrade, or a house's or windmill's.
    Upgrade { target: UpgradeTarget },
    /// Take a building down (three quarters back as workers do), or cancel a blueprint (all back).
    Destroy { id: u32 },
    /// Move a one-block building to another tile.
    Relocate { id: u32, to: Tile },
    /// Have workers bring stone to repair a damaged turret.
    Repair { id: u32 },
    /// Rebuild a ruined turret.
    Rebuild { id: u32 },

    // --- Changing the world
    /// Dig the area down to standing height `floor`, with steps down into deep pits (unless
    /// `steps` is false: a sheer pit; workers left in it dig their own way out).
    Dig {
        area: Rect,
        floor: i32,
        #[serde(default = "yes")]
        steps: bool,
    },
    /// Level the area to standing height `height`: dig what's above, fill what's below.
    Level { area: Rect, height: i32 },
    /// Fell the trees in the area.
    Chop { area: Rect },
    /// Take down what you built in the area (walls, stairs, buildings).
    Deconstruct { area: Rect },
    /// Build along the line from `from` to `to` (`height` and `material` for walls).
    BuildLine { kind: LineKind, from: Tile, to: Tile, height: Option<i32>, material: Option<Material> },
    /// A ladder standing on the floor at `height` on tile `at`, up the face of the block
    /// `facing` it.
    Ladder { at: Tile, height: i32, facing: Dir },
    /// Drop the orders and blueprints in the area.
    Cancel { area: Rect },
    /// A dynamite charge in the empty cell at `height` on tile `at` (against something solid).
    PlaceCharge { at: Tile, height: i32 },
    /// Light every charge you've placed.
    Detonate,

    // --- Orders (the job panel)
    /// An order's priority (0: the top), the workers assigned to it, its most workers
    /// (`Some(None)`: no max). Fields left out stay as they are.
    SetOrder { order: u32, priority: Option<u32>, workers: Option<u32>, max: Option<Option<u32>> },
    /// Drop an order and the rest of its jobs.
    CancelOrder { order: u32 },

    // --- Economy
    /// Give goods to another player, at once.
    Gift { to: u8, resource: Resource, amount: u32 },
    /// Offer another player goods for goods (what you give is held back until it's settled).
    Offer { to: u8, give: (Resource, u32), want: (Resource, u32) },
    /// Accept an offer made to you, or decline it, or withdraw your own (`accept: false`).
    Answer { offer: u32, accept: bool },
    /// At a trading post: one gold for goods (`buy`), or goods for one gold.
    Market { post: u32, resource: Resource, buy: bool },
    /// Send a trade cart from a trading post to the neutral market with this index.
    TradeCart { post: u32, market: u8 },
    /// Buy the next level of a turret upgrade at a workshop.
    Research { workshop: u32, upgrade: Upgrade },
    /// The number of smiths at a blacksmith.
    SetSmiths { building: u32, count: u8 },
    /// Start or re-aim the supply route from one store to another, or stop it (`to: None`).
    SetRoute { from: u32, to: Option<u32> },
    /// How much of `resource` the route from `from` keeps at its far end (0: not carried).
    SetRouteCap { from: u32, resource: Resource, cap: u32 },

    // --- The match
    /// Skip the rest of the build phase: the next wave comes now.
    CallWave,
}

fn yes() -> bool {
    true
}

fn tile(t: Tile) -> IVec2 {
    IVec2::new(t[0], t[1])
}

fn cell(t: Tile, height: i32) -> IVec3 {
    IVec3::new(t[0], height, t[1])
}

fn ids(units: &[u32]) -> Vec<NetId> {
    units.iter().map(|&u| NetId(u)).collect()
}

impl Action {
    /// The command the simulation runs for this action.
    pub fn command(self) -> PlayerCommand {
        use PlayerCommand as C;
        match self {
            Action::Move { units, to } => C::MoveUnits { units: ids(&units), to: tile(to) },
            Action::Defend { units, at } => C::DefendSpot { units: ids(&units), at: tile(at) },
            Action::Shelter { on } => C::SetRecall(on),
            Action::SetMuster { at } => C::SetMuster { at: at.map(tile) },
            Action::Train { unit, at } => match (unit.as_str(), at) {
                ("worker", None) => C::TrainWorker,
                ("worker", Some(b)) => C::TrainAt { building: NetId(b) },
                ("soldier", None) => C::RecruitSoldier,
                ("soldier", Some(b)) => C::RecruitAt { building: NetId(b) },
                ("archer", at) => C::RecruitArcher { at: at.map(NetId) },
                (kind, at) => C::Train { kind: kind.to_string(), at: at.map(NetId) },
            },
            Action::BuildVehicle { at } => C::BuildVehicle { at: NetId(at) },
            Action::Place { kind, tiles } if tiles.len() == 1 => C::PlaceBuilding { kind, column: tile(tiles[0]) },
            Action::Place { kind, tiles } => C::PlaceMany { kind, columns: tiles.into_iter().map(tile).collect() },
            Action::PlaceStructure { structure, at } => C::PlaceStructure { id: structure, column: tile(at) },
            Action::Upgrade { target: UpgradeTarget::Keep } => C::UpgradeKeep,
            Action::Upgrade { target: UpgradeTarget::Building(id) } => C::UpgradeBuilding { id: NetId(id) },
            Action::Destroy { id } => C::DestroyBuilding { id: NetId(id) },
            Action::Relocate { id, to } => C::MoveBuilding { id: NetId(id), column: tile(to) },
            Action::Repair { id } => C::RepairBuilding { id: NetId(id) },
            Action::Rebuild { id } => C::RebuildBuilding { id: NetId(id) },
            Action::Dig { area, floor, steps } => C::DigArea { min: tile(area.min), max: tile(area.max), floor, steps },
            Action::Level { area, height } => C::LevelArea { min: tile(area.min), max: tile(area.max), height },
            Action::Chop { area } => C::Designate { kind: DesignationKind::Chop, min: tile(area.min), max: tile(area.max) },
            Action::Deconstruct { area } => C::Designate { kind: DesignationKind::Deconstruct, min: tile(area.min), max: tile(area.max) },
            Action::BuildLine { kind, from, to, height, material } => {
                let (from, to) = (tile(from), tile(to));
                let (height, material) = (height.unwrap_or(1), material.unwrap_or_default());
                match kind {
                    LineKind::Wall => C::BuildWall { from, to, height, material },
                    LineKind::Shaped(shape) => C::BuildShaped { from, to, height, material, shape },
                    LineKind::Door => C::BuildDoor { from, to },
                    LineKind::Stairs => C::BuildStairs { from, to },
                    LineKind::Bridge => C::BuildBridge { from, to },
                    LineKind::Tunnel => C::BuildTunnel { from, to },
                }
            }
            Action::Ladder { at, height, facing } => C::BuildLadder { at: cell(at, height), toward: facing.step() },
            Action::Cancel { area } => C::Cancel { min: tile(area.min), max: tile(area.max) },
            Action::PlaceCharge { at, height } => C::PlaceCharge { at: cell(at, height) },
            Action::Detonate => C::Detonate,
            Action::SetOrder { order, priority, workers, max } => C::SetOrder { order, priority, workers, max },
            Action::CancelOrder { order } => C::CancelOrder { order },
            Action::Gift { to, resource, amount } => C::Gift { to: PlayerId(to), resource: resource.id(), amount },
            Action::Offer { to, give, want } => C::OfferTrade { to: PlayerId(to), give: (give.0.id(), give.1), want: (want.0.id(), want.1) },
            Action::Answer { offer, accept: true } => C::AcceptTrade { offer },
            Action::Answer { offer, accept: false } => C::WithdrawTrade { offer },
            Action::Market { post, resource, buy } => C::Trade { post: NetId(post), resource: resource.id(), buy },
            Action::TradeCart { post, market } => C::SendTradeCart { post: NetId(post), market },
            Action::Research { workshop, upgrade } => C::Research { workshop: NetId(workshop), upgrade },
            Action::SetSmiths { building, count } => C::SetSmiths { building: NetId(building), count },
            Action::SetRoute { from, to } => C::SetRoute { from: NetId(from), to: to.map(NetId) },
            Action::SetRouteCap { from, resource, cap } => C::SetRouteCap { from: NetId(from), resource: resource.id(), cap },
            Action::CallWave => C::CallWave,
        }
    }
}

/// What an action would do, without doing it ([`plan`]).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Plan {
    /// The cells it would build, dig or fill (`[x, y, z]`; for felling trees, each tree's foot).
    pub cells: Vec<[i32; 3]>,
    /// What it costs.
    pub cost: Vec<(Resource, u32)>,
    /// Why it can't be done as it stands (`None`: it can).
    pub problem: Option<Refusal>,
}

impl Plan {
    fn of_cells(cells: impl IntoIterator<Item = IVec3>) -> Self {
        Plan { cells: cells.into_iter().map(|c| c.to_array()).collect(), ..Default::default() }
    }

    fn costing(mut self, cost: &Cost) -> Self {
        self.cost = cost.0.iter().filter_map(|&(r, n)| Resource::of(r).map(|r| (r, n))).filter(|(_, n)| *n > 0).collect();
        self
    }

    fn problem(mut self, code: RefusalCode, text: impl Into<String>) -> Self {
        self.problem.get_or_insert(Refusal::new(code, text));
        self
    }
}

/// The costs added up.
fn total(costs: impl IntoIterator<Item = Cost>) -> Cost {
    let mut sum = vs_economy::Stock::default();
    for c in costs {
        sum.add_cost(&c);
    }
    Cost(crate::resources::ALL.iter().map(|&(r, _)| (r, sum.get(r))).filter(|&(_, n)| n > 0).collect())
}

/// `n` of a block's build cost.
fn blocks_cost(world: &World, block: vs_voxel::BlockId, n: usize) -> Cost {
    let (r, per) = world.resource::<crate::world::Blocks>().build_cost(block);
    Cost::of(&[(r, per * n as u32)])
}

/// What `action` would do for `player` now: the cells it touches, its cost, and the problem if
/// it can't be done (the same checks and planners the command uses, so a plan without a problem
/// is one the command takes). Actions that don't place or change anything plan only their cost.
pub fn plan(world: &mut World, player: PlayerId, action: &Action) -> Plan {
    use crate::world_edits::with_planner;
    let mut plan = match action {
        Action::PlaceStructure { structure, at } => {
            let book = world.resource::<crate::rules::RuleBook>();
            let Some(s) = book.find_structure(structure) else {
                return Plan::default().problem(RefusalCode::NotFound, format!("There's no kind of structure called \"{structure}\""));
            };
            let (kind, size, cost) = (book.structure(s).base, book.structure(s).footprint, book.structure(s).cost.clone());
            if kind.retired() {
                return Plan::default().problem(RefusalCode::Locked, format!("{} are no longer built", kind.name()));
            }
            let taken = crate::buildings::footprints(world);
            match with_planner(world, player, |p| crate::buildings::plan_sized(kind, size, tile(*at), p, &taken)) {
                Ok(pl) => Plan::of_cells(pl.blocks.iter().map(|(c, _)| *c)).costing(&cost),
                Err(why) => Plan::default().costing(&cost).problem(RefusalCode::Blocked, why),
            }
        }
        Action::Place { kind, tiles } => {
            let kind = *kind;
            let taken = crate::buildings::footprints(world);
            let mut out = Plan::default();
            let mut placed = 0usize;
            for &t in tiles {
                match with_planner(world, player, |p| crate::buildings::plan(kind, tile(t), p, &taken)) {
                    Ok(pl) => {
                        placed += 1;
                        out.cells.extend(pl.blocks.iter().map(|(c, _)| c.to_array()));
                    }
                    Err(why) => out = out.problem(RefusalCode::Blocked, why),
                }
            }
            if kind.retired() {
                out = out.problem(RefusalCode::Locked, format!("{} are no longer built", kind.name()));
            }
            if world.resource::<crate::players::PerPlayer<crate::keep::Keep>>()[player].level < kind.keep_level() {
                out = out.problem(RefusalCode::Locked, format!("{} needs keep level {}", kind.name(), kind.keep_level()));
            }
            let unit = world.resource::<crate::rules::RuleBook>().cost(kind);
            let cost = total((0..placed).map(|_| unit.clone()));
            // (Several spots: the ones that fit are placed, so only a plan where none fit fails.)
            if placed > 0 && tiles.len() > 1 {
                out.problem = None;
            }
            out.costing(&cost)
        }
        Action::Dig { area, floor, steps } => {
            let d = with_planner(world, player, |p| p.dig_plan(tile(area.min), tile(area.max), *floor, *steps));
            let out = Plan::of_cells(d.blocks);
            if d.steps_ok { out } else { out.problem(RefusalCode::Blocked, "Too deep for steps down to the floor: make the pit wider") }
        }
        Action::Level { area, height } => {
            let (dig, fill) = with_planner(world, player, |p| p.level_plan(tile(area.min), tile(area.max), *height));
            Plan::of_cells(dig.into_iter().chain(fill))
        }
        Action::Chop { area } => {
            let bases = with_planner(world, player, |p| p.chop_targets(tile(area.min), tile(area.max)).into_iter().map(|i| p.forest.trees[i].base).collect::<Vec<_>>());
            Plan::of_cells(bases)
        }
        Action::Deconstruct { area } => Plan::of_cells(with_planner(world, player, |p| p.deconstruct_targets(tile(area.min), tile(area.max)))),
        Action::BuildLine { kind, from, to, height, material } => {
            let (a, b) = (tile(*from), tile(*to));
            let (height, material) = (height.unwrap_or(1), material.unwrap_or_default());
            let blocks = *world.resource::<crate::world::Blocks>();
            match kind {
                LineKind::Wall | LineKind::Shaped(_) => {
                    let cells = with_planner(world, player, |p| match kind {
                        LineKind::Shaped(shape) => p.shaped_targets(a, b, height, *shape),
                        _ => p.wall_targets(a, b, height),
                    });
                    let cost = blocks_cost(world, material.block(&blocks), cells.len());
                    Plan::of_cells(cells).costing(&cost)
                }
                LineKind::Door => {
                    let cells = with_planner(world, player, |p| p.door_targets(a, b));
                    let cost = total(cells.iter().map(|&(_, blk)| blocks_cost(world, blk, 1)));
                    Plan::of_cells(cells.into_iter().map(|(c, _)| c)).costing(&cost)
                }
                LineKind::Stairs => {
                    let cells = with_planner(world, player, |p| p.stair_targets(a, b));
                    let cost = blocks_cost(world, blocks.wall, cells.len());
                    Plan::of_cells(cells).costing(&cost)
                }
                LineKind::Bridge => {
                    let cells = with_planner(world, player, |p| p.bridge_targets(a, b));
                    let (r, _) = crate::workers::wall_cost();
                    let cost = Cost::of(&[(r, crate::world_edits::bridge_cost(cells.len()))]);
                    Plan::of_cells(cells.into_iter().map(|(c, _)| c)).costing(&cost)
                }
                LineKind::Tunnel => match with_planner(world, player, |p| p.tunnel_targets(a, b)) {
                    Ok(cells) => Plan::of_cells(cells),
                    Err(why) => Plan::default().problem(RefusalCode::Blocked, why),
                },
            }
        }
        Action::Ladder { at, height, facing } => {
            let (c, toward) = (cell(*at, *height), facing.step());
            match with_planner(world, player, |p| crate::navigation::ladders::plan_for(p.nav, p.keep, p.keeps, p.world, p.reg, c, toward)) {
                Ok(cells) => {
                    let block = crate::navigation::ladders::block_for(world.resource::<crate::world::Blocks>(), toward);
                    let cost = blocks_cost(world, block, cells.len());
                    Plan::of_cells(cells).costing(&cost)
                }
                Err(why) => Plan::default().problem(RefusalCode::Blocked, why),
            }
        }
        Action::PlaceCharge { at, height } => Plan::of_cells([cell(*at, *height)]).costing(&crate::dynamite::charge_cost()),
        Action::Train { unit, .. } => {
            let book = world.resource::<crate::rules::RuleBook>();
            match book.find(unit).map(|k| book.kind(k)) {
                Some(k) if k.side == crate::rules::Side::Player => Plan::default().costing(&k.cost),
                Some(_) => Plan::default().problem(RefusalCode::Invalid, format!("{unit} isn't a kind players train")),
                None => Plan::default().problem(RefusalCode::NotFound, format!("There's no kind of unit called \"{unit}\"")),
            }
        }
        Action::Upgrade { target: UpgradeTarget::Keep } => match world.resource::<crate::players::PerPlayer<crate::keep::Keep>>()[player].next_upgrade() {
            Some((cost, _)) => Plan::default().costing(&cost),
            None => Plan::default().problem(RefusalCode::Busy, "The keep is fully upgraded"),
        },
        _ => Plan::default(),
    };
    // An order that would change nothing.
    let changes = matches!(action, Action::Dig { .. } | Action::Level { .. } | Action::Chop { .. } | Action::Deconstruct { .. } | Action::BuildLine { .. } | Action::Ladder { .. } | Action::Place { .. });
    if changes && plan.cells.is_empty() {
        plan = plan.problem(RefusalCode::NothingToDo, "Nothing to do there");
    }
    // What it costs, against what the player has.
    if plan.problem.is_none() && !plan.cost.is_empty() {
        let cost = Cost::of(&plan.cost.iter().map(|&(r, n)| (r.id(), n)).collect::<Vec<_>>());
        if let Err(why) = crate::storage::afford(world, player, &cost) {
            plan.problem = Some(why);
        }
    }
    plan
}

/// The actions a client's player gave, waiting to go (each with its sequence number, for its
/// answer). The page's controls fill it; the host drains it: to the server in multiplayer, to
/// the simulation in single player (where [`crate::commands::apply_commands`] runs them itself).
#[derive(Resource, Debug, Default)]
pub struct ActionQueue {
    actions: Vec<(u32, Action)>,
    last_seq: u32,
}

impl ActionQueue {
    /// Give an action (as the local player); its sequence number.
    pub fn push(&mut self, a: Action) -> u32 {
        self.last_seq = self.last_seq.wrapping_add(1).max(1);
        self.actions.push((self.last_seq, a));
        self.last_seq
    }

    /// An action with the sequence number it came with (from a page or a client).
    pub fn push_seq(&mut self, seq: u32, a: Action) {
        self.actions.push((seq, a));
    }

    /// Take every action waiting to go.
    pub fn drain(&mut self) -> Vec<(u32, Action)> {
        std::mem::take(&mut self.actions)
    }

    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_become_the_commands_they_name() {
        let wall = Action::BuildLine { kind: LineKind::Wall, from: [1, 2], to: [5, 2], height: Some(3), material: None };
        assert_eq!(wall.command(), PlayerCommand::BuildWall { from: IVec2::new(1, 2), to: IVec2::new(5, 2), height: 3, material: Material::StoneWall });
        assert_eq!(Action::Train { unit: "soldier".into(), at: Some(7) }.command(), PlayerCommand::RecruitAt { building: NetId(7) });
        assert_eq!(Action::Train { unit: "archer".into(), at: None }.command(), PlayerCommand::RecruitArcher { at: None });
        // One tile: any building; several: a row of one-block ones.
        assert_eq!(Action::Place { kind: BuildingKind::House, tiles: vec![[3, 4]] }.command(), PlayerCommand::PlaceBuilding { kind: BuildingKind::House, column: IVec2::new(3, 4) });
        assert!(matches!(Action::Place { kind: BuildingKind::Pallet, tiles: vec![[0, 0], [1, 0]] }.command(), PlayerCommand::PlaceMany { .. }));
        // North is -z; a ladder's cell is the tile at its height.
        assert_eq!(Action::Ladder { at: [4, 9], height: 12, facing: Dir::N }.command(), PlayerCommand::BuildLadder { at: IVec3::new(4, 12, 9), toward: IVec2::new(0, -1) });
        assert_eq!(Action::Answer { offer: 3, accept: false }.command(), PlayerCommand::WithdrawTrade { offer: 3 });
        assert_eq!(Action::Gift { to: 1, resource: Resource::Gold, amount: 5 }.command(), PlayerCommand::Gift { to: PlayerId(1), resource: crate::resources::GOLD, amount: 5 });
    }

    #[test]
    fn actions_read_plainly_as_json() {
        let json = serde_json::to_string(&Action::Move { units: vec![12, 13], to: [40, -8] }).unwrap();
        assert_eq!(json, r#"{"Move":{"units":[12,13],"to":[40,-8]}}"#);
        let back: Action = serde_json::from_str(r#"{"Dig":{"area":{"min":[0,0],"max":[3,3]},"floor":10}}"#).unwrap();
        // (Steps down into it unless asked otherwise.)
        assert_eq!(back, Action::Dig { area: Rect { min: [0, 0], max: [3, 3] }, floor: 10, steps: true });
        assert_eq!(serde_json::to_string(&Action::CallWave).unwrap(), r#""CallWave""#);
    }

    #[test]
    fn directions_and_resources_round_trip() {
        for d in [Dir::N, Dir::E, Dir::S, Dir::W] {
            assert_eq!(Dir::of(d.step()), Some(d));
        }
        assert_eq!(Dir::of(IVec2::ZERO), None);
        for r in Resource::ALL {
            assert_eq!(Resource::of(r.id()), Some(r));
        }
    }
}
