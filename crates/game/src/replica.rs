//! The drawing side of running the simulation elsewhere: the page and simulation worker's
//! messages, the worker's simulation runner (it also meshes chunks for the page), and the
//! mirror app the page draws. The replication itself (frames, the mirror's `apply`) is
//! `vs_sim::replica`, re-exported here.

pub use vs_sim::replica::*;

use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use vs_core::Time;
use vs_core::glam::{IVec3, Vec3};
use vs_voxel::VoxelWorld;

/// Requests from the drawing side to the simulation.
#[derive(Debug, Serialize, Deserialize)]
pub enum ToSim {
    /// A new game with this config (the mirror is built from the same one).
    Start(crate::maps::GameConfig),
    /// Continue a save game (the mirror loads the same file).
    Load(String),
    /// Player commands issued since the last message, with their sequence numbers.
    Commands(Vec<(u32, crate::commands::PlayerCommand)>),
    Paused(bool),
    /// Write a save game and send it back.
    Save,
    /// Join the game server at this address (lobbies, then the host starts the game).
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
    /// What came of the local player's commands (by sequence number).
    Answers(Vec<crate::commands::Answer>),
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
    remesher: crate::chunks::ChunkRemesher,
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
        self.remesher = crate::chunks::ChunkRemesher::default();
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
            let (reg, mesher) = (world.resource::<vs_voxel::BlockRegistry>(), world.resource::<crate::chunks::ActiveMesher>());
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
                    let local = q.local;
                    for (seq, c) in cmds {
                        q.push_seq(local, seq, c);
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

    /// The answers to the local player's commands since the last call.
    pub fn answers(&mut self) -> Vec<crate::commands::Answer> {
        let Some(app) = self.app.as_mut() else { return Vec::new() };
        local_answers(&mut app.world)
    }

    /// What changed since the last frame (after ticks run some other way, e.g. network turns).
    pub fn capture(&mut self) -> Option<Frame> {
        let app = self.app.as_mut()?;
        let frame = self.replicator.capture(&mut app.world);
        (!frame.is_empty() || frame.tick > 0).then_some(frame)
    }
}

/// Take the answers to commands run in `world`, keeping the local player's.
pub fn local_answers(world: &mut World) -> Vec<crate::commands::Answer> {
    let local = world.resource::<crate::commands::CommandQueue>().local;
    world.resource_mut::<crate::commands::CommandAnswers>().take().into_iter().filter(|(p, _)| *p == local).map(|(_, a)| a).collect()
}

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
