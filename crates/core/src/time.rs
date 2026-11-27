use bevy_ecs::prelude::*;

#[derive(Resource, Debug, Clone)]
pub struct Time {
    /// Seconds per simulation tick.
    pub fixed_dt: f32,
    /// Number of fixed ticks run so far.
    pub tick: u64,
    /// Real seconds since the previous rendered frame.
    pub frame_dt: f32,
    /// Fraction of a tick left in the accumulator; use it to interpolate rendering.
    pub alpha: f32,
    /// Real seconds since start.
    pub elapsed: f64,
}

impl Time {
    pub fn new(fixed_dt: f32) -> Self {
        Self { fixed_dt, tick: 0, frame_dt: 0.0, alpha: 0.0, elapsed: 0.0 }
    }
}
