#![allow(clippy::disallowed_methods)] // colour conversion for rendering only: not simulation state
use vs_core::glam::{IVec3, UVec3};
use vs_mesh::{Material, Quad, Volume};
use vs_render::{MeshData, Vertex};
use vs_voxel::chunk::chunk_origin;
use vs_voxel::{BlockId, BlockRegistry, CHUNK_SIZE, ChunkPos, VoxelWorld};

const P: i32 = CHUNK_SIZE + 2;

/// A chunk copied into a flat array with a one-voxel border from its neighbours, so the mesher
/// never has to do a hash lookup per cell. Materials are block ids; non-opaque blocks are 0.
pub struct PaddedChunk {
    cells: Vec<Material>,
}

impl PaddedChunk {
    pub fn new(world: &VoxelWorld, registry: &BlockRegistry, cp: ChunkPos) -> Self {
        let mut cells = vec![0; (P * P * P) as usize];
        let origin = chunk_origin(cp);
        let to_mat = |b: BlockId| if registry.is_opaque(b) { b.0 } else { 0 };

        if let Some(chunk) = world.chunk(cp) {
            match chunk.is_uniform() {
                Some(b) => {
                    let m = to_mat(b);
                    for y in 0..CHUNK_SIZE {
                        for z in 0..CHUNK_SIZE {
                            for x in 0..CHUNK_SIZE {
                                cells[idx(IVec3::new(x, y, z))] = m;
                            }
                        }
                    }
                }
                None => {
                    for y in 0..CHUNK_SIZE {
                        for z in 0..CHUNK_SIZE {
                            for x in 0..CHUNK_SIZE {
                                let p = IVec3::new(x, y, z);
                                cells[idx(p)] = to_mat(chunk.get(p));
                            }
                        }
                    }
                }
            }
        }

        // Border: only the six face slabs matter for face culling.
        for a in -1..=CHUNK_SIZE {
            for b in -1..=CHUNK_SIZE {
                for p in [
                    IVec3::new(-1, a, b),
                    IVec3::new(CHUNK_SIZE, a, b),
                    IVec3::new(a, -1, b),
                    IVec3::new(a, CHUNK_SIZE, b),
                    IVec3::new(a, b, -1),
                    IVec3::new(a, b, CHUNK_SIZE),
                ] {
                    cells[idx(p)] = to_mat(world.get(origin + p));
                }
            }
        }
        Self { cells }
    }
}

fn idx(p: IVec3) -> usize {
    let q = p + IVec3::ONE;
    (q.x + P * (q.z + P * q.y)) as usize
}

impl Volume for PaddedChunk {
    fn size(&self) -> UVec3 {
        UVec3::splat(CHUNK_SIZE as u32)
    }
    fn get(&self, p: IVec3) -> Material {
        self.cells[idx(p)]
    }
}

/// Vertex colour alpha that marks water for the shader (everything else is 255).
pub const WATER_ALPHA: u8 = 200;

/// Occlusion level (0..=3) to the AO factor stored in the vertex (0..=127).
const AO_CURVE: [i8; 4] = [52, 82, 106, 127];

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Turn quads into a coloured triangle mesh, in chunk-local coordinates.
pub fn quads_to_mesh(quads: &[Quad], registry: &BlockRegistry) -> MeshData {
    let mut mesh = MeshData::default();
    mesh.vertices.reserve(quads.len() * 4);
    mesh.indices.reserve(quads.len() * 6);
    for q in quads {
        let def = registry.get(BlockId(q.material));
        let srgb = if q.face.axis() == 1 { def.color } else { def.side_color.unwrap_or(def.color) };
        let c = srgb.map(|v| (srgb_to_linear(v).clamp(0.0, 1.0) * 255.0).round() as u8);
        let alpha = if def.liquid { WATER_ALPHA } else { 255 };
        let n = q.face.normal();
        let base = mesh.vertices.len() as u32;
        let verts = q.vertices();
        for (corner, ao) in verts {
            let normal_ao = [(n.x * 127) as i8, (n.y * 127) as i8, (n.z * 127) as i8, AO_CURVE[ao as usize]];
            mesh.vertices.push(Vertex { position: corner.as_vec3().into(), normal_ao, color: [c[0], c[1], c[2], alpha] });
        }
        // Split the quad along the diagonal whose corners are more alike, so the AO gradient
        // doesn't show a crease along the wrong diagonal.
        let ao = verts.map(|(_, a)| a as u32);
        if ao[0] + ao[2] >= ao[1] + ao[3] {
            mesh.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        } else {
            mesh.indices.extend([base + 1, base + 2, base + 3, base + 1, base + 3, base]);
        }
    }
    mesh
}
