use bytemuck::{Pod, Zeroable};
use vs_core::bevy_ecs::prelude::*;
use vs_core::glam::{Mat4, Vec3};

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    /// Unit normal in xyz (snorm8), w = ambient occlusion 0..127.
    pub normal_ao: [i8; 4],
    /// Linear RGBA colour (unorm8).
    pub color: [u8; 4],
}

#[derive(Debug, Clone, Default)]
pub struct MeshData {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

impl MeshData {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Unit cube centred on the origin, handy for placeholders.
    pub fn cube(color: [u8; 4]) -> Self {
        let mut m = MeshData::default();
        let faces: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
            ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
        ];
        for (n, u, v) in faces {
            let (n, u, v) = (Vec3::from(n), Vec3::from(u), Vec3::from(v));
            let base = m.vertices.len() as u32;
            for (su, sv) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let p = (n + u * su + v * sv) * 0.5;
                m.vertices.push(Vertex {
                    position: p.into(),
                    normal_ao: [(n.x * 127.0) as i8, (n.y * 127.0) as i8, (n.z * 127.0) as i8, 127],
                    color,
                });
            }
            m.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        m
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct Instance {
    pub model: [[f32; 4]; 4],
    /// Multiplied with the vertex colour.
    pub tint: [f32; 4],
}

impl Instance {
    pub fn new(model: Mat4, tint: [f32; 4]) -> Self {
        Self { model: model.to_cols_array_2d(), tint }
    }

    pub const IDENTITY: Instance = Instance {
        model: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]],
        tint: [1.0; 4],
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshId(pub u32);

#[derive(Debug, Clone, Copy)]
pub struct Camera {
    pub position: Vec3,
    pub forward: Vec3,
    pub fov_y_radians: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self { position: Vec3::ZERO, forward: Vec3::NEG_Z, fov_y_radians: 70f32.to_radians(), near: 0.1, far: 600.0 }
    }
}

impl Camera {
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        use vs_core::glam::camera::rh;
        let view = rh::view::look_to_mat4(self.position, self.forward, Vec3::Y);
        // DirectX convention = depth 0..1, which is what WebGPU uses.
        let proj = rh::proj::directx::perspective(self.fov_y_radians, aspect, self.near, self.far);
        proj * view
    }
}

pub enum MeshOp {
    Upload(MeshId, MeshData),
    Remove(MeshId),
}

/// The only thing gameplay code touches. Filled during the frame, drained by the renderer.
#[derive(Resource, Default)]
pub struct RenderQueue {
    next_id: u32,
    pub(crate) mesh_ops: Vec<MeshOp>,
    pub(crate) draws: Vec<(MeshId, Instance)>,
    pub camera: Camera,
    pub sky_color: [f32; 3],
}

impl RenderQueue {
    /// Reserve an id. Upload data to it before drawing it.
    pub fn alloc_mesh(&mut self) -> MeshId {
        self.next_id += 1;
        MeshId(self.next_id)
    }

    /// Upload or replace the data behind `id`.
    pub fn upload(&mut self, id: MeshId, data: MeshData) {
        self.mesh_ops.push(MeshOp::Upload(id, data));
    }

    pub fn remove(&mut self, id: MeshId) {
        self.mesh_ops.push(MeshOp::Remove(id));
    }

    /// Draw `mesh` once this frame. Draw requests are cleared after every frame.
    pub fn draw(&mut self, mesh: MeshId, instance: Instance) {
        self.draws.push((mesh, instance));
    }
}
