use std::collections::HashMap;

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, Mat4, Vec3};
use vs_core::{App, Plugin};
use vs_economy::ResourceId;
use vs_mesh::{BinaryGreedyMesher, Mesher, Quad};
use vs_render::{Frustum, Instance, MeshId, RenderQueue};
use vs_voxel::chunk::chunk_origin;
use vs_voxel::features::{Tree, TreeParams, place_trees};
use vs_voxel::terrain::{OreKind, OreParams, RiverParams, TerrainGen, TerrainPalette};
use vs_voxel::{BlockDef, BlockId, BlockRegistry, ChunkPos, Surface, VoxelWorld};
use vs_voxel_adapters::{PaddedChunk, quads_to_mesh};

use crate::FrameSet;
use crate::resources::{GOLD, IRON, STONE, WOOD};

/// Ids of the blocks gameplay refers to by name.
#[derive(Resource, Debug, Clone, Copy)]
pub struct Blocks {
    pub grass: BlockId,
    pub dirt: BlockId,
    pub stone: BlockId,
    pub sand: BlockId,
    pub water: BlockId,
    pub iron_ore: BlockId,
    pub gold_ore: BlockId,
    pub log: BlockId,
    pub leaves: BlockId,
    /// Keep upgrade trim (electricity spire).
    pub copper: BlockId,
    pub wall: BlockId,
    pub keep: BlockId,
    pub turret_base: BlockId,
    pub planks: BlockId,
    pub beam: BlockId,
    pub crop_bed: BlockId,
    /// Workers walk through doors; enemies have to break them (a bit weaker than walls).
    pub door: BlockId,
    /// Flowing (not source) water, from a trickle (level 1) to level 7; see `water.rs`.
    pub flowing: [BlockId; 7],
    /// Ground variety (terrain generation 3).
    pub gravel: BlockId,
    pub clay: BlockId,
    pub snow: BlockId,
    pub slate: BlockId,
    pub granite: BlockId,
    pub mossy_stone: BlockId,
    pub sandstone: BlockId,
    /// Bridge decks and paving.
    pub stone_bricks: BlockId,
    /// Building materials for the Wall and Block tools (see `materials.rs`).
    pub cobblestone: BlockId,
    pub stone_tiles: BlockId,
    pub dark_bricks: BlockId,
    pub sandstone_bricks: BlockId,
    pub mossy_bricks: BlockId,
    pub dark_planks: BlockId,
    pub birch_planks: BlockId,
    pub log_wall: BlockId,
    /// Mesa rock bands (terrain generation 4).
    pub red_rock: BlockId,
    pub ochre: BlockId,
    /// Red roof tiles (houses).
    pub roof_tiles: BlockId,
    /// Pallet boards: a half-height slab (drawn by `draw.rs`), like crop beds.
    pub pallet: BlockId,
    /// The glass lamp on top of a lamp post.
    pub lamp: BlockId,
    /// Tree variety (terrain generation 5): white birch trunks and three more kinds of foliage.
    pub birch_log: BlockId,
    pub pine_leaves: BlockId,
    pub birch_leaves: BlockId,
    pub autumn_leaves: BlockId,
    /// A wooden ladder (climbable, not solid; see `ladders`): the first kind, leaning on
    /// whatever solid block is beside it (only in games from before facing ladders).
    pub ladder: BlockId,
    /// Ladders fixed to the face of the block beside them, by which way that block is
    /// ([`crate::ladders::FACINGS`]: +x, -x, +z, -z).
    pub ladders: [BlockId; 4],
}

impl Blocks {
    /// Stone blocks the player can build with (each costs a stone).
    pub fn stone_building(&self) -> [BlockId; 10] {
        [self.wall, self.turret_base, self.door, self.stone_bricks, self.cobblestone, self.stone_tiles, self.dark_bricks, self.sandstone_bricks, self.mossy_bricks, self.roof_tiles]
    }

    /// Wooden blocks the player can build with (each costs a wood).
    pub fn wood_building(&self) -> [BlockId; 12] {
        let [a, b, c, d] = self.ladders;
        [self.planks, self.beam, self.dark_planks, self.birch_planks, self.log_wall, self.pallet, self.lamp, self.ladder, a, b, c, d]
    }

    /// Any kind of ladder.
    pub fn is_ladder(&self, b: BlockId) -> bool {
        b == self.ladder || self.ladders.contains(&b)
    }

    /// Tree trunks of every kind.
    pub fn is_log(&self, b: BlockId) -> bool {
        b == self.log || b == self.birch_log
    }

    /// Foliage of every kind: workers build and walk through it.
    pub fn is_leaves(&self, b: BlockId) -> bool {
        b == self.leaves || b == self.pine_leaves || b == self.birch_leaves || b == self.autumn_leaves
    }

    /// What a worker gets for digging out `b`.
    pub fn dig_yield(&self, b: BlockId) -> Option<(ResourceId, u32)> {
        match b {
            b if b == self.stone || self.stone_building().contains(&b) => Some((STONE, 1)),
            b if [self.slate, self.granite, self.mossy_stone, self.sandstone, self.red_rock, self.ochre].contains(&b) => Some((STONE, 1)),
            b if b == self.iron_ore => Some((IRON, 1)),
            b if b == self.gold_ore => Some((GOLD, 1)),
            b if self.is_log(b) || self.wood_building().contains(&b) => Some((WOOD, 1)),
            _ => None,
        }
    }

    /// What one block of `b` costs to build: wood for wooden blocks, stone for the rest.
    pub fn build_cost(&self, b: BlockId) -> (ResourceId, u32) {
        if self.wood_building().contains(&b) { (WOOD, 1) } else { (STONE, 1) }
    }

    /// Blocks the player placed (walls, stairs, buildings) — what Deconstruct takes down.
    pub fn is_player_built(&self, b: BlockId) -> bool {
        b == self.crop_bed || self.stone_building().contains(&b) || self.wood_building().contains(&b)
    }
}

/// Where world generation put cave entrances (top of the ramp) and waterfalls (the lip).
#[derive(Resource, Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct TerrainFeatures {
    pub cave_entrances: Vec<IVec3>,
    pub waterfalls: Vec<IVec3>,
}

/// Height of water surfaces (rivers, lakes): the top water block is at this y.
pub const WATER_LEVEL: i32 = 22;

/// Every map has at least this many iron and gold deposits (when deposits are on).
pub const MIN_IRON_DEPOSITS: usize = 6;
pub const MIN_GOLD_DEPOSITS: usize = 3;

/// Extent of the generated world, in chunks: x and z in `-half..half`, y in `0..height`.
#[derive(Resource, Debug, Clone, Copy)]
pub struct WorldBounds {
    pub half_chunks: i32,
    pub height_chunks: i32,
}

impl WorldBounds {
    pub fn min_block(&self) -> IVec3 {
        IVec3::new(-self.half_chunks, 0, -self.half_chunks) * vs_voxel::CHUNK_SIZE
    }
    pub fn max_block(&self) -> IVec3 {
        IVec3::new(self.half_chunks, self.height_chunks, self.half_chunks) * vs_voxel::CHUNK_SIZE - IVec3::ONE
    }
}

/// Iron and gold deposits from world generation (for the minimap; mined ones stay listed
/// until `deposit_left` says otherwise).
#[derive(Resource, Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct OreDeposits(pub Vec<OreDeposit>);

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OreDeposit {
    /// Centre column and the top of its mound.
    pub center: IVec3,
    pub radius: i32,
    pub gold: bool,
}

impl OreDeposit {
    /// Ore blocks still in the deposit (0 = mined out).
    pub fn remaining(&self, world: &VoxelWorld, blocks: &Blocks) -> u32 {
        let r = self.radius;
        let ore = if self.gold { blocks.gold_ore } else { blocks.iron_ore };
        let mut n = 0;
        for z in -r..=r {
            for x in -r..=r {
                for y in -6..=1 {
                    n += (world.get(self.center + IVec3::new(x, y, z)) == ore) as u32;
                }
            }
        }
        n
    }
}

/// All trees, indexed by position in the list (the index is the tree's id).
#[derive(Resource, Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Forest {
    pub trees: Vec<Tree>,
}

/// The meshing algorithm in use. Swap it at runtime to compare implementations.
#[derive(Resource)]
pub struct ActiveMesher(pub Box<dyn Mesher + Send + Sync>);

#[derive(Resource, Default)]
struct ChunkMeshes(HashMap<ChunkPos, MeshId>);

/// Max chunks re-meshed per frame; spreads big edits/initial load over several frames.
const REMESH_BUDGET: usize = 16;

pub struct WorldPlugin {
    pub bounds: WorldBounds,
    pub terrain: TerrainGen,
    /// Where each player's keep goes (x, z), in player order.
    pub keep_sites: Vec<IVec2>,
}

impl WorldPlugin {
    /// The terrain generator for a game's settings, before start sites and ores are placed.
    fn base_terrain(config: &crate::maps::GameConfig) -> TerrainGen {
        let w = config.world;
        let mut terrain = TerrainGen {
            seed: 1337,
            water_level: WATER_LEVEL,
            base_height: 26.0,
            hill_amplitude: 7.0,
            mountain_amplitude: 34.0,
            rivers: rivers(&w),
            flat_area: Some((0.0, 0.0, 12.0)),
            extra_flat: Vec::new(),
            biomes: None,
            ore_nodes: w.ore_nodes.then_some(OreParams { cell: 44, chance: 0.22, gold_share: 0.34, keep_clear: 30.0 }),
            ore_overrides: Vec::new(),
            start_forests: Vec::new(),
            ore_cache: None,
            features: w.terrain_features,
            arch_cache: None,
        };
        if let crate::maps::MapChoice::Painted(m) = &config.map {
            terrain.biomes = Some(std::sync::Arc::new(w.fit(m)));
            terrain.rivers.clear();
        }
        terrain
    }

    /// For a world handed over whole (`replica::ProvidedWorld`): only its bounds are needed;
    /// the keeps come with it, and the terrain generator is never run.
    pub fn provided(config: &crate::maps::GameConfig) -> Self {
        let terrain = Self::base_terrain(config);
        Self { bounds: WorldBounds { half_chunks: config.world.half_chunks, height_chunks: 3 }, terrain, keep_sites: Vec::new() }
    }

    /// The world for a game's settings (size, river, map choice).
    pub fn for_config(config: &crate::maps::GameConfig) -> Self {
        let mut terrain = Self::base_terrain(config);
        let w = config.world;
        // A keep per player: one in the middle alone, or several on a ring.
        let keep_sites = keep_sites_for(&terrain, config);
        if keep_sites.len() > 1 {
            let flat = |c: IVec2| (c.x as f32, c.y as f32, 12.0);
            terrain.flat_area = Some(flat(keep_sites[0]));
            terrain.extra_flat = keep_sites[1..].iter().map(|&c| flat(c)).collect();
        }
        let bounds = WorldBounds { half_chunks: w.half_chunks, height_chunks: 3 };
        // Generation 5: every start has what it needs close by, whatever the map: iron and gold
        // within reach of the keep, and woods round it.
        if terrain.features >= 5 {
            for &k in &keep_sites {
                let r = START_RESOURCE_RADIUS;
                terrain.guarantee_ores((k.x - r, k.y - r), (k.x + r, k.y + r), 1, 1);
                terrain.start_forests.push((k.x as f32, k.y as f32, START_FOREST_RADIUS));
            }
        }
        // Every map gets enough iron and gold, painted or not.
        let (lo, hi) = (bounds.min_block(), bounds.max_block());
        terrain.guarantee_ores((lo.x + 2, lo.z + 2), (hi.x - 2, hi.z - 2), MIN_IRON_DEPOSITS, MIN_GOLD_DEPOSITS);
        terrain.cache_ore_nodes((lo.x, lo.z), (hi.x, hi.z));
        terrain.cache_arches((lo.x, lo.z), (hi.x, hi.z));
        Self { bounds, terrain, keep_sites }
    }

    /// Generate the world: terrain, caves and waterfalls, trees, and where the ore deposits are.
    fn generate(&self, blocks: &Blocks, palette: &TerrainPalette) -> (VoxelWorld, TerrainFeatures, Forest, OreDeposits, crate::markets::NeutralMarkets) {
        let mut world = VoxelWorld::new();
        let b = self.bounds;
        // Each footprint's columns are worked out once and shared by the chunks stacked on it.
        for cz in -b.half_chunks..b.half_chunks {
            for cx in -b.half_chunks..b.half_chunks {
                let columns = self.terrain.columns_for(IVec3::new(cx, 0, cz));
                for cy in 0..b.height_chunks {
                    let cp = IVec3::new(cx, cy, cz);
                    world.insert_chunk(cp, self.terrain.generate_chunk_with(cp, palette, &columns));
                }
            }
        }
        // Cave entrances and waterfalls cross chunk borders, so they go in afterwards (before
        // trees, which then don't grow in them).
        let (caves, falls) = if self.terrain.features > 0 {
            let clear = Some((0, 0, 40));
            // 0.4.0 worlds had ramps down into the caves; 0.5.0 opened them as hollows in slopes;
            // generation 4 has neither (its overhangs are real: caprock and arches).
            let caves = if self.terrain.features >= 4 {
                Vec::new()
            } else if self.terrain.features >= 2 {
                vs_voxel::features::place_overhangs(&mut world, &self.terrain, b.min_block(), b.max_block(), clear)
            } else {
                vs_voxel::features::place_cave_entrances(&mut world, &self.terrain, b.min_block(), b.max_block(), clear)
            };
            (caves, vs_voxel::features::place_waterfalls(&mut world, &self.terrain, blocks.water, b.min_block(), b.max_block(), clear))
        } else {
            (Vec::new(), Vec::new())
        };
        log::info!("{} cave entrances, {} waterfalls", caves.len(), falls.len());
        // Neutral markets out in the wilds (generation 4 worlds; before trees, which then grow round them).
        let markets = if self.terrain.features >= 4 && self.terrain.biomes.is_none() {
            crate::markets::place_markets(&mut world, &self.terrain, &b, blocks)
        } else {
            Default::default()
        };
        let trees = place_trees(
            &mut world,
            &self.terrain,
            &TreeParams {
                log: blocks.log,
                leaves: blocks.leaves,
                soil: blocks.grass,
                clear_area: Some((0, 0, 16)),
                // Generation 5 worlds grow pines, birches and autumn trees as well as oaks.
                variety: (self.terrain.features >= 5).then_some(vs_voxel::features::TreeVariety {
                    birch_log: blocks.birch_log,
                    pine_leaves: blocks.pine_leaves,
                    birch_leaves: blocks.birch_leaves,
                    autumn_leaves: blocks.autumn_leaves,
                }),
            },
            b.min_block(),
            b.max_block(),
        );
        // Generation edits are not gameplay edits.
        world.take_edits();
        log::info!("Generated {} chunks, {} trees", b.half_chunks * b.half_chunks * 4 * b.height_chunks, trees.len());
        let (lo, hi) = (b.min_block(), b.max_block());
        let deposits = self
            .terrain
            .ore_nodes_in((lo.x + 2, lo.z + 2), (hi.x - 2, hi.z - 2))
            .into_iter()
            .map(|n| OreDeposit {
                center: IVec3::new(n.x, self.terrain.column(n.x, n.z).height, n.z),
                radius: n.radius,
                gold: n.kind == OreKind::Gold,
            })
            .collect();
        (world, TerrainFeatures { cave_entrances: caves, waterfalls: falls }, Forest { trees }, OreDeposits(deposits), markets)
    }
}

impl Default for WorldPlugin {
    fn default() -> Self {
        Self::for_config(&crate::maps::GameConfig::default())
    }
}

impl Plugin for WorldPlugin {
    fn build(&self, app: &mut App) {
        let mut reg = BlockRegistry::new();
        // Colours are sRGB, as picked in a colour picker.
        const DIRT: [f32; 3] = [0.55, 0.40, 0.25];
        let mut def = |d: BlockDef| reg.register(d);
        let blocks = Blocks {
            grass: def(BlockDef::solid("grass", [0.44, 0.64, 0.29], 2).with_sides(DIRT)),
            dirt: def(BlockDef::solid("dirt", DIRT, 2)),
            stone: def(BlockDef::solid("stone", [0.56, 0.56, 0.58], 4)),
            sand: def(BlockDef::solid("sand", [0.89, 0.82, 0.58], 1)),
            iron_ore: def(BlockDef::solid("iron ore", [0.68, 0.50, 0.42], 6)),
            gold_ore: def(BlockDef::solid("gold ore", [0.95, 0.78, 0.30], 6)),
            log: def(BlockDef::solid("log", [0.45, 0.32, 0.19], 3).with_surface(Surface::Bark)),
            wall: def(BlockDef::solid("stone wall", [0.80, 0.77, 0.70], 10).with_surface(Surface::Framed)),
            keep: def(BlockDef::solid("keep", [0.72, 0.70, 0.78], 0)),
            turret_base: def(BlockDef::solid("turret base", [0.45, 0.43, 0.50], 8)),
            planks: def(BlockDef::solid("planks", [0.74, 0.56, 0.34], 4).with_surface(Surface::Planks)),
            beam: def(BlockDef::solid("beam", [0.44, 0.30, 0.18], 4)),
            // Half-height slabs (drawn by `draw.rs`, not meshed): units walk over them.
            crop_bed: def(BlockDef { solid: false, opaque: false, ..BlockDef::solid("crop bed", [0.42, 0.29, 0.17], 2) }),
            // Drawn as swinging panels (draw.rs), not as cubes: solid but not opaque.
            door: def(BlockDef { opaque: false, ..BlockDef::solid("door", [0.50, 0.33, 0.20], 7) }),
            water: def(BlockDef::liquid("water", [0.22, 0.52, 0.82])),
            // Foliage is drawn but not solid: units walk under canopies (keeps forests navigable).
            leaves: def(BlockDef { solid: false, ..BlockDef::solid("leaves", [0.28, 0.58, 0.23], 1) }),
            // New blocks go last: saves store block ids, so existing ids must never shift.
            copper: def(BlockDef::solid("copper", [0.80, 0.50, 0.30], 0)),
            // A little lighter than source water, so you can see where it runs.
            flowing: std::array::from_fn(|_| def(BlockDef::liquid("flowing water", [0.32, 0.62, 0.88]))),
            gravel: def(BlockDef::solid("gravel", [0.55, 0.53, 0.50], 1)),
            clay: def(BlockDef::solid("clay", [0.62, 0.55, 0.50], 2)),
            snow: def(BlockDef::solid("snow", [0.94, 0.96, 0.98], 1).with_sides([0.80, 0.83, 0.88])),
            slate: def(BlockDef::solid("slate", [0.36, 0.38, 0.42], 5)),
            granite: def(BlockDef::solid("granite", [0.66, 0.54, 0.50], 5)),
            mossy_stone: def(BlockDef::solid("mossy stone", [0.45, 0.56, 0.38], 4).with_sides([0.52, 0.55, 0.50])),
            sandstone: def(BlockDef::solid("sandstone", [0.84, 0.74, 0.52], 3)),
            stone_bricks: def(BlockDef::solid("stone bricks", [0.62, 0.60, 0.58], 10).with_surface(Surface::Bricks)),
            cobblestone: def(BlockDef::solid("cobblestone", [0.55, 0.54, 0.53], 9).with_surface(Surface::Cobbles)),
            stone_tiles: def(BlockDef::solid("stone tiles", [0.72, 0.70, 0.66], 9).with_surface(Surface::Tiles)),
            dark_bricks: def(BlockDef::solid("dark bricks", [0.36, 0.35, 0.39], 11).with_surface(Surface::Bricks)),
            sandstone_bricks: def(BlockDef::solid("sandstone bricks", [0.87, 0.76, 0.55], 8).with_surface(Surface::Bricks)),
            mossy_bricks: def(BlockDef::solid("mossy bricks", [0.47, 0.57, 0.41], 9).with_sides([0.55, 0.60, 0.50]).with_surface(Surface::Bricks)),
            dark_planks: def(BlockDef::solid("dark planks", [0.43, 0.30, 0.20], 4).with_surface(Surface::Planks)),
            birch_planks: def(BlockDef::solid("birch planks", [0.89, 0.79, 0.61], 4).with_surface(Surface::Planks)),
            log_wall: def(BlockDef::solid("log wall", [0.69, 0.53, 0.35], 5).with_sides([0.47, 0.34, 0.21]).with_surface(Surface::Bark)),
            roof_tiles: def(BlockDef::solid("roof tiles", [0.74, 0.26, 0.19], 6).with_sides([0.60, 0.22, 0.17]).with_surface(Surface::Bricks)),
            pallet: def(BlockDef { solid: false, opaque: false, ..BlockDef::solid("pallet", [0.70, 0.53, 0.33], 2) }),
            lamp: def(BlockDef::solid("lamp", [1.0, 0.88, 0.52], 2).with_surface(Surface::Framed)),
            red_rock: def(BlockDef::solid("red rock", [0.72, 0.38, 0.27], 5)),
            ochre: def(BlockDef::solid("ochre rock", [0.82, 0.60, 0.33], 4)),
            birch_log: def(BlockDef::solid("birch log", [0.84, 0.82, 0.76], 3).with_surface(Surface::Bark)),
            pine_leaves: def(BlockDef { solid: false, ..BlockDef::solid("pine needles", [0.15, 0.40, 0.25], 1) }),
            birch_leaves: def(BlockDef { solid: false, ..BlockDef::solid("birch leaves", [0.55, 0.72, 0.28], 1) }),
            autumn_leaves: def(BlockDef { solid: false, ..BlockDef::solid("autumn leaves", [0.85, 0.46, 0.14], 1) }),
            // (Not solid, not drawn as a cube: `draw_ladders` draws rails and rungs.)
            ladder: def(BlockDef { solid: false, opaque: false, climbable: true, ..BlockDef::solid("ladder", [0.55, 0.38, 0.20], 2) }),
            ladders: ["ladder +x", "ladder -x", "ladder +z", "ladder -z"]
                .map(|name| def(BlockDef { solid: false, opaque: false, climbable: true, ..BlockDef::solid(name, [0.55, 0.38, 0.20], 2) })),
        };
        let palette = TerrainPalette {
            stone: blocks.stone,
            dirt: blocks.dirt,
            grass: blocks.grass,
            sand: blocks.sand,
            water: blocks.water,
            iron_ore: blocks.iron_ore,
            gold_ore: blocks.gold_ore,
            variety: Some(vs_voxel::terrain::VarietyPalette {
                gravel: blocks.gravel,
                clay: blocks.clay,
                snow: blocks.snow,
                slate: blocks.slate,
                granite: blocks.granite,
                mossy_stone: blocks.mossy_stone,
                sandstone: blocks.sandstone,
                red_rock: blocks.red_rock,
                ochre: blocks.ochre,
            }),
        };
        let b = self.bounds;
        // A mirror of a game simulated elsewhere gets that game's world instead of generating
        // it again (see `replica::build_mirror`).
        let (world, features, forest, deposits, markets) = match app.world.remove_resource::<crate::replica::ProvidedWorld>() {
            Some(p) => p.into_parts(),
            None => self.generate(&blocks, &palette),
        };
        app.world.insert_resource(features);
        app.world.insert_resource(reg);
        app.world.insert_resource(blocks);
        app.world.insert_resource(b);
        app.world.insert_resource(world);
        app.world.insert_resource(deposits);
        app.world.insert_resource(markets);
        app.world.insert_resource(KeepSites(self.keep_sites.clone()));
        app.world.insert_resource(forest);
        // Same quads as the classic GreedyMesher (tests/meshing.rs checks), several times faster.
        app.world.insert_resource(ActiveMesher(Box::new(BinaryGreedyMesher)));
        app.world.insert_resource(ChunkMeshes::default());
        app.world.init_resource::<RenderQueue>();
        {
            let mut rq = app.world.resource_mut::<RenderQueue>();
            rq.sky_color = [0.62, 0.80, 0.98];
            rq.camera.far = 900.0;
        }

        app.world.init_resource::<IncomingMeshes>();
        app.frame.add_systems((remesh_dirty_chunks, upload_incoming_meshes, draw_chunks).chain().in_set(FrameSet::Draw));
    }
}

/// Meshes the chunks that changed, nearest to a focus point first. The drawing side's job: done
/// by the page itself when it runs the game, or by the simulation worker, which sends the
/// meshes over (see `replica::FromSim::Meshes`) so the page's frames stay free.
#[derive(Default)]
pub struct ChunkRemesher {
    /// Chunks to mesh, farthest first (so the nearest pops off the end).
    pending: Vec<ChunkPos>,
    queued: std::collections::HashSet<ChunkPos>,
    quads: Vec<Quad>,
    focus: Vec3,
    /// New chunks came in or the focus moved since the last sort.
    unsorted: bool,
}

impl ChunkRemesher {
    /// Pick up the chunks edited since last time.
    pub fn collect(&mut self, world: &mut VoxelWorld) {
        for cp in world.take_dirty_chunks() {
            if self.queued.insert(cp) {
                self.pending.push(cp);
                self.unsorted = true;
            }
        }
    }

    /// Mesh what's near `focus` first (re-sorting only when it moves a fair way).
    pub fn set_focus(&mut self, focus: Vec3) {
        if self.focus.distance_squared(focus) > 8.0 * 8.0 {
            self.focus = focus;
            self.unsorted = true;
        }
    }

    pub fn is_idle(&self) -> bool {
        self.pending.is_empty()
    }

    /// Mesh the nearest waiting chunk: its position and mesh (`None`: nothing visible, so no
    /// mesh). `None` when nothing is waiting.
    pub fn next(&mut self, world: &VoxelWorld, registry: &BlockRegistry, mesher: &dyn Mesher) -> Option<(ChunkPos, Option<vs_render::MeshData>)> {
        if self.unsorted {
            let focus = self.focus;
            let dist = |cp: &ChunkPos| (chunk_origin(*cp).as_vec3() + Vec3::splat(16.0) - focus).length_squared();
            self.pending.sort_by(|a, b| dist(b).total_cmp(&dist(a)));
            self.unsorted = false;
        }
        let cp = self.pending.pop()?;
        self.queued.remove(&cp);
        let volume = PaddedChunk::new(world, registry, cp);
        self.quads.clear();
        mesher.mesh(&volume, &mut self.quads);
        // Nothing visible (all air, or buried): no mesh, no draw call.
        let mesh = (!self.quads.is_empty()).then(|| quads_to_mesh(&self.quads, registry));
        Some((cp, mesh))
    }
}

/// Meshes made elsewhere (the simulation worker), waiting to be uploaded.
#[derive(Resource, Default)]
pub struct IncomingMeshes(pub Vec<(ChunkPos, Option<vs_render::MeshData>)>);

fn remesh_dirty_chunks(
    mut world: ResMut<VoxelWorld>,
    registry: Res<BlockRegistry>,
    mesher: Res<ActiveMesher>,
    mut meshes: ResMut<ChunkMeshes>,
    mut rq: ResMut<RenderQueue>,
    mirror: Option<Res<crate::replica::MirrorApp>>,
    mut remesher: Local<ChunkRemesher>,
) {
    // A mirror's meshes come from the simulation worker (`upload_incoming_meshes`).
    if mirror.is_some() {
        world.take_dirty_chunks();
        return;
    }
    remesher.collect(&mut world);
    remesher.set_focus(rq.shadow_focus);
    for _ in 0..REMESH_BUDGET {
        let Some((cp, mesh)) = remesher.next(&world, &registry, mesher.0.as_ref()) else { break };
        put_mesh(&mut meshes, &mut rq, cp, mesh);
    }
}

/// Upload the meshes the simulation worker sent.
fn upload_incoming_meshes(mut incoming: ResMut<IncomingMeshes>, mut meshes: ResMut<ChunkMeshes>, mut rq: ResMut<RenderQueue>) {
    for (cp, mesh) in incoming.0.drain(..) {
        put_mesh(&mut meshes, &mut rq, cp, mesh);
    }
}

fn put_mesh(meshes: &mut ChunkMeshes, rq: &mut RenderQueue, cp: ChunkPos, mesh: Option<vs_render::MeshData>) {
    match mesh {
        Some(data) => {
            let id = *meshes.0.entry(cp).or_insert_with(|| rq.alloc_mesh());
            rq.upload(id, data);
        }
        None => {
            if let Some(id) = meshes.0.remove(&cp) {
                rq.remove(id);
            }
        }
    }
}

/// Draw the chunks the camera can see. Chunks just outside the view are kept (by widening the
/// test box) so their shadows still fall into it.
fn draw_chunks(meshes: Res<ChunkMeshes>, input: Res<vs_core::Input>, mut rq: ResMut<RenderQueue>) {
    let aspect = if input.viewport.y > 0.0 { input.viewport.x / input.viewport.y } else { 16.0 / 9.0 };
    let frustum = Frustum::from_view_proj(rq.camera.view_proj(aspect));
    const MARGIN: f32 = 12.0;
    for (&cp, &id) in &meshes.0 {
        let origin = chunk_origin(cp).as_vec3();
        let size = vs_voxel::CHUNK_SIZE as f32;
        if frustum.intersects_aabb(origin - Vec3::splat(MARGIN), origin + Vec3::splat(size + MARGIN)) {
            rq.draw(id, Instance::new(Mat4::from_translation(origin), [1.0; 4]));
        }
    }
}

/// The main river plus `extra_rivers` more, placed from the world size: an east-west river
/// south of the keep and a north-south one to the west (each crossing the others, so boats can
/// get between them), then one more north-east.
fn rivers(w: &crate::maps::WorldSettings) -> Vec<RiverParams> {
    let half = w.extent() / 2.0;
    let main = RiverParams {
        x_offset: w.river_x,
        amplitude: w.river_amplitude,
        wavelength: w.river_wavelength,
        half_width: w.river_half_width,
        islands: w.river_islands,
        along_x: false,
        salt: 0,
    };
    let extra = [
        RiverParams { x_offset: -half * 0.42, amplitude: half * 0.08, wavelength: half * 1.1, half_width: 7.0, islands: true, along_x: true, salt: 0x51 },
        RiverParams { x_offset: -half * 0.55, amplitude: half * 0.07, wavelength: half * 0.95, half_width: 6.0, islands: false, along_x: false, salt: 0x92 },
        RiverParams { x_offset: half * 0.6, amplitude: half * 0.07, wavelength: half * 1.3, half_width: 6.0, islands: true, along_x: true, salt: 0xC3 },
    ];
    std::iter::once(main).chain(extra.into_iter().take(w.extra_rivers as usize)).collect()
}

/// Where each player's keep goes (x, z), in player order (see [`keep_sites`]).
#[derive(Resource, Debug, Clone, PartialEq)]
pub struct KeepSites(pub Vec<IVec2>);

/// Keep sites for `players`: the middle of the map for one; otherwise evenly round a ring at a
/// little over half the way to the edge (the first due east, then on round), each nudged to the
/// nearest dry, fairly level ground clear of rivers, lakes and mesas.
/// The terrain sampled every 4 blocks across the map, once, for weighing start sites.
struct StartGrid {
    half: i32,
    n: i32,
    /// Dry land (not river, above the water).
    land: Vec<bool>,
    /// Good to build on: dry land that isn't beach, a cliff band or under a ledge.
    firm: Vec<bool>,
    height: Vec<i32>,
}

impl StartGrid {
    const STEP: i32 = 4;

    fn new(terrain: &TerrainGen, half: i32) -> Self {
        let n = half * 2 / Self::STEP + 1;
        let mut g = StartGrid { half, n, land: Vec::with_capacity((n * n) as usize), firm: Vec::with_capacity((n * n) as usize), height: Vec::with_capacity((n * n) as usize) };
        for gz in 0..n {
            for gx in 0..n {
                let col = terrain.column(-half + gx * Self::STEP, -half + gz * Self::STEP);
                let land = !col.river && col.height > terrain.water_level;
                g.land.push(land);
                g.firm.push(land && !col.beach && col.band.is_none());
                g.height.push(col.height);
            }
        }
        g
    }

    /// Index of the sample at block (x, z), if it's on the grid and the map.
    fn at(&self, x: i32, z: i32) -> Option<usize> {
        let (gx, gz) = ((x + self.half).div_euclid(Self::STEP), (z + self.half).div_euclid(Self::STEP));
        ((0..self.n).contains(&gx) && (0..self.n).contains(&gz)).then(|| (gz * self.n + gx) as usize)
    }

    /// Firm, fairly level ground for 20 blocks round `c`.
    fn level(&self, c: IVec2) -> bool {
        let (mut lo, mut hi) = (i32::MAX, i32::MIN);
        for dz in -5..=5 {
            for dx in -5..=5 {
                let Some(i) = self.at(c.x + dx * Self::STEP, c.y + dz * Self::STEP) else { return false };
                if !self.firm[i] {
                    return false;
                }
                lo = lo.min(self.height[i]);
                hi = hi.max(self.height[i]);
            }
        }
        hi - lo <= 10
    }

    /// Land samples that can be walked to from `c` within [`START_LAND_RADIUS`], up to `cap`.
    fn reachable_land(&self, c: IVec2, cap: usize) -> usize {
        let r = START_LAND_RADIUS / Self::STEP;
        let land = |dx: i32, dz: i32| self.at(c.x + dx * Self::STEP, c.y + dz * Self::STEP).is_some_and(|i| self.land[i]);
        if !land(0, 0) {
            return 0;
        }
        let mut seen = std::collections::BTreeSet::from([(0, 0)]);
        let mut todo = vec![(0, 0)];
        while let Some((x, z)) = todo.pop() {
            if seen.len() >= cap {
                break;
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let n = (x + dx, z + dz);
                if n.0 * n.0 + n.1 * n.1 <= r * r && !seen.contains(&n) && land(n.0, n.1) {
                    seen.insert(n);
                    todo.push(n);
                }
            }
        }
        seen.len().min(cap)
    }
}

/// Keep sites for a generation 5 match: each player on level, dry ground with enough land round
/// it that can be walked to (an island big enough to build on, on a map of islands), as near
/// their ideal spot on the ring as that allows, and well apart from each other. A player for
/// whom no such place is found falls back to the plain ring placement.
fn fair_keep_sites(terrain: &TerrainGen, w: &crate::maps::WorldSettings, players: usize) -> Vec<IVec2> {
    fair_keep_sites_with(terrain, w, players, &[])
}

/// [`fair_keep_sites`], where some players picked a spot (`picks`, by player number): theirs is
/// the best place within reach of it (the spot itself if nothing better), and the others are
/// placed round the picks.
fn fair_keep_sites_with(terrain: &TerrainGen, w: &crate::maps::WorldSettings, players: usize, picks: &[Option<IVec2>]) -> Vec<IVec2> {
    let half = (w.half_chunks * vs_voxel::CHUNK_SIZE) as i32;
    let ring = half as f32 * 0.55;
    let min_apart = (std::f32::consts::TAU * ring / players as f32 * 0.6).max(120.0);
    // The terrain sampled once (every 4 blocks), then every candidate on a coarse grid, inside the
    // map, with its land (capped).
    // Sampled from a copy with the deposit and rock-bridge caches built: the same answers as
    // the terrain as it is now (the caches only remember what it would work out), ~100× faster.
    let mut cached = terrain.clone();
    cached.cache_ore_nodes((-half, -half), (half, half));
    cached.cache_arches((-half, -half), (half, half));
    let terrain = &cached;
    let grid = StartGrid::new(terrain, half);
    let margin = START_LAND_RADIUS + 8;
    let mut candidates: Vec<(IVec2, usize)> = Vec::new();
    for z in (-half + margin..=half - margin).step_by(24) {
        for x in (-half + margin..=half - margin).step_by(24) {
            let c = IVec2::new(x, z);
            if grid.level(c) {
                let land = grid.reachable_land(c, MAX_START_LAND);
                if land >= MIN_START_LAND {
                    candidates.push((c, land));
                }
            }
        }
    }
    let fallback = keep_sites_on_ring(terrain, w, players);
    let mut chosen: Vec<Option<IVec2>> = vec![None; players];
    // Picked spots first (in player order): the nearest good place to each, apart from the
    // picks already placed.
    for i in 0..players {
        let Some(spot) = picks.get(i).copied().flatten() else { continue };
        let taken: Vec<IVec2> = chosen.iter().flatten().copied().collect();
        // (The nearest good place, however far: a pick in the sea lands on the nearest shore
        // that will do.)
        let near = candidates
            .iter()
            .filter(|(c, _)| taken.iter().all(|s| s.as_vec2().distance(c.as_vec2()) >= min_apart * 0.5))
            .min_by(|a, b| a.0.as_vec2().distance(spot.as_vec2()).total_cmp(&b.0.as_vec2().distance(spot.as_vec2())).then(a.0.x.cmp(&b.0.x)).then(a.0.y.cmp(&b.0.y)))
            .map(|(c, _)| *c);
        // A good place within reach wins; failing that the spot itself if it's dry and not on
        // top of another pick; failing that the nearest good place anywhere.
        let dry = !terrain.column(spot.x, spot.y).river && terrain.column(spot.x, spot.y).height > terrain.water_level;
        let spot_ok = dry && taken.iter().all(|s| s.as_vec2().distance(spot.as_vec2()) >= min_apart * 0.5);
        chosen[i] = match near {
            Some(c) if c.as_vec2().distance(spot.as_vec2()) <= PICK_REACH => Some(c),
            _ if spot_ok => Some(spot),
            other => other,
        };
    }
    // Everyone else: the best place near their spot on the ring, apart from everyone placed.
    for i in 0..players {
        if chosen[i].is_some() {
            continue;
        }
        let a = i as f32 * std::f32::consts::TAU / players as f32;
        let ideal = vs_core::glam::Vec2::new(vs_core::dmath::cos(a) * ring, vs_core::dmath::sin(a) * ring);
        let taken: Vec<IVec2> = chosen.iter().flatten().copied().collect();
        // The best place: lots of land (up to the cap), near the ideal spot, apart from the rest.
        let pick = candidates
            .iter()
            .filter(|(c, _)| taken.iter().all(|s| s.as_vec2().distance(c.as_vec2()) >= min_apart))
            .map(|&(c, land)| {
                let off = c.as_vec2().distance(ideal);
                (c, land as f32 - off * 0.8)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.x.cmp(&a.0.x)).then(b.0.y.cmp(&a.0.y)))
            .map(|(c, _)| c);
        chosen[i] = Some(pick.unwrap_or(fallback[i]));
    }
    chosen.into_iter().enumerate().map(|(i, c)| c.unwrap_or(fallback[i])).collect()
}

/// How far from a picked start spot (blocks) the keep may be moved to better ground.
pub const PICK_REACH: f32 = 60.0;

/// How far round a starting keep (blocks) generation 5 makes sure of iron and gold.
pub const START_RESOURCE_RADIUS: i32 = 60;
/// How far the woods round a starting keep reach (blocks).
pub const START_FOREST_RADIUS: f32 = 44.0;
/// Land a start must have within [`START_LAND_RADIUS`] that can be walked to from the keep
/// (counted in 4×4 cells), at least …
pub const MIN_START_LAND: usize = 280;
/// … and counting no more than this, so a start on a continent isn't worth more than one on a
/// good island.
pub const MAX_START_LAND: usize = 600;
pub const START_LAND_RADIUS: i32 = 64;

/// Keep sites for a game: as [`keep_sites`], with generation 5's start choices (spots players
/// picked, each moved to the nearest good ground, and the rest dealt out fairly round them) and
/// shuffle.
pub fn keep_sites_for(terrain: &TerrainGen, config: &crate::maps::GameConfig) -> Vec<IVec2> {
    let players = crate::players::count_in(config);
    let w = &config.world;
    if players <= 1 || terrain.features < 5 {
        return keep_sites(terrain, w, players);
    }
    let picks: Vec<Option<IVec2>> = (0..players).map(|i| config.starts.get(i).copied().flatten().map(|[x, z]| IVec2::new(x, z))).collect();
    let mut sites = fair_keep_sites_with(terrain, w, players, &picks);
    if config.start_seed != 0 && picks.iter().all(Option::is_none) {
        // Deal the sites out in a shuffled order (Fisher-Yates on a xorshift of the seed).
        let mut r = config.start_seed | 1;
        for i in (1..sites.len()).rev() {
            r ^= r << 13;
            r ^= r >> 17;
            r ^= r << 5;
            sites.swap(i, r as usize % (i + 1));
        }
    }
    sites
}

pub fn keep_sites(terrain: &TerrainGen, w: &crate::maps::WorldSettings, players: usize) -> Vec<IVec2> {
    if players <= 1 {
        return vec![IVec2::ZERO];
    }
    if terrain.features >= 5 {
        return fair_keep_sites(terrain, w, players);
    }
    keep_sites_on_ring(terrain, w, players)
}

/// Keep sites as generations before 5 placed them: evenly round a ring, each nudged to the
/// nearest dry, level ground.
fn keep_sites_on_ring(terrain: &TerrainGen, w: &crate::maps::WorldSettings, players: usize) -> Vec<IVec2> {
    let half = (w.half_chunks * vs_voxel::CHUNK_SIZE) as f32;
    let ring = half * 0.55;
    // Is the ground round (x, z) good for a keep and its first buildings?
    let good = |c: IVec2| {
        let (mut lo, mut hi) = (i32::MAX, i32::MIN);
        for dz in (-28..=28).step_by(4) {
            for dx in (-28..=28).step_by(4) {
                let col = terrain.column(c.x + dx, c.y + dz);
                if col.river || col.beach || col.strata || col.band.is_some() || col.height <= terrain.water_level {
                    return false;
                }
                lo = lo.min(col.height);
                hi = hi.max(col.height);
            }
        }
        hi - lo <= 8
    };
    (0..players)
        .map(|i| {
            let a = i as f32 * std::f32::consts::TAU / players as f32;
            let nominal = IVec2::new((vs_core::dmath::cos(a) * ring) as i32, (vs_core::dmath::sin(a) * ring) as i32);
            // Spiral out from the ideal spot in 8-block steps; failing everything, the spot itself.
            (0..=12)
                .flat_map(|r| {
                    let r = r * 8;
                    (-r..=r).step_by(8).flat_map(move |dz| (-r..=r).step_by(8).map(move |dx| IVec2::new(dx, dz))).filter(move |d| d.x.abs().max(d.y.abs()) == r)
                })
                .map(|d| nominal + d)
                .find(|&c| good(c))
                .unwrap_or(nominal)
        })
        .collect()
}
