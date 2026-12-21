//! The enemies as demons built of small blocks: a hunched red fiend, a gaunt violet hexer with a
//! bone bow, a hellbrute of charred hide cracked with lava. Each is a body and four limbs (meshes
//! of their own) that swing as it walks and strikes. Presentation only.
//!
//! Models face -z, their feet at the origin, authored in voxels of `1 / H` of their height (each
//! is scaled to its unit's body); a limb's mesh hangs from its pivot (hip or shoulder) at its
//! origin.
#![allow(clippy::disallowed_methods)] // presentation only

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec3, Mat4, Quat, Vec3};
use vs_core::{App, Plugin};
use vs_render::{Instance, MeshData, MeshId, RenderQueue, Vertex};

use crate::models::{BONE, CHAR, CHAR_LIGHT, DARK, EMBER, EYE_GREEN, EYE_YELLOW, HIDE_RED, HIDE_RED_DARK, HIDE_RED_LIGHT, HIDE_VIOLET, HIDE_VIOLET_DARK, IRON, LAVA, MAW, RES, STEEL, Sculpt, WHITE, colour, part};

/// The enemy kinds' looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Demon {
    /// The common enemy.
    Fiend,
    /// The archer.
    Hexer,
    /// The brute.
    Hellbrute,
}

/// What a demon is doing, for how it moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gait {
    Standing,
    Walking,
    Striking,
}

/// One demon's build: its height in voxels, where its hips and shoulders are (the +x ones),
/// how fast it strides, and `odd`: its limbs are an odd number of voxels wide (one more on +x of
/// the pivot), so the -x ones' pivots sit a voxel further out to mirror them.
struct Build {
    height: f32,
    hip: IVec3,
    shoulder: IVec3,
    stride: f32,
    odd: i32,
}

impl Demon {
    fn build(self) -> Build {
        match self {
            Demon::Fiend => Build { height: 26.0, hip: IVec3::new(2, 10, 0), shoulder: IVec3::new(5, 18, 0), stride: 7.0, odd: 1 },
            Demon::Hexer => Build { height: 26.0, hip: IVec3::new(2, 10, 0), shoulder: IVec3::new(4, 18, 0), stride: 7.5, odd: 0 },
            Demon::Hellbrute => Build { height: 30.0, hip: IVec3::new(3, 12, 0), shoulder: IVec3::new(8, 24, 0), stride: 4.5, odd: 0 },
        }
    }
}

/// A box and its mirror across x = 0 (a voxel at x mirrors to -1 - x).
fn pair(s: &mut Sculpt, lo: IVec3, hi: IVec3, c: u8) {
    s.fill(lo, hi, c);
    s.fill(IVec3::new(-hi.x, lo.y, lo.z), IVec3::new(-lo.x, hi.y, hi.z), c);
}

fn v(x: i32, y: i32, z: i32) -> IVec3 {
    IVec3::new(x, y, z)
}

/// Glowing cracks through charred hide.
fn cracked(p: IVec3) -> u8 {
    let a = (p.x * 3 + p.y * 2 + p.z).rem_euclid(17) == 0;
    let b = (p.x - p.y * 2 + p.z * 3).rem_euclid(19) == 0;
    if a || b { LAVA } else { CHAR }
}

fn body(kind: Demon) -> Sculpt {
    let mut s = Sculpt::new(v(-14, 0, -14), v(14, 34, 14));
    match kind {
        Demon::Fiend => {
            // Hunched: a barrel of a torso, shoulders hiked up, the head thrust forward and low.
            s.fill(v(-4, 9, -2), v(4, 11, 3), HIDE_RED_DARK);
            s.fill(v(-4, 11, -2), v(4, 19, 3), HIDE_RED);
            s.fill(v(-3, 14, -3), v(3, 18, -2), HIDE_RED_LIGHT);
            s.fill(v(-2, 11, -3), v(2, 14, -2), HIDE_RED_DARK);
            s.fill(v(-5, 17, -2), v(5, 20, 3), HIDE_RED);
            // Spines down its back.
            for y in [11, 14, 17] {
                s.fill(v(-1, y, 3), v(1, y + 2, 5), BONE);
                s.fill(v(-1, y + 1, 5), v(1, y + 2, 6), BONE);
            }
            // The head: a brow over glowing eyes, a fanged maw.
            s.fill(v(-3, 18, -6), v(3, 24, -1), HIDE_RED);
            s.fill(v(-3, 22, -7), v(3, 23, -6), HIDE_RED_DARK);
            pair(&mut s, v(1, 21, -7), v(3, 22, -6), EYE_YELLOW);
            s.fill(v(-3, 18, -7), v(3, 21, -6), MAW);
            for x in [-3, -1, 1] {
                s.fill(v(x, 20, -7), v(x + 1, 21, -6), WHITE);
            }
            for x in [-2, 2] {
                s.fill(v(x, 18, -7), v(x + 1, 19, -6), WHITE);
            }
            // Horns curling out, up and back.
            pair(&mut s, v(3, 22, -4), v(4, 24, -2), BONE);
            pair(&mut s, v(4, 23, -4), v(5, 26, -3), BONE);
            pair(&mut s, v(5, 25, -3), v(6, 27, -1), BONE);
            pair(&mut s, v(5, 26, -1), v(6, 27, 0), DARK);
        }
        Demon::Hexer => {
            // Gaunt: a thin ribbed torso, a glowing rune on the chest, a ragged loincloth.
            s.fill(v(-3, 10, -2), v(3, 19, 2), HIDE_VIOLET);
            for y in [12, 14] {
                s.fill(v(-2, y, -3), v(2, y + 1, -2), HIDE_VIOLET_DARK);
            }
            s.fill(v(-1, 15, -3), v(1, 18, -2), EMBER);
            s.fill(v(-1, 16, -3), v(1, 17, -2), LAVA);
            s.fill(v(-3, 9, -3), v(3, 11, 3), CHAR);
            s.fill(v(-2, 5, -3), v(1, 9, -2), CHAR);
            s.fill(v(-4, 17, -2), v(4, 19, 2), HIDE_VIOLET_DARK);
            // A narrow head, green eyes, a slit of a mouth; long horns swept back.
            s.fill(v(-2, 19, -3), v(2, 24, 1), HIDE_VIOLET);
            pair(&mut s, v(1, 22, -4), v(2, 23, -3), EYE_GREEN);
            s.fill(v(-1, 20, -4), v(1, 21, -3), DARK);
            pair(&mut s, v(2, 23, -1), v(3, 25, 1), BONE);
            pair(&mut s, v(2, 24, 1), v(3, 26, 4), BONE);
            pair(&mut s, v(2, 25, 4), v(3, 26, 7), BONE);
            pair(&mut s, v(2, 25, 7), v(3, 26, 8), DARK);
        }
        Demon::Hellbrute => {
            // Huge: a slab of charred hide cracked with lava, a furnace glowing in its chest,
            // spiked iron on its shoulders, a low head with burning eyes and mouth, horns forward.
            s.fill_with(v(-6, 12, -4), v(6, 26, 4), cracked);
            s.fill(v(-2, 15, -5), v(2, 19, -4), LAVA);
            s.fill(v(-3, 14, -5), v(3, 15, -4), IRON);
            s.fill(v(-3, 19, -5), v(3, 20, -4), IRON);
            pair(&mut s, v(5, 23, -4), v(9, 27, 4), IRON);
            pair(&mut s, v(6, 27, -1), v(7, 30, 1), STEEL);
            pair(&mut s, v(8, 25, -1), v(10, 26, 1), STEEL);
            s.fill(v(-3, 21, -8), v(3, 27, -2), CHAR_LIGHT);
            s.fill(v(-3, 25, -9), v(3, 26, -8), CHAR);
            pair(&mut s, v(1, 24, -9), v(3, 25, -8), EYE_YELLOW);
            s.fill(v(-2, 21, -9), v(2, 23, -8), LAVA);
            pair(&mut s, v(3, 25, -6), v(5, 27, -4), BONE);
            pair(&mut s, v(4, 27, -8), v(5, 29, -6), BONE);
            pair(&mut s, v(4, 29, -10), v(5, 30, -8), BONE);
        }
    }
    s
}

/// A leg, hanging from the hip (it's the same on both sides).
fn leg(kind: Demon) -> Sculpt {
    let mut s = Sculpt::new(v(-6, -14, -6), v(6, 2, 6));
    match kind {
        Demon::Fiend => {
            // Bent back like a beast's, on a cloven hoof with claws.
            s.fill(v(-1, -5, -1), v(2, 1, 2), HIDE_RED);
            s.fill(v(-1, -9, 0), v(2, -5, 3), HIDE_RED_DARK);
            s.fill(v(-1, -10, -1), v(2, -9, 2), CHAR);
            s.fill(v(-1, -10, -2), v(2, -9, -1), BONE);
        }
        Demon::Hexer => {
            s.fill(v(-1, -5, -1), v(1, 1, 1), HIDE_VIOLET);
            s.fill(v(-1, -9, 0), v(1, -5, 2), HIDE_VIOLET_DARK);
            s.fill(v(-1, -10, -2), v(1, -9, 2), CHAR);
        }
        Demon::Hellbrute => {
            s.fill_with(v(-2, -6, -2), v(2, 1, 2), cracked);
            s.fill(v(-2, -11, -1), v(2, -6, 3), CHAR_LIGHT);
            s.fill(v(-2, -7, -2), v(2, -6, 2), IRON);
            s.fill(v(-2, -12, -2), v(2, -11, 2), DARK);
            s.fill(v(-2, -12, -3), v(2, -11, -2), BONE);
        }
    }
    s
}

/// An arm, hanging from the shoulder; `bow`: the hexer's bow arm.
fn arm(kind: Demon, bow: bool) -> Sculpt {
    let mut s = Sculpt::new(v(-8, -20, -8), v(8, 4, 8));
    match kind {
        Demon::Fiend => {
            s.fill(v(-1, -5, -1), v(2, 2, 2), HIDE_RED);
            s.fill(v(-1, -9, -2), v(2, -5, 1), HIDE_RED_LIGHT);
            s.fill(v(-1, -11, -2), v(0, -9, -1), BONE);
            s.fill(v(1, -11, -2), v(2, -9, -1), BONE);
        }
        Demon::Hexer => {
            s.fill(v(-1, -5, -1), v(1, 2, 1), HIDE_VIOLET);
            s.fill(v(-1, -9, -2), v(1, -5, 0), HIDE_VIOLET_DARK);
            s.fill(v(-1, -10, -2), v(1, -9, -1), BONE);
            if bow {
                // A bone bow held upright in front of it, strung with fire.
                s.fill(v(1, -16, -4), v(2, -3, -3), BONE);
                s.fill(v(1, -18, -3), v(2, -16, -2), BONE);
                s.fill(v(1, -3, -3), v(2, -1, -2), BONE);
                s.fill(v(1, -17, -1), v(2, -2, 0), EMBER);
            }
        }
        Demon::Hellbrute => {
            s.fill_with(v(-2, -6, -2), v(2, 2, 2), cracked);
            s.fill(v(-2, -11, -2), v(2, -6, 2), CHAR_LIGHT);
            s.fill(v(-2, -8, -2), v(2, -7, 2), IRON);
            // A huge fist, knuckles spiked with bone.
            s.fill(v(-3, -14, -3), v(3, -11, 3), CHAR);
            s.fill(v(-3, -13, -4), v(3, -12, -3), BONE);
        }
    }
    s
}

/// A demon as seen from afar: a few chunky blocks at rest, keeping what reads at a distance
/// (horns, glowing eyes, the bow, the lava), each block its six faces and no more.
fn far(kind: Demon) -> MeshData {
    let mut boxes: Vec<(IVec3, IVec3, u8)> = Vec::new();
    let mut one = |lo: IVec3, hi: IVec3, c: u8| boxes.push((lo, hi, c));
    let both = |lo: IVec3, hi: IVec3, c: u8, one: &mut dyn FnMut(IVec3, IVec3, u8)| {
        one(lo, hi, c);
        one(IVec3::new(-hi.x, lo.y, lo.z), IVec3::new(-lo.x, hi.y, hi.z), c);
    };
    match kind {
        Demon::Fiend => {
            both(v(1, 0, -1), v(4, 10, 2), HIDE_RED_DARK, &mut one);
            one(v(-4, 10, -2), v(4, 20, 3), HIDE_RED);
            both(v(4, 9, -1), v(7, 20, 2), HIDE_RED_LIGHT, &mut one);
            one(v(-3, 18, -6), v(3, 24, -1), HIDE_RED);
            both(v(1, 21, -7), v(3, 22, -6), EYE_YELLOW, &mut one);
            one(v(-2, 18, -7), v(2, 20, -6), WHITE);
            both(v(3, 22, -4), v(5, 27, -2), BONE, &mut one);
        }
        Demon::Hexer => {
            both(v(1, 0, -1), v(3, 10, 1), HIDE_VIOLET_DARK, &mut one);
            one(v(-3, 10, -2), v(3, 19, 2), HIDE_VIOLET);
            one(v(-1, 15, -3), v(1, 18, -2), EMBER);
            both(v(3, 9, -1), v(5, 19, 1), HIDE_VIOLET, &mut one);
            one(v(5, 4, -3), v(6, 20, -2), BONE);
            one(v(-2, 19, -3), v(2, 24, 1), HIDE_VIOLET);
            both(v(1, 22, -4), v(2, 23, -3), EYE_GREEN, &mut one);
            both(v(2, 23, -1), v(3, 26, 7), BONE, &mut one);
        }
        Demon::Hellbrute => {
            both(v(1, 0, -2), v(5, 12, 2), CHAR_LIGHT, &mut one);
            one(v(-6, 12, -4), v(6, 26, 4), CHAR);
            one(v(-2, 15, -5), v(2, 19, -4), LAVA);
            both(v(7, 10, -2), v(11, 24, 2), CHAR, &mut one);
            both(v(5, 23, -4), v(9, 27, 4), IRON, &mut one);
            one(v(-3, 21, -8), v(3, 27, -2), CHAR_LIGHT);
            both(v(1, 24, -9), v(3, 25, -8), EYE_YELLOW, &mut one);
            one(v(-2, 21, -9), v(2, 23, -8), LAVA);
            both(v(3, 25, -8), v(5, 30, -5), BONE, &mut one);
        }
    }
    let mut m = MeshData::default();
    for (lo, hi, c) in boxes {
        let colour = colour(c);
        for a in 0..3 {
            let (u, w) = ((a + 1) % 3, (a + 2) % 3);
            for positive in [false, true] {
                let mut base = lo;
                if positive {
                    base[a] = hi[a];
                }
                let (mut du, mut dv) = (IVec3::ZERO, IVec3::ZERO);
                du[u] = hi[u] - lo[u];
                dv[w] = hi[w] - lo[w];
                // (u -> v is counter-clockwise seen from the positive side.)
                let corners = if positive { [base, base + du, base + du + dv, base + dv] } else { [base, base + dv, base + du + dv, base + du] };
                let mut n = [0i8; 3];
                n[a] = if positive { 127 } else { -127 };
                let first = m.vertices.len() as u32;
                for p in corners {
                    m.vertices.push(Vertex { position: (p.as_vec3() / RES as f32).into(), normal_ao: [n[0], n[1], n[2], 127], color: colour });
                }
                m.indices.extend([first, first + 1, first + 2, first, first + 2, first + 3]);
            }
        }
    }
    m
}

/// A demon further from the camera than this many times its height is drawn far: one mesh of
/// a few blocks, still (it's a couple of dozen pixels tall there; the detail wouldn't show).
const FAR_HEIGHTS: f32 = 40.0;

/// The demons' meshes: per kind, its body, a leg, its left and right arms, and the far model.
#[derive(Resource)]
pub struct Demons {
    meshes: Vec<(Demon, [MeshId; 5])>,
}

pub struct DemonsPlugin;

impl Plugin for DemonsPlugin {
    fn build(&self, app: &mut App) {
        let mut rq = app.world.resource_mut::<RenderQueue>();
        let mut up_mesh = |m: MeshData| {
            let id = rq.alloc_mesh();
            rq.upload(id, m);
            id
        };

        let meshes = [Demon::Fiend, Demon::Hexer, Demon::Hellbrute]
            .into_iter()
            .map(|k| (k, [up_mesh(part(body(k))), up_mesh(part(leg(k))), up_mesh(part(arm(k, false))), up_mesh(part(arm(k, k == Demon::Hexer))), up_mesh(far(k))]))
            .collect();
        app.world.insert_resource(Demons { meshes });
    }
}

impl Demons {
    /// Draws a demon of `kind` standing at `feet`, turned by `rot`, `height` tall, doing `gait`
    /// (`t` seconds on the clock; `seed` keeps neighbours out of step), tinted `tint`; far from
    /// the camera at `eye`, as its far model.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, rq: &mut RenderQueue, kind: Demon, feet: Vec3, rot: Quat, height: f32, gait: Gait, t: f32, seed: f32, tint: [f32; 3], eye: Vec3) {
        let Some((_, [body, leg, left_arm, right_arm, far])) = self.meshes.iter().find(|(k, _)| *k == kind) else { return };
        let b = kind.build();
        // (Mesh units are 1 / RES; the model's voxels are 1 / H of its height.)
        let k = RES as f32 * height / b.height;
        let phase = t * b.stride + seed;
        let (swing, bob, arms) = match gait {
            Gait::Standing => (0.0, (t * 2.0 + seed).sin() * 0.15, [0.05, 0.05]),
            Gait::Walking => (phase.sin() * 0.6, phase.cos().abs() * 0.5, [-phase.sin() * 0.5, phase.sin() * 0.5]),
            Gait::Striking => {
                // Both arms raised and clubbing down, one after the other.
                let a = (t * 8.0 + seed).sin();
                (0.0, a.abs() * 0.3, [0.9 + 0.7 * a, 0.9 - 0.7 * a])
            }
        };
        let tint = [tint[0], tint[1], tint[2], 0.0];
        let lift = feet + Vec3::Y * (bob * height / b.height);
        if feet.distance_squared(eye) > (height * FAR_HEIGHTS).powi(2) {
            rq.draw(*far, Instance::new(Mat4::from_scale_rotation_translation(Vec3::splat(k), rot, lift), tint));
            return;
        }
        let base = Mat4::from_scale_rotation_translation(Vec3::splat(k), rot, lift);
        rq.draw(*body, Instance::new(base, tint));
        let at = |p: IVec3, x: i32, a: f32| base * Mat4::from_translation(Vec3::new(x as f32, p.y as f32, p.z as f32) / RES as f32) * Mat4::from_rotation_x(a);
        rq.draw(*leg, Instance::new(at(b.hip, b.hip.x, -swing), tint));
        rq.draw(*leg, Instance::new(at(b.hip, -b.hip.x - b.odd, swing), tint));
        rq.draw(*right_arm, Instance::new(at(b.shoulder, b.shoulder.x, arms[0]), tint));
        rq.draw(*left_arm, Instance::new(at(b.shoulder, -b.shoulder.x - b.odd, arms[1]), tint));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes each demon, standing and mid-stride, as triangles (x y z r g b, linear) to
    /// `$DEMONS_DUMP`, for `scripts/render-models.py`.
    #[test]
    #[ignore]
    fn dump_demons() {
        let Ok(path) = std::env::var("DEMONS_DUMP") else { return };
        let mut out: Vec<f32> = Vec::new();
        for (i, kind) in [Demon::Fiend, Demon::Hexer, Demon::Hellbrute].into_iter().enumerate() {
            let b = kind.build();
            let height = if kind == Demon::Hellbrute { 3.0 } else { 1.6 };
            let k = RES as f32 * height / b.height;
            for (j, swing) in [0.0f32, 0.6].into_iter().enumerate() {
                let feet = Vec3::new(i as f32 * 3.0, 0.0, j as f32 * 3.0);
                let base = Mat4::from_scale_rotation_translation(Vec3::splat(k), Quat::from_rotation_y(std::f32::consts::PI), feet);
                let at = |p: IVec3, x: i32, a: f32| base * Mat4::from_translation(Vec3::new(x as f32, p.y as f32, p.z as f32) / RES as f32) * Mat4::from_rotation_x(a);
                let parts = [(part(body(kind)), base), (part(leg(kind)), at(b.hip, b.hip.x, -swing)), (part(leg(kind)), at(b.hip, -b.hip.x - b.odd, swing)), (part(arm(kind, false)), at(b.shoulder, b.shoulder.x, swing)), (part(arm(kind, kind == Demon::Hexer)), at(b.shoulder, -b.shoulder.x - b.odd, -swing))];
                for (m, at) in parts {
                    for &i in &m.indices {
                        let vtx = m.vertices[i as usize];
                        let p = at.transform_point3(Vec3::from(vtx.position));
                        let c = vtx.color;
                        out.extend([p.x, p.y, p.z, c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0]);
                    }
                }
            }
        }
        // The far models, in a row behind.
        for (i, kind) in [Demon::Fiend, Demon::Hexer, Demon::Hellbrute].into_iter().enumerate() {
            let height = if kind == Demon::Hellbrute { 3.0 } else { 1.6 };
            let k = RES as f32 * height / kind.build().height;
            let at = Mat4::from_scale_rotation_translation(Vec3::splat(k), Quat::from_rotation_y(std::f32::consts::PI), Vec3::new(i as f32 * 3.0, 0.0, -3.0));
            let m = far(kind);
            for &i in &m.indices {
                let vtx = m.vertices[i as usize];
                let p = at.transform_point3(Vec3::from(vtx.position));
                let c = vtx.color;
                out.extend([p.x, p.y, p.z, c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0]);
            }
        }
        let bytes: Vec<u8> = out.iter().flat_map(|f| f.to_le_bytes()).collect();
        std::fs::write(path, bytes).unwrap();
    }

    /// Demons stay light: thousands are drawn at once.
    #[test]
    fn demons_stay_light() {
        for kind in [Demon::Fiend, Demon::Hexer, Demon::Hellbrute] {
            let tris = (part(body(kind)).indices.len() + 2 * part(leg(kind)).indices.len() + 2 * part(arm(kind, true)).indices.len()) / 3;
            let far = far(kind).indices.len() / 3;
            println!("{kind:?}: {tris} triangles, far {far}");
            assert!(far < 200, "{kind:?} far: {far} triangles");
            // (Hellbrutes come a few a wave; the rest by the hundred.)
            let budget = if kind == Demon::Hellbrute { 2000 } else { 1200 };
            assert!(tris < budget, "{kind:?}: {tris} triangles");
        }
    }
}
