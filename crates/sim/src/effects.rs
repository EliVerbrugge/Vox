//! Short-lived visual effects: the simulation starts them and never reads them; the drawing
//! side (`vs_game::draw`) ages and draws them.

use bevy_ecs::prelude::*;
use vs_core::glam::Vec3;
use vs_core::{App, Plugin};


#[derive(Debug, Clone, Copy)]
struct Poof {
    pos: Vec3,
    age: f32,
    color: [f32; 4],
}

#[derive(Debug, Clone, Copy)]
struct Arrow {
    from: Vec3,
    to: Vec3,
    age: f32,
}

#[derive(Resource, Default)]
pub struct Effects {
    poofs: Vec<Poof>,
    arrows: Vec<Arrow>,
}

pub const POOF_SECS: f32 = 0.7;
/// How long an arrow takes to fly (it has already hit: this is just the picture).
pub const ARROW_SECS: f32 = 0.35;

impl Effects {
    /// A little puff of smoke, e.g. where a unit appears.
    pub fn poof(&mut self, pos: Vec3, color: [f32; 4]) {
        self.poofs.push(Poof { pos, age: 0.0, color });
    }

    /// An arrow flying from `from` to `to`.
    pub fn arrow(&mut self, from: Vec3, to: Vec3) {
        self.arrows.push(Arrow { from, to, age: 0.0 });
    }

    /// Age the effects by `dt` seconds, dropping those that are over.
    pub fn advance(&mut self, dt: f32) {
        self.poofs.retain_mut(|p| {
            p.age += dt;
            p.age < POOF_SECS
        });
        self.arrows.retain_mut(|a| {
            a.age += dt;
            a.age < ARROW_SECS
        });
    }

    /// The arrows in flight: from, to, seconds since they were loosed.
    pub fn arrows(&self) -> impl Iterator<Item = (Vec3, Vec3, f32)> + '_ {
        self.arrows.iter().map(|a| (a.from, a.to, a.age))
    }

    /// The puffs of smoke: where, seconds old, colour.
    pub fn poofs(&self) -> impl Iterator<Item = (Vec3, f32, [f32; 4])> + '_ {
        self.poofs.iter().map(|p| (p.pos, p.age, p.color))
    }

    /// The effects started since they were last drained (left in place).
    pub fn events(&self) -> Vec<FxEvent> {
        let poofs = self.poofs.iter().map(|p| FxEvent::Poof { pos: p.pos, color: p.color });
        let arrows = self.arrows.iter().map(|a| FxEvent::Arrow { from: a.from, to: a.to });
        poofs.chain(arrows).collect()
    }

    /// Take every effect started so far, as events to show elsewhere (the simulation thread
    /// hands them to the one that draws). Only for a host that doesn't draw them itself.
    pub fn drain_events(&mut self) -> Vec<FxEvent> {
        let poofs = self.poofs.drain(..).map(|p| FxEvent::Poof { pos: p.pos, color: p.color });
        let arrows = self.arrows.drain(..).map(|a| FxEvent::Arrow { from: a.from, to: a.to });
        poofs.chain(arrows).collect()
    }

    /// Start effects that happened elsewhere.
    pub fn replay(&mut self, events: &[FxEvent]) {
        for e in events {
            match *e {
                FxEvent::Poof { pos, color } => self.poof(pos, color),
                FxEvent::Arrow { from, to } => self.arrow(from, to),
            }
        }
    }
}

/// An effect starting, as sent between threads.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum FxEvent {
    Poof { pos: Vec3, color: [f32; 4] },
    Arrow { from: Vec3, to: Vec3 },
}

pub struct EffectsPlugin;

impl Plugin for EffectsPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<Effects>();
    }
}

