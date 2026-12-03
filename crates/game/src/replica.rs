//! Running the simulation somewhere else (a worker thread) while this side draws.
//!
//! The simulating side keeps a [`Replicator`]: after each tick (or batch of ticks) it captures
//! what changed as a [`Frame`] — entities whose replicated components changed, resources that
//! changed, block edits, projectiles and effects. The drawing side holds a *mirror*: an app
//! built from the same config (so world generation, trees and the block registry match) whose
//! simulation schedule never runs. [`Mirror::apply`] brings it up to date with each frame, so
//! drawing, the HUD, the minimap and the controls keep reading the same components and
//! resources as before.
//!
//! Only what presentation and input need crosses over. Simulation-only state (worker paths,
//! timers, flow fields, the RNG) stays with the simulation and is `#[serde(skip)]`ped.

use std::collections::BTreeMap;

use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use vs_core::glam::{IVec3, Vec3};
use vs_core::{NetId, Time};
use vs_voxel::{BlockId, VoxelWorld};

use crate::effects::{Effects, FxEvent};
use crate::players::PerPlayer;

/// What changed in the simulation since the last frame.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Frame {
    /// The simulation's tick after these changes.
    pub tick: u64,
    /// The first frame of a game: lists every entity, so the mirror drops any it has that
    /// aren't listed.
    pub full: bool,
    /// Block changes, in order.
    pub edits: Vec<(IVec3, u16)>,
    /// Entities (by `NetId`) whose replicated components changed: an encoded record each.
    pub entities: Vec<(u32, Vec<u8>)>,
    pub despawned: Vec<u32>,
    /// Resources that changed: tag and encoded value.
    pub resources: Vec<(u8, Vec<u8>)>,
    /// Every projectile in flight: position and blast radius (they live a moment, so all of
    /// them are sent each frame).
    pub projectiles: Vec<(Vec3, f32)>,
    pub effects: Vec<FxEvent>,
}

impl Frame {
    pub fn encode(&self) -> Vec<u8> {
        postcard::to_allocvec(self).expect("frames always encode")
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        postcard::from_bytes(bytes).map_err(|e| format!("bad frame: {e}"))
    }

    /// Nothing changed (worth skipping the message).
    pub fn is_empty(&self) -> bool {
        self.edits.is_empty() && self.entities.is_empty() && self.despawned.is_empty() && self.resources.is_empty() && self.projectiles.is_empty() && self.effects.is_empty()
    }
}

/// Declares which components make up an entity record (optional components and marker
/// components) and generates capturing and applying them.
macro_rules! entity_records {
    (components { $($f:ident: $t:ty,)* } markers { $($m:ident: $mt:path,)* }) => {
        /// An entity's replicated components, borrowed (for encoding).
        #[derive(Serialize)]
        struct EntityRef<'a> {
            $($f: Option<&'a $t>,)*
            $($m: bool,)*
        }

        /// An entity's replicated components (decoded). Same layout as [`EntityRef`].
        #[derive(Deserialize)]
        struct EntityRecord {
            $($f: Option<$t>,)*
            $($m: bool,)*
        }

        fn encode_entity(e: EntityRef<'_>) -> Vec<u8> {
            postcard::to_allocvec(&e).expect("entities always encode")
        }

        fn capture_entity(world: &World, e: Entity) -> Vec<u8> {
            let r = world.entity(e);
            encode_entity(EntityRef { $($f: r.get::<$t>(),)* $($m: r.contains::<$mt>(),)* })
        }

        fn apply_entity(world: &mut World, e: Entity, rec: EntityRecord) {
            let mut em = world.entity_mut(e);
            $(
                match rec.$f {
                    Some(c) => {
                        em.insert(c);
                    }
                    None => {
                        em.remove::<$t>();
                    }
                }
            )*
            $(
                if rec.$m {
                    em.insert($mt);
                } else {
                    em.remove::<$mt>();
                }
            )*
        }
    };
}

entity_records! {
    components {
        position: vs_core::Position,
        body: vs_physics::CharacterBody,
        health: vs_combat::Health,
        status: vs_combat::Status,
        turret: vs_combat::Turret,
        power_node: vs_power::PowerNode,
        powered: vs_power::Powered,
        building: crate::buildings::Building,
        farm: crate::buildings::Farm,
        forge: crate::forge::Forge,
        enemy: crate::enemy::Enemy,
        wave_of: crate::enemy::WaveOf,
        soldier: crate::military::Soldier,
        store: crate::storage::Store,
        demand: crate::storage::Demand,
        dock: crate::transport::Dock,
        cart: crate::transport::Cart,
        boat: crate::transport::Boat,
        mount: crate::turrets::TurretMount,
        trader: crate::markets::Trader,
        worker: crate::workers::Worker,
        owner: crate::players::Owner,
        fortress_gun: crate::turrets::FortressGun,
        route: crate::routes::Route,
        charge: crate::dynamite::Charge,
    }
    markers {
        hostile: vs_combat::Hostile,
        windmill: crate::buildings::Windmill,
        keep_building: crate::keep::KeepBuilding,
        friendly: crate::military::Friendly,
        selectable: crate::military::Selectable,
        depot: crate::transport::Depot,
        ruin: crate::turrets::Ruin,
        town_center: crate::buildings::TownCenter,
    }
}

/// Declares the replicated resources (tag, type) and generates capturing and applying them.
macro_rules! replicated_resources {
    ($($tag:literal => $t:ty,)*) => {
        fn capture_resources(world: &World, last: &mut BTreeMap<u8, Vec<u8>>, out: &mut Vec<(u8, Vec<u8>)>) {
            $(
                if resource_due($tag, world) {
                    let bytes = postcard::to_allocvec(world.resource::<$t>()).expect("resources always encode");
                    if last.get(&$tag) != Some(&bytes) {
                        last.insert($tag, bytes.clone());
                        out.push(($tag, bytes));
                    }
                }
            )*
        }

        fn apply_resource(world: &mut World, tag: u8, bytes: &[u8]) -> Result<(), String> {
            match tag {
                $(
                    $tag => {
                        let v: $t = postcard::from_bytes(bytes).map_err(|e| format!("bad resource {}: {e}", $tag))?;
                        world.insert_resource(v);
                    }
                )*
                _ => return Err(format!("unknown resource {tag}")),
            }
            Ok(())
        }
    };
}

replicated_resources! {
    0 => PerPlayer<crate::keep::Keep>,
    1 => PerPlayer<crate::enemy::Waves>,
    2 => PerPlayer<crate::resources::Stockpile>,
    3 => PerPlayer<crate::workers::Jobs>,
    4 => PerPlayer<crate::orders::Orders>,
    5 => PerPlayer<crate::workers::WorkerOrders>,
    6 => PerPlayer<crate::stats::GameStats>,
    7 => vs_power::PowerStats,
    8 => crate::enemy::BlockDamage,
    9 => crate::trade::Market,
    10 => PerPlayer<crate::workshop::TurretUpgrades>,
    11 => crate::players::PlayerNames,
    12 => crate::players::PlayerPresence,
    13 => crate::exchange::Offers,
}

/// The simulating side's memory of what it last sent.
#[derive(Default)]
pub struct Replicator {
    entities: BTreeMap<u32, Vec<u8>>,
    resources: BTreeMap<u8, Vec<u8>>,
    /// Sent the first (full) frame.
    started: bool,
}

impl Replicator {
    /// Start replicating `world`: from now on its block edits are logged. The first frame then
    /// sends every entity and resource (the mirror is built the same way, so this mostly
    /// confirms what it already has).
    pub fn new(world: &mut World) -> Self {
        world.resource_mut::<VoxelWorld>().start_replica_log();
        Self::default()
    }

    /// Everything that changed since the last call.
    pub fn capture(&mut self, world: &mut World) -> Frame {
        let mut frame = Frame { tick: world.resource::<Time>().tick, full: !self.started, ..Default::default() };
        self.started = true;
        frame.edits = world.resource_mut::<VoxelWorld>().take_replica_log().into_iter().map(|(p, b)| (p, b.0)).collect();

        let mut q = world.query::<(Entity, &NetId)>();
        let mut alive: Vec<(u32, Entity)> = q.iter(world).map(|(e, id)| (id.0, e)).collect();
        alive.sort_unstable_by_key(|(id, _)| *id);
        let mut seen = BTreeMap::new();
        for &(id, e) in &alive {
            let bytes = capture_entity(world, e);
            if self.entities.get(&id) != Some(&bytes) {
                frame.entities.push((id, bytes.clone()));
            }
            seen.insert(id, bytes);
        }
        frame.despawned = self.entities.keys().filter(|id| !seen.contains_key(id)).copied().collect();
        self.entities = seen;

        capture_resources(world, &mut self.resources, &mut frame.resources);

        let mut q = world.query::<(&vs_combat::Projectile, &vs_core::Position)>();
        frame.projectiles = q.iter(world).map(|(p, pos)| (pos.0, p.aoe_radius)).collect();
        frame.effects = world.resource_mut::<Effects>().drain_events();
        frame
    }
}

impl Replicator {
    /// A frame listing every entity and resource as they are now, for a mirror starting from a
    /// save made at this moment (someone joining a server-run match): later frames from this
    /// replicator then apply on top. Leaves the block edit log, the effects and what this
    /// replicator has sent alone.
    pub fn full_frame(world: &mut World) -> Frame {
        let mut frame = Frame { tick: world.resource::<Time>().tick, full: true, ..Default::default() };
        let mut q = world.query::<(Entity, &NetId)>();
        let mut alive: Vec<(u32, Entity)> = q.iter(world).map(|(e, id)| (id.0, e)).collect();
        alive.sort_unstable_by_key(|(id, _)| *id);
        frame.entities = alive.into_iter().map(|(id, e)| (id, capture_entity(world, e))).collect();
        capture_resources(world, &mut BTreeMap::new(), &mut frame.resources);
        let mut q = world.query::<(&vs_combat::Projectile, &vs_core::Position)>();
        frame.projectiles = q.iter(world).map(|(p, pos)| (pos.0, p.aoe_radius)).collect();
        frame
    }
}

/// The drawing side's map from the simulation's units to its own entities.
#[derive(Resource, Default)]
pub struct Mirror {
    entities: BTreeMap<u32, Entity>,
    started: bool,
}

impl Mirror {
    /// Apply a frame to a mirror world (one whose simulation schedule never runs).
    pub fn apply(world: &mut World, frame: &Frame) -> Result<(), String> {
        let mut mirror = world.remove_resource::<Mirror>().unwrap_or_default();
        if !mirror.started {
            // The mirror was built like the simulation: its entities already have the same
            // NetIds.
            let mut q = world.query::<(Entity, &NetId)>();
            mirror.entities = q.iter(world).map(|(e, id)| (id.0, e)).collect();
            mirror.started = true;
        }
        let result = Self::apply_inner(world, &mut mirror, frame);
        world.insert_resource(mirror);
        result
    }

    fn apply_inner(world: &mut World, mirror: &mut Mirror, frame: &Frame) -> Result<(), String> {
        world.resource_mut::<Time>().tick = frame.tick;
        if !frame.edits.is_empty() {
            let mut vw = world.resource_mut::<VoxelWorld>();
            for &(p, b) in &frame.edits {
                vw.set(p, BlockId(b));
            }
            crate::nav::mirror_edits(world);
        }
        if frame.full {
            // Everything the simulation has is listed: whatever else the mirror has (units its
            // own setup spawned, a loaded game has others) goes.
            let listed: std::collections::BTreeSet<u32> = frame.entities.iter().map(|(id, _)| *id).collect();
            let stray: Vec<u32> = mirror.entities.keys().filter(|id| !listed.contains(id)).copied().collect();
            for id in stray {
                if let Some(e) = mirror.entities.remove(&id) {
                    world.despawn(e);
                }
            }
        }
        for &id in &frame.despawned {
            if let Some(e) = mirror.entities.remove(&id) {
                world.despawn(e);
            }
        }
        for (id, bytes) in &frame.entities {
            let rec: EntityRecord = postcard::from_bytes(bytes).map_err(|e| format!("bad entity {id}: {e}"))?;
            let e = *mirror.entities.entry(*id).or_insert_with(|| world.spawn(NetId(*id)).id());
            apply_entity(world, e, rec);
        }
        for (tag, bytes) in &frame.resources {
            apply_resource(world, *tag, bytes)?;
            if *tag == 3 {
                world.resource_scope(|world, mut all: Mut<PerPlayer<crate::workers::Jobs>>| {
                    for (_, jobs) in all.iter_mut() {
                        jobs.rebuild_reserved(world.resource::<crate::world::Forest>());
                    }
                });
            }
        }
        // Projectiles: replace the lot.
        let mut q = world.query_filtered::<Entity, With<vs_combat::Projectile>>();
        let old: Vec<Entity> = q.iter(world).collect();
        for e in old {
            world.despawn(e);
        }
        for &(pos, aoe_radius) in &frame.projectiles {
            let p = vs_combat::Projectile { team: None, origin: pos, target: Entity::PLACEHOLDER, target_pos: pos, speed: 0.0, damage: 0.0, aoe_radius, effects: Vec::new() };
            world.spawn((p, vs_core::Position(pos)));
        }
        world.resource_mut::<Effects>().replay(&frame.effects);
        Ok(())
    }
}

/// Encoded entity records by `NetId`, and encoded resources by tag.
pub type Fingerprint = (BTreeMap<u32, Vec<u8>>, Vec<(u8, Vec<u8>)>);

/// Every replicated entity record and resource, encoded (for checking that a mirror matches
/// its simulation).
pub fn fingerprint(world: &mut World) -> Fingerprint {
    let mut q = world.query::<(Entity, &NetId)>();
    let ids: Vec<(u32, Entity)> = q.iter(world).map(|(e, id)| (id.0, e)).collect();
    let entities = ids.into_iter().map(|(id, e)| (id, capture_entity(world, e))).collect();
    let mut resources = Vec::new();
    capture_resources(world, &mut BTreeMap::new(), &mut resources);
    (entities, resources)
}

/// Requests from the drawing side to the simulation.
#[derive(Debug, Serialize, Deserialize)]
pub enum ToSim {
    /// A new game with this config (the mirror is built from the same one).
    Start(crate::maps::GameConfig),
    /// Continue a save game (the mirror loads the same file).
    Load(String),
    /// Player commands issued since the last message.
    Commands(Vec<crate::commands::PlayerCommand>),
    Paused(bool),
    /// Write a save game and send it back.
    Save,
    /// Join the lockstep server at this address (lobbies, then the host starts the game).
    Multiplayer(String),
    /// Get back into a running match (lobby code, token), e.g. after the page was reloaded.
    Rejoin(String, String),
    /// A lobby request for the server, as a JSON `ClientMsg` (this crate doesn't know the
    /// protocol; the worker does).
    Lobby(String),
    /// Where the camera looks: chunks near it are meshed first.
    Focus(Vec3),
    /// Development aid: make the game busy (`bench::busy`).
    Bench,
    /// Development aid: act as if the CPU were this many times slower (busy-wait the rest).
    Slowdown(f32),
    /// Send back the game's state for troubleshooting (see [`capture`]).
    Capture,
}

/// Messages from the simulation to the drawing side.
#[derive(Debug, Serialize, Deserialize)]
pub enum FromSim {
    /// The worker is up and listening (messages sent before this may be lost).
    Ready,
    Frame(Frame),
    /// A save game, as asked for.
    Saved(String),
    /// The game's state for troubleshooting ([`capture`]): JSON.
    Captured(String),
    /// The world of a game that just started or loaded (single player or multiplayer): build
    /// the mirror from it. Frames for that game follow.
    World(Box<WorldSnapshot>),
    /// Something to tell the player (connection state, problems).
    Status(String),
    /// The lobby side of the server connection changed: a JSON `LobbyUi`.
    Lobby(String),
    /// Remember (lobby code, token) how to get back into the running match, or forget it.
    Rejoin(Option<(String, String)>),
    /// A chat line from the server: who, their player number in a match, what they said.
    Chat(String, Option<u8>, String),
    /// The multiplayer match ended (the host brought everyone back to the lobby).
    BackToLobby,
    Failed(String),
    /// How the worker is doing, averaged over the last second: ms per tick simulating and
    /// capturing frames, and KB of frame data sent per tick.
    /// `busy`: share of the last second the worker spent working (ticks, frames, meshing);
    /// `mesh_ms`: of which meshing; `ticks`: ticks run.
    /// `systems`: the costliest systems over that second (name, ms a tick, worst ms).
    Perf { tick_ms: f32, capture_ms: f32, frame_kb: f32, busy: f32, mesh_ms: f32, ticks: u32, systems: Vec<(String, f32, f32)> },
    /// Chunk meshes made for the drawing side (see [`RemoteMesh`]).
    Meshes(Vec<RemoteMesh>),
}

/// A chunk mesh made by the simulation worker: chunk position, vertices (raw `Vertex` bytes)
/// and indices. No vertices: the chunk has nothing visible (drop its mesh).
pub type RemoteMesh = (IVec3, Vec<u8>, Vec<u32>);

/// Turn received meshes back into mesh data, for `world::IncomingMeshes`.
pub fn unpack_meshes(meshes: Vec<RemoteMesh>) -> Vec<(IVec3, Option<vs_render::MeshData>)> {
    meshes
        .into_iter()
        .map(|(cp, vertices, indices)| {
            let mesh = (!vertices.is_empty()).then(|| {
                // (Copied into a fresh Vec: the bytes may not be aligned for `Vertex`.)
                let n = vertices.len() / std::mem::size_of::<vs_render::Vertex>();
                let mut v = vec![<vs_render::Vertex as bytemuck::Zeroable>::zeroed(); n];
                bytemuck::cast_slice_mut::<vs_render::Vertex, u8>(&mut v).copy_from_slice(&vertices[..n * std::mem::size_of::<vs_render::Vertex>()]);
                vs_render::MeshData { vertices: v, indices }
            });
            (cp, mesh)
        })
        .collect()
}

impl ToSim {
    pub fn encode(&self) -> Vec<u8> {
        postcard::to_allocvec(self).expect("messages always encode")
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        postcard::from_bytes(bytes).map_err(|e| format!("bad message: {e}"))
    }
}

impl FromSim {
    pub fn encode(&self) -> Vec<u8> {
        postcard::to_allocvec(self).expect("messages always encode")
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        postcard::from_bytes(bytes).map_err(|e| format!("bad message: {e}"))
    }
}

/// Most ticks run per [`SimCore::advance`] (so a stall doesn't turn into a long catch-up).
const MAX_TICKS_PER_ADVANCE: u32 = 8;

/// The simulation side, minus the thread: owns the game, runs it on its own clock (single
/// player) and replicates it. The worker wraps this in message handling; tests use it directly.
#[derive(Default)]
pub struct SimCore {
    pub app: Option<vs_core::App>,
    replicator: Replicator,
    accumulator: f32,
    paused: bool,
    /// Ticks run so far by [`SimCore::run_ticks`] (for a host's per-tick timings).
    pub ticks_run: u64,
    /// Meshes changed chunks for the drawing side ([`SimCore::mesh_chunks`]).
    remesher: crate::world::ChunkRemesher,
}

impl SimCore {
    /// Simulate `app` (freshly built or loaded) from now on. Returns its world, for the drawing
    /// side to build its mirror from.
    pub fn set_app(&mut self, mut app: vs_core::App) -> FromSim {
        let world = FromSim::World(Box::new(WorldSnapshot::capture(&app.world)));
        self.replicator = Replicator::new(&mut app.world);
        self.app = Some(app);
        self.accumulator = 0.0;
        // Every chunk of the new world is still to be meshed.
        self.remesher = crate::world::ChunkRemesher::default();
        world
    }

    /// Mesh changed chunks (nearest the drawing side's camera first) while `more()` says to go
    /// on; the meshes, ready to send.
    pub fn mesh_chunks(&mut self, mut more: impl FnMut() -> bool) -> Vec<RemoteMesh> {
        let Some(app) = self.app.as_mut() else { return Vec::new() };
        let world = &mut app.world;
        let mut out = Vec::new();
        world.resource_scope(|world, mut vw: Mut<VoxelWorld>| {
            self.remesher.collect(&mut vw);
            let (reg, mesher) = (world.resource::<vs_voxel::BlockRegistry>(), world.resource::<crate::world::ActiveMesher>());
            while !self.remesher.is_idle() && more() {
                let Some((cp, mesh)) = self.remesher.next(&vw, reg, mesher.0.as_ref()) else { break };
                let (vertices, indices) = mesh.map_or((Vec::new(), Vec::new()), |m| (bytemuck::cast_slice(&m.vertices).to_vec(), m.indices));
                out.push((cp, vertices, indices));
            }
        });
        out
    }

    /// Handle a request; anything to send back is returned.
    pub fn handle(&mut self, msg: ToSim) -> Option<FromSim> {
        match msg {
            ToSim::Start(config) => return Some(self.set_app(crate::build_app_with(&config))),
            ToSim::Load(json) => match crate::save::load_json(&json) {
                Ok(app) => return Some(self.set_app(app)),
                Err(e) => return Some(FromSim::Failed(format!("Could not load that save: {e}"))),
            },
            ToSim::Commands(cmds) => {
                if let Some(app) = &mut self.app {
                    let mut q = app.world.resource_mut::<crate::commands::CommandQueue>();
                    for c in cmds {
                        q.push(c);
                    }
                }
            }
            ToSim::Paused(p) => self.paused = p,
            ToSim::Save => return self.app.as_mut().map(|app| FromSim::Saved(crate::save::to_json(&mut app.world))),
            ToSim::Multiplayer(_) => return Some(FromSim::Failed("multiplayer needs a network host".into())),
            ToSim::Lobby(_) | ToSim::Rejoin(..) => {}
            ToSim::Focus(f) => self.remesher.set_focus(f),
            ToSim::Bench => {
                if let Some(app) = &mut self.app {
                    crate::bench::busy(app);
                }
            }
            // (The host does the waiting: see the web worker.)
            ToSim::Slowdown(_) => {}
            ToSim::Capture => return self.app.as_mut().map(|app| FromSim::Captured(capture(&mut app.world))),
        }
        None
    }

    /// Single player: run the ticks that fit in `dt` seconds of real time, then capture what
    /// changed (`None` if nothing did).
    pub fn advance(&mut self, dt: f32) -> Option<Frame> {
        if self.run_ticks(dt) { self.capture() } else { None }
    }

    /// Run the ticks `dt` seconds of play are worth (none while paused). True if any ran; the
    /// frame is then [`SimCore::capture`]d separately (so a host can time the two).
    pub fn run_ticks(&mut self, dt: f32) -> bool {
        let Some(app) = self.app.as_mut() else { return false };
        let fixed_dt = app.world.resource::<Time>().fixed_dt;
        if self.paused {
            self.accumulator = 0.0;
        } else {
            self.accumulator = (self.accumulator + dt).min(fixed_dt * MAX_TICKS_PER_ADVANCE as f32);
        }
        let mut ran = false;
        while self.accumulator >= fixed_dt {
            app.run_tick();
            self.accumulator -= fixed_dt;
            self.ticks_run += 1;
            ran = true;
        }
        ran
    }

    /// What changed since the last frame (after ticks run some other way, e.g. network turns).
    pub fn capture(&mut self) -> Option<Frame> {
        let app = self.app.as_mut()?;
        let frame = self.replicator.capture(&mut app.world);
        (!frame.is_empty() || frame.tick > 0).then_some(frame)
    }
}

/// Everything to troubleshoot workers standing around (development aid, the pause menu's
/// "Capture state"): the workers' and jobs' state with any stalls found
/// (`workers::debug_state`), and a save of the game to replay it from. JSON.
pub fn capture(world: &mut World) -> String {
    let state = crate::workers::debug_state(world);
    let save: serde_json::Value = serde_json::from_str(&crate::save::to_json(world)).unwrap_or(serde_json::Value::Null);
    serde_json::json!({ "state": state, "save": save }).to_string()
}

/// The world a game started with (generated or loaded), sent once so the drawing side doesn't
/// have to generate it again: chunks and what world generation recorded about them.
#[derive(Serialize, Deserialize)]
pub struct WorldSnapshot {
    pub config: crate::maps::GameConfig,
    chunks: Vec<(IVec3, vs_voxel::Chunk)>,
    features: crate::world::TerrainFeatures,
    forest: crate::world::Forest,
    deposits: crate::world::OreDeposits,
    #[serde(default)]
    markets: crate::markets::NeutralMarkets,
    doors: crate::nav::Doors,
    #[serde(default)]
    ladders: crate::ladders::Ladders,
    keep: PerPlayer<crate::keep::Keep>,
    /// The player the drawing side controls.
    #[serde(default)]
    local: crate::players::PlayerId,
}

impl std::fmt::Debug for WorldSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WorldSnapshot({} chunks, {} trees)", self.chunks.len(), self.forest.trees.len())
    }
}

impl WorldSnapshot {
    /// The world of a built (or loaded) game, as it is now.
    pub fn capture(world: &World) -> Self {
        let vw = world.resource::<VoxelWorld>();
        let mut chunks: Vec<(IVec3, vs_voxel::Chunk)> = vw.chunk_positions().filter_map(|cp| vw.chunk(cp).map(|c| (cp, c.clone()))).collect();
        chunks.sort_unstable_by_key(|(cp, _)| (cp.x, cp.y, cp.z));
        Self {
            config: world.resource::<crate::maps::GameConfig>().clone(),
            chunks,
            features: world.resource::<crate::world::TerrainFeatures>().clone(),
            forest: world.resource::<crate::world::Forest>().clone(),
            deposits: world.resource::<crate::world::OreDeposits>().clone(),
            markets: world.resource::<crate::markets::NeutralMarkets>().clone(),
            doors: world.resource::<crate::nav::Doors>().clone(),
            ladders: world.get_resource::<crate::ladders::Ladders>().cloned().unwrap_or_default(),
            keep: world.resource::<PerPlayer<crate::keep::Keep>>().clone(),
            local: world.get_resource::<crate::players::LocalPlayer>().map_or_else(Default::default, |l| l.0),
        }
    }

    /// No world at all (a stand-in until the real one arrives).
    pub fn empty(config: &crate::maps::GameConfig) -> Self {
        let w = config.world;
        Self {
            config: config.clone(),
            chunks: Vec::new(),
            features: Default::default(),
            forest: Default::default(),
            deposits: Default::default(),
            markets: Default::default(),
            doors: Default::default(),
            ladders: Default::default(),
            keep: PerPlayer(vec![crate::keep::Keep { base: IVec3::new(0, 30, 0), half: w.keep_half, height: w.keep_height, hp: w.keep_hp, max_hp: w.keep_hp, level: 1, upgrading: None }]),
            local: Default::default(),
        }
    }
}

/// A world handed to `WorldPlugin` instead of generating one (see [`build_mirror`]).
#[derive(Resource)]
pub struct ProvidedWorld(WorldSnapshot);

impl ProvidedWorld {
    pub(crate) fn into_parts(self) -> (VoxelWorld, crate::world::TerrainFeatures, crate::world::Forest, crate::world::OreDeposits, crate::markets::NeutralMarkets) {
        let s = self.0;
        let mut vw = VoxelWorld::new();
        for (cp, c) in s.chunks {
            vw.insert_chunk(cp, c);
        }
        (vw, s.features, s.forest, s.deposits, s.markets)
    }
}

/// Marks an app that mirrors a game simulated elsewhere: plugins skip what only the simulation
/// needs (generating the world, placing the keep, the enemy flow field).
#[derive(Resource)]
pub struct MirrorApp;

/// A mirror of the game whose world is `snapshot`: everything presentation and input need,
/// built without generating the world again. Frames from the simulation (the first one lists
/// every entity) bring the rest.
pub fn build_mirror(snapshot: WorldSnapshot) -> vs_core::App {
    let config = snapshot.config.clone();
    let local = snapshot.local;
    let mut app = crate::build_with(&config, |world| {
        world.insert_resource(crate::players::LocalPlayer(local));
        world.insert_resource(MirrorApp);
        world.insert_resource(snapshot.keep.clone());
        world.insert_resource(snapshot.doors.clone());
        world.insert_resource(snapshot.ladders.clone());
        world.insert_resource(ProvidedWorld(snapshot));
    });
    crate::players::set_local(&mut app.world, local);
    app
}

/// Job boards bigger than this go to the drawing side only every [`BIG_BOARD_EVERY`] ticks:
/// a huge order (tens of thousands of jobs) is megabytes a second otherwise, and the job panel
/// and markers don't need it every tick.
const BIG_BOARD: usize = 2000;
const BIG_BOARD_EVERY: u64 = 30;

/// Should the resource with this tag be captured this tick?
fn resource_due(tag: u8, world: &World) -> bool {
    tag != 3 || world.resource::<crate::players::PerPlayer<crate::workers::Jobs>>().0.iter().map(|j| j.board.len()).sum::<usize>() <= BIG_BOARD || world.resource::<Time>().tick.is_multiple_of(BIG_BOARD_EVERY)
}
