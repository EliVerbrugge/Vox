#![allow(clippy::disallowed_methods)] // colour conversion for rendering only: not simulation state
use vs_core::glam::{IVec3, UVec3};
use vs_mesh::{Material, Quad, Volume};
use vs_render::{MeshData, Pattern, Vertex};
use vs_voxel::Surface;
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
            // Decode the whole chunk at once and map palette entries to materials once each.
            // Both layouts are x fastest, then z, then y, so each x-row copies straight across.
            let mats: Vec<Material> = chunk.palette().iter().map(|&b| to_mat(b)).collect();
            let mut indices = vec![0u16; (CHUNK_SIZE * CHUNK_SIZE * CHUNK_SIZE) as usize];
            chunk.decode_indices(&mut indices);
            let n = CHUNK_SIZE as usize;
            for (row, src) in indices.chunks_exact(n).enumerate() {
                let (z, y) = ((row % n) as i32, (row / n) as i32);
                let start = idx(IVec3::new(0, y, z));
                for (dst, &i) in cells[start..start + n].iter_mut().zip(src) {
                    *dst = mats[i as usize];
                }
            }
        }

        // Border: only the six face slabs matter for face culling. Consecutive cells are
        // mostly in the same neighbour chunk, so remember the last lookup.
        let mut cached: (ChunkPos, Option<&vs_voxel::Chunk>) = (cp, world.chunk(cp));
        let mut block_at = |w: IVec3| {
            let c = vs_voxel::chunk::chunk_of(w);
            if c != cached.0 {
                cached = (c, world.chunk(c));
            }
            cached.1.map_or(BlockId::AIR, |ch| ch.get(vs_voxel::chunk::local_of(w)))
        };
        // One slab at a time, so the cached neighbour chunk stays the same for long runs.
        let slab = |k: i32, a: i32, b: i32| -> [IVec3; 6] {
            [IVec3::new(k, a, b), IVec3::new(a, k, b), IVec3::new(a, b, k), IVec3::new(k, a, b), IVec3::new(a, k, b), IVec3::new(a, b, k)]
        };
        for (face, k) in [(0, -1), (1, -1), (2, -1), (3, CHUNK_SIZE), (4, CHUNK_SIZE), (5, CHUNK_SIZE)] {
            for a in -1..=CHUNK_SIZE {
                for b in -1..=CHUNK_SIZE {
                    let p = slab(k, a, b)[face];
                    cells[idx(p)] = to_mat(block_at(origin + p));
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
    // Same layout as `idx`: x fastest, then z, then y.
    fn padded_cells(&self) -> Option<&[Material]> {
        Some(&self.cells)
    }
}

/// Vertex colour alpha that marks water for the shader (everything else is 255).
pub const WATER_ALPHA: u8 = 200;

/// Occlusion level (0..=3) to the AO factor stored in the vertex (0..=127).
const AO_CURVE: [i8; 4] = [52, 82, 106, 127];

fn pattern(s: Surface) -> Pattern {
    match s {
        Surface::Plain => Pattern::Plain,
        Surface::Bricks => Pattern::Bricks,
        Surface::Planks => Pattern::Planks,
        Surface::Tiles => Pattern::Tiles,
        Surface::Cobbles => Pattern::Cobbles,
        Surface::Framed => Pattern::Framed,
        Surface::Bark => Pattern::Bark,
        Surface::Grass => Pattern::Grass,
        Surface::Earth => Pattern::Earth,
        Surface::Sand => Pattern::Sand,
        Surface::Rock => Pattern::Rock,
        Surface::Ore => Pattern::Ore,
        Surface::Foliage => Pattern::Foliage,
        Surface::Masonry => Pattern::Masonry,
    }
}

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
        let alpha = if def.liquid { WATER_ALPHA } else { pattern(def.surface).alpha() };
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
