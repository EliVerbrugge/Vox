//! Adapters between the voxel world and generic subsystems.
//!
//! This is the only place (besides `game`) allowed to know about both voxels and another
//! subsystem. Each module implements one subsystem's trait for the voxel world:
//!
//! - [`meshing`]: `vs_mesh::Volume` for a chunk, and quads -> `vs_render::MeshData`.
//! - [`collision`]: `vs_physics::StaticGeometry` for the world.
//! - [`navigation`]: `vs_nav::CostGrid` over terrain columns.

pub mod collision;
pub mod meshing;
pub mod navigation;

pub use collision::VoxelGeometry;
pub use meshing::{PaddedChunk, quads_to_mesh};
pub use navigation::{NavView, Surface, VoxelNavGraph};
