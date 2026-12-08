//! Running the simulation somewhere else (a worker thread, a server) while this side draws.
//!
//! The drawing side holds a *mirror*: an app built from the same world (so the blocks, trees
//! and the block registry match) whose simulation schedule never runs. It hears about the game
//! only through the documented feeds: the `Blocks` feed keeps its world up to date
//! ([`apply_blocks`]), which it draws, meshes and plans on, and the `State` feed's records
//! (`vs_sim::view`) tell it everything else.

use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use vs_core::glam::IVec3;
use vs_voxel::{BlockId, VoxelWorld};

use crate::players::PerPlayer;

/// Apply blocks from the `Blocks` feed (`view::Blocks`) to a mirror world: the blocks, and
/// what follows from them (doors, ladders, the walking graph).
pub fn apply_blocks(world: &mut World, blocks: &crate::view::Blocks) {
    if blocks.set.is_empty() {
        return;
    }
    let mut vw = world.resource_mut::<VoxelWorld>();
    for &[x, y, z, b] in &blocks.set {
        vw.set(IVec3::new(x, y, z), BlockId(b as u16));
    }
    crate::navigation::mirror_edits(world);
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
            keep: PerPlayer(vec![crate::keep::Keep { base: IVec3::new(0, 30, 0), half: w.keep_half, height: w.keep_height, hp: w.keep_hp, max_hp: w.keep_hp, level: 1, upgrading: None, muster: None }]),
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
