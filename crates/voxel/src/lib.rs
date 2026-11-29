//! Voxel world data.
//!
//! This crate knows nothing about rendering, physics or navigation. Those subsystems get voxel
//! data through the trait implementations in `vs-voxel-adapters`.

pub mod biomes;
pub mod block;
pub mod chunk;
pub mod features;
pub mod raycast;
pub mod storage;
pub mod terrain;
pub mod world;

pub use block::{BlockDef, BlockId, BlockRegistry, Surface};
pub use chunk::{CHUNK_SIZE, Chunk, ChunkPos};
pub use raycast::{RayHit, raycast};
pub use world::VoxelWorld;
