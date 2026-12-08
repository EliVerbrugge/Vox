//! Chunk meshes: meshing the chunks that changed (on the page, or in the simulation worker,
//! which sends them over) and drawing those the camera can see. Presentation only.

use std::collections::HashMap;

use bevy_ecs::prelude::*;
use vs_core::glam::{Mat4, Vec3};
use vs_core::{App, Plugin};
use vs_mesh::{BinaryGreedyMesher, Mesher, Quad};
use vs_render::{Frustum, Instance, MeshId, RenderQueue};
use vs_voxel::chunk::chunk_origin;
use vs_voxel::{BlockRegistry, ChunkPos, VoxelWorld};
use vs_voxel_adapters::{PaddedChunk, quads_to_mesh};

use crate::FrameSet;

/// The meshing algorithm in use. Swap it at runtime to compare implementations.
#[derive(Resource)]
pub struct ActiveMesher(pub Box<dyn Mesher + Send + Sync>);

#[derive(Resource, Default)]
struct ChunkMeshes(HashMap<ChunkPos, MeshId>);

/// Max chunks re-meshed per frame; spreads big edits/initial load over several frames.
const REMESH_BUDGET: usize = 16;

/// Meshes and draws the world's chunks.
pub struct ChunksPlugin;

impl Plugin for ChunksPlugin {
    fn build(&self, app: &mut App) {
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
    let _profile = vs_core::profile::scope("page: remesh_dirty_chunks");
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
    let _profile = vs_core::profile::scope("page: upload_incoming_meshes");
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
/// test box) so their shadows still fall into it, while there are shadows.
fn draw_chunks(meshes: Res<ChunkMeshes>, input: Res<vs_core::Input>, mut rq: ResMut<RenderQueue>) {
    let _profile = vs_core::profile::scope("page: draw_chunks");
    let aspect = if input.viewport.y > 0.0 { input.viewport.x / input.viewport.y } else { 16.0 / 9.0 };
    let frustum = Frustum::from_view_proj(rq.camera.view_proj(aspect));
    // (Without shadows, only what's on screen: a chunk is a 32-block cube, and the margin
    // brought in a ring of them, nearly half the triangles of a frame.)
    let margin = if rq.no_shadows { 0.5 } else { 12.0 };
    for (&cp, &id) in &meshes.0 {
        let origin = chunk_origin(cp).as_vec3();
        let size = vs_voxel::CHUNK_SIZE as f32;
        if frustum.intersects_aabb(origin - Vec3::splat(margin), origin + Vec3::splat(size + margin)) {
            rq.draw(id, Instance::new(Mat4::from_translation(origin), [1.0; 4]));
        }
    }
}

