use bevy_ecs::prelude::*;
use vs_core::{App, Plugin};

/// Small deterministic RNG (xorshift32), one stream for the whole simulation.
#[derive(Resource, Debug, Clone)]
pub struct Rng(u32);

impl Rng {
    /// Internal state, for desync hashing.
    pub fn state(&self) -> u32 {
        self.0
    }

    /// Restore a saved stream.
    pub fn from_state(state: u32) -> Self {
        Self(state.max(1))
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform in [0, 1).
    pub fn f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
    }

    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }
}

pub struct RngPlugin {
    pub seed: u32,
}

impl Plugin for RngPlugin {
    fn build(&self, app: &mut App) {
        app.world.insert_resource(Rng(self.seed.max(1)));
    }
}
