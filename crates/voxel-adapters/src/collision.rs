use vs_core::Aabb;
use vs_core::glam::{IVec3, Vec3};
use vs_physics::StaticGeometry;
use vs_voxel::{BlockRegistry, VoxelWorld};

/// Exposes solid voxels to physics as unit boxes.
pub struct VoxelGeometry<'a> {
    pub world: &'a VoxelWorld,
    pub registry: &'a BlockRegistry,
    /// Solid blocks this body may pass through anyway (e.g. doors, for friendly units).
    pub passable: &'a [vs_voxel::BlockId],
}

impl StaticGeometry for VoxelGeometry<'_> {
    fn solids_overlapping(&self, region: Aabb, out: &mut Vec<Aabb>) {
        let min = region.min.floor().as_ivec3();
        let max = (region.max.ceil().as_ivec3() - IVec3::ONE).max(min);
        for y in min.y..=max.y {
            for z in min.z..=max.z {
                for x in min.x..=max.x {
                    let p = IVec3::new(x, y, z);
                    let b = self.world.get(p);
                    if self.registry.is_solid(b) && !self.passable.contains(&b) {
                        let lo = p.as_vec3();
                        out.push(Aabb::new(lo, lo + Vec3::ONE));
                    }
                }
            }
        }
    }
}
