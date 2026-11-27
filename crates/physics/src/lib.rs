//! Physics interface.
//!
//! Physics never sees voxels. World geometry is anything that implements [`StaticGeometry`]:
//! "give me the solid boxes overlapping this region". The voxel world implements it in
//! `vs-voxel-adapters`; a mesh-based or heightfield world could implement it too.
//!
//! Rigid-body simulation (debris, collapsing structures) will live behind a `RigidBodyWorld`
//! trait here, with Rapier as a separate `vs-physics-rapier` backend crate.

mod character;

pub use character::{CharacterBody, MoveResult, move_and_slide};

use vs_core::Aabb;
use vs_core::glam::Vec3;

/// Read-only access to static collision geometry.
pub trait StaticGeometry {
    /// Append every solid box that overlaps `region` to `out`.
    fn solids_overlapping(&self, region: Aabb, out: &mut Vec<Aabb>);
}

/// Global physics settings, shared by every backend.
#[derive(Debug, Clone, Copy, vs_core::bevy_ecs::prelude::Resource)]
pub struct PhysicsConfig {
    pub gravity: Vec3,
}

impl Default for PhysicsConfig {
    fn default() -> Self {
        Self { gravity: Vec3::new(0.0, -28.0, 0.0) }
    }
}
