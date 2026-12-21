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
    // Drawn only with fine textures ([`crate::Quality::fine_textures`]); else plain.
    Grass = 7,
    Earth = 8,
    Sand = 9,
    Rock = 10,
    Ore = 11,
    Foliage = 12,
    Masonry = 13,
}

impl Pattern {
    /// The vertex alpha that selects this pattern.
    pub const fn alpha(self) -> u8 {
        255 - self as u8
    }
}

/// Triangles of a mesh that face one axis direction (or, `normal` zero, any other way), as a
/// range of its indices, with the plane nearest the far side among them (`d_min`: the least
/// `normal · corner`). A camera behind all of their planes sees none of them: they needn't be
/// drawn at all (the GPU would only cull them after shading their corners, which on a CPU
/// renderer costs nearly as much as drawing them).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaceGroup {
    pub start: u32,
    pub count: u32,
    pub normal: Vec3,
    pub d_min: f32,
}

impl FaceGroup {
    /// Could a camera at `eye` (in the mesh's own space) see any of these triangles?
    pub fn visible_from(&self, eye: Vec3) -> bool {
        // (A little slack: a face seen exactly edge-on still counts.)
        self.normal == Vec3::ZERO || self.normal.dot(eye) > self.d_min - 0.01
    }
}

/// `data`'s indices reordered so triangles facing each axis direction come together, and the
/// groups they form (see [`FaceGroup`]): a triangle whose three corners have the same normal
/// along one axis goes with that direction, any other with the rest (always drawn).
pub fn face_groups(data: &MeshData) -> (Vec<u32>, Vec<FaceGroup>) {
    const DIRS: [[i8; 3]; 6] = [[127, 0, 0], [-127, 0, 0], [0, 127, 0], [0, -127, 0], [0, 0, 127], [0, 0, -127]];
    let mut lists: [Vec<u32>; 7] = Default::default();
    let mut d_min = [f32::INFINITY; 7];
    for tri in data.indices.as_chunks::<3>().0 {
        let n = |i: u32| data.vertices.get(i as usize).map(|v| [v.normal_ao[0], v.normal_ao[1], v.normal_ao[2]]);
        let k = match (n(tri[0]), n(tri[1]), n(tri[2])) {
            (Some(a), Some(b), Some(c)) if a == b && b == c => DIRS.iter().position(|d| *d == a).unwrap_or(6),
            _ => 6,
        };
        if k < 6 {
            let normal = Vec3::from(DIRS[k].map(|c| c as f32 / 127.0));
            for &i in tri {
                d_min[k] = d_min[k].min(normal.dot(Vec3::from(data.vertices[i as usize].position)));
            }
        }
        lists[k].extend_from_slice(tri);
    }
    let mut indices = Vec::with_capacity(data.indices.len());
    let mut groups = Vec::new();
    for (k, list) in lists.iter().enumerate() {
        if list.is_empty() {
            continue;
        }
        let normal = if k < 6 { Vec3::from(DIRS[k].map(|c| c as f32 / 127.0)) } else { Vec3::ZERO };
        groups.push(FaceGroup { start: indices.len() as u32, count: list.len() as u32, normal, d_min: if k < 6 { d_min[k] } else { 0.0 } });
        indices.extend_from_slice(list);
    }
    (indices, groups)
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

/// The tint alpha for detailed models of things built in the world: cut away and masked like
/// the world, but without its per-block colour variation (they carry their own detail).
pub const MODEL_VARIATION: f32 = 0.75;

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
    /// Parts of it changed since.
    pub(crate) mask_patches: Vec<MaskPatch>,
    /// The renderer drew no sun shadows last frame (set by it): what's just off screen can't
    /// cast any into view, so only what's on screen need be drawn.
    pub no_shadows: bool,
}

/// A picture laid over the world from above, a byte per texel: how much of the world geometry
/// beneath shows (255 as lit, 128 faded, 0 under mist; in between blends). E.g.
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

/// New texels for part of the ground mask.
#[derive(Debug, Clone, PartialEq)]
pub struct MaskPatch {
    /// Its first texel (column, row) in the mask.
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Row by row, `width` bytes a row.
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
        self.mask_patches.clear();
    }

    /// Change part of the ground mask set last, without uploading the rest again.
    pub fn patch_ground_mask(&mut self, patch: MaskPatch) {
        self.mask_patches.push(patch);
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

#[cfg(test)]
mod face_group_tests {
    use super::*;

    #[test]
    fn a_cube_seen_from_one_side_shows_only_the_faces_toward_it() {
        let cube = MeshData::cube([255; 4]);
        let (indices, groups) = face_groups(&cube);
        assert_eq!(indices.len(), cube.indices.len(), "every triangle kept");
        assert_eq!(groups.len(), 6, "one group per face");
        // Up and to the +x side, level in z: the top and the +x face.
        let eye = Vec3::new(5.0, 5.0, 0.0);
        let seen: Vec<Vec3> = groups.iter().filter(|g| g.visible_from(eye)).map(|g| g.normal).collect();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen.contains(&Vec3::X) && seen.contains(&Vec3::Y));
        // From inside, every face is behind the camera's back... except none: inside a box you
        // see its inner sides, which are back faces: all culled, as the GPU would.
        assert!(groups.iter().all(|g| !g.visible_from(Vec3::ZERO)));
    }

    #[test]
    fn a_group_is_seen_while_any_of_its_faces_is() {
        // Two +y squares, at heights 0 and 2: from height 1 the lower one's top shows.
        let mut m = MeshData::default();
        for y in [0.0f32, 2.0] {
            let base = m.vertices.len() as u32;
            for (x, z) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                m.vertices.push(Vertex { position: [x, y, z], normal_ao: [0, 127, 0, 127], color: [255; 4] });
            }
            m.indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        }
        let (_, groups) = face_groups(&m);
        assert_eq!(groups.len(), 1);
        assert!(groups[0].visible_from(Vec3::new(0.5, 1.0, 0.5)));
        assert!(!groups[0].visible_from(Vec3::new(0.5, -1.0, 0.5)));
    }
}
