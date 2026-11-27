//! Shared vocabulary for every crate in the workspace.
//!
//! Keep this crate small: math re-exports, geometric primitives, the app/plugin model,
//! time and input. No subsystem logic belongs here.

pub mod app;
pub mod geom;
pub mod input;
pub mod time;

pub use bevy_ecs;
pub use glam;

pub use app::{App, Plugin, SimControl};
pub use geom::Aabb;
pub use input::{Input, Key, MouseButton};
pub use time::Time;

/// World-space position of an entity. Shared so independent subsystems (combat, rendering,
/// selection) can read where things are without depending on the physics crate.
#[derive(bevy_ecs::prelude::Component, Debug, Clone, Copy, PartialEq, Default)]
pub struct Position(pub glam::Vec3);
