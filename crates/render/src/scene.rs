use bytemuck::{Pod, Zeroable};
use vs_core::bevy_ecs::prelude::*;
use vs_core::glam::{Mat4, Vec3, Vec4};

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    /// Unit normal in xyz (snorm8), w = ambient occlusion 0..127.
    pub normal_ao: [i8; 4],
    /// Linear RGBA colour (unorm8).
    pub color: [u8; 4],
}

/// A procedural pattern drawn on a surface (a stand-in for textures). It travels in an opaque
/// vertex's alpha: 255 is plain, `255 - n` is pattern `n`. (Alpha below 230 means water.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Pattern {
    #[default]
    Plain = 0,
    Bricks = 1,
    Planks = 2,
    Tiles = 3,
    Cobbles = 4,
    Framed = 5,
    Bark = 6,
}

impl Pattern {
    /// The vertex alpha that selects this pattern.
    pub const fn alpha(self) -> u8 {
        255 - self as u8
    }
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
    /// rgb: sRGB colour multiplied with the vertex colour. a: strength of the per-block colour
    /// variation (1 for terrain, 0 for smooth objects like units).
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

/// The six planes of a camera's view volume, for skipping draws that can't be seen.
#[derive(Debug, Clone, Copy)]
pub struct Frustum {
    /// `(normal, d)`: a point `p` is inside when `normal · p + d >= 0` for every plane.
    planes: [Vec4; 6],
}

impl Frustum {
    /// From a view-projection matrix with WebGPU depth (0..1).
    pub fn from_view_proj(m: Mat4) -> Self {
        let (r0, r1, r2, r3) = (m.row(0), m.row(1), m.row(2), m.row(3));
        let planes = [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2].map(|p| p / p.truncate().length().max(1e-6));
        Self { planes }
    }

    /// Does the box `min..max` touch the view volume? (Conservative: may say yes for boxes
    /// just outside a corner, never no for a visible one.)
    pub fn intersects_aabb(&self, min: Vec3, max: Vec3) -> bool {
        self.planes.iter().all(|p| {
            let n = p.truncate();
            // The box corner furthest along the plane normal.
            let far = Vec3::new(if n.x >= 0.0 { max.x } else { min.x }, if n.y >= 0.0 { max.y } else { min.y }, if n.z >= 0.0 { max.z } else { min.z });
            n.dot(far) + p.w >= 0.0
        })
    }
}

pub enum MeshOp {
    Upload(MeshId, MeshData),
    Remove(MeshId),
}

/// Sun and ambient light. Colours are linear-light intensities (can exceed 1).
#[derive(Debug, Clone, Copy)]
pub struct Lighting {
    /// Direction the sunlight travels (from the sun toward the ground).
    pub sun_dir: Vec3,
    pub sun_color: [f32; 3],
    /// Ambient light from above and from the ground; normals blend between them.
    pub sky_ambient: [f32; 3],
    pub ground_ambient: [f32; 3],
    pub shadows: bool,
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            sun_dir: Vec3::new(-0.5, -0.8, -0.35).normalize(),
            sun_color: [1.38, 1.30, 1.14],
            sky_ambient: [0.46, 0.53, 0.68],
            ground_ambient: [0.30, 0.27, 0.22],
            shadows: true,
        }
    }
}

/// The only thing gameplay code touches. Filled during the frame, drained by the renderer.
///
/// Colours given here (sky, instance tints, vertex colours from `MeshData::cube`) are sRGB
/// as picked in a colour picker, except where noted.
#[derive(Resource, Default)]
pub struct RenderQueue {
    next_id: u32,
    pub(crate) mesh_ops: Vec<MeshOp>,
    pub(crate) draws: Vec<(MeshId, Instance)>,
    /// See-through draws (drawn after everything solid, without hiding what's behind).
    pub(crate) ghosts: Vec<(MeshId, Instance)>,
    pub camera: Camera,
    pub sky_color: [f32; 3],
    pub lighting: Lighting,
    /// Centre and radius of the area that gets sun shadows (usually around the camera focus).
    pub shadow_focus: Vec3,
    pub shadow_radius: f32,
    /// Seconds, for shader animation (water).
    pub time: f32,
    /// Point lights this frame (cleared after every frame; the nearest [`MAX_LIGHTS`] to the
    /// camera are used).
    pub(crate) lights: Vec<PointLight>,
    /// Cut away world geometry inside this (an x-ray view); stays until changed.
    pub cutaway: Option<Cutaway>,
    /// A new ground mask for the renderer to take (`Some(None)`: none any more).
    pub(crate) ground_mask: Option<Option<GroundMask>>,
}

/// A picture laid over the world from above, a byte per texel: how much of the world geometry
/// beneath shows (255 as lit, 128 dimmed and greyed, 0 almost black; in between blends). E.g.
/// fog of war. Only geometry drawn with colour variation (the world) is masked; units and
/// objects aren't. Outside it, the nearest edge texel applies.
#[derive(Debug, Clone, PartialEq)]
pub struct GroundMask {
    /// World x and z of the first texel's corner.
    pub origin: [f32; 2],
    /// World units per texel.
    pub texel: f32,
    pub width: u32,
    pub height: u32,
    /// Row by row (z), `width` bytes a row.
    pub data: Vec<u8>,
}

/// A vertical cylinder of world geometry not drawn: everything above `top` within `radius` of
/// (`x`, `z`), for seeing into what's below (pits, tunnels). Only geometry drawn with colour
/// variation (the world) is cut; units and objects stay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cutaway {
    pub x: f32,
    pub z: f32,
    pub radius: f32,
    pub top: f32,
}

/// Most point lights drawn at once.
pub const MAX_LIGHTS: usize = 48;

/// A light that shines all round, fading to nothing at `radius`. `color` is linear light
/// (it can exceed 1 for a bright lamp).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointLight {
    pub position: Vec3,
    pub color: [f32; 3],
    pub radius: f32,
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

    /// Light the scene from `light` this frame.
    pub fn light(&mut self, light: PointLight) {
        self.lights.push(light);
    }

    /// Lay `mask` over the world from now on (`None`: no mask; see [`GroundMask`]). It stays
    /// until set again; setting it uploads it, so set it when it changes.
    pub fn set_ground_mask(&mut self, mask: Option<GroundMask>) {
        self.ground_mask = Some(mask);
    }

    /// Draw `mesh` see-through this frame (e.g. a blueprint), `opacity` from 0 to 1. The
    /// instance's tint alpha is replaced by the opacity.
    pub fn draw_ghost(&mut self, mesh: MeshId, mut instance: Instance, opacity: f32) {
        instance.tint[3] = opacity.clamp(0.0, 1.0);
        self.ghosts.push((mesh, instance));
    }

    /// Drop this frame's draws and mesh uploads unseen, as the renderer would after drawing
    /// them. For headless hosts (tests, benchmarks), whose queue would otherwise grow forever.
    pub fn discard_frame(&mut self) {
        self.mesh_ops.clear();
        self.draws.clear();
        self.ghosts.clear();
        self.lights.clear();
    }

    /// Draws queued so far this frame, solid and see-through (the renderer drains them).
    pub fn draw_count(&self) -> usize {
        self.draws.len() + self.ghosts.len()
    }

    /// Of those, the see-through ones (blueprints and planned blocks).
    pub fn ghost_count(&self) -> usize {
        self.ghosts.len()
    }
}
