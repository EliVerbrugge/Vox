//! Shared vocabulary for every crate in the workspace.
//!
//! Keep this crate small: math re-exports, geometric primitives, the app/plugin model,
//! time, input and the map's lattice. No subsystem logic belongs here.

pub mod app;
pub mod dmath;
pub mod geom;
pub mod hash;
pub mod input;
pub mod lattice;
pub mod profile;
pub mod time;

pub use bevy_ecs;
pub use glam;

pub use app::{App, Plugin, SimControl};
pub use geom::Aabb;
pub use input::{Input, Key, MouseButton};
pub use time::{FrameTime, Time};

/// Stable identity of a simulation entity, the same on every machine (unlike `Entity`, whose
/// bits depend on allocation history). Commands, job claims and tie-breaks use this.
#[derive(bevy_ecs::prelude::Component, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct NetId(pub u32);

/// Hands out [`NetId`]s in spawn order.
#[derive(bevy_ecs::prelude::Resource, Debug, Default, Clone)]
pub struct NetIds {
    next: u32,
}

impl NetIds {
    /// The last id handed out (for save games).
    pub fn last(&self) -> u32 {
        self.next
    }

    /// Continue allocating after `last` (when loading a save game).
    pub fn resume_after(&mut self, last: u32) {
        self.next = last;
    }

    pub fn allocate(&mut self) -> NetId {
        self.next += 1;
        NetId(self.next)
    }
}

/// World-space position of an entity. Shared so independent subsystems (combat, rendering,
/// selection) can read where things are without depending on the physics crate.
#[derive(bevy_ecs::prelude::Component, Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Position(pub glam::Vec3);
