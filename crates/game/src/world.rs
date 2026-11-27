use std::collections::HashMap;

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec3, Mat4};
use vs_core::{App, Plugin};
use vs_mesh::{GreedyMesher, Mesher, Quad};
use vs_render::{Instance, MeshId, RenderQueue};
use vs_voxel::chunk::chunk_origin;
use vs_voxel::terrain::{TerrainGen, TerrainPalette};
use vs_voxel::{BlockDef, BlockId, BlockRegistry, ChunkPos, VoxelWorld};
use vs_voxel_adapters::{PaddedChunk, quads_to_mesh};

/// Ids of the blocks gameplay refers to by name.
#[derive(Resource, Debug, Clone, Copy)]
pub struct Blocks {
    pub grass: BlockId,
    pub dirt: BlockId,
    pub stone: BlockId,
    pub sand: BlockId,
    pub planks: BlockId,
    pub brick: BlockId,
    pub core: BlockId,
}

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

/// The meshing algorithm in use. Swap it at runtime to compare implementations.
#[derive(Resource)]
pub struct ActiveMesher(pub Box<dyn Mesher + Send + Sync>);

#[derive(Resource, Default)]
struct ChunkMeshes(HashMap<ChunkPos, MeshId>);

/// Max chunks re-meshed per frame; spreads big edits/initial load over several frames.
const REMESH_BUDGET: usize = 12;

pub struct WorldPlugin {
    pub bounds: WorldBounds,
    pub terrain: TerrainGen,
}

impl Default for WorldPlugin {
    fn default() -> Self {
        Self {
            bounds: WorldBounds { half_chunks: 4, height_chunks: 2 },
            terrain: TerrainGen { seed: 1337, base_height: 20.0, amplitude: 14.0 },
        }
    }
}

impl Plugin for WorldPlugin {
    fn build(&self, app: &mut App) {
        let mut reg = BlockRegistry::new();
        let mut block = |name, color, hardness| reg.register(BlockDef { name, solid: true, color, hardness });
        let blocks = Blocks {
            grass: block("grass", [0.30, 0.55, 0.20], 2),
            dirt: block("dirt", [0.42, 0.29, 0.18], 2),
            stone: block("stone", [0.48, 0.48, 0.50], 5),
            sand: block("sand", [0.82, 0.75, 0.52], 1),
            planks: block("planks", [0.66, 0.48, 0.28], 4),
            brick: block("brick", [0.62, 0.24, 0.20], 10),
            core: block("core", [0.25, 0.70, 0.95], 0),
        };

        let palette = TerrainPalette { stone: blocks.stone, dirt: blocks.dirt, grass: blocks.grass, sand: blocks.sand };
        let mut world = VoxelWorld::new();
        let b = self.bounds;
        for cy in 0..b.height_chunks {
            for cz in -b.half_chunks..b.half_chunks {
                for cx in -b.half_chunks..b.half_chunks {
                    let cp = IVec3::new(cx, cy, cz);
                    world.insert_chunk(cp, self.terrain.generate_chunk(cp, &palette));
                }
            }
        }

        app.world.insert_resource(reg);
        app.world.insert_resource(blocks);
        app.world.insert_resource(b);
        app.world.insert_resource(world);
        app.world.insert_resource(ActiveMesher(Box::new(GreedyMesher)));
        app.world.insert_resource(ChunkMeshes::default());
        app.world.init_resource::<RenderQueue>();
        app.world.resource_mut::<RenderQueue>().sky_color = [0.55, 0.72, 0.92];

        app.frame.add_systems((remesh_dirty_chunks, draw_chunks).chain());
    }
}

fn remesh_dirty_chunks(
    mut world: ResMut<VoxelWorld>,
    registry: Res<BlockRegistry>,
    mesher: Res<ActiveMesher>,
    mut meshes: ResMut<ChunkMeshes>,
    mut rq: ResMut<RenderQueue>,
    mut pending: Local<Vec<ChunkPos>>,
    mut quads: Local<Vec<Quad>>,
) {
    for cp in world.take_dirty_chunks() {
        if !pending.contains(&cp) {
            pending.push(cp);
        }
    }
    let n = pending.len().min(REMESH_BUDGET);
    for cp in pending.drain(..n).collect::<Vec<_>>() {
        let volume = PaddedChunk::new(&world, &registry, cp);
        quads.clear();
        mesher.0.mesh(&volume, &mut quads);
        let data = quads_to_mesh(&quads, &registry);
        let id = *meshes.0.entry(cp).or_insert_with(|| rq.alloc_mesh());
        rq.upload(id, data);
    }
}

fn draw_chunks(meshes: Res<ChunkMeshes>, mut rq: ResMut<RenderQueue>) {
    for (&cp, &id) in &meshes.0 {
        let origin = chunk_origin(cp).as_vec3();
        rq.draw(id, Instance::new(Mat4::from_translation(origin), [1.0; 4]));
    }
}
