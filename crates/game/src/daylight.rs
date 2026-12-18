//! Day and night: the sun crosses the sky, dusk turns the light warm, and nights are dim and
//! blue under a moon. The clock comes from the simulation tick, so every player (and a replay)
//! sees the same time of day; it changes only how things are drawn.

#![allow(clippy::disallowed_methods)] // presentation only: not simulation state

use bevy_ecs::prelude::*;
use vs_core::glam::Vec3;
use vs_core::{App, Plugin, Time};
use vs_render::RenderQueue;
use vs_render::scene::Lighting;

use crate::FrameSet;

/// Real seconds of play in one full day and night.
pub const DAY_LENGTH_SECS: f32 = 600.0;
/// A game starts this far into the day (0 = midnight, 0.5 = noon): mid-morning.
const START: f32 = 0.30;

/// Time of day as a fraction: 0 midnight, 0.25 sunrise, 0.5 noon, 0.75 sunset.
pub fn time_of_day(tick: u64) -> f32 {
    let secs = tick as f32 / crate::FIXED_HZ;
    (START + secs / DAY_LENGTH_SECS).fract()
}

/// Which day it is, counting from 1.
pub fn day_number(tick: u64) -> u32 {
    let secs = tick as f64 / crate::FIXED_HZ as f64;
    (START as f64 + secs / DAY_LENGTH_SECS as f64) as u32 + 1
}

/// "Day 2 · 18:40 :dusk:" for the HUD (`:name:` is an icon).
pub fn clock_text(tick: u64) -> String {
    let t = time_of_day(tick);
    let minutes = (t * 24.0 * 60.0) as u32;
    let icon = match t {
        t if !(0.22..0.78).contains(&t) => ":moon:",
        t if t < 0.30 || t > 0.70 => ":dusk:",
        _ => ":sun:",
    };
    format!("Day {} · {:02}:{:02} {icon}", day_number(tick), minutes / 60, minutes % 60)
}

/// How much daylight there is, 0 (night) to 1 (full day), easing through dawn and dusk.
pub fn daylight(t: f32) -> f32 {
    // The sun's height: -1 at midnight, 1 at noon.
    let height = -(t * std::f32::consts::TAU).cos();
    smoothstep(-0.12, 0.25, height)
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn scale3(a: [f32; 3], s: f32) -> [f32; 3] {
    a.map(|v| v * s)
}

/// Lighting and sky colour (sRGB) at time of day `t`.
pub fn lighting_at(t: f32) -> (Lighting, [f32; 3]) {
    let day = Lighting::default();
    let angle = t * std::f32::consts::TAU;
    let height = -angle.cos();
    let light = daylight(t);
    // Low sun: warm and orange; it fades out as it sets.
    let low = (1.0 - smoothstep(0.05, 0.45, height)) * smoothstep(-0.12, 0.05, height);

    // The sun rises in the east (+x), swings south and sets in the west; at night the moon
    // takes over from roughly the opposite side, so shadows keep falling somewhere sensible.
    let east = angle.sin();
    let sun_pos = Vec3::new(-east, height.max(0.28), -0.35).normalize();
    let moon_pos = Vec3::new(east * 0.6, 0.75, 0.4).normalize();
    let toward = if light > 0.02 { sun_pos } else { moon_pos };

    let sunset = [1.75, 0.98, 0.52];
    let sun_color = mix3(day.sun_color, sunset, low);
    let moon_color = [0.12, 0.15, 0.25];
    let lighting = Lighting {
        sun_dir: -toward,
        sun_color: mix3(moon_color, scale3(sun_color, light.max(0.0)), smoothstep(0.0, 0.15, light)),
        sky_ambient: mix3([0.09, 0.11, 0.20], mix3(day.sky_ambient, [0.66, 0.50, 0.42], low * 0.8), light),
        ground_ambient: mix3([0.05, 0.05, 0.07], day.ground_ambient, light),
        shadows: day.shadows,
    };
    let sky_day = [0.62, 0.80, 0.98];
    let sky_dusk = [0.96, 0.62, 0.42];
    let sky_night = [0.06, 0.08, 0.16];
    let sky = mix3(sky_night, mix3(sky_day, sky_dusk, low), smoothstep(0.0, 0.6, light + low * 0.3));
    (lighting, sky)
}

/// Development aid: draw the light as if this much later in the day (a fraction of a day).
/// Only the lighting moves; the simulation and the HUD clock don't. The web build sets it from
/// `?time=<hour>`.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct LightPreview(pub f32);

/// Presentation setting: always draw daytime light (no night). Only the lighting: the
/// simulation and the HUD clock go on as usual.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct AlwaysDay(pub bool);

/// The time of day the light is drawn for with [`AlwaysDay`]: late morning (the sun high
/// enough to light everything, low enough to give shapes shading).
const ALWAYS_DAY_AT: f32 = 0.40;

pub struct DaylightPlugin;

impl Plugin for DaylightPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<LightPreview>();
        app.world.init_resource::<AlwaysDay>();
        app.frame.add_systems((apply_daylight, place_lights).in_set(FrameSet::Draw));
    }
}

fn apply_daylight(time: Res<Time>, preview: Res<LightPreview>, day: Res<AlwaysDay>, mut rq: ResMut<RenderQueue>) {
    let _profile = vs_core::profile::scope("page: apply_daylight");
    let (lighting, sky) = lighting_at(drawn_time(&time, &preview, &day));
    // Shadows stay however the renderer settings left them.
    rq.lighting = Lighting { shadows: rq.lighting.shadows, ..lighting };
    rq.sky_color = sky;
}

/// The time of day the lighting is drawn for (the simulation's, plus any preview offset; or
/// always late morning, see [`AlwaysDay`]).
fn drawn_time(time: &Time, preview: &LightPreview, day: &AlwaysDay) -> f32 {
    if day.0 {
        return ALWAYS_DAY_AT;
    }
    (time_of_day(time.tick) + preview.0).fract()
}

/// How strongly lamps and torches show: faint by day, full at night.
pub fn lamp_strength(t: f32) -> f32 {
    0.12 + 0.88 * (1.0 - daylight(t))
}

/// Torches stand this far out from the keep's corners.
const TORCH_OUT: f32 = 1.6;
/// Torch light reach and colour (linear; dimmed by day).
const TORCH_RADIUS: f32 = 9.0;
const TORCH_COLOR: [f32; 3] = [1.9, 1.15, 0.5];
/// Lamp post light: further and whiter than a torch.
const LAMP_RADIUS: f32 = 13.0;
const LAMP_COLOR: [f32; 3] = [2.2, 1.9, 1.3];

/// Light sources: torches around the keep (always lit) and powered lamp posts. Torches are
/// drawn here too (a post with a flickering flame).
#[allow(clippy::too_many_arguments)]
fn place_lights(
    time: Res<Time>,
    frame: Res<vs_core::FrameTime>,
    preview: Res<LightPreview>,
    day: Res<AlwaysDay>,
    mesh: Res<crate::draw::UnitMesh>,
    records: Option<Res<crate::records::Records>>,
    nav: Option<Res<crate::navigation::Navigation>>,
    mut rq: ResMut<RenderQueue>,
) {
    let _profile = vs_core::profile::scope("page: place_lights");
    let keeps: Vec<crate::keep::Keep> = records.as_ref().map(|r| r.players.iter().filter(|s| !s.fallen).map(|s| crate::known::keep(s, None)).collect()).unwrap_or_default();
    let strength = lamp_strength(drawn_time(&time, &preview, &day));
    let t = frame.elapsed as f32;
    let scale = |c: [f32; 3], s: f32| c.map(|v| v * s);
    // Torches round every keep.
    for (keep, nav) in keeps.iter().filter_map(|k| nav.as_ref().map(|n| (k, n))) {
        let c = keep.base.as_vec3() + Vec3::new(0.5, 0.0, 0.5);
        let r = keep.half as f32 + TORCH_OUT;
        for (i, (dx, dz)) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].into_iter().enumerate() {
            let x = c.x + dx * r;
            let z = c.z + dz * r;
            let ground = nav.ground(x, z).unwrap_or(keep.base.y) as f32;
            let foot = Vec3::new(x, ground, z);
            crate::draw::cube(&mut rq, mesh.0, foot + Vec3::Y * 0.6, Vec3::new(0.12, 1.2, 0.12), vs_core::glam::Quat::IDENTITY, [0.35, 0.24, 0.14, 1.0]);
            let flicker = 1.0 + 0.08 * (t * 9.0 + i as f32 * 1.7).sin() + 0.05 * (t * 23.0 + i as f32).sin();
            let flame = foot + Vec3::Y * 1.3;
            crate::draw::cube(&mut rq, mesh.0, flame, Vec3::splat(0.22 * flicker), vs_core::glam::Quat::IDENTITY, [1.0, 0.72, 0.25, 1.0]);
            rq.light(vs_render::PointLight { position: flame + Vec3::Y * 0.3, color: scale(TORCH_COLOR, strength * flicker), radius: TORCH_RADIUS });
        }
    }
    for (b, _) in records.iter().flat_map(|r| r.buildings()) {
        if b.kind == crate::buildings::BuildingKind::Lamp && b.stage == crate::view::Stage::Done && b.powered == Some(true) {
            let head = Vec3::new(b.area.min[0] as f32 + 0.5, b.floor as f32 + 2.5, b.area.min[1] as f32 + 0.5);
            rq.light(vs_render::PointLight { position: head + Vec3::Y * 0.6, color: scale(LAMP_COLOR, strength), radius: LAMP_RADIUS });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_starts_in_the_morning_and_night_follows_the_day() {
        assert!(daylight(time_of_day(0)) > 0.9, "full daylight at the start");
        let ticks_per_day = (DAY_LENGTH_SECS * crate::FIXED_HZ) as u64;
        let midnight = ((1.0 - START) * ticks_per_day as f32) as u64;
        assert!(daylight(time_of_day(midnight)) < 0.01, "dark at midnight");
        assert_eq!(day_number(0), 1);
        assert_eq!(day_number(midnight + 10), 2);
        assert!(clock_text(0).starts_with("Day 1 · 07:12"), "{}", clock_text(0));
    }

    #[test]
    fn nights_stay_bright_enough_to_play() {
        let (night, sky) = lighting_at(0.0);
        let brightness: f32 = night.sky_ambient.iter().sum::<f32>() + night.sun_color.iter().sum::<f32>();
        assert!(brightness > 0.45, "night light {brightness}");
        assert!(sky.iter().all(|c| *c < 0.3), "dark sky");
    }
}
