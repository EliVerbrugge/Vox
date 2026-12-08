//! Running the simulation somewhere else (a worker thread, a server) while this side draws.
//!
//! The simulating side keeps a [`Replicator`]: after each tick (or batch of ticks) it captures
//! what changed in the world as a [`Frame`]: block edits, projectiles in flight, effects, and
//! (frames made per player) their sight. The drawing side holds a *mirror*: an app built from
//! the same world (so the blocks, trees and the block registry match) whose simulation schedule
//! never runs; [`Mirror::apply`] brings its world up to date with each frame, which it draws
//! and meshes and plans on. Everything else it shows (units, buildings, the player's state)
//! comes from the documented feeds' records (`vs_sim::view`), not from frames.

use std::collections::BTreeMap;

use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use vs_core::Time;
use vs_core::glam::{IVec3, Vec3};
use vs_voxel::{BlockId, VoxelWorld};

use crate::effects::{Effects, FxEvent};
use crate::players::PerPlayer;

/// What changed in the world since the last frame.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Frame {
    /// The simulation's tick after these changes.
    pub tick: u64,
    /// The first frame of a game.
    pub full: bool,
    /// Block changes, in order.
    pub edits: Vec<(IVec3, u16)>,
    /// Every projectile in flight: position and blast radius (they live a moment, so all of
    /// them are sent each frame).
    pub projectiles: Vec<(Vec3, f32)>,
    pub effects: Vec<FxEvent>,
    /// The player's sight (frames made for one player, [`Replicator::capture_players`]): all
    /// of it in their first frame, then what changed. `None`: no change (or not filtered).
    pub sight: Option<crate::vision::SightUpdate>,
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
        self.edits.is_empty() && self.projectiles.is_empty() && self.effects.is_empty() && self.sight.is_none()
    }
}

fn tile_of(p: Vec3) -> [i32; 2] {
    [p.x.floor() as i32, p.z.floor() as i32]
}

/// More sight changes than this in a frame go as the player's whole sight instead.
const SIGHT_CHANGES_MAX: usize = 4096;

/// Blocks, as `(x, y, z)`.
type Cells = std::collections::BTreeSet<(i32, i32, i32)>;

/// What one player was last told (frames filtered by what they see, [`Replicator::capture_players`]).
#[derive(Default)]
struct PlayerView {
    started: bool,
    /// Blocks changed out of their sight, by column: told once it comes into sight.
    unseen_edits: BTreeMap<(i32, i32), Cells>,
}

/// One capture, shared by every player's frame.
struct Shared {
    tick: u64,
    edits: Vec<(IVec3, u16)>,
    projectiles: Vec<(Vec3, f32)>,
    effects: Vec<FxEvent>,
}

/// The simulating side's memory of what it last sent.
#[derive(Default)]
pub struct Replicator {
    /// Sent the first (full) frame.
    started: bool,
    /// Per player, what they were told (frames filtered by sight).
    views: Vec<PlayerView>,
}

fn projectiles(world: &mut World) -> Vec<(Vec3, f32)> {
    let mut q = world.query::<(&vs_combat::Projectile, &vs_core::Position)>();
    q.iter(world).map(|(p, pos)| (pos.0, p.aoe_radius)).collect()
}

impl Replicator {
    /// Start replicating `world`: from now on its block edits are logged.
    pub fn new(world: &mut World) -> Self {
        world.resource_mut::<VoxelWorld>().start_replica_log();
        Self::default()
    }

    /// Everything that changed since the last call.
    pub fn capture(&mut self, world: &mut World) -> Frame {
        let mut frame = Frame { tick: world.resource::<Time>().tick, full: !self.started, ..Default::default() };
        self.started = true;
        frame.edits = world.resource_mut::<VoxelWorld>().take_replica_log().into_iter().map(|(p, b)| (p, b.0)).collect();
        frame.projectiles = projectiles(world);
        frame.effects = world.resource_mut::<Effects>().drain_events();
        frame
    }

    /// A frame for a mirror starting from a save made at this moment (someone joining a
    /// server-run match): later frames from this replicator then apply on top. Leaves the block
    /// edit log, the effects and what this replicator has sent alone.
    pub fn full_frame(world: &mut World) -> Frame {
        Frame { tick: world.resource::<Time>().tick, full: true, projectiles: projectiles(world), ..Default::default() }
    }

    /// Everything that changed since the last call, as each player sees it (fog of war, see
    /// `vision`): one frame per player, in order. Blocks changed out of a player's sight are
    /// told when the column comes into sight; effects and projectiles only where seen. Each
    /// frame carries the player's sight: all of it in their first, then what changed (`sight`:
    /// each player's changes since the last call, from `vision::refresh`).
    ///
    /// (Don't mix with [`Replicator::capture`] on one replicator: both take the block edit log.)
    pub fn capture_players(&mut self, world: &mut World, sight: Option<&[Vec<crate::vision::Change>]>) -> Vec<Frame> {
        crate::vision::ensure(world);
        let shared = Self::shared(world, true);
        let players = crate::players::count(world);
        if self.views.len() < players {
            self.views.resize_with(players, PlayerView::default);
        }
        (0..players).map(|p| self.frame_for(world, &shared, p, sight.and_then(|s| s.get(p)).map(|c| c.as_slice()))).collect()
    }

    /// A frame starting player `p` over (someone rejoining, who loads a save made now): their
    /// whole sight. Their frames after it apply on top. Leaves the block edit log and the
    /// effects alone.
    pub fn restart_player(&mut self, world: &mut World, p: usize) -> Frame {
        crate::vision::ensure(world);
        let shared = Self::shared(world, false);
        if self.views.len() <= p {
            self.views.resize_with(p + 1, PlayerView::default);
        }
        // (The save holds the world as it is: no blocks are owed.)
        self.views[p] = PlayerView::default();
        self.frame_for(world, &shared, p, None)
    }

    /// What every player's frame shares (`take`: take the block edits and effects since last
    /// time; else none).
    fn shared(world: &mut World, take: bool) -> Shared {
        let tick = world.resource::<Time>().tick;
        let edits = if take { world.resource_mut::<VoxelWorld>().take_replica_log().into_iter().map(|(p, b)| (p, b.0)).collect() } else { Vec::new() };
        let projectiles = projectiles(world);
        let effects = if take { world.resource_mut::<Effects>().drain_events() } else { Vec::new() };
        Shared { tick, edits, projectiles, effects }
    }

    fn frame_for(&mut self, world: &World, shared: &Shared, p: usize, sight: Option<&[crate::vision::Change]>) -> Frame {
        let vision = world.resource::<crate::vision::Vision>();
        let pid = crate::players::PlayerId(p as u8);
        let view = &mut self.views[p];
        let mut frame = Frame { tick: shared.tick, full: !view.started, ..Default::default() };
        // (Many changes at once, e.g. the whole map coming into sight when the game is over, go
        // as the whole sight: runs are far smaller.)
        if !view.started || sight.is_some_and(|c| c.len() > SIGHT_CHANGES_MAX) {
            frame.sight = vision.full(pid);
        } else if let Some(c) = sight.filter(|c| !c.is_empty()) {
            frame.sight = Some(crate::vision::SightUpdate::Changes(c.to_vec()));
        }
        // Blocks: what changed out of sight earlier, now that it's in sight (as it is now)…
        if let Some(changes) = sight {
            let vw = world.resource::<VoxelWorld>();
            for &(at, st) in changes {
                if st == crate::vision::VISIBLE
                    && let Some(cells) = view.unseen_edits.remove(&(at[0], at[1]))
                {
                    frame.edits.extend(cells.into_iter().map(|(x, y, z)| {
                        let c = IVec3::new(x, y, z);
                        (c, vw.get(c).0)
                    }));
                }
            }
        }
        // …then this capture's, those in sight.
        for &(c, b) in &shared.edits {
            if vision.sees(pid, [c.x, c.z]) {
                frame.edits.push((c, b));
            } else {
                view.unseen_edits.entry((c.x, c.z)).or_default().insert((c.x, c.y, c.z));
            }
        }
        frame.projectiles = shared.projectiles.iter().filter(|(pos, _)| vision.sees(pid, tile_of(*pos))).copied().collect();
        frame.effects = shared
            .effects
            .iter()
            .filter(|e| match e {
                FxEvent::Poof { pos, .. } => vision.sees(pid, tile_of(*pos)),
                FxEvent::Arrow { from, to } => vision.sees(pid, tile_of(*from)) || vision.sees(pid, tile_of(*to)),
            })
            .cloned()
            .collect();
        view.started = true;
        frame
    }
}

/// Brings a mirror world (one whose simulation schedule never runs) up to date with frames.
pub struct Mirror;

impl Mirror {
    /// Apply a frame to a mirror world.
    pub fn apply(world: &mut World, frame: &Frame) -> Result<(), String> {
        world.resource_mut::<Time>().tick = frame.tick;
        if !frame.edits.is_empty() {
            let mut vw = world.resource_mut::<VoxelWorld>();
            for &(p, b) in &frame.edits {
                vw.set(p, BlockId(b));
            }
            crate::navigation::mirror_edits(world);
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
        if let Some(sight) = &frame.sight {
            world.get_resource_or_insert_with(crate::vision::Fog::default).apply(sight);
        }
        Ok(())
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
    pub doors: crate::navigation::Doors,
    #[serde(default)]
    pub ladders: crate::navigation::ladders::Ladders,
    pub keep: PerPlayer<crate::keep::Keep>,
    /// The player the drawing side controls.
    #[serde(default)]
    pub local: crate::players::PlayerId,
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
            doors: world.resource::<crate::navigation::Doors>().clone(),
            ladders: world.get_resource::<crate::navigation::ladders::Ladders>().cloned().unwrap_or_default(),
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
pub struct ProvidedWorld(pub WorldSnapshot);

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
