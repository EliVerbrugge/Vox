//! Minimap: a small top-down picture of the world plus markers (keep, ore deposits, markets, units,
//! enemies, the camera's view). Presentation only; the web layer draws it.

#![allow(clippy::disallowed_methods)] // presentation only: not simulation state

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, Vec2, Vec3};
use vs_core::{App, FrameTime, Plugin};
use vs_voxel::{BlockRegistry, VoxelWorld};

use crate::FrameSet;
use crate::controls::RtsCamera;
use crate::navigation::Navigation;
use crate::world::{Blocks, OreDeposits, WorldBounds};

/// Pixels per side of the terrain picture.
pub const SIZE: u32 = 128;
/// Seconds between terrain redraws (digging and building change it slowly).
const REDRAW_SECS: f64 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerKind {
    Keep,
    Iron,
    Gold,
    Worker,
    Soldier,
    Enemy,
    Cart,
    Boat,
    Spawn,
    /// A neutral market.
    Market,
    /// Another player's keep.
    RivalKeep,
}

/// A point on the minimap, in 0..1 map coordinates (x right, y down = +z).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Marker {
    pub kind: MarkerKind,
    pub at: [f32; 2],
}

#[derive(Resource, Debug, Default)]
pub struct Minimap {
    /// RGBA, `SIZE`×`SIZE`, row-major (+z downwards).
    pub pixels: Vec<u8>,
    /// Bumped whenever `pixels` changes, so the web layer re-uploads only then.
    pub version: u32,
    pub markers: Vec<Marker>,
    /// The camera's focus and a rough half-size of what it sees, in map coordinates.
    pub view: [f32; 4],
    /// World x/z of the map's minimum corner, and its size in blocks.
    pub origin: Vec2,
    pub extent: f32,
    last_draw: Option<f64>,
    /// Deposits that still have ore (rechecked with the terrain).
    live_deposits: Vec<(IVec2, bool)>,
}

impl Minimap {
    /// World x/z for a point in map coordinates (0..1), e.g. a click.
    pub fn to_world(&self, at: Vec2) -> Vec2 {
        self.origin + at * self.extent
    }

    fn to_map(&self, p: Vec3) -> [f32; 2] {
        let m = (Vec2::new(p.x, p.z) - self.origin) / self.extent;
        [m.x, m.y]
    }
}

pub struct MinimapPlugin;

impl Plugin for MinimapPlugin {
    fn build(&self, app: &mut App) {
        let b = *app.world.resource::<WorldBounds>();
        let lo = b.min_block();
        let extent = (b.max_block().x - lo.x + 1) as f32;
        app.world.insert_resource(Minimap { origin: Vec2::new(lo.x as f32, lo.z as f32), extent, ..Default::default() });
        app.frame.add_systems(update_minimap.in_set(FrameSet::Draw));
    }
}

#[allow(clippy::too_many_arguments)]
fn update_minimap(
    time: Res<FrameTime>,
    nav: Res<Navigation>,
    world: Res<VoxelWorld>,
    reg: Res<BlockRegistry>,
    blocks: Res<Blocks>,
    deposits: Res<OreDeposits>,
    markets: Res<crate::markets::NeutralMarkets>,
    records: Res<crate::records::Records>,
    book: Res<crate::rules::RuleBook>,
    bounds: Res<WorldBounds>,
    camera: Res<RtsCamera>,
    mut map: ResMut<Minimap>,
    fog: Option<Res<crate::vision::Fog>>,
) {
    let _profile = vs_core::profile::scope("page: update_minimap");
    let me = crate::known::me(&records);
    let keeps = crate::players::PerPlayer(crate::known::keeps(&records));
    let keep = crate::known::my_keep(&records);
    let m = &mut *map;
    if m.last_draw.is_none_or(|t| time.elapsed - t >= REDRAW_SECS) {
        m.last_draw = Some(time.elapsed);
        draw_terrain(m, &nav, &world, &reg, fog.as_deref());
        m.live_deposits = deposits
            .0
            .iter()
            .filter(|d| d.remaining(&world, &blocks) > 0)
            .map(|d| (IVec2::new(d.center.x, d.center.z), d.gold))
            .collect();
        m.version = m.version.wrapping_add(1);
    }
    let mut markers = Vec::new();
    // Only gold (iron is everywhere: its markers drowned out the rest).
    for &(c, _) in m.live_deposits.iter().filter(|(_, gold)| *gold) {
        let at = m.to_map(Vec3::new(c.x as f32 + 0.5, 0.0, c.y as f32 + 0.5));
        markers.push(Marker { kind: MarkerKind::Gold, at });
    }
    for t in records.things.values() {
        let (kind, at) = match t {
            crate::view::Thing::Unit(u) if u.state == crate::view::UnitState::Sheltered => continue,
            crate::view::Thing::Unit(u) => {
                let kind = match (u.owner, crate::known::stats(&book, u).map(|s| s.role)) {
                    (None, _) => MarkerKind::Enemy,
                    (Some(_), Some(crate::rules::Role::Worker)) => MarkerKind::Worker,
                    (Some(_), _) => MarkerKind::Soldier,
                };
                (kind, u.pos)
            }
            crate::view::Thing::Vehicle(v) => (if v.kind == crate::view::VehicleKind::Boat { MarkerKind::Boat } else { MarkerKind::Cart }, v.pos),
            _ => continue,
        };
        markers.push(Marker { kind, at: m.to_map(crate::known::vec(at)) });
    }
    for mk in &markets.0 {
        markers.push(Marker { kind: MarkerKind::Market, at: m.to_map(mk.center.as_vec3()) });
    }
    for c in crate::enemy::spawn_points(&bounds, &keeps, me) {
        markers.push(Marker { kind: MarkerKind::Spawn, at: m.to_map(Vec3::new(c.x, 0.0, c.y)) });
    }
    for (p, k) in keeps.iter() {
        if p != me && !k.destroyed() {
            markers.push(Marker { kind: MarkerKind::RivalKeep, at: m.to_map(k.center()) });
        }
    }
    markers.push(Marker { kind: MarkerKind::Keep, at: m.to_map(keep.center()) });
    m.markers = markers;
    let f = m.to_map(camera.focus);
    // Roughly what's on screen: grows with zoom.
    let half = camera.distance * 0.9 / m.extent;
    m.view = [f[0], f[1], half * 1.6, half];
}

/// The terrain picture: ground colour, lighter higher up; under fog of war (`fog`) unseen ground
/// under mist and explored ground faded, as the world is drawn.
fn draw_terrain(m: &mut Minimap, nav: &Navigation, world: &VoxelWorld, reg: &BlockRegistry, fog: Option<&crate::vision::Fog>) {
    let n = SIZE as usize;
    m.pixels.resize(n * n * 4, 0);
    let step = m.extent / SIZE as f32;
    for py in 0..n {
        for px in 0..n {
            let x = (m.origin.x + (px as f32 + 0.5) * step).floor() as i32;
            let z = (m.origin.y + (py as f32 + 0.5) * step).floor() as i32;
            let col = IVec2::new(x, z);
            let rgb = match nav.surface_at(col) {
                Some(_) if nav.is_water(col) => [0.22, 0.52, 0.82],
                Some(s) => {
                    let top = world.get(s - vs_core::glam::IVec3::Y);
                    let c = reg.get(top).color;
                    // Higher ground is lighter.
                    let shade = (0.75 + (s.y as f32 - 24.0) * 0.02).clamp(0.6, 1.25);
                    [c[0] * shade, c[1] * shade, c[2] * shade]
                }
                None => [0.1, 0.1, 0.12],
            };
            let rgb = match fog.map(|f| f.state([x, z])) {
                Some(crate::vision::UNSEEN) => {
                    let grey = (rgb[0] * 0.299 + rgb[1] * 0.587 + rgb[2] * 0.114) * 0.10;
                    [0.11 + grey, 0.14 + grey, 0.20 + grey]
                }
                Some(crate::vision::EXPLORED) => {
                    let grey = rgb[0] * 0.299 + rgb[1] * 0.587 + rgb[2] * 0.114;
                    [(0.65 * grey + 0.35 * rgb[0]) * 0.52, (0.65 * grey + 0.35 * rgb[1]) * 0.57, (0.65 * grey + 0.35 * rgb[2]) * 0.68]
                }
                _ => rgb,
            };
            let i = (px + py * n) * 4;
            for k in 0..3 {
                m.pixels[i + k] = (rgb[k].clamp(0.0, 1.0) * 255.0) as u8;
            }
            m.pixels[i + 3] = 255;
        }
    }
}
