//! Short-lived visual effects (presentation only: the simulation adds them, never reads them).

#![allow(clippy::disallowed_methods)] // presentation only: not simulation state

use bevy_ecs::prelude::*;
use vs_core::glam::{Quat, Vec3};
use vs_core::{App, FrameTime, Plugin};

use crate::FrameSet;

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

const POOF_SECS: f32 = 0.7;
/// How long an arrow takes to fly (it has already hit: this is just the picture).
const ARROW_SECS: f32 = 0.35;

impl Effects {
    /// A little puff of smoke, e.g. where a unit appears.
    pub fn poof(&mut self, pos: Vec3, color: [f32; 4]) {
        self.poofs.push(Poof { pos, age: 0.0, color });
    }

    /// An arrow flying from `from` to `to`.
    pub fn arrow(&mut self, from: Vec3, to: Vec3) {
        self.arrows.push(Arrow { from, to, age: 0.0 });
    }
}

pub struct EffectsPlugin;

impl Plugin for EffectsPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<Effects>();
        app.frame.add_systems(draw_effects.in_set(FrameSet::Draw));
    }
}

fn draw_effects(time: Res<FrameTime>, mut fx: ResMut<Effects>, mut rq: ResMut<vs_render::RenderQueue>, mesh: Res<crate::draw::UnitMesh>) {
    let dt = time.frame_dt;
    fx.poofs.retain_mut(|p| {
        p.age += dt;
        p.age < POOF_SECS
    });
    fx.arrows.retain_mut(|a| {
        a.age += dt;
        a.age < ARROW_SECS
    });
    for a in &fx.arrows {
        let d = a.to - a.from;
        let len = d.length();
        if len < 1e-3 {
            continue;
        }
        let dir = d / len;
        let t = a.age / ARROW_SECS;
        // A slight arc, highest halfway.
        let pos = a.from + d * t + Vec3::Y * (len * 0.08 * 4.0 * t * (1.0 - t));
        let rot = Quat::from_rotation_arc(Vec3::Z, dir);
        crate::draw::cube(&mut rq, mesh.0, pos, Vec3::new(0.07, 0.07, 0.9), rot, [0.35, 0.25, 0.15, 1.0]);
    }
    for p in &fx.poofs {
        let t = p.age / POOF_SECS;
        let size = 0.45 * (1.0 - t) + 0.05;
        for i in 0..10 {
            let a = i as f32 * std::f32::consts::TAU / 10.0;
            let dir = Vec3::new(a.cos(), 0.35 + 0.25 * ((i % 3) as f32), a.sin());
            let pos = p.pos + dir * (0.3 + 1.6 * t);
            crate::draw::cube(&mut rq, mesh.0, pos, Vec3::splat(size), Quat::from_rotation_y(a + t * 3.0), p.color);
        }
    }
}
