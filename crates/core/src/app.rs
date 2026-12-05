use bevy_ecs::prelude::*;

use crate::{FrameTime, Input, Time};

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
        world.insert_resource(FrameTime::default());
        world.insert_resource(Input::default());
        world.insert_resource(SimControl::default());
        world.insert_resource(crate::NetIds::default());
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

    fn ensure_started(&mut self) {
        if !self.started {
            self.startup.run(&mut self.world);
            self.started = true;
        }
    }

    /// Run exactly one simulation tick. The only way the simulation advances; whoever drives
    /// the app (local clock, network turns, tests) decides when.
    /// One simulation tick, unless [`SimControl::paused`] (a finished game stays as it ended,
    /// whoever drives it: nothing moves, the clock stands still).
    pub fn run_tick(&mut self) {
        self.ensure_started();
        if self.world.resource::<SimControl>().paused {
            return;
        }
        self.fixed.run(&mut self.world);
        self.world.resource_mut::<Time>().tick += 1;
    }

    /// Run the presentation schedule once (camera, drawing, HUD) after `frame_dt` real seconds.
    /// `alpha` is how far into the next tick we are, for interpolation.
    pub fn run_frame(&mut self, frame_dt: f32, alpha: f32) {
        self.ensure_started();
        {
            let mut ft = self.world.resource_mut::<FrameTime>();
            ft.frame_dt = frame_dt;
            ft.alpha = alpha;
            ft.elapsed += frame_dt as f64;
        }
        self.frame.run(&mut self.world);
        self.world.resource_mut::<Input>().end_frame();
    }

    /// Single-player driver: advance by `frame_dt` seconds of real time, running as many ticks
    /// as fit (none while paused), then one frame.
    pub fn update(&mut self, frame_dt: f32) {
        self.ensure_started();
        let fixed_dt = self.world.resource::<Time>().fixed_dt;
        if self.world.resource::<SimControl>().paused {
            self.accumulator = 0.0;
        } else {
            self.accumulator = (self.accumulator + frame_dt).min(fixed_dt * MAX_TICKS_PER_FRAME as f32);
        }
        while self.accumulator >= fixed_dt {
            self.run_tick();
            self.accumulator -= fixed_dt;
        }
        let alpha = self.accumulator / fixed_dt;
        self.run_frame(frame_dt, alpha);
    }
}
