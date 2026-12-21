//! Generic renderer.
//!
//! Two halves, deliberately separated:
//! - [`scene`]: plain-data types and the [`RenderQueue`] ECS resource. Gameplay code writes mesh
//!   uploads and draw requests here without touching the GPU.
//! - [`gpu`]: the wgpu backend ([`Renderer`]) that consumes the queue each frame. It is owned by
//!   the platform layer, outside the ECS (wgpu objects are not `Send` on the web).
//!
//! Nothing here knows about voxels: it draws indexed triangle meshes with per-instance
//! transforms. Planned upgrades (packed quads with vertex pulling, compute culling, indirect
//! draws) go behind the same `RenderQueue` interface.

#![allow(clippy::disallowed_methods)] // rendering only: not simulation state

#[cfg(feature = "gpu")]
pub mod gpu;
pub mod scene;

#[cfg(feature = "gpu")]
pub use gpu::{Quality, Renderer};
pub use scene::{Camera, Cutaway, Frustum, GroundMask, MaskPatch, Instance, MAX_LIGHTS, MODEL_VARIATION, MeshData, MeshId, Pattern, PointLight, RenderQueue, Vertex};
