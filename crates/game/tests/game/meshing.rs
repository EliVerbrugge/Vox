//! The fast mesher must draw the real world exactly like the reference one.

use vs_mesh::{BinaryGreedyMesher, GreedyMesher, Mesher};
use vs_voxel::{BlockRegistry, VoxelWorld};
use vs_voxel_adapters::PaddedChunk;

#[test]
fn binary_mesher_matches_greedy_on_every_chunk() {
    let app = vs_game::build_app();
    let (world, reg) = (app.world.resource::<VoxelWorld>(), app.world.resource::<BlockRegistry>());
    let mut positions: Vec<_> = world.chunk_positions().collect();
    positions.sort_by_key(|c| (c.x, c.y, c.z));
    let (mut a, mut b) = (Vec::new(), Vec::new());
    let mut faces = 0;
    for cp in positions {
        let vol = PaddedChunk::new(world, reg, cp);
        a.clear();
        b.clear();
        GreedyMesher.mesh(&vol, &mut a);
        BinaryGreedyMesher.mesh(&vol, &mut b);
        assert_eq!(a, b, "chunk {cp:?}");
        faces += a.len();
    }
    assert!(faces > 10_000, "the world has plenty to draw ({faces} quads)");
}

#[test]
fn padded_chunks_mirror_the_world() {
    use vs_core::glam::IVec3;
    use vs_mesh::Volume;
    let app = vs_game::build_app();
    let (world, reg) = (app.world.resource::<VoxelWorld>(), app.world.resource::<BlockRegistry>());
    let mut positions: Vec<_> = world.chunk_positions().collect();
    positions.sort_by_key(|c| (c.x, c.y, c.z));
    for cp in positions.into_iter().step_by(7) {
        let vol = PaddedChunk::new(world, reg, cp);
        let origin = vs_voxel::chunk::chunk_origin(cp);
        let n = vs_voxel::CHUNK_SIZE;
        for y in -1..=n {
            for z in -1..=n {
                for x in -1..=n {
                    let p = IVec3::new(x, y, z);
                    let border = [x, y, z].iter().filter(|&&c| c < 0 || c >= n).count();
                    // Inner cells and the six face slabs mirror the world (edges/corners too).
                    if border <= 3 {
                        let b = world.get(origin + p);
                        let want = if reg.is_opaque(b) { b.0 } else { 0 };
                        assert_eq!(vol.get(p), want, "chunk {cp:?} cell {p:?}");
                    }
                }
            }
        }
    }
}
