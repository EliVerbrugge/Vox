use bevy_ecs::prelude::*;

/// Simulation time. The only clock simulation systems may read: it advances exactly one
/// `fixed_dt` per tick, identically on every machine.
#[derive(Resource, Debug, Clone)]
pub struct Time {
    /// Seconds per simulation tick.
    pub fixed_dt: f32,
    /// Number of fixed ticks run so far.
    pub tick: u64,
}

impl Time {
    pub fn new(fixed_dt: f32) -> Self {
        Self { fixed_dt, tick: 0 }
    }

    /// Simulated seconds so far.
    pub fn seconds(&self) -> f32 {
        self.tick as f32 * self.fixed_dt
    }
}

/// Wall-clock frame timing, for presentation only (camera, animation, effects). Differs between
/// machines, so simulation systems must never read it.
#[derive(Resource, Debug, Clone, Default)]
pub struct FrameTime {
    /// Real seconds since the previous rendered frame.
    pub frame_dt: f32,
    /// Fraction of a tick left in the accumulator; use it to interpolate rendering.
    pub alpha: f32,
    /// Real seconds since start.
    pub elapsed: f64,
}
