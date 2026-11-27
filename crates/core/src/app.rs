use bevy_ecs::prelude::*;

use crate::{Input, Time};

/// A module that installs its resources and systems into an [`App`].
///
/// Every engine subsystem and game feature exposes exactly one plugin. The game decides which
/// plugins to install; removing one must not break unrelated ones.
pub trait Plugin {
    fn build(&self, app: &mut App);
}

/// ECS world plus the three schedules the engine runs.
///
/// - `startup` runs once, before the first update.
/// - `fixed` runs zero or more times per frame at [`Time::fixed_dt`] (simulation).
/// - `frame` runs once per rendered frame (camera look, presentation, render extraction).
pub struct App {
    pub world: World,
    pub startup: Schedule,
    pub fixed: Schedule,
    pub frame: Schedule,
    started: bool,
    accumulator: f32,
}

/// Requests from gameplay to whoever drives the [`App`].
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct SimControl {
    /// While true, fixed (simulation) ticks don't run; frame systems still do.
    pub paused: bool,
    /// The host should throw this app away and build a fresh one.
    pub restart_requested: bool,
}

/// Cap on fixed ticks per frame so a long stall (tab in background) doesn't spiral.
const MAX_TICKS_PER_FRAME: u32 = 5;

impl App {
    pub fn new(fixed_hz: f32) -> Self {
        let mut world = World::new();
        world.insert_resource(Time::new(1.0 / fixed_hz));
        world.insert_resource(Input::default());
        world.insert_resource(SimControl::default());
        Self {
            world,
            startup: Schedule::default(),
            fixed: Schedule::default(),
            frame: Schedule::default(),
            started: false,
            accumulator: 0.0,
        }
    }

    pub fn add_plugin(&mut self, plugin: impl Plugin) -> &mut Self {
        plugin.build(self);
        self
    }

    /// Advance by `frame_dt` seconds of real time.
    pub fn update(&mut self, frame_dt: f32) {
        if !self.started {
            self.startup.run(&mut self.world);
            self.started = true;
        }

        let fixed_dt = self.world.resource::<Time>().fixed_dt;
        if self.world.resource::<SimControl>().paused {
            self.accumulator = 0.0;
        } else {
            self.accumulator = (self.accumulator + frame_dt).min(fixed_dt * MAX_TICKS_PER_FRAME as f32);
        }

        while self.accumulator >= fixed_dt {
            self.fixed.run(&mut self.world);
            self.world.resource_mut::<Time>().tick += 1;
            self.accumulator -= fixed_dt;
        }

        {
            let mut time = self.world.resource_mut::<Time>();
            time.frame_dt = frame_dt;
            time.alpha = self.accumulator / fixed_dt;
            time.elapsed += frame_dt as f64;
        }
        self.frame.run(&mut self.world);
        self.world.resource_mut::<Input>().end_frame();
    }
}
