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

#[derive(Resource, Default)]
pub struct Effects {
    poofs: Vec<Poof>,
}

const POOF_SECS: f32 = 0.7;

impl Effects {
    /// A little puff of smoke, e.g. where a unit appears.
    pub fn poof(&mut self, pos: Vec3, color: [f32; 4]) {
        self.poofs.push(Poof { pos, age: 0.0, color });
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
