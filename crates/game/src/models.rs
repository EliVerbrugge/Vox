//! Detailed building models: houses, the tinkerer's workshop, windmills and turrets carved in
//! micro-voxels ([`RES`] to a block), a mix of medieval timber and stone with steampunk brass and
//! copper. Presentation only: the simulation knows nothing of them.
//!
//! A building is still made of the blocks its workers place (the chunk meshes draw those); its
//! model is a skin of small voxels round them, plus props. Each model is authored once per shape
//! (a [`Template`]): every voxel belongs to the nearest of the building's blocks, or is a prop,
//! shown once it's finished. Voxels inside a block that's in place are never seen, and those of a
//! block knocked out (or not built yet) go with it: a half-built or battered building shows just
//! what is standing. Moving parts (sails, turret heads, the workshop's gear and its toy car) are
//! meshes of their own.
#![allow(clippy::disallowed_methods)] // presentation only

use std::collections::{HashMap, HashSet};
use std::f32::consts::{FRAC_PI_2, TAU};

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, Mat4, Quat, Vec3};
use vs_core::{App, FrameTime, Plugin};
use vs_mesh::{BinaryGreedyMesher, Material, Mesher, Quad, Volume};
use vs_render::{Instance, MODEL_VARIATION, MeshData, MeshId, RenderQueue, Vertex};
use vs_voxel::{BlockId, VoxelWorld};

use crate::FrameSet;
use crate::buildings::BuildingKind;
use crate::known;
use crate::records::Records;
use crate::turrets::TurretKind;
use crate::view::Stage;
use crate::world::Blocks;

/// Micro-voxels along a block's edge.
pub const RES: i32 = 8;

// ---------------------------------------------------------------------------------------------
// Palette: bright, simple colours (sRGB, as picked). Index 0 is empty.

const PALETTE: [[u8; 3]; 56] = [
    [0, 0, 0],       // (empty)
    [244, 232, 204], // PLASTER
    [108, 68, 40],   // TIMBER
    [178, 116, 62],  // WOOD
    [218, 164, 100], // WOOD_LIGHT
    [214, 72, 52],   // ROOF
    [176, 50, 40],   // ROOF_DARK
    [180, 176, 166], // STONE
    [132, 128, 122], // STONE_DARK
    [176, 88, 62],   // BRICK
    [240, 186, 58],  // BRASS
    [212, 118, 62],  // COPPER
    [88, 176, 156],  // VERDIGRIS
    [72, 74, 86],    // IRON
    [164, 172, 186], // STEEL
    [255, 214, 120], // GLASS (warm, lit from inside)
    [134, 206, 246], // GLASS_BLUE
    [92, 176, 72],   // LEAF
    [236, 72, 96],   // FLOWER_RED
    [252, 216, 64],  // FLOWER_YELLOW
    [248, 246, 238], // CLOTH_WHITE
    [82, 146, 232],  // CLOTH_BLUE
    [230, 88, 78],   // CLOTH_RED
    [202, 198, 186], // STONE_LIGHT
    [196, 62, 52],   // DOOR
    [242, 232, 208], // CANVAS
    [176, 234, 255], // ICE
    [92, 172, 234],  // FROST
    [255, 140, 52],  // EMBER
    [122, 146, 80],  // OLIVE
    [56, 96, 158],   // NAVY
    [42, 40, 46],    // BLACK
    [255, 255, 255], // TEAM (tinted with the owner's colour)
    [66, 154, 160],  // ROOF_TEAL
    [46, 120, 130],  // ROOF_TEAL_DARK
    [34, 28, 26],    // DARK
    [150, 84, 50],   // BRICK_DARK
    [126, 82, 48],   // WOOD_DARK
    [252, 250, 244], // WHITE
    [210, 60, 60],   // RED
    [244, 200, 190], // PLASTER_PINK
    [196, 222, 240], // PLASTER_BLUE
    [246, 226, 160], // PLASTER_YELLOW
    [204, 234, 204], // PLASTER_GREEN
    // The demons (`demons`).
    [204, 56, 42],   // HIDE_RED
    [136, 30, 32],   // HIDE_RED_DARK
    [238, 224, 190], // BONE
    [255, 238, 96],  // EYE_YELLOW
    [255, 122, 28],  // LAVA
    [52, 38, 44],    // CHAR
    [132, 70, 178],  // HIDE_VIOLET
    [76, 38, 110],   // HIDE_VIOLET_DARK
    [160, 255, 120], // EYE_GREEN
    [236, 118, 108], // MAW
    [232, 84, 64],   // HIDE_RED_LIGHT
    [86, 60, 70],    // CHAR_LIGHT
];

const PLASTER: u8 = 1;
const TIMBER: u8 = 2;
const WOOD: u8 = 3;
const WOOD_LIGHT: u8 = 4;
const ROOF: u8 = 5;
const ROOF_DARK: u8 = 6;
const STONE: u8 = 7;
const STONE_DARK: u8 = 8;
const BRICK: u8 = 9;
const BRASS: u8 = 10;
const COPPER: u8 = 11;
const VERDIGRIS: u8 = 12;
pub(crate) const IRON: u8 = 13;
pub(crate) const STEEL: u8 = 14;
const GLASS: u8 = 15;
const GLASS_BLUE: u8 = 16;
const LEAF: u8 = 17;
const FLOWER_RED: u8 = 18;
pub(crate) const FLOWER_YELLOW: u8 = 19;
const CLOTH_WHITE: u8 = 20;
const CLOTH_BLUE: u8 = 21;
const CLOTH_RED: u8 = 22;
const STONE_LIGHT: u8 = 23;
const DOOR: u8 = 24;
const CANVAS: u8 = 25;
const ICE: u8 = 26;
const FROST: u8 = 27;
pub(crate) const EMBER: u8 = 28;
const OLIVE: u8 = 29;
const NAVY: u8 = 30;
const BLACK: u8 = 31;
const TEAM: u8 = 32;
const ROOF_TEAL: u8 = 33;
const ROOF_TEAL_DARK: u8 = 34;
pub(crate) const DARK: u8 = 35;
const BRICK_DARK: u8 = 36;
const WOOD_DARK: u8 = 37;
pub(crate) const WHITE: u8 = 38;
const RED: u8 = 39;
pub(crate) const HIDE_RED: u8 = 44;
pub(crate) const HIDE_RED_DARK: u8 = 45;
pub(crate) const BONE: u8 = 46;
pub(crate) const EYE_YELLOW: u8 = 47;
pub(crate) const LAVA: u8 = 48;
pub(crate) const CHAR: u8 = 49;
pub(crate) const HIDE_VIOLET: u8 = 50;
pub(crate) const HIDE_VIOLET_DARK: u8 = 51;
pub(crate) const EYE_GREEN: u8 = 52;
pub(crate) const MAW: u8 = 53;
pub(crate) const HIDE_RED_LIGHT: u8 = 54;
pub(crate) const CHAR_LIGHT: u8 = 55;
/// Row houses' walls, one each so neighbours differ.
const PAINTS: [u8; 5] = [PLASTER, 40, 41, 42, 43];

/// Marks a voxel as a prop: shown only once the building is finished.
const PROP: u8 = 0x80;

/// A palette colour as a vertex colour (linear).
pub(crate) fn colour(c: u8) -> [u8; 4] {
    let [r, g, b] = PALETTE[c as usize];
    [linear(r), linear(g), linear(b), 255]
}

fn linear(c: u8) -> u8 {
    let c = c as f32 / 255.0;
    let l = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    (l.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// A small integer hash, for picking among shades.
fn hash(p: IVec3) -> u32 {
    let mut h = (p.x as u32).wrapping_mul(0x8da6_b343) ^ (p.y as u32).wrapping_mul(0xd816_3841) ^ (p.z as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^ (h >> 15)
}

/// Dressed stone: courses three voxels high, stones five long, each a little lighter or darker.
fn stone(p: IVec3) -> u8 {
    let course = p.y.div_euclid(3);
    let along = (p.x + p.z + course * 2).div_euclid(5);
    match hash(IVec3::new(along, course, 7)) % 5 {
        0 => STONE_DARK,
        1 => STONE_LIGHT,
        _ => STONE,
    }
}

/// Bricks: courses two high, bricks four long, staggered.
fn brick(p: IVec3) -> u8 {
    let course = p.y.div_euclid(2);
    let along = (p.x + p.z + course * 2).div_euclid(4);
    if hash(IVec3::new(along, course, 3)).is_multiple_of(3) { BRICK_DARK } else { BRICK }
}

// ---------------------------------------------------------------------------------------------
// Sculpting

/// A box of micro-voxels, in micro units relative to the building's minimum corner at its floor.
#[derive(Clone)]
pub struct Sculpt {
    min: IVec3,
    size: IVec3,
    vox: Vec<u8>,
}

impl Sculpt {
    pub(crate) fn new(min: IVec3, max: IVec3) -> Self {
        let size = max - min;
        Self { min, size, vox: vec![0; (size.x * size.y * size.z) as usize] }
    }

    fn index(&self, p: IVec3) -> Option<usize> {
        let q = p - self.min;
        (q.cmpge(IVec3::ZERO).all() && q.cmplt(self.size).all()).then(|| (q.x + self.size.x * (q.z + self.size.z * q.y)) as usize)
    }

    fn position(&self, i: usize) -> IVec3 {
        let i = i as i32;
        let (sx, sz) = (self.size.x, self.size.z);
        self.min + IVec3::new(i % sx, i / (sx * sz), (i / sx) % sz)
    }

    fn get(&self, p: IVec3) -> u8 {
        self.index(p).map_or(0, |i| self.vox[i])
    }

    pub(crate) fn set(&mut self, p: IVec3, v: u8) {
        if let Some(i) = self.index(p) {
            self.vox[i] = v;
        }
    }

    /// Fill `lo..hi` with what `f` gives each voxel (0 leaves it as it is).
    pub(crate) fn fill_with(&mut self, lo: IVec3, hi: IVec3, mut f: impl FnMut(IVec3) -> u8) {
        for y in lo.y..hi.y {
            for z in lo.z..hi.z {
                for x in lo.x..hi.x {
                    let p = IVec3::new(x, y, z);
                    let v = f(p);
                    if v != 0 {
                        self.set(p, v);
                    }
                }
            }
        }
    }

    pub(crate) fn fill(&mut self, lo: IVec3, hi: IVec3, v: u8) {
        self.fill_with(lo, hi, |_| v);
    }

    fn clear(&mut self, lo: IVec3, hi: IVec3) {
        for y in lo.y..hi.y {
            for z in lo.z..hi.z {
                for x in lo.x..hi.x {
                    self.set(IVec3::new(x, y, z), 0);
                }
            }
        }
    }

    /// Recolour the outermost voxel seen looking along `dir` (a horizontal axis), over `across`
    /// (the other horizontal axis) and `up`. `f` gives the colour (0: leave it).
    fn paint(&mut self, dir: IVec3, across: std::ops::Range<i32>, up: std::ops::Range<i32>, f: impl Fn(i32, i32) -> u8) {
        let axis = if dir.x != 0 { 0 } else { 2 };
        let (lo, hi) = (self.min[axis], self.min[axis] + self.size[axis]);
        let along: Vec<i32> = if dir[axis] < 0 { (lo..hi).rev().collect() } else { (lo..hi).collect() };
        for a in across {
            for y in up.clone() {
                let c = f(a, y);
                if c == 0 {
                    continue;
                }
                for &k in &along {
                    let p = if axis == 0 { IVec3::new(k, y, a) } else { IVec3::new(a, y, k) };
                    let v = self.get(p);
                    if v != 0 {
                        self.set(p, c | (v & PROP));
                        break;
                    }
                }
            }
        }
    }

    /// Every filled voxel becomes a prop.
    fn into_props(mut self) -> Self {
        for v in &mut self.vox {
            if *v != 0 {
                *v |= PROP;
            }
        }
        self
    }

    /// Copy `other`'s filled voxels over this one's.
    fn stamp(&mut self, other: &Sculpt) {
        for (i, &v) in other.vox.iter().enumerate() {
            if v != 0 {
                self.set(other.position(i), v);
            }
        }
    }
}

/// One wall of a box-shaped building, `w` by `d` micro-voxels: positions on its outside are
/// `u` along it (from its low end), `y` up and `out` voxels out from the blocks (0: touching).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Side {
    /// The -z wall (the doorway's side).
    Front,
    /// The +z wall (towards the camera when it faces north).
    Back,
    Left,
    Right,
}

impl Side {
    const ALL: [Side; 4] = [Side::Front, Side::Back, Side::Left, Side::Right];

    fn length(self, w: i32, d: i32) -> i32 {
        match self {
            Side::Front | Side::Back => w,
            Side::Left | Side::Right => d,
        }
    }

    fn at(self, w: i32, d: i32, u: i32, y: i32, out: i32) -> IVec3 {
        match self {
            Side::Front => IVec3::new(u, y, -1 - out),
            Side::Back => IVec3::new(u, y, d + out),
            Side::Left => IVec3::new(-1 - out, y, u),
            Side::Right => IVec3::new(w + out, y, u),
        }
    }
}

/// A cylinder standing on `base` (its centre at `base.xz`, in voxel corners), radius `r`.
fn cylinder(s: &mut Sculpt, centre: (f32, f32), r: f32, ys: std::ops::Range<i32>, f: impl Fn(IVec3) -> u8) {
    let (lo, hi) = ((centre.0 - r).floor() as i32, (centre.0 + r).ceil() as i32);
    let (zlo, zhi) = ((centre.1 - r).floor() as i32, (centre.1 + r).ceil() as i32);
    s.fill_with(IVec3::new(lo, ys.start, zlo), IVec3::new(hi, ys.end, zhi), |p| {
        let (dx, dz) = (p.x as f32 + 0.5 - centre.0, p.z as f32 + 0.5 - centre.1);
        if dx * dx + dz * dz <= r * r { f(p) } else { 0 }
    });
}

/// A wooden barrel with iron hoops, standing at `at` (its minimum corner).
fn barrel(s: &mut Sculpt, at: IVec3) {
    cylinder(s, (at.x as f32 + 2.0, at.z as f32 + 2.0), 2.1, at.y..at.y + 6, |p| match p.y - at.y {
        1 | 4 => IRON | PROP,
        5 => WOOD_DARK | PROP,
        _ => WOOD | PROP,
    });
}

// ---------------------------------------------------------------------------------------------
// The models

/// A half-timbered cottage under a red tiled roof, its door left ajar. With the keep's levels
/// (`detail`) it gains flower boxes, a lantern and a rain barrel (2), a drying rack of laundry and
/// a stovepipe (3), attic windows and a weathervane (4). Upgraded: a brick chimney and a copper
/// cupola. In a row (`row`), the sides joined to a neighbour have no wall and no eaves, so the
/// walls and roofs run on from house to house, each painted its own colour.
fn house(w: i32, d: i32, upgraded: bool, detail: u8, row: Row) -> Sculpt {
    let (ww, dd) = (w * RES, d * RES);
    let plaster = PAINTS[row.paint as usize % PAINTS.len()];
    // How far walls (`-1..`), and roofs (`-3..`), reach out at each end: not at all where joined.
    let (wl, wr) = (if row.left { 0 } else { -1 }, if row.right { ww } else { ww + 1 });
    let (rl, rr) = (if row.left { 0 } else { -3 }, if row.right { ww } else { ww + 3 });
    let (mx, mz, fx, fz) = (w / 2, d / 2, w - 1, d - 1);
    let k = if d <= 4 { 1.0 } else { 0.75 };
    // Distance from the nearest eave (which overhangs the walls by three voxels), and the roof's
    // height there: it clears the blocks of its stepped roof everywhere.
    let eave = |z: i32| (z + 3).min(dd + 2 - z);
    let h = |z: i32| 25 + ((eave(z) - 3) as f32 * k).floor() as i32;
    let peak = (-3..dd + 3).map(h).max().unwrap_or(32);
    let mut s = Sculpt::new(IVec3::new(-12, 0, -12), IVec3::new(ww + 12, peak + 24, dd + 12));

    // A stone plinth, then plaster walls in a timber frame.
    s.fill_with(IVec3::new(wl, 0, -1), IVec3::new(wr, 3, dd + 1), stone);
    for side in Side::ALL {
        if (side == Side::Left && row.left) || (side == Side::Right && row.right) {
            continue;
        }
        let len = side.length(ww, dd);
        let along = |u: &i32| !matches!(side, Side::Front | Side::Back) || (wl..wr).contains(u);
        for u in (-1..len + 1).filter(along) {
            for y in 3..24 {
                s.set(side.at(ww, dd, u, y, 0), match frame(u, y, len) {
                    PLASTER => plaster,
                    c => c,
                });
            }
        }
        // Corner posts, standing a little proud (one shared post where two houses meet).
        for u in [-1, 0, len - 1, len].into_iter().filter(along) {
            for y in 0..24 {
                s.set(side.at(ww, dd, u, y, 1), TIMBER);
            }
        }
        // Windows in every other bay but the corners (and not the doorway).
        let bays = len / RES;
        for bay in (1..bays - 1).step_by(2) {
            if side == Side::Front && bay == mx {
                continue;
            }
            window(&mut s, ww, dd, side, bay * RES, detail >= 2);
        }
        if bays == 2 {
            window(&mut s, ww, dd, side, 0, detail >= 2);
        }
    }

    // The doorway: open, framed in timber, a door ajar inside it and a lantern beside it.
    let u0 = mx * RES;
    for out in 0..3 {
        s.clear(Side::Front.at(ww, dd, u0, 0, out), Side::Front.at(ww, dd, u0 + RES, 16, out) + IVec3::new(0, 0, 1));
    }
    let front = |s: &mut Sculpt, u: std::ops::Range<i32>, y: std::ops::Range<i32>, out: std::ops::Range<i32>, c: u8| {
        for o in out {
            for uu in u.clone() {
                for yy in y.clone() {
                    s.set(Side::Front.at(ww, dd, uu, yy, o), c);
                }
            }
        }
    };
    front(&mut s, u0 - 2..u0, 0..17, 0..2, TIMBER);
    front(&mut s, u0 + RES..u0 + RES + 2, 0..17, 0..2, TIMBER);
    front(&mut s, u0 - 2..u0 + RES + 2, 16..18, 0..2, TIMBER);
    front(&mut s, u0..u0 + RES, 0..1, 0..2, STONE_DARK);
    // The door swung in against the left jamb, with iron straps and a brass knob.
    s.fill_with(IVec3::new(u0, 0, 1), IVec3::new(u0 + 1, 15, 8), |p| if p.y == 3 || p.y == 11 { IRON } else { DOOR });
    s.set(IVec3::new(u0 + 1, 7, 6), BRASS);
    // The lantern: a warm glass box under a brass cap, on a bracket.
    if detail >= 2 {
        front(&mut s, u0 + RES + 3..u0 + RES + 4, 14..15, 1..3, TIMBER);
        front(&mut s, u0 + RES + 2..u0 + RES + 5, 11..13, 2..5, GLASS);
        front(&mut s, u0 + RES + 2..u0 + RES + 5, 13..14, 2..5, BRASS);
        front(&mut s, u0 + RES + 3..u0 + RES + 4, 10..11, 3..4, BRASS);
    }

    // The roof: tiles in rows, plaster gables, timber under the eaves.
    for x in rl..rr {
        for z in -3..dd + 3 {
            let hz = h(z);
            let inside = (-1..ww + 1).contains(&x) && (-1..dd + 1).contains(&z);
            let lo = if inside { 24 } else { hz - 3 };
            for y in lo..hz {
                let c = if y >= hz - 2 {
                    if (eave(z) / 2) % 2 == 0 { ROOF } else { ROOF_DARK }
                } else if inside {
                    if y == 24 || z == dd / 2 { TIMBER } else { plaster }
                } else {
                    TIMBER
                };
                s.set(IVec3::new(x, y, z), c);
            }
        }
    }
    // A round attic window in each gable (that shows).
    let gables = [(-1, !row.left), (ww, !row.right)];
    for x in gables.into_iter().filter(|g| g.1 && detail >= 4).map(|g| g.0) {
        for (z, y) in [(dd / 2 - 2, 27), (dd / 2 + 1, 27), (dd / 2 - 2, 28), (dd / 2 + 1, 28)] {
            if y < h(z) - 3 {
                s.set(IVec3::new(x, y, z), GLASS);
            }
        }
    }
    // A pennant in the owner's colour on the ridge.
    let ridge = h(dd / 2);
    s.fill(IVec3::new(1, ridge - 1, dd / 2), IVec3::new(2, ridge + 10, dd / 2 + 1), IRON);
    s.fill(IVec3::new(2, ridge + 6, dd / 2), IVec3::new(7, ridge + 10, dd / 2 + 1), TEAM);
    s.set(IVec3::new(7, ridge + 7, dd / 2), TEAM);
    s.set(IVec3::new(7, ridge + 8, dd / 2), TEAM);

    if upgraded {
        // The chimney in the back corner, brick with a stone cap and a copper pot.
        let (cx, cz) = (fx * RES, fz * RES);
        s.fill_with(IVec3::new(cx - 1, 18, cz - 1), IVec3::new(cx + 9, 41, cz + 9), brick);
        s.fill(IVec3::new(cx - 2, 41, cz - 2), IVec3::new(cx + 10, 43, cz + 10), STONE_DARK);
        s.fill(IVec3::new(cx + 2, 43, cz + 2), IVec3::new(cx + 6, 46, cz + 6), COPPER);
        s.fill(IVec3::new(cx + 3, 45, cz + 3), IVec3::new(cx + 5, 46, cz + 5), DARK);
        // The cupola over the raised peak: brass and glass under a green copper dome.
        let (px, pz) = (mx * RES, mz * RES);
        s.fill_with(IVec3::new(px - 1, 26, pz - 1), IVec3::new(px + 9, 41, pz + 9), |p| {
            let edge = (p.x == px - 1 || p.x == px + 8) && (p.z == pz - 1 || p.z == pz + 8);
            if edge || p.y < 34 || p.y >= 39 { BRASS } else { GLASS }
        });
        for (i, y) in (41..45).enumerate() {
            let i = i as i32;
            s.fill(IVec3::new(px - 1 + i, y, pz - 1 + i), IVec3::new(px + 9 - i, y + 1, pz + 9 - i), VERDIGRIS);
        }
        s.fill(IVec3::new(px + 3, 45, pz + 3), IVec3::new(px + 5, 49, pz + 5), BRASS);
    } else if detail >= 3 {
        // A copper stovepipe through the roof.
        let (cx, cz) = (fx * RES + 3, fz * RES + 2);
        let top = h(cz) + 6;
        s.fill_with(IVec3::new(cx, h(cz) - 3, cz), IVec3::new(cx + 2, top, cz + 2), |p| if p.y == top - 4 { BRASS | PROP } else { COPPER | PROP });
        s.fill(IVec3::new(cx - 1, top, cz - 1), IVec3::new(cx + 3, top + 1, cz + 3), IRON | PROP);
    }

    if detail >= 4 {
        // A weathervane on the ridge: a brass arrow on an iron rod.
        let x = ww - 5;
        s.fill(IVec3::new(x, ridge - 1, dd / 2), IVec3::new(x + 1, ridge + 7, dd / 2 + 1), IRON | PROP);
        s.fill(IVec3::new(x - 3, ridge + 5, dd / 2), IVec3::new(x + 4, ridge + 6, dd / 2 + 1), BRASS | PROP);
        s.fill(IVec3::new(x + 3, ridge + 4, dd / 2), IVec3::new(x + 4, ridge + 7, dd / 2 + 1), BRASS | PROP);
    }
    if detail >= 2 {
        // A rain barrel by the door.
        barrel(&mut s, IVec3::new(u0 - 8, 0, -7));
    }
    // (In a row, the rack would stand in the next yard: only the row's last house has one.)
    if detail < 3 || row.right {
        return s;
    }
    // The drying rack out in front of the back wall's right-hand end (facing the camera when it
    // looks north), hung with a sheet, a shirt and a pair of socks, a laundry basket under it.
    let z = dd + 6;
    for x in [ww - 8, ww + 7] {
        s.fill(IVec3::new(x, 0, z), IVec3::new(x + 1, 15, z + 1), TIMBER | PROP);
    }
    s.fill(IVec3::new(ww - 8, 14, z), IVec3::new(ww + 8, 15, z + 1), WOOD_LIGHT | PROP);
    s.fill(IVec3::new(ww - 7, 7, z), IVec3::new(ww - 3, 14, z + 1), CLOTH_WHITE | PROP);
    s.fill(IVec3::new(ww - 1, 9, z), IVec3::new(ww + 3, 14, z + 1), CLOTH_BLUE | PROP);
    s.fill(IVec3::new(ww - 2, 12, z), IVec3::new(ww + 4, 14, z + 1), CLOTH_BLUE | PROP);
    for x in [ww + 5, ww + 6] {
        s.fill(IVec3::new(x, 10, z), IVec3::new(x + 1, 14, z + 1), CLOTH_RED | PROP);
    }
    s.fill_with(IVec3::new(ww - 6, 0, z + 2), IVec3::new(ww - 2, 3, z + 5), |p| if p.y == 2 { CLOTH_WHITE | PROP } else { WOOD_LIGHT | PROP });
    s
}

/// The colour of a half-timbered wall at `u` along it and `y` up: sill, rail and plate beams,
/// posts at every block joint, and a diagonal brace in every other bay of the ground floor.
fn frame(u: i32, y: i32, len: i32) -> u8 {
    if y < 5 || (15..17).contains(&y) || y >= 22 {
        return TIMBER;
    }
    if u <= 0 || u >= len - 1 || u.rem_euclid(RES) == 0 {
        return TIMBER;
    }
    let (bay, a) = (u.div_euclid(RES), u.rem_euclid(RES));
    if y < 15 && bay % 2 == 0 && a == (y - 5) * 7 / 10 + 1 {
        return TIMBER;
    }
    PLASTER
}

/// A window in the bay starting `u0` along `side`: lit glass with a timber cross and frame, and
/// (`flowers`) a flower box below.
fn window(s: &mut Sculpt, w: i32, d: i32, side: Side, u0: i32, flowers: bool) {
    for u in u0 + 1..u0 + 7 {
        for y in 6..14 {
            let border = u == u0 + 1 || u == u0 + 6 || y == 6 || y == 13;
            if border {
                s.set(side.at(w, d, u, y, 1), TIMBER);
            } else {
                s.set(side.at(w, d, u, y, 0), if u == u0 + 4 || y == 10 { TIMBER } else { GLASS });
            }
        }
        if !flowers {
            continue;
        }
        for y in 4..6 {
            for out in 1..3 {
                s.set(side.at(w, d, u, y, out), WOOD | PROP);
            }
        }
        let flower = [FLOWER_RED, LEAF, FLOWER_YELLOW][(u - u0) as usize % 3];
        s.set(side.at(w, d, u, 6, 2), LEAF | PROP);
        s.set(side.at(w, d, u, 7, 2), flower | PROP);
    }
}

/// The tinkerer's workshop: a stone-footed plank shed with brass portholes and a double door, a
/// teal copper roof with a Tesla coil on it, a brick chimney, a steam pipe with a pressure gauge,
/// a boiler out at the side and a crate of parts. (A gear turns on the wall and a toy car drives
/// round out front: see [`Parts`].) Built from keep level 2; the pipe, the crate and the car
/// come at `detail` 3, the boiler and the coil at 4.
fn workshop(w: i32, d: i32, detail: u8) -> Sculpt {
    let (ww, dd) = (w * RES, d * RES);
    let k = if w <= 3 { 1.0 } else { 0.75 };
    let eave = |x: i32| (x + 3).min(ww + 2 - x);
    let h = |x: i32| 25 + ((eave(x) - 3) as f32 * k).floor() as i32;
    let peak = (-3..ww + 3).map(h).max().unwrap_or(32);
    let mut s = Sculpt::new(IVec3::new(-12, 0, -12), IVec3::new(ww + 12, peak.max(40) + 20, dd + 16));

    for side in Side::ALL {
        let len = side.length(ww, dd);
        for u in -1..len + 1 {
            for y in 0..8 {
                let p = side.at(ww, dd, u, y, 0);
                s.set(p, stone(p));
            }
            for y in 0..2 {
                s.set(side.at(ww, dd, u, y, 1), STONE_DARK);
            }
            for y in 8..24 {
                let c = match y {
                    8 | 9 => BRASS,
                    22 | 23 => TIMBER,
                    _ if u.rem_euclid(4) == 3 => WOOD,
                    _ => WOOD_LIGHT,
                };
                s.set(side.at(ww, dd, u, y, 0), c);
            }
        }
        // Riveted iron corner angles.
        for u in [-1, 0, len - 1, len] {
            for y in 0..24 {
                s.set(side.at(ww, dd, u, y, 1), if y % 4 == 2 { BRASS } else { IRON });
            }
        }
        let bays = len / RES;
        for bay in 0..bays {
            let u0 = bay * RES;
            match side {
                // The double door, and the gear's bay at the far end.
                Side::Back if bay == 0 => door(&mut s, ww, dd, u0),
                Side::Back if bay == bays - 1 && bays > 1 => {
                    s.fill(side.at(ww, dd, u0 + 2, 12, 0), side.at(ww, dd, u0 + 6, 18, 0) + IVec3::new(0, 0, 1), WOOD_DARK);
                }
                _ => porthole(&mut s, ww, dd, side, u0),
            }
        }
    }

    // The roof: standing-seam copper gone teal, ridge along z.
    for x in -3..ww + 3 {
        for z in -3..dd + 3 {
            let hx = h(x);
            let inside = (-1..ww + 1).contains(&x) && (-1..dd + 1).contains(&z);
            let lo = if inside { 24 } else { hx - 3 };
            for y in lo..hx {
                let c = if y >= hx - 2 {
                    if z.rem_euclid(4) == 0 { ROOF_TEAL_DARK } else { ROOF_TEAL }
                } else if inside {
                    if y == 24 || x == ww / 2 { TIMBER } else { WOOD_LIGHT }
                } else {
                    TIMBER
                };
                s.set(IVec3::new(x, y, z), c);
            }
        }
    }

    // The chimney over the corner block: brick, a brass band, an iron cap, sooty inside.
    s.fill_with(IVec3::new(-1, 20, -1), IVec3::new(9, 36, 9), brick);
    s.fill(IVec3::new(-1, 31, -1), IVec3::new(9, 32, 9), BRASS);
    s.fill(IVec3::new(-2, 36, -2), IVec3::new(10, 38, 10), IRON);
    s.fill(IVec3::new(1, 37, 1), IVec3::new(7, 38, 7), DARK);
    // A pennant in the owner's colour on it.
    s.fill(IVec3::new(-1, 38, -1), IVec3::new(0, 48, 0), IRON);
    s.fill(IVec3::new(0, 44, -1), IVec3::new(5, 48, 0), TEAM);

    let zc = dd / 2;
    if detail < 3 {
        return s;
    }
    // A copper steam pipe up the right wall, into it near the top, with a pressure gauge.
    s.fill(IVec3::new(ww + 1, 1, zc - 1), IVec3::new(ww + 3, 21, zc + 1), COPPER);
    s.fill(IVec3::new(ww, 19, zc - 1), IVec3::new(ww + 1, 21, zc + 1), COPPER);
    s.fill(IVec3::new(ww + 1, 6, zc - 1), IVec3::new(ww + 3, 7, zc + 1), BRASS);
    s.fill(IVec3::new(ww + 3, 11, zc - 2), IVec3::new(ww + 4, 15, zc + 2), BRASS);
    s.fill(IVec3::new(ww + 3, 12, zc - 1), IVec3::new(ww + 4, 14, zc + 1), WHITE);
    s.set(IVec3::new(ww + 3, 13, zc - 1), RED);

    // A crate of parts at the front corner, a brass cog on the lid.
    let (cx, cz) = (ww - 2, dd + 1);
    s.fill_with(IVec3::new(cx, 0, cz), IVec3::new(cx + 5, 5, cz + 4), |p| {
        let ex = p.x == cx || p.x == cx + 4;
        let ey = p.y == 0 || p.y == 4;
        let ez = p.z == cz || p.z == cz + 3;
        if (ex as u8 + ey as u8 + ez as u8) >= 2 { TIMBER | PROP } else { WOOD_LIGHT | PROP }
    });
    s.fill(IVec3::new(cx + 1, 5, cz + 1), IVec3::new(cx + 4, 6, cz + 3), BRASS | PROP);
    s.set(IVec3::new(cx + 2, 5, cz + 1), IRON | PROP);
    s.fill(IVec3::new(cx + 3, 6, cz + 2), IVec3::new(cx + 4, 8, cz + 3), STEEL | PROP);
    if detail < 4 {
        return s;
    }
    // Props: the boiler at the left, piped into the wall.
    cylinder(&mut s, (-5.0, zc as f32), 3.4, 0..14, |p| if p.y == 3 || p.y == 10 { BRASS | PROP } else { COPPER | PROP });
    cylinder(&mut s, (-5.0, zc as f32), 2.4, 14..16, |_| COPPER | PROP);
    s.fill(IVec3::new(-6, 16, zc - 1), IVec3::new(-5, 21, zc), IRON | PROP);
    s.fill(IVec3::new(-2, 9, zc - 1), IVec3::new(-1, 11, zc + 1), COPPER | PROP);
    // A Tesla coil on the ridge: copper windings, brass rings, a steel ball.
    let (tx, tz) = (ww / 2 - 1, dd - 6);
    let base = h(ww / 2) - 1;
    s.fill_with(IVec3::new(tx, base, tz), IVec3::new(tx + 2, base + 7, tz + 2), |p| if (p.y - base) % 2 == 1 { BRASS | PROP } else { COPPER | PROP });
    s.fill_with(IVec3::new(tx - 1, base + 7, tz - 1), IVec3::new(tx + 3, base + 10, tz + 3), |p| {
        let corner = (p.x == tx - 1 || p.x == tx + 2) && (p.z == tz - 1 || p.z == tz + 2);
        let cap = p.y != base + 8;
        if corner && cap { 0 } else { STEEL | PROP }
    });
    s
}

/// A brass porthole in the bay starting `u0`: a ring standing out round blue glass.
fn porthole(s: &mut Sculpt, w: i32, d: i32, side: Side, u0: i32) {
    for u in u0..u0 + RES {
        for y in 10..21 {
            let (du, dy) = (u as f32 + 0.5 - (u0 + 4) as f32, y as f32 + 0.5 - 15.5);
            let r2 = du * du + dy * dy;
            if r2 <= 4.5 {
                s.set(side.at(w, d, u, y, 0), GLASS_BLUE);
            } else if r2 <= 10.5 {
                s.set(side.at(w, d, u, y, 0), BRASS);
                s.set(side.at(w, d, u, y, 1), BRASS);
            }
        }
    }
}

/// The workshop's double door, in the bay starting `u0` of its back wall.
fn door(s: &mut Sculpt, w: i32, d: i32, u0: i32) {
    for u in u0 + 1..u0 + 7 {
        for y in 0..17 {
            if y == 16 && (u == u0 + 1 || u == u0 + 6) {
                continue;
            }
            let c = if u == u0 + 3 || u == u0 + 4 && y % 5 == 0 {
                WOOD_DARK
            } else if y == 3 || y == 12 {
                IRON
            } else {
                DOOR
            };
            s.set(Side::Back.at(w, d, u, y, 0), c);
            s.set(Side::Back.at(w, d, u, y, 1), c);
        }
    }
    s.set(Side::Back.at(w, d, u0 + 3, 8, 2), BRASS);
    s.set(Side::Back.at(w, d, u0 + 4, 8, 2), BRASS);
}

/// The windmill: a wide tower, stone below and boards above, banded in brass, under a red cap
/// with a pennant; an axle out to the front (+z) for the sails, a door at the side and a dynamo at
/// its foot. Built from keep level 2; the windows and the sacks come at `detail` 3, the dynamo at 4.
fn windmill(upgraded: bool, detail: u8) -> Sculpt {
    let top = if upgraded { 6 } else { 4 } * RES;
    let mut s = Sculpt::new(IVec3::new(-14, 0, -14), IVec3::new(22, top + 24, 22));
    let octagon = |p: IVec3, r: f32| {
        let (dx, dz) = ((p.x as f32 + 0.5 - 4.0).abs(), (p.z as f32 + 0.5 - 4.0).abs());
        dx <= r && dz <= r && dx + dz <= r * 1.5
    };
    let band = top * 2 / 5;
    s.fill_with(IVec3::new(-8, 0, -8), IVec3::new(16, top, 16), |p| {
        if !octagon(p, 7.0 - 1.5 * p.y as f32 / top as f32) {
            return 0;
        }
        match p.y {
            y if y == band || y == top - 1 => BRASS,
            y if y < band => stone(p),
            y if y % 3 == 0 => WOOD,
            _ => WOOD_LIGHT,
        }
    });
    // The cap: rings of red shingles, a brass finial, a pennant in the owner's colour.
    s.fill_with(IVec3::new(-8, top, -8), IVec3::new(16, top + 12, 16), |p| {
        let r = 7.5 - (p.y - top) as f32 * 0.6;
        if !octagon(p, r) {
            0
        } else if ((p.y - top) / 2) % 2 == 0 {
            ROOF
        } else {
            ROOF_DARK
        }
    });
    s.fill(IVec3::new(3, top + 11, 3), IVec3::new(5, top + 14, 5), BRASS);
    s.fill(IVec3::new(4, top + 14, 4), IVec3::new(5, top + 21, 5), IRON);
    s.fill(IVec3::new(5, top + 17, 4), IVec3::new(10, top + 21, 5), TEAM);
    s.fill(IVec3::new(10, top + 18, 4), IVec3::new(11, top + 20, 5), TEAM);
    // The door on the right, a step before it; windows round the top.
    s.paint(IVec3::NEG_X, 2..6, 0..9, |z, y| if y == 8 && (z == 2 || z == 5) { 0 } else if y < 8 && (z == 2 || z == 5) { TIMBER } else { DOOR });
    s.fill(IVec3::new(11, 0, 2), IVec3::new(13, 1, 6), STONE_DARK);
    let wy = top * 3 / 5;
    for dir in [IVec3::NEG_X, IVec3::X, IVec3::Z].into_iter().filter(|_| detail >= 3) {
        s.paint(dir, 2..6, wy..wy + 6, |a, y| if a == 2 || a == 5 || y == wy || y == wy + 5 { TIMBER } else { GLASS });
    }
    // The axle the sails turn on, out of the front.
    let hub = top - 4;
    s.fill(IVec3::new(3, hub, 8), IVec3::new(5, hub + 2, 13), IRON);
    s.fill(IVec3::new(2, hub - 1, 8), IVec3::new(6, hub + 3, 10), BRASS);
    if detail < 3 {
        return s;
    }
    // Props: flour sacks at the back, and a dynamo at its foot (copper windings between iron end
    // caps), cabled to the tower.
    for (x, z) in [(0, -8), (4, -7)] {
        s.fill(IVec3::new(x, 0, z), IVec3::new(x + 3, 3, z + 3), CANVAS | PROP);
        s.set(IVec3::new(x + 1, 3, z + 1), TIMBER | PROP);
    }
    if detail < 4 {
        return s;
    }
    s.fill_with(IVec3::new(-7, 0, 2), IVec3::new(-3, 4, 7), |p| match p.z {
        2 | 6 => IRON | PROP,
        z if z % 2 == 0 => BRASS | PROP,
        _ => COPPER | PROP,
    });
    s.fill(IVec3::new(-3, 3, 4), IVec3::new(-1, 4, 5), BLACK | PROP);
    s
}

/// A turret's tower: each kind its own shape and colours, so they tell apart at a glance, with a
/// band in the owner's colour. Bolt: a timber watchtower under a red banner. Frost: a round white
/// spire crowned with ice. Blast: a squat dark bastion striped orange and black. Sniper: a slim
/// green tower in a cross-braced frame, with a tall mast. Naval: a lighthouse-striped mount on a raft.
/// The banner (keep level 2), the icicles and the mast (3) and the lifebuoy (4) come with `detail`.
/// (The blocks are 0..8 across and 0..16 up; the skin is the voxel layer round them.)
fn turret(kind: TurretKind, detail: u8) -> Sculpt {
    let mut s = Sculpt::new(IVec3::new(-14, 0, -14), IVec3::new(22, 34, 22));
    let mut props = Sculpt::new(IVec3::new(-14, 0, -14), IVec3::new(22, 34, 22));
    let (lo, hi) = (IVec3::new(-1, 0, -1), IVec3::new(9, 0, 9));
    let at = |y: i32| (IVec3::new(lo.x, y, lo.z), IVec3::new(hi.x, y, hi.z));
    let grow = |n: i32, y0: i32, y1: i32| (IVec3::new(lo.x - n, y0, lo.z - n), IVec3::new(hi.x + n, y1, hi.z + n));
    match kind {
        TurretKind::Bolt => {
            let (a, b) = grow(1, 0, 2);
            s.fill(a, b, STONE);
            // Upright planks, every third darker, and stout corner posts that rise past the deck.
            let (a, _) = at(2);
            s.fill_with(a, IVec3::new(hi.x, 14, hi.z), |p| if p.y == 12 { TEAM } else if (p.x + p.z).rem_euclid(3) == 0 { WOOD_DARK } else { WOOD });
            let (a, b) = grow(1, 14, 17);
            s.fill_with(a, b, |p| if p.y < 16 && (p.x == a.x || p.z == a.z || p.x == b.x - 1 || p.z == b.z - 1) { TIMBER } else { WOOD_LIGHT });
            for (x, z) in [(-2, -2), (8, -2), (-2, 8), (8, 8)] {
                s.fill(IVec3::new(x, 0, z), IVec3::new(x + 2, 19, z + 2), TIMBER);
            }
            // One big red banner down the front, swallow-tailed.
            for x in (2..6).filter(|_| detail >= 2) {
                for y in 4..12 {
                    if y == 4 && (x == 3 || x == 4) {
                        continue;
                    }
                    s.set(IVec3::new(x, y, 9), if y == 11 { BRASS } else { CLOTH_RED });
                }
            }
        }
        TurretKind::Frost => {
            cylinder(&mut s, (4.0, 4.0), 6.8, 0..2, |_| STONE_LIGHT);
            cylinder(&mut s, (4.0, 4.0), 5.9, 2..14, |p| match p.y {
                12 => TEAM,
                6 => ICE,
                _ => WHITE,
            });
            cylinder(&mut s, (4.0, 4.0), 6.6, 14..17, |p| if p.y == 16 { ICE } else { FROST });
            // A crown of ice spikes round the deck, and icicles under its rim.
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0 + 0.4;
                let (x, z) = ((4.0 + 5.6 * a.cos()).floor() as i32, (4.0 + 5.6 * a.sin()).floor() as i32);
                let h = [3, 2, 3, 1][i % 4];
                props.fill(IVec3::new(x, 17, z), IVec3::new(x + 1, 17 + h, z + 1), ICE);
                if detail >= 3 {
                    props.fill(IVec3::new(x, 11 + i as i32 % 2, z), IVec3::new(x + 1, 14, z + 1), ICE);
                }
            }
        }
        TurretKind::Blast => {
            // Squat and wide: a broad dark footing, a dark body, a deck striped like a warning.
            let (a, b) = grow(2, 0, 5);
            s.fill_with(a, b, |p| if p.y == 4 { IRON } else { STONE_DARK });
            let (a, _) = at(5);
            s.fill_with(a, IVec3::new(hi.x, 14, hi.z), |p| if p.y == 12 { TEAM } else { IRON });
            let (a, b) = grow(2, 14, 17);
            s.fill_with(a, b, |p| if p.y == 16 { IRON } else if (p.x + p.z + p.y).rem_euclid(4) < 2 { EMBER } else { BLACK });
            // Glowing vents in the front and the sides.
            for (side, u) in [(Side::Back, 3), (Side::Left, 3), (Side::Right, 3)] {
                for y in 7..10 {
                    for du in 0..2 {
                        s.set(side.at(8, 8, u + du, y, 0), EMBER);
                    }
                }
            }
            // Cannonballs stacked at its foot.
            for (x, y, z) in [(11, 0, 2), (13, 0, 2), (11, 0, 4), (13, 0, 4), (12, 2, 3)] {
                props.fill(IVec3::new(x, y, z), IVec3::new(x + 2, y + 2, z + 2), BLACK);
            }
        }
        TurretKind::Sniper => {
            let (a, b) = grow(0, 0, 2);
            s.fill(a, b, STONE);
            let (a, _) = at(2);
            s.fill_with(a, IVec3::new(hi.x, 17, hi.z), |p| match p.y {
                12 => TEAM,
                16 => WOOD_DARK,
                _ => OLIVE,
            });
            // A cross-braced frame round it, a step out, corner posts and all.
            let (fl, fh) = (lo - IVec3::new(1, 0, 1), hi);
            for (x, z) in [(fl.x, fl.z), (fh.x, fl.z), (fl.x, fh.z), (fh.x, fh.z)] {
                props.fill(IVec3::new(x, 0, z), IVec3::new(x + 1, 17, z + 1), WOOD_DARK);
            }
            for y in 0..16 {
                let u = y * 10 / 16;
                for v in [u, 9 - u] {
                    props.set(IVec3::new(fl.x + 1 + v, y, fl.z), WOOD_LIGHT);
                    props.set(IVec3::new(fl.x + 1 + v, y, fh.z), WOOD_LIGHT);
                    props.set(IVec3::new(fl.x, y, fl.z + 1 + v), WOOD_LIGHT);
                    props.set(IVec3::new(fh.x, y, fl.z + 1 + v), WOOD_LIGHT);
                }
            }
            // A tall mast with a green pennant: the one you see from across the map.
            if detail < 3 {
                s.stamp(&props.into_props());
                return s;
            }
            props.fill(IVec3::new(fl.x, 17, fl.z), IVec3::new(fl.x + 1, 32, fl.z + 1), TIMBER);
            props.set(IVec3::new(fl.x, 32, fl.z), BRASS);
            for x in 0..6 {
                for y in 27 + x / 2..32 - x / 2 {
                    props.set(IVec3::new(fl.x + 1 + x, y, fl.z), LEAF);
                }
            }
        }
        TurretKind::Naval => {
            // The raft: a plus of logs under a plank deck, round the mount.
            let arms = [(IVec3::new(-9, 0, -1), IVec3::new(17, 9, 9)), (IVec3::new(-1, 0, -9), IVec3::new(9, 9, 17))];
            for (a, b) in arms {
                s.fill_with(a, b, |p| if p.y == 8 { WOOD_LIGHT } else { WOOD });
            }
            // A lifebuoy on the front end.
            for x in (0..9).filter(|_| detail >= 4) {
                for y in 1..10 {
                    let (dx, dy) = (x as f32 + 0.5 - 4.5, y as f32 + 0.5 - 5.5);
                    let r = (dx * dx + dy * dy).sqrt();
                    if (2.2..=4.2).contains(&r) {
                        let quarter = (dx > 0.0) == (dy > 0.0);
                        props.set(IVec3::new(x, y, 17), if quarter { CLOTH_RED } else { CLOTH_WHITE });
                    }
                }
            }
            // The mount, striped like a lighthouse.
            let (a, _) = at(9);
            s.fill_with(a, IVec3::new(hi.x, 14, hi.z), |p| if p.y == 12 { TEAM } else if p.y.div_euclid(2) % 2 == 0 { NAVY } else { WHITE });
            let (a, b) = grow(1, 14, 17);
            s.fill_with(a, b, |p| if p.y == 16 { WOOD_LIGHT } else { NAVY });
        }
    }
    s.stamp(&props.into_props());
    s
}

/// The sails, centred on the hub, in the xy plane: four lattice blades of canvas round a brass hub.
fn sails() -> Sculpt {
    let mut s = Sculpt::new(IVec3::new(-18, -18, -3), IVec3::new(18, 18, 3));
    let mut blade = Vec::new();
    for x in 2..17 {
        for y in -1..1 {
            for z in -1..1 {
                blade.push((IVec3::new(x, y, z), TIMBER));
            }
        }
    }
    for x in 4..17 {
        for y in 1..6 {
            let frame = x == 4 || x == 16 || y == 5 || x % 3 == 1;
            blade.push((IVec3::new(x, y, 0), if frame { WOOD_LIGHT } else { CANVAS }));
        }
    }
    // Four of them, a quarter turn apart (exact on the voxel grid: (x, y) -> (-y-1, x)).
    for (p, c) in blade {
        let mut q = p;
        for _ in 0..4 {
            s.set(q, c);
            q = IVec3::new(-q.y - 1, q.x, q.z);
        }
    }
    s.fill(IVec3::new(-2, -2, -2), IVec3::new(2, 2, 2), BRASS);
    s.fill(IVec3::new(-1, -1, 2), IVec3::new(1, 1, 3), IRON);
    s
}

/// A turret's head, centred on its middle, aiming along +x: one bold piece each, in its kind's
/// colours, on an iron turntable.
fn head(kind: TurretKind) -> Sculpt {
    let mut s = Sculpt::new(IVec3::new(-10, -6, -10), IVec3::new(18, 12, 10));
    cylinder(&mut s, (0.0, 0.0), 3.5, -4..-3, |_| IRON);
    match kind {
        TurretKind::Bolt => {
            // A big crossbow: a stock on a post, a wide bow, a bolt laid ready.
            s.fill(IVec3::new(-1, -3, -1), IVec3::new(1, -1, 1), TIMBER);
            s.fill(IVec3::new(-6, -1, -1), IVec3::new(5, 1, 1), WOOD);
            for z in -7i32..7 {
                let back = (z.abs() - 3).max(0) / 2;
                s.fill(IVec3::new(4 - back, -1, z), IVec3::new(5 - back, 1, z + 1), CLOTH_RED);
            }
            for z in -6i32..6 {
                s.set(IVec3::new(3 - (6 - z.abs()) * 5 / 6, 0, z), CLOTH_WHITE);
            }
            s.fill(IVec3::new(-4, 1, 0), IVec3::new(7, 2, 1), WOOD_LIGHT);
            s.fill(IVec3::new(7, 1, 0), IVec3::new(9, 2, 1), STEEL);
        }
        TurretKind::Frost => {
            // An ice crystal in a brass collar, its point aimed.
            cylinder(&mut s, (0.0, 0.0), 3.2, -3..-1, |_| BRASS);
            s.fill_with(IVec3::new(-6, -2, -5), IVec3::new(6, 11, 5), |p| {
                let (x, y, z) = (p.x as f32 + 0.5, p.y as f32 + 0.5 - 4.0, p.z as f32 + 0.5);
                let d = x.abs() / 5.5 + y.abs() / 6.0 + z.abs() / 4.0;
                if d > 1.0 {
                    0
                } else if (p.x + p.y).rem_euclid(5) == 0 {
                    WHITE
                } else if x > 1.0 {
                    ICE
                } else {
                    FROST
                }
            });
        }
        TurretKind::Blast => {
            // A fat mortar, banded in orange, on a black block.
            s.fill(IVec3::new(-3, -3, -3), IVec3::new(3, -1, 3), BLACK);
            s.fill_with(IVec3::new(-4, -1, -3), IVec3::new(7, 5, 3), |p| {
                let (dy, dz) = (p.y as f32 + 0.5 - 2.0, p.z as f32 + 0.5);
                let r = (dy * dy + dz * dz).sqrt();
                if r > 3.0 {
                    0
                } else if p.x == 5 && r < 1.8 {
                    DARK
                } else if p.x == 0 || p.x == 4 {
                    EMBER
                } else {
                    IRON
                }
            });
            s.fill(IVec3::new(6, -1, -3), IVec3::new(7, 5, 3), 0);
        }
        TurretKind::Sniper => {
            // A long rifle: a green stock, a steel barrel, a brass scope.
            s.fill(IVec3::new(-1, -3, -1), IVec3::new(1, -1, 1), TIMBER);
            s.fill(IVec3::new(-7, -1, -1), IVec3::new(2, 1, 1), OLIVE);
            s.fill(IVec3::new(-7, -2, -1), IVec3::new(-5, -1, 1), OLIVE);
            s.fill(IVec3::new(2, 0, 0), IVec3::new(16, 1, 1), STEEL);
            s.fill(IVec3::new(15, -1, -1), IVec3::new(17, 2, 1), IRON);
            s.fill(IVec3::new(-2, 1, -1), IVec3::new(5, 3, 1), BRASS);
            s.fill(IVec3::new(5, 1, -1), IVec3::new(6, 3, 1), GLASS_BLUE);
        }
        TurretKind::Naval => {
            // A deck gun: a navy barrel behind a white shield.
            s.fill(IVec3::new(-3, -3, -3), IVec3::new(3, -1, 3), NAVY);
            s.fill(IVec3::new(-4, -1, -1), IVec3::new(9, 2, 2), NAVY);
            s.fill(IVec3::new(8, -1, -1), IVec3::new(9, 2, 2), BRASS);
            s.fill(IVec3::new(1, -2, -4), IVec3::new(2, 5, 5), WHITE);
            s.fill(IVec3::new(1, 4, -4), IVec3::new(2, 5, 5), NAVY);
        }
    }
    s
}

/// The workshop's toy car, aiming along +x, wheels on the ground at y 0.
fn car() -> Sculpt {
    let mut s = Sculpt::new(IVec3::new(-5, -1, -5), IVec3::new(6, 9, 5));
    s.fill_with(IVec3::new(-3, 1, -2), IVec3::new(3, 3, 2), |p| if p.y == 2 && (p.z == -1 || p.z == 0) { FLOWER_YELLOW } else { CLOTH_RED });
    s.fill(IVec3::new(-1, 3, -1), IVec3::new(2, 4, 1), GLASS_BLUE);
    s.fill(IVec3::new(-3, 4, -2), IVec3::new(-2, 5, 2), BLACK);
    s.fill(IVec3::new(-3, 3, -1), IVec3::new(-2, 4, 1), BLACK);
    for (x, z) in [(-3, -3), (1, -3), (-3, 2), (1, 2)] {
        s.fill(IVec3::new(x, 0, z), IVec3::new(x + 2, 2, z + 1), BLACK);
    }
    for (x, z) in [(-2, -3), (2, -3), (-2, 2), (2, 2)] {
        s.set(IVec3::new(x, 1, z), BRASS);
    }
    s.fill(IVec3::new(3, 1, -2), IVec3::new(4, 2, -1), GLASS);
    s.fill(IVec3::new(3, 1, 1), IVec3::new(4, 2, 2), GLASS);
    s.fill(IVec3::new(-2, 3, 1), IVec3::new(-1, 7, 2), IRON);
    s.set(IVec3::new(-2, 7, 1), FLOWER_RED);
    s
}

/// A brass gear, centred, in the xy plane (turning about z).
fn gear() -> Sculpt {
    let mut s = Sculpt::new(IVec3::new(-6, -6, -1), IVec3::new(6, 6, 2));
    for x in -6..6 {
        for y in -6..6 {
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            let r = (cx * cx + cy * cy).sqrt();
            let tooth = ((cy.atan2(cx) / TAU * 8.0).rem_euclid(1.0)) < 0.5;
            if r <= 1.3 {
                s.fill(IVec3::new(x, y, -1), IVec3::new(x + 1, y + 1, 2), IRON);
            } else if (2.4..=3.6).contains(&r) || (r < 2.4 && (cx.abs() < 0.6 || cy.abs() < 0.6)) || (r <= 4.8 && r > 3.6 && tooth) {
                s.set(IVec3::new(x, y, 0), BRASS);
            }
        }
    }
    s
}

// ---------------------------------------------------------------------------------------------
// The other buildings: each block clad in a skin of its own material, then each kind's details.

/// The colour of the skin over a block of `block` (at `cell`) at voxel `p`: boards for planks
/// (along x on top, in courses up the sides), dressed stone, bricks, tiles, lit glass.
fn block_paint(blocks: &Blocks, block: BlockId, cell: IVec3, p: IVec3) -> u8 {
    let top = p.y >= (cell.y + 1) * RES;
    let boards = |light: u8, dark: u8| if (if top { p.z } else { p.y }).rem_euclid(4) == 3 { dark } else { light };
    if block == blocks.beam {
        TIMBER
    } else if block == blocks.planks {
        boards(WOOD, WOOD_DARK)
    } else if block == blocks.dark_planks {
        boards(WOOD_DARK, TIMBER)
    } else if block == blocks.birch_planks {
        boards(WOOD_LIGHT, WOOD)
    } else if block == blocks.dark_bricks {
        brick(p)
    } else if block == blocks.roof_tiles {
        if p.z.rem_euclid(4) < 2 { ROOF } else { ROOF_DARK }
    } else if block == blocks.lamp {
        GLASS
    } else {
        stone(p)
    }
}

/// Clads every block of `cells` in a box of voxels one bigger all round, coloured by `paint`.
fn clad(s: &mut Sculpt, cells: &[(IVec3, BlockId)], paint: impl Fn(BlockId, IVec3, IVec3) -> u8) {
    for &(c, block) in cells {
        let lo = c * RES - IVec3::ONE;
        s.fill_with(lo, lo + IVec3::splat(RES + 2), |p| paint(block, c, p));
    }
}

/// A pennant in the owner's colour on an iron pole standing on `at`.
fn pennant(s: &mut Sculpt, at: IVec3) {
    s.fill(at, at + IVec3::new(1, 11, 1), IRON);
    s.fill(at + IVec3::new(1, 7, 0), at + IVec3::new(6, 11, 1), TEAM);
    s.fill(at + IVec3::new(6, 8, 0), at + IVec3::new(7, 10, 1), TEAM);
}

/// A lantern hung from a bracket off a post's side at `at` (the bracket's root), facing -z.
fn lantern(s: &mut Sculpt, at: IVec3) {
    s.fill(at + IVec3::new(0, 0, -3), at + IVec3::new(1, 1, 0), TIMBER | PROP);
    s.fill(at + IVec3::new(-1, -4, -5), at + IVec3::new(2, -1, -2), GLASS | PROP);
    s.fill(at + IVec3::new(-1, -1, -5), at + IVec3::new(2, 0, -2), BRASS | PROP);
}

/// A log lying along x from `at` (its minimum corner), `len` long.
fn log(s: &mut Sculpt, at: IVec3, len: i32) {
    s.fill_with(at, at + IVec3::new(len, 3, 3), |p| {
        let end = p.x == at.x || p.x == at.x + len - 1;
        let corner = (p.y - at.y != 1) && (p.z - at.z != 1);
        if corner { 0 } else if end { WOOD_LIGHT | PROP } else { TIMBER | PROP }
    });
}

/// A crate, `n` voxels a side, at `at`.
fn crate_box(s: &mut Sculpt, at: IVec3, n: i32) {
    s.fill_with(at, at + IVec3::splat(n), |p| {
        let q = p - at;
        let e = [q.x, q.y, q.z].iter().filter(|&&v| v == 0 || v == n - 1).count();
        if e >= 2 { TIMBER | PROP } else { WOOD_LIGHT | PROP }
    });
}

/// Eaves: a lip of `c` round a flat roof whose top is at `y`, `out` voxels past the blocks.
fn eaves(s: &mut Sculpt, ww: i32, dd: i32, y: i32, out: i32, c: u8) {
    for x in -out..ww + out {
        for z in -out..dd + out {
            let inside = (0..ww).contains(&x) && (0..dd).contains(&z);
            if !inside {
                s.fill(IVec3::new(x, y - 2, z), IVec3::new(x + 1, y, z + 1), c);
            }
        }
    }
}

/// The buildings without a model of their own above, clad and given their details. `detail` is
/// the keep level (each starts at the level that unlocks it).
fn other(kind: BuildingKind, w: i32, d: i32, detail: u8, blocks: &Blocks, cells: &[(IVec3, BlockId)]) -> Sculpt {
    let (ww, dd) = (w * RES, d * RES);
    let (mx, mz) = (w / 2, d / 2);
    let top = cells.iter().map(|(c, _)| c.y + 1).max().unwrap_or(1) * RES;
    let mut s = Sculpt::new(IVec3::new(-16, 0, -16), IVec3::new(ww + 16, top + 24, dd + 16));
    let paint = |block, cell, p| block_paint(blocks, block, cell, p);
    match kind {
        BuildingKind::CartDepot => {
            // A shed on two posts under a teal copper roof, a lip of eaves round it.
            clad(&mut s, cells, |block, cell: IVec3, p: IVec3| if cell.y == 1 && p.y >= 2 * RES { if p.x.rem_euclid(4) == 0 { ROOF_TEAL_DARK } else { ROOF_TEAL } } else { paint(block, cell, p) });
            eaves(&mut s, ww, dd, 2 * RES + 1, 2, ROOF_TEAL_DARK);
            pennant(&mut s, IVec3::new(1, 2 * RES + 1, 1));
            // A spare cart wheel leaning on the front post, a bale of hay at the back.
            for x in -1..8 {
                for y in 0..9 {
                    let (dx, dy) = (x as f32 + 0.5 - 3.5, y as f32 + 0.5 - 4.5);
                    let r = (dx * dx + dy * dy).sqrt();
                    if r <= 0.9 || (2.6..=4.0).contains(&r) || (r < 4.0 && (dx.abs() < 0.5 || dy.abs() < 0.5)) {
                        s.set(IVec3::new(x, y, -3), if r <= 0.9 { IRON | PROP } else { WOOD | PROP });
                    }
                }
            }
            s.fill_with(IVec3::new(ww - 9, 0, dd + 2), IVec3::new(ww - 2, 5, dd + 6), |p| if p.x == ww - 6 { WOOD_LIGHT | PROP } else { FLOWER_YELLOW | PROP });
            if detail >= 4 {
                lantern(&mut s, IVec3::new(ww - 4, RES - 2, -1));
                barrel(&mut s, IVec3::new(ww + 1, 0, 2));
            }
        }
        BuildingKind::Dock => {
            clad(&mut s, cells, paint);
            let deck = 2 * RES + 1;
            pennant(&mut s, IVec3::new(0, deck, 0));
            // Bollards along the front and back edges, a coil of rope by one.
            for x in [3, ww - 5] {
                for z in [1, dd - 3] {
                    s.fill_with(IVec3::new(x, deck, z), IVec3::new(x + 2, deck + 3, z + 2), |p| if p.y == deck + 2 { STEEL | PROP } else { IRON | PROP });
                }
            }
            cylinder(&mut s, (7.0, 4.0), 2.0, deck..deck + 1, |p| if (p.x + p.z) % 2 == 0 { CANVAS | PROP } else { WOOD_LIGHT | PROP });
            if detail >= 4 {
                // A crate in a corner, a lantern post at the far one and a lifebuoy on the side.
                crate_box(&mut s, IVec3::new(0, deck, dd - 8), 4);
                s.fill(IVec3::new(ww - 2, deck, dd - 2), IVec3::new(ww - 1, deck + 12, dd - 1), TIMBER | PROP);
                lantern(&mut s, IVec3::new(ww - 2, deck + 11, dd - 2));
                for z in 0..9 {
                    for y in 0..9 {
                        let (dz, dy) = (z as f32 + 0.5 - 4.5, y as f32 + 0.5 - 4.5);
                        let r = (dz * dz + dy * dy).sqrt();
                        if (2.2..=4.2).contains(&r) {
                            s.set(IVec3::new(ww + 1, RES + y - 6, dd / 2 - 4 + z), if (dz > 0.0) == (dy > 0.0) { CLOTH_RED | PROP } else { CLOTH_WHITE | PROP });
                        }
                    }
                }
            }
        }
        BuildingKind::LumberCamp | BuildingKind::MiningCamp => {
            // Four posts under a plank roof with eaves.
            let roof = 3 * RES + 1;
            clad(&mut s, cells, paint);
            eaves(&mut s, ww, dd, roof, 2, TIMBER);
            pennant(&mut s, IVec3::new(1, roof, 1));
            let lumber = kind == BuildingKind::LumberCamp;
            // Out the right side: a pile of logs, or a heap of stone with ore in it.
            if lumber {
                for (y, z) in [(0, 0), (0, 3), (0, 6), (2, 1), (2, 4), (4, 3)] {
                    log(&mut s, IVec3::new(ww + 1, y, z + dd / 2 - 4), 12);
                }
            } else {
                s.fill_with(IVec3::new(ww + 1, 0, dd / 2 - 5), IVec3::new(ww + 10, 7, dd / 2 + 5), |p| {
                    let (dx, dz) = ((p.x - ww - 5) as f32, (p.z - dd / 2) as f32);
                    if (dx * dx + dz * dz).sqrt() + p.y as f32 * 0.9 > 5.0 {
                        0
                    } else if hash(p).is_multiple_of(9) {
                        BRASS | PROP
                    } else if hash(p).is_multiple_of(5) {
                        STONE_DARK | PROP
                    } else {
                        STONE | PROP
                    }
                });
            }
            if detail >= 2 {
                // A stump with an axe in it, or a pickaxe leant on the front post.
                if lumber {
                    cylinder(&mut s, (-4.0, 4.0), 2.2, 0..4, |p| if p.y == 3 { WOOD_LIGHT | PROP } else { TIMBER | PROP });
                    s.fill(IVec3::new(-5, 4, 3), IVec3::new(-4, 9, 4), WOOD_LIGHT | PROP);
                    s.fill(IVec3::new(-6, 4, 3), IVec3::new(-3, 5, 4), STEEL | PROP);
                } else {
                    s.fill(IVec3::new(4, 0, -2), IVec3::new(5, 10, -1), WOOD_LIGHT | PROP);
                    s.fill(IVec3::new(1, 9, -2), IVec3::new(8, 10, -1), STEEL | PROP);
                }
            }
            if detail >= 3 {
                // A sawhorse with a log on it, or a mine cart of ore.
                let (x, z) = (ww / 2 - 4, dd + 2);
                if lumber {
                    for dx in [0, 7] {
                        s.fill(IVec3::new(x + dx, 0, z), IVec3::new(x + dx + 1, 4, z + 3), WOOD | PROP);
                    }
                    log(&mut s, IVec3::new(x - 2, 4, z), 12);
                } else {
                    s.fill(IVec3::new(x - 2, 0, z + 1), IVec3::new(x + 10, 1, z + 2), IRON | PROP);
                    s.fill_with(IVec3::new(x, 1, z), IVec3::new(x + 8, 6, z + 4), |p| if p.y == 5 { STONE | PROP } else { IRON | PROP });
                    s.fill(IVec3::new(x + 2, 6, z + 1), IVec3::new(x + 4, 7, z + 3), BRASS | PROP);
                }
            }
            if detail >= 4 {
                lantern(&mut s, IVec3::new(ww - 4, 2 * RES - 2, -1));
            }
        }
        BuildingKind::TradingPost => {
            // A striped awning on four posts, its front and back hung with a scalloped valance.
            let stripe = |p: IVec3| if p.x.div_euclid(4).rem_euclid(2) == 0 { CLOTH_RED } else { CLOTH_WHITE };
            clad(&mut s, cells, |block, cell: IVec3, p: IVec3| if cell.y == 2 { stripe(p) } else { paint(block, cell, p) });
            for x in -1..ww + 1 {
                for z in [-2, dd + 1] {
                    let hang = if x.rem_euclid(4) < 2 { 4 } else { 2 };
                    s.fill(IVec3::new(x, 2 * RES - hang, z), IVec3::new(x + 1, 2 * RES + 2, z + 1), stripe(IVec3::new(x, 0, z)));
                }
            }
            pennant(&mut s, IVec3::new(ww / 2, 3 * RES + 1, dd / 2));
            // (Between the front posts, clear of their skins: a stall three wide or more.)
            if detail >= 3 && w >= 3 {
                // A counter along the front with sacks, pots and a wheel of cheese on it.
                s.fill(IVec3::new(10, 0, 2), IVec3::new(ww - 10, 6, 5), WOOD | PROP);
                s.fill(IVec3::new(10, 6, 1), IVec3::new(ww - 10, 7, 6), WOOD_LIGHT | PROP);
                for (i, x) in (11..ww - 13).step_by(5).enumerate() {
                    let c = [CANVAS, BRICK, FLOWER_YELLOW, LEAF][i % 4];
                    s.fill(IVec3::new(x, 7, 2), IVec3::new(x + 3, 10, 5), c | PROP);
                }
            }
            if detail >= 4 && w >= 3 {
                // Brass scales on the counter, and a sign with a gold coin over the front.
                let x = ww - 13;
                s.fill(IVec3::new(x, 7, 3), IVec3::new(x + 1, 12, 4), BRASS | PROP);
                s.fill(IVec3::new(x - 2, 12, 3), IVec3::new(x + 3, 13, 4), BRASS | PROP);
                s.fill(IVec3::new(x - 3, 10, 3), IVec3::new(x - 1, 11, 4), BRASS | PROP);
                s.fill(IVec3::new(x + 2, 10, 3), IVec3::new(x + 4, 11, 4), BRASS | PROP);
                s.fill(IVec3::new(ww / 2 - 3, 2 * RES + 2, -2), IVec3::new(ww / 2 + 3, 2 * RES + 8, -1), WOOD | PROP);
                s.fill(IVec3::new(ww / 2 - 1, 2 * RES + 4, -3), IVec3::new(ww / 2 + 1, 2 * RES + 6, -2), FLOWER_YELLOW | PROP);
            }
        }
        BuildingKind::Blacksmith => {
            // (From keep level 4: all its details from the start.) The forge glowing in the back
            // wall, an anvil on the floor, a quench barrel, a chimney with a pennant.
            clad(&mut s, cells, paint);
            s.fill(IVec3::new(3, 3, 2 * RES - 1), IVec3::new(13, 8, 2 * RES), EMBER);
            s.fill(IVec3::new(4, 4, 2 * RES - 1), IVec3::new(12, 7, 2 * RES), FLOWER_YELLOW);
            s.fill(IVec3::new(2 * RES + 1, 4 * RES + 1, 2 * RES + 1), IVec3::new(3 * RES - 1, 4 * RES + 2, 3 * RES - 1), DARK);
            pennant(&mut s, IVec3::new(2 * RES - 1, 4 * RES + 1, 3 * RES));
            s.fill(IVec3::new(9, 0, 7), IVec3::new(13, 3, 10), IRON | PROP);
            s.fill(IVec3::new(7, 3, 7), IVec3::new(15, 5, 10), IRON | PROP);
            s.fill(IVec3::new(15, 4, 8), IVec3::new(17, 5, 9), IRON | PROP);
            barrel(&mut s, IVec3::new(17, 0, 2));
            s.fill(IVec3::new(18, 6, 3), IVec3::new(21, 7, 5), FROST | PROP);
        }
        BuildingKind::TownCenter => {
            // A hall: stone footing, plaster in a timber frame (posts at every block), windows,
            // a tiled roof with eaves, and a belfry on top.
            clad(&mut s, cells, |block, cell: IVec3, p: IVec3| {
                if block == blocks.planks || block == blocks.beam {
                    let q = p - cell * RES;
                    let along = if q.x < 0 || q.x >= RES { q.z } else { q.x };
                    if !(1..RES - 1).contains(&along) || q.y <= 0 || q.y >= RES - 1 { TIMBER } else { PLASTER }
                } else if block == blocks.lamp {
                    if p.y >= (cell.y + 1) * RES { ROOF } else if (p.x + p.z).rem_euclid(3) == 0 { BRASS } else { GLASS }
                } else {
                    paint(block, cell, p)
                }
            });
            eaves(&mut s, ww, dd, 4 * RES + 1, 3, ROOF_DARK);
            let (w0, d0) = (w - 1, d - 1);
            for &(c, block) in cells.iter().filter(|(c, _)| c.y == 1 && (c.x + c.z) % 2 == 1) {
                if block != blocks.planks {
                    continue;
                }
                let side = if c.z == 0 { Side::Front } else if c.z == d0 { Side::Back } else if c.x == 0 { Side::Left } else if c.x == w0 { Side::Right } else { continue };
                let u0 = if matches!(side, Side::Front | Side::Back) { c.x * RES } else { c.z * RES };
                for u in u0 + 2..u0 + 6 {
                    for y in RES + 2..2 * RES - 1 {
                        s.set(side.at(ww, dd, u, y, 0), GLASS);
                    }
                }
                if detail >= 4 {
                    for u in u0 + 1..u0 + 7 {
                        s.set(side.at(ww, dd, u, RES + 1, 1), WOOD | PROP);
                        s.set(side.at(ww, dd, u, RES + 2, 1), [FLOWER_RED, LEAF, FLOWER_YELLOW][(u % 3) as usize] | PROP);
                    }
                }
            }
            // The belfry's pyramid cap, its pennant; a door frame round the doorway.
            let (bx, bz) = (mx * RES, mz * RES);
            for (i, y) in (6 * RES + 1..6 * RES + 6).enumerate() {
                let i = i as i32;
                s.fill(IVec3::new(bx - 2 + i, y, bz - 2 + i), IVec3::new(bx + 10 - i, y + 1, bz + 10 - i), ROOF_DARK);
            }
            pennant(&mut s, IVec3::new(bx + 4, 6 * RES + 6, bz + 4));
            let u0 = mx * RES;
            for y in 0..2 * RES {
                for u in [u0 - 1, u0, u0 + RES - 1, u0 + RES] {
                    s.set(IVec3::new(u, y, -1), TIMBER);
                }
            }
            s.fill(IVec3::new(u0 - 1, 2 * RES - 2, -2), IVec3::new(u0 + RES + 1, 2 * RES, 0), TIMBER);
            if detail >= 4 {
                // A clock on the belfry's front, and banners in the owner's colour by the door.
                for x in 0..8 {
                    for y in 0..8 {
                        let (dx, dy) = (x as f32 - 3.5, y as f32 - 3.5);
                        if dx * dx + dy * dy <= 12.5 {
                            let hand = (x == 3 && y >= 3) || (y == 3 && (3..6).contains(&x));
                            s.set(IVec3::new(bx + x, 4 * RES + y, bz - 1), if hand { DARK } else { WHITE });
                        }
                    }
                }
                for u in [u0 - 6, u0 + RES + 2] {
                    s.fill(IVec3::new(u, 4, -2), IVec3::new(u + 4, 2 * RES + 4, -1), TEAM);
                    s.fill(IVec3::new(u, 2 * RES + 3, -2), IVec3::new(u + 4, 2 * RES + 4, -1), BRASS);
                }
            }
        }
        BuildingKind::Fortress => {
            // (From keep level 4.) Dressed stone, darker towers, banners in the owner's colour
            // on each tower and a gate painted on the front.
            clad(&mut s, cells, |block, cell: IVec3, p| if cell.y >= 4 && block == blocks.dark_bricks { if stone(p) == STONE_LIGHT { STONE } else { STONE_DARK } } else { stone(p) });
            let (w0, d0) = (w - 1, d - 1);
            for (x, z) in [(0, 0), (w0, 0), (0, d0), (w0, d0)] {
                let side = if z == 0 { Side::Front } else { Side::Back };
                for u in x * RES + 2..x * RES + 6 {
                    for y in 2 * RES..5 * RES {
                        let tail = y == 2 * RES && (u - x * RES == 3 || u - x * RES == 4);
                        if !tail {
                            s.set(side.at(ww, dd, u, y, 0), if y >= 5 * RES - 2 { BRASS } else { TEAM });
                        }
                    }
                }
                // (On the tower's outer corner, clear of its gun.)
                let (px, pz) = (if x == 0 { -1 } else { ww }, if z == 0 { -1 } else { dd });
                pennant(&mut s, IVec3::new(px, 6 * RES + 1, pz));
            }
            let u0 = mx * RES - 4;
            for u in u0..u0 + 16 {
                for y in 0..20 {
                    let (du, dy) = ((u - u0) as f32 - 7.5, y as f32);
                    if dy < 12.0 || du * du + (dy - 12.0) * (dy - 12.0) <= 64.0 {
                        let edge = (dy >= 12.0 && du * du + (dy - 12.0) * (dy - 12.0) > 42.0) || du.abs() > 6.0;
                        s.set(Side::Front.at(ww, dd, u, y, 0), if edge { STONE_LIGHT } else if y % 5 == 2 { IRON } else { DOOR });
                    }
                }
            }
        }
        _ => clad(&mut s, cells, paint),
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Templates and baking

/// The kinds of building drawn with a model, and what decides its shape. `detail` is the owner's
/// keep level: buildings gain their fun details as it rises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    House { w: i32, d: i32, upgraded: bool, detail: u8, row: Row },
    Workshop { w: i32, d: i32, detail: u8 },
    Windmill { upgraded: bool, detail: u8 },
    Turret(TurretKind, u8),
    /// Cart depots, docks, camps, trading posts, the blacksmith, town centers and fortresses.
    Other { kind: BuildingKind, w: i32, d: i32, detail: u8 },
}

/// A house's place in a row of houses: whether it's joined to one at its left (-x) and its right
/// (+x), and the colour it's painted (0: plain plaster, for a house on its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Row {
    pub left: bool,
    pub right: bool,
    pub paint: u8,
}

impl Shape {
    /// The model for a building of `kind` with a footprint of `size` at keep level `detail`, if it
    /// has one (a house on its own).
    pub fn of(kind: BuildingKind, size: IVec2, upgraded: bool, detail: u8) -> Option<Shape> {
        let detail = detail.clamp(1, crate::keep::MAX_LEVEL);
        match kind {
            BuildingKind::House => Some(Shape::House { w: size.x, d: size.y, upgraded, detail, row: Row::default() }),
            BuildingKind::Workshop => Some(Shape::Workshop { w: size.x, d: size.y, detail }),
            BuildingKind::Windmill => Some(Shape::Windmill { upgraded, detail }),
            BuildingKind::Turret(k) => Some(Shape::Turret(k, detail)),
            BuildingKind::CartDepot
            | BuildingKind::Dock
            | BuildingKind::LumberCamp
            | BuildingKind::MiningCamp
            | BuildingKind::TradingPost
            | BuildingKind::Blacksmith
            | BuildingKind::TownCenter
            | BuildingKind::Fortress => Some(Shape::Other { kind, w: size.x, d: size.y, detail }),
            // (Farms and pallets are their crops and goods; a lamp post's skin would be thicker
            // than the post.)
            _ => None,
        }
    }

    fn kind(self) -> (BuildingKind, IVec2, bool) {
        match self {
            Shape::House { w, d, upgraded, .. } => (BuildingKind::House, IVec2::new(w, d), upgraded),
            Shape::Workshop { w, d, .. } => (BuildingKind::Workshop, IVec2::new(w, d), false),
            Shape::Windmill { upgraded, .. } => (BuildingKind::Windmill, IVec2::ONE, upgraded),
            Shape::Turret(k, _) => (BuildingKind::Turret(k), IVec2::ONE, false),
            Shape::Other { kind, w, d, .. } => (kind, IVec2::new(w, d), false),
        }
    }

    /// The sides of its footprint joined to a neighbour (its blocks' faces there don't show).
    #[cfg(test)]
    fn joined(self) -> (bool, bool) {
        match self {
            Shape::House { row, .. } => (row.left, row.right),
            _ => (false, false),
        }
    }

    fn sculpt(self, blocks: &Blocks, cells: &[(IVec3, BlockId)]) -> Sculpt {
        match self {
            Shape::Other { kind, w, d, detail } => other(kind, w, d, detail, blocks, cells),
            Shape::House { w, d, upgraded, detail, row } => house(w, d, upgraded, detail, row),
            Shape::Workshop { w, d, detail } => workshop(w, d, detail),
            Shape::Windmill { upgraded, detail } => windmill(upgraded, detail),
            Shape::Turret(k, detail) => turret(k, detail),
        }
    }

    pub fn template(self, blocks: &Blocks) -> Template {
        let (kind, size, upgraded) = self.kind();
        let cells = kind.shape(blocks, size, upgraded);
        Template::new(self.sculpt(blocks, &cells), cells)
    }
}

const NO_OWNER: u8 = u8::MAX;
/// The material of a voxel inside a block that's in place: solid (faces against it are hidden),
/// but never drawn itself (the block is).
const HIDDEN: Material = Material::MAX;

/// A model as authored for one shape: its voxels, and the block each belongs to.
pub struct Template {
    sculpt: Sculpt,
    /// The building's blocks (relative to its minimum corner at its floor) and what each should be.
    cells: Vec<(IVec3, BlockId)>,
    index: HashMap<IVec3, usize>,
    owner: Vec<u8>,
}

impl Template {
    fn new(sculpt: Sculpt, mut cells: Vec<(IVec3, BlockId)>) -> Self {
        let mut seen = HashSet::new();
        cells.retain(|(p, _)| seen.insert(*p));
        cells.truncate(NO_OWNER as usize);
        let index: HashMap<IVec3, usize> = cells.iter().enumerate().map(|(i, (p, _))| (*p, i)).collect();
        let owner = (0..sculpt.vox.len())
            .map(|i| {
                let v = sculpt.vox[i];
                if v == 0 || v & PROP != 0 {
                    return NO_OWNER;
                }
                let p = sculpt.position(i);
                if let Some(&c) = index.get(&p.div_euclid(IVec3::splat(RES))) {
                    return c as u8;
                }
                // The nearest block (distance from the voxel's centre to the block's box, in
                // half voxels).
                let centre = p * 2 + IVec3::ONE;
                let mut best = (i32::MAX, NO_OWNER);
                for (c, (cell, _)) in cells.iter().enumerate() {
                    let lo = *cell * RES * 2;
                    let hi = lo + IVec3::splat(RES * 2);
                    let gap = (lo - centre).max(centre - hi).max(IVec3::ZERO);
                    let d = gap.length_squared();
                    if d < best.0 {
                        best = (d, c as u8);
                    }
                }
                best.1
            })
            .collect();
        Self { sculpt, cells, index, owner }
    }

    pub fn cells(&self) -> &[(IVec3, BlockId)] {
        &self.cells
    }

    /// The meshes (its own colours, and the parts in the owner's colour) with `present` saying
    /// which of its blocks are in place, and props if it's `done`. In blocks, relative to the
    /// building's minimum corner at its floor.
    pub fn bake(&self, present: &[bool], done: bool) -> (MeshData, MeshData) {
        let s = &self.sculpt;
        let mats: Vec<Material> = (0..s.vox.len())
            .map(|i| {
                let p = s.position(i);
                if let Some(&c) = self.index.get(&p.div_euclid(IVec3::splat(RES)))
                    && present[c]
                {
                    return HIDDEN;
                }
                let v = s.vox[i];
                if v == 0 {
                    return 0;
                }
                let shown = if v & PROP != 0 { done } else { self.owner[i] == NO_OWNER || present[self.owner[i] as usize] };
                if shown { (v & !PROP) as Material } else { 0 }
            })
            .collect();
        mesh(s, &mats)
    }
}

/// A part with no blocks: everything shown.
pub(crate) fn part(s: Sculpt) -> MeshData {
    let mats: Vec<Material> = s.vox.iter().map(|&v| (v & !PROP) as Material).collect();
    mesh(&s, &mats).0
}

struct Dense<'a> {
    size: IVec3,
    mats: &'a [Material],
}

impl Volume for Dense<'_> {
    fn size(&self) -> vs_core::glam::UVec3 {
        self.size.as_uvec3()
    }

    fn get(&self, p: IVec3) -> Material {
        if p.cmpge(IVec3::ZERO).all() && p.cmplt(self.size).all() { self.mats[(p.x + self.size.x * (p.z + self.size.z * p.y)) as usize] } else { 0 }
    }
}

const AO_CURVE: [i8; 4] = [52, 82, 106, 127];

fn mesh(s: &Sculpt, mats: &[Material]) -> (MeshData, MeshData) {
    let vol = Dense { size: s.size, mats };
    let mut quads: Vec<Quad> = Vec::new();
    // (Falls back to the classic greedy mesher for models over 62 voxels on a side.)
    BinaryGreedyMesher.mesh(&vol, &mut quads);
    let colours: Vec<[u8; 4]> = PALETTE.iter().map(|c| [linear(c[0]), linear(c[1]), linear(c[2]), 255]).collect();
    let (mut main, mut team) = (MeshData::default(), MeshData::default());
    for q in quads.iter().filter(|q| q.material != HIDDEN) {
        let out = if q.material == TEAM as Material { &mut team } else { &mut main };
        let colour = colours.get(q.material as usize).copied().unwrap_or([255; 4]);
        let n = q.face.normal();
        let base = out.vertices.len() as u32;
        let verts = q.vertices();
        for (corner, ao) in verts {
            let p = (corner + s.min).as_vec3() / RES as f32;
            out.vertices.push(Vertex { position: p.into(), normal_ao: [(n.x * 127) as i8, (n.y * 127) as i8, (n.z * 127) as i8, AO_CURVE[ao as usize]], color: colour });
        }
        let ao = verts.map(|(_, a)| a as u32);
        if ao[0] + ao[2] >= ao[1] + ao[3] {
            out.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        } else {
            out.indices.extend([base + 1, base + 2, base + 3, base + 1, base + 3, base]);
        }
    }
    (main, team)
}

// ---------------------------------------------------------------------------------------------
// Drawing

/// Draws buildings that have models.
pub struct ModelsPlugin;

impl Plugin for ModelsPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<Models>();
        app.frame.add_systems(draw_models.in_set(FrameSet::Draw));
    }
}

/// The moving parts' meshes.
struct Parts {
    sails: MeshId,
    heads: Vec<(TurretKind, MeshId)>,
    car: MeshId,
    gear: MeshId,
}

impl Parts {
    fn upload(rq: &mut RenderQueue) -> Self {
        let mut up = |m: MeshData| {
            let id = rq.alloc_mesh();
            rq.upload(id, m);
            id
        };
        Parts {
            sails: up(part(sails())),
            heads: TurretKind::ALL.iter().map(|&k| (k, up(part(head(k))))).collect(),
            car: up(part(car())),
            gear: up(part(gear())),
        }
    }

    fn head(&self, kind: TurretKind) -> MeshId {
        self.heads.iter().find(|(k, _)| *k == kind).map_or(self.heads[0].1, |(_, m)| *m)
    }
}

/// A baked model: its meshes (none if empty), and the frame it was last drawn.
struct Baked {
    main: Option<MeshId>,
    team: Option<MeshId>,
    used: u64,
}

/// What a building looked like when last looked at.
struct Seen {
    shape: Shape,
    origin: IVec3,
    done: bool,
    mask: Vec<u64>,
}

/// The models' templates and meshes, and what each building looks like.
#[derive(Resource, Default)]
pub struct Models {
    templates: HashMap<Shape, Template>,
    baked: HashMap<(Shape, Vec<u64>, bool), Baked>,
    seen: HashMap<u32, Seen>,
    parts: Option<Parts>,
    frame: u64,
}

/// Buildings look again at their blocks every this many frames (a few a frame, by id), and at
/// once when they change shape or stage.
const LOOK_EVERY: u64 = 8;
/// Models baked a frame at most (the blocks show meanwhile).
const BAKES_PER_FRAME: usize = 3;
/// Meshes not drawn for this many frames are let go.
const KEEP_FRAMES: u64 = 600;

#[allow(clippy::too_many_arguments)]
fn draw_models(mut models: ResMut<Models>, records: Res<Records>, world: Res<VoxelWorld>, blocks: Res<Blocks>, time: Res<FrameTime>, mut rq: ResMut<RenderQueue>) {
    let _profile = vs_core::profile::scope("page: draw_models");
    let models = &mut *models;
    models.frame += 1;
    let frame = models.frame;
    if models.parts.is_none() {
        models.parts = Some(Parts::upload(&mut rq));
    }
    // (Still once the game is over: nothing runs any more.)
    let over = records.player.as_ref().is_some_and(|p| p.over);
    let t = if over { 0.0 } else { time.elapsed as f32 };
    let mut bakes = BAKES_PER_FRAME;
    let mut alive = HashSet::new();
    // Each player's keep level (their buildings' detail), and the finished houses, by the row
    // they could join (owner, floor, their z extent) and their x extent.
    let mut levels: HashMap<u8, u8> = records.players.iter().filter(|p| p.level > 0).map(|p| (p.player, p.level)).collect();
    if let Some(me) = &records.player {
        levels.entry(me.player).or_insert(me.keep.level);
    }
    // (Owner, floor, z from, z to, x.)
    type Edge = (u8, i32, i32, i32, i32);
    let (mut starts, mut ends) = (HashSet::<Edge>::new(), HashSet::<Edge>::new());
    for (b, _) in records.buildings() {
        if b.kind == BuildingKind::House && b.stage == Stage::Done {
            let (o, f, z0, z1) = (b.owner, b.floor, b.area.min[1], b.area.max[1]);
            starts.insert((o, f, z0, z1, b.area.min[0]));
            ends.insert((o, f, z0, z1, b.area.max[0]));
        }
    }
    for (b, _) in records.buildings() {
        // Fortress guns get the heads of their kinds, bigger.
        if let Some(parts) = &models.parts {
            for g in &b.guns {
                let m = Mat4::from_scale_rotation_translation(Vec3::splat(1.3), known::yaw(g.aim), known::vec(g.pos));
                rq.draw(parts.head(g.kind), Instance::new(m, [1.0, 1.0, 1.0, MODEL_VARIATION]));
            }
        }
        let (lo, hi) = known::footprint(b);
        let detail = levels.get(&b.owner).copied().unwrap_or(crate::keep::MAX_LEVEL);
        let Some(mut shape) = Shape::of(b.kind, hi - lo + IVec2::ONE, b.upgraded, detail) else { continue };
        if let Shape::House { row, .. } = &mut shape
            && b.stage == Stage::Done
        {
            // Finished houses side by side along x, in line, join into a row.
            let (o, f, z0, z1) = (b.owner, b.floor, lo.y, hi.y);
            row.left = ends.contains(&(o, f, z0, z1, lo.x - 1));
            row.right = starts.contains(&(o, f, z0, z1, hi.x + 1));
            if row.left || row.right {
                row.paint = 1 + (b.id % (PAINTS.len() as u32 - 1)) as u8;
            }
        }
        if b.stage == Stage::Blueprint {
            continue;
        }
        alive.insert(b.id);
        let origin = IVec3::new(lo.x, b.floor, lo.y);
        let done = b.stage == Stage::Done;
        let template = models.templates.entry(shape).or_insert_with(|| shape.template(&blocks));
        let stale = models.seen.get(&b.id).is_none_or(|s| s.shape != shape || s.origin != origin || s.done != done);
        if stale || (frame + b.id as u64).is_multiple_of(LOOK_EVERY) {
            let mut mask = vec![0u64; template.cells.len().div_ceil(64)];
            for (i, (cell, block)) in template.cells.iter().enumerate() {
                if world.get(origin + *cell) == *block {
                    mask[i / 64] |= 1 << (i % 64);
                }
            }
            models.seen.insert(b.id, Seen { shape, origin, done, mask });
        }
        let seen = &models.seen[&b.id];
        let key = (shape, seen.mask.clone(), done);
        if !models.baked.contains_key(&key) {
            if bakes == 0 {
                continue;
            }
            bakes -= 1;
            let present: Vec<bool> = (0..template.cells.len()).map(|i| seen.mask[i / 64] >> (i % 64) & 1 == 1).collect();
            let (main, team) = template.bake(&present, done);
            let mut up = |m: MeshData| {
                (!m.is_empty()).then(|| {
                    let id = rq.alloc_mesh();
                    rq.upload(id, m);
                    id
                })
            };
            let baked = Baked { main: up(main), team: up(team), used: frame };
            models.baked.insert(key.clone(), baked);
        }
        let baked = models.baked.get_mut(&key).expect("baked above");
        baked.used = frame;
        let at = Mat4::from_translation(origin.as_vec3());
        if let Some(m) = baked.main {
            rq.draw(m, Instance::new(at, [1.0, 1.0, 1.0, MODEL_VARIATION]));
        }
        if let Some(m) = baked.team {
            let [r, g, bl] = crate::players::color(crate::players::PlayerId(b.owner));
            rq.draw(m, Instance::new(at, [r, g, bl, MODEL_VARIATION]));
        }

        // The moving parts.
        let Some(parts) = &models.parts else { continue };
        if let Some(head) = b.turret.filter(|_| b.stage != Stage::Ruin) {
            let m = Mat4::from_rotation_translation(known::yaw(head.aim), known::vec(head.pos));
            rq.draw(parts.head(match shape {
                Shape::Turret(k, _) => k,
                _ => TurretKind::Bolt,
            }), Instance::new(m, [1.0, 1.0, 1.0, MODEL_VARIATION]));
        }
        if !done {
            continue;
        }
        let o = origin.as_vec3();
        match shape {
            Shape::Windmill { upgraded, .. } => {
                // An upgraded mill is two blocks taller, with longer sails; they face +z.
                let (height, len) = if upgraded { (5.6, 1.45) } else { (3.6, 1.0) };
                let hub = o + Vec3::new(0.5, height, 13.5 / RES as f32);
                let m = Mat4::from_scale_rotation_translation(Vec3::splat(len), Quat::from_rotation_z(t * 1.6), hub);
                rq.draw(parts.sails, Instance::new(m, [1.0, 1.0, 1.0, MODEL_VARIATION]));
            }
            Shape::Workshop { w, d, detail } => {
                // The gear on the back wall's last bay, turning; and (from keep level 3) the toy
                // car, driving round and round out front.
                let gx = if w > 1 { (w - 1) as f32 + 0.5 } else { 0.5 };
                let gear_at = o + Vec3::new(gx, 15.0 / RES as f32, d as f32 + 1.5 / RES as f32);
                rq.draw(parts.gear, Instance::new(Mat4::from_rotation_translation(Quat::from_rotation_z(-t * 0.8), gear_at), [1.0, 1.0, 1.0, MODEL_VARIATION]));
                if detail < 3 {
                    continue;
                }
                let a = t * 1.3 + b.id as f32;
                let centre = o + Vec3::new(w as f32 * 0.4, 0.0, d as f32 + 9.0 / RES as f32);
                let at = centre + Vec3::new(a.cos(), 0.0, -a.sin()) * 0.45;
                let hop = (t * 9.0 + b.id as f32).sin().max(0.0) * 0.02;
                let m = Mat4::from_scale_rotation_translation(Vec3::splat(0.75), Quat::from_rotation_y(a + FRAC_PI_2), at + Vec3::Y * hop);
                rq.draw(parts.car, Instance::new(m, [1.0, 1.0, 1.0, MODEL_VARIATION]));
            }
            _ => {}
        }
    }
    // Forget buildings gone, and meshes not drawn for a while.
    models.seen.retain(|id, _| alive.contains(id));
    let old: Vec<_> = models.baked.iter().filter(|(_, b)| frame - b.used > KEEP_FRAMES).map(|(k, _)| k.clone()).collect();
    for k in old {
        if let Some(b) = models.baked.remove(&k) {
            for m in [b.main, b.team].into_iter().flatten() {
                rq.remove(m);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks() -> Blocks {
        crate::world::register_blocks(&mut vs_voxel::BlockRegistry::new())
    }

    /// The other kinds with a model, and the sizes they come in.
    fn others() -> Vec<(BuildingKind, std::ops::RangeInclusive<i32>)> {
        use BuildingKind as B;
        let sized = |k| {
            let (_, _, lo, hi) = *crate::rules::RESIZABLE.iter().find(|r| r.0 == k).expect("resizable");
            (k, lo as i32..=hi as i32)
        };
        vec![sized(B::CartDepot), sized(B::Dock), sized(B::LumberCamp), sized(B::MiningCamp), sized(B::TradingPost), (B::Blacksmith, 3..=3), sized(B::TownCenter), sized(B::Fortress)]
    }

    fn shapes() -> Vec<Shape> {
        let mut v = Vec::new();
        for detail in [1, 4] {
            for w in 3..=7 {
                for d in 3..=7 {
                    for upgraded in [false, true] {
                        for (left, right) in [(false, false), (true, false), (false, true), (true, true)] {
                            v.push(Shape::House { w, d, upgraded, detail, row: Row { left, right, paint: 1 } });
                        }
                    }
                }
            }
            for w in 2..=6 {
                for d in 2..=6 {
                    v.push(Shape::Workshop { w, d, detail });
                }
            }
            v.extend([Shape::Windmill { upgraded: false, detail }, Shape::Windmill { upgraded: true, detail }]);
            v.extend(TurretKind::ALL.map(|k| Shape::Turret(k, detail)));
            for (kind, sizes) in others() {
                for w in sizes.clone() {
                    for d in sizes.clone() {
                        v.push(Shape::Other { kind, w, d, detail });
                    }
                }
            }
        }
        v
    }

    /// Every face of a building's blocks that can be seen from outside is clad in its model's
    /// own voxels (not props, which come only when it's finished), so no bare block shows through
    /// a whole building. (Faces into the room under a roof, and down to the ground, don't count.)
    #[test]
    fn models_clad_every_face_that_shows() {
        let blocks = blocks();
        for shape in shapes() {
            let t = shape.template(&blocks);
            let cells: HashSet<IVec3> = t.cells.iter().map(|(p, _)| *p).collect();
            let (_, size, _) = shape.kind();
            let (left, right) = shape.joined();
            let covered = |n: IVec3| {
                // (Against a neighbour in a row.)
                if (left && n.x < 0) || (right && n.x >= size.x) {
                    return true;
                }
                let inside = n.x >= 0 && n.z >= 0 && n.x < size.x && n.z < size.y;
                inside && cells.iter().any(|c| c.x == n.x && c.z == n.z && c.y > n.y)
            };
            for &c in &cells {
                for dir in [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z] {
                    let n = c + dir;
                    if cells.contains(&n) || n.y < 0 || covered(n) {
                        continue;
                    }
                    // The layer of voxels just outside that face.
                    let axis = if dir.x != 0 { 0 } else if dir.y != 0 { 1 } else { 2 };
                    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                    for i in 0..RES {
                        for j in 0..RES {
                            let mut p = c * RES;
                            p[axis] = if dir[axis] > 0 { (c[axis] + 1) * RES } else { c[axis] * RES - 1 };
                            p[u] += i;
                            p[v] += j;
                            let vox = t.sculpt.get(p);
                            assert!(vox != 0 && vox & PROP == 0, "{shape:?}: block {c} shows through at {p} (facing {dir})");
                        }
                    }
                }
            }
        }
    }

    /// A model with all its blocks in place draws only its skin; knocking a block out takes that
    /// block's voxels with it (fewer triangles near there, none left owned by it).
    #[test]
    fn a_missing_block_takes_its_voxels_with_it() {
        let blocks = blocks();
        let t = Shape::House { w: 3, d: 3, upgraded: false, detail: 4, row: Row::default() }.template(&blocks);
        let all = vec![true; t.cells.len()];
        let (whole, team) = t.bake(&all, true);
        assert!(!whole.is_empty() && !team.is_empty());
        let mut holed = all.clone();
        let corner = t.cells.iter().position(|(p, _)| *p == IVec3::ZERO).expect("a corner post");
        holed[corner] = false;
        let (damaged, _) = t.bake(&holed, true);
        assert_ne!(whole.indices.len(), damaged.indices.len());
        // Nothing at all while nothing is built (bar props, which wait till it's done).
        let (empty, empty_team) = t.bake(&vec![false; t.cells.len()], false);
        assert!(empty.is_empty() && empty_team.is_empty());
    }

    /// Models stay light enough to draw hundreds of: triangles per model (measured, printed with
    /// `--nocapture`).
    #[test]
    fn models_stay_light() {
        let blocks = blocks();
        let house = |w, d, upgraded| Shape::House { w, d, upgraded, detail: 4, row: Row::default() };
        let other = |kind, w| Shape::Other { kind, w, d: w, detail: 4 };
        for shape in [
            house(3, 3, false),
            house(7, 7, true),
            Shape::Workshop { w: 2, d: 2, detail: 4 },
            Shape::Windmill { upgraded: true, detail: 4 },
            Shape::Turret(TurretKind::Naval, 4),
            other(BuildingKind::Dock, 8),
            other(BuildingKind::TownCenter, 9),
            other(BuildingKind::Fortress, 11),
        ] {
            let t = shape.template(&blocks);
            let (m, team) = t.bake(&vec![true; t.cells.len()], true);
            let tris = (m.indices.len() + team.indices.len()) / 3;
            println!("{shape:?}: {tris} triangles");
            assert!(tris < 12_000, "{shape:?}: {tris} triangles");
        }
        for k in TurretKind::ALL {
            println!("{k:?} head: {} triangles", part(head(k)).indices.len() / 3);
        }
        println!("sails: {}, car: {}, gear: {}", part(sails()).indices.len() / 3, part(car()).indices.len() / 3, part(gear()).indices.len() / 3);
    }

    /// Writes a scene of every model, finished, as triangles (x y z r g b as f32, linear colour)
    /// to `$MODELS_DUMP`, for looking at outside the game.
    #[test]
    #[ignore]
    fn dump_models() {
        let Ok(path) = std::env::var("MODELS_DUMP") else { return };
        let blocks = blocks();
        let mut out: Vec<f32> = Vec::new();
        let mut put = |m: &MeshData, at: Mat4, tint: [f32; 3]| {
            for &i in &m.indices {
                let v = m.vertices[i as usize];
                let p = at.transform_point3(Vec3::from(v.position));
                let c = v.color;
                out.extend([p.x, p.y, p.z, c[0] as f32 / 255.0 * tint[0], c[1] as f32 / 255.0 * tint[1], c[2] as f32 / 255.0 * tint[2]]);
            }
        };
        let team = [0.04, 0.17, 0.89];
        let house = |w, d, upgraded, detail, left, right, paint| Shape::House { w, d, upgraded, detail, row: Row { left, right, paint } };
        // Row 1: a house at each keep level. Row 2: a row of four. Then the workshop and the
        // windmill at their first level and the last, and the turrets.
        let mut scene: Vec<(Shape, IVec3)> = (1..=4).map(|l| (house(3, 3, false, l, false, false, 0), IVec3::new((l as i32 - 1) * 5, 0, 0))).collect();
        scene.extend([
            (house(3, 3, false, 4, false, true, 1), IVec3::new(0, 0, 7)),
            (house(4, 3, true, 4, true, true, 2), IVec3::new(3, 0, 7)),
            (house(3, 3, false, 4, true, true, 3), IVec3::new(7, 0, 7)),
            (house(3, 3, false, 4, true, false, 4), IVec3::new(10, 0, 7)),
            (Shape::Workshop { w: 3, d: 2, detail: 2 }, IVec3::new(0, 0, 14)),
            (Shape::Workshop { w: 3, d: 2, detail: 4 }, IVec3::new(5, 0, 14)),
            (Shape::Windmill { upgraded: false, detail: 2 }, IVec3::new(11, 0, 14)),
            (Shape::Windmill { upgraded: false, detail: 4 }, IVec3::new(15, 0, 14)),
        ]);
        scene.extend(TurretKind::ALL.iter().enumerate().map(|(i, &k)| (Shape::Turret(k, 4), IVec3::new(i as i32 * 4, 0, 21))));
        // The others, at their first level (front row) and the last (behind).
        use BuildingKind as B;
        let others = [(B::CartDepot, 2, 3, 0), (B::Dock, 4, 3, 5), (B::LumberCamp, 3, 1, 12), (B::MiningCamp, 3, 1, 18), (B::TradingPost, 3, 2, 24), (B::Blacksmith, 3, 4, 30), (B::TownCenter, 5, 3, 36), (B::Fortress, 7, 4, 44)];
        for (kind, n, first, x) in others {
            for (detail, z) in [(first, 34), (4, 26)] {
                scene.push((Shape::Other { kind, w: n, d: n, detail }, IVec3::new(x, 0, z)));
            }
        }
        for (shape, o) in scene {
            let t = shape.template(&blocks);
            let (m, tm) = t.bake(&vec![true; t.cells.len()], true);
            let at = Mat4::from_translation(o.as_vec3());
            put(&m, at, [1.0; 3]);
            put(&tm, at, team);
            let ov = o.as_vec3();
            match shape {
                Shape::Windmill { upgraded, .. } => {
                    let (height, len) = if upgraded { (5.6, 1.45) } else { (3.6, 1.0) };
                    let hub = ov + Vec3::new(0.5, height, 13.5 / RES as f32);
                    put(&part(sails()), Mat4::from_scale_rotation_translation(Vec3::splat(len), Quat::from_rotation_z(0.3), hub), [1.0; 3]);
                }
                Shape::Workshop { w, d, .. } => {
                    let gx = (w - 1) as f32 + 0.5;
                    put(&part(gear()), Mat4::from_translation(ov + Vec3::new(gx, 15.0 / RES as f32, d as f32 + 1.5 / RES as f32)), [1.0; 3]);
                    let c = ov + Vec3::new(w as f32 * 0.4, 0.0, d as f32 + 9.0 / RES as f32) + Vec3::new(0.45, 0.0, 0.0);
                    put(&part(car()), Mat4::from_scale_rotation_translation(Vec3::splat(0.75), Quat::from_rotation_y(FRAC_PI_2), c), [1.0; 3]);
                }
                Shape::Turret(k, _) => {
                    put(&part(head(k)), Mat4::from_rotation_translation(Quat::from_rotation_y(-0.6), ov + Vec3::new(0.5, 2.5, 0.5)), [1.0; 3]);
                }
                _ => {}
            }
        }
        let bytes: Vec<u8> = out.iter().flat_map(|f| f.to_le_bytes()).collect();
        std::fs::write(path, bytes).unwrap();
    }
}
