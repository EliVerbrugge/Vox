//! Presentation: turns simulation state into render-queue draws. Placeholder art: everything is
//! a tinted cube from one shared mesh, drawn instanced.

#![allow(clippy::disallowed_methods)] // presentation only: not simulation state

use bevy_ecs::prelude::*;
use vs_combat::{Health, Projectile};
use vs_core::glam::{IVec2, IVec3, Mat4, Quat, Vec3};
use vs_core::{Aabb, App, FrameTime, Plugin, Position};
use vs_render::{Instance, MeshData, MeshId, RenderQueue};

use crate::FrameSet;
use crate::controls::{Controls, Tool};
use crate::navigation::Navigation;
use crate::known;
use crate::records::Records;
use crate::resources::{FOOD, GOLD, IRON, STONE, WOOD};

/// One white cube mesh, tinted per instance, for all placeholder art.
#[derive(Resource)]
pub struct UnitMesh(pub MeshId);

pub struct DrawPlugin;

impl Plugin for DrawPlugin {
    fn build(&self, app: &mut App) {
        let mut rq = app.world.resource_mut::<RenderQueue>();
        let mesh = rq.alloc_mesh();
        rq.upload(mesh, MeshData::cube([255, 255, 255, 255]));
        app.world.insert_resource(UnitMesh(mesh));
        app.frame.add_systems((draw_units, draw_turrets, draw_jobs, draw_cursor, draw_buildings, draw_doors, draw_ladders, draw_keep_colours, draw_effects, draw_selection, draw_pallets, draw_slabs, draw_vehicles, draw_blueprints, draw_charges).in_set(FrameSet::Draw));
        app.frame.add_systems(draw_fog.in_set(FrameSet::Draw));
    }
}

pub fn cube(rq: &mut RenderQueue, mesh: MeshId, center: Vec3, size: Vec3, rot: Quat, tint: [f32; 4]) {
    // Alpha is the per-block colour variation; units and markers are smooth.
    let tint = [tint[0], tint[1], tint[2], 0.0];
    rq.draw(mesh, Instance::new(Mat4::from_scale_rotation_translation(size, rot, center), tint));
}

/// A dotted ring on the ground (turret range, a soldier's defended area).
fn ground_ring(rq: &mut RenderQueue, m: MeshId, nav: &Navigation, center: Vec3, r: f32, tint: [f32; 4]) {
    let n = (r * 5.0) as usize;
    for i in 0..n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        let (x, z) = (center.x + a.cos() * r, center.z + a.sin() * r);
        let y = nav.ground(x, z).map_or(center.y, |g| g as f32) + 0.05;
        cube(rq, m, Vec3::new(x, y, z), Vec3::new(0.35, 0.08, 0.35), Quat::from_rotation_y(-a), tint);
    }
}

/// A health bar floating at `top`, turned to face the camera.
fn health_bar(rq: &mut RenderQueue, m: MeshId, top: Vec3, health: &Health) {
    const W: f32 = 1.0;
    let frac = (health.hp / health.max).clamp(0.0, 1.0);
    let f = rq.camera.forward;
    let yaw = Quat::from_rotation_y(f32::atan2(-f.z, f.x) - std::f32::consts::FRAC_PI_2);
    let right = yaw * Vec3::X;
    let pos = top + Vec3::Y * 0.45;
    cube(rq, m, pos, Vec3::new(W + 0.08, 0.16, 0.08), yaw, [0.08, 0.08, 0.08, 1.0]);
    let color = [1.0 - frac * 0.75, 0.25 + frac * 0.7, 0.2, 1.0];
    let fill = pos - right * (W * (1.0 - frac) * 0.5) - f.normalize_or_zero() * 0.03;
    cube(rq, m, fill, Vec3::new(W * frac.max(0.02), 0.11, 0.1), yaw, color);
}

fn resource_color(r: vs_economy::ResourceId) -> [f32; 4] {
    match r {
        r if r == WOOD => [0.55, 0.36, 0.18, 1.0],
        r if r == STONE => [0.65, 0.65, 0.68, 1.0],
        r if r == IRON => [0.75, 0.50, 0.40, 1.0],
        r if r == GOLD => [1.0, 0.85, 0.30, 1.0],
        r if r == FOOD => [0.95, 0.80, 0.35, 1.0],
        _ => [1.0; 4],
    }
}

#[allow(clippy::too_many_arguments)]
/// How fast units turn to face where they're going (fraction of the way per second).
const TURN_RATE: f32 = 12.0;

/// Which way each unit faces, worked out on the page from how it moves (the records carry no
/// heading): it turns toward wherever it last went. Presentation only.
#[derive(Default)]
pub struct Facings {
    /// By unit id: where it was when it last moved, its yaw now, and the frame it was last drawn.
    units: std::collections::HashMap<u32, (Vec3, f32, u64)>,
    frame: u64,
}

impl Facings {
    /// The rotation to draw unit `id` at `at` with (a body's front is -z).
    fn face(&mut self, id: u32, at: Vec3, turn: f32) -> Quat {
        let frame = self.frame;
        let e = self.units.entry(id).or_insert((at, 0.0, frame));
        e.2 = frame;
        let d = at - e.0;
        let flat = vs_core::glam::Vec2::new(d.x, d.z);
        if flat.length_squared() > 0.04 * 0.04 {
            let want = f32::atan2(-flat.x, -flat.y);
            // The short way round.
            let mut delta = want - e.1;
            delta = (delta + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            e.1 += delta * turn;
            e.0 = at;
        } else if d.length_squared() > 1.0 {
            // (Moved straight up or down a long way, e.g. a ladder or a fall: keep its heading.)
            e.0 = at;
        }
        Quat::from_rotation_y(e.1)
    }

    /// Forget units that weren't drawn this frame (gone, or out of sight).
    fn forget_unseen(&mut self) {
        let frame = self.frame;
        self.units.retain(|_, e| e.2 == frame);
    }
}

/// Two eyes on the front of a body (its -z face), so you can tell which way it faces.
fn eyes(rq: &mut RenderQueue, m: MeshId, c: Vec3, half: Vec3, rot: Quat, colour: [f32; 4]) {
    let y = half.y * 0.55;
    for x in [-0.13, 0.13] {
        cube(rq, m, c + rot * Vec3::new(x, y, -half.z - 0.01), Vec3::new(0.1, 0.1, 0.04), rot, colour);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_units(
    mesh: Res<UnitMesh>,
    controls: Res<Controls>,
    nav: Res<Navigation>,
    mut rq: ResMut<RenderQueue>,
    records: Res<Records>,
    book: Option<Res<crate::rules::RuleBook>>,
    frame: Res<FrameTime>,
    mut facings: Local<Facings>,
) {
    let _profile = vs_core::profile::scope("page: draw_units");
    let m = mesh.0;
    let Some(book) = book else { return };
    // A kind of the rules' own is drawn in its colour (paler when hurt), else as the game's
    // own kind it's most like.
    let look = |u: &crate::view::Unit, hurt: f32| {
        known::stats(&book, u).and_then(|s| s.look).map(|l| {
            let [r, g, b] = l.colour;
            [r + (1.0 - r) * 0.5 * (1.0 - hurt), g * (0.6 + 0.4 * hurt), b * (0.6 + 0.4 * hurt), 1.0]
        })
    };
    let health = |u: &crate::view::Unit| Health { hp: u.hp, max: u.max_hp.max(1.0) };
    // In a match everyone's workers and soldiers wear a hat in their player's colour.
    let multiplayer = records.players.len() > 1;
    let colour = |owner: Option<u8>| crate::players::color(crate::players::PlayerId(owner.unwrap_or(0)));
    // (It turns with its wearer.)
    let hat = |rq: &mut RenderQueue, c: Vec3, top: f32, rot: Quat, owner: Option<u8>| {
        if multiplayer {
            let [r, g, b] = colour(owner);
            cube(rq, m, c + Vec3::Y * (top + 0.16), Vec3::new(0.5, 0.22, 0.5), rot, [r, g, b, 1.0]);
            cube(rq, m, c + Vec3::Y * (top + 0.04), Vec3::new(0.76, 0.07, 0.76), rot, [r * 0.8, g * 0.8, b * 0.8, 1.0]);
        }
    };
    let selected = |u: &crate::view::Unit| controls.selection.contains(&vs_core::NetId(u.id));
    let any_selected = !controls.selection.is_empty();
    facings.frame += 1;
    let turn = (frame.frame_dt * TURN_RATE).min(1.0);
    for u in records.units() {
        let Some(s) = known::stats(&book, u) else { continue };
        let body = known::body(&book, u);
        let (c, half) = (body.center(), s.half);
        let rot = facings.face(u.id, c, turn);
        let hurt = (u.hp / u.max_hp.max(1.0)).clamp(0.0, 1.0);
        match (u.owner, s.role) {
            (Some(_), crate::rules::Role::Worker) => {
                if u.state == crate::view::UnitState::Sheltered {
                    continue;
                }
                let tint = look(u, hurt).unwrap_or([1.0, 0.82 * hurt + 0.1, 0.30 * hurt, 1.0]);
                cube(&mut rq, m, c, half * 2.0, rot, tint);
                eyes(&mut rq, m, c, half, rot, [0.1, 0.08, 0.06, 1.0]);
                hat(&mut rq, c, half.y, rot, u.owner);
                if let Some((r, _)) = u.carrying {
                    // (On the hat, if there is one.)
                    let lift = if multiplayer { 0.47 } else { 0.2 };
                    cube(&mut rq, m, c + Vec3::Y * (half.y + lift), Vec3::splat(0.4), rot, resource_color(r.id()));
                }
                if selected(u) {
                    let ring = c - Vec3::Y * (half.y - 0.03);
                    cube(&mut rq, m, ring, Vec3::new(1.1, 0.06, 1.1), Quat::IDENTITY, [0.4, 1.0, 0.4, 1.0]);
                    health_bar(&mut rq, m, c + Vec3::Y * half.y, &health(u));
                }
            }
            (Some(_), _) => {
                let archer = s.ranged;
                // (Archers in green with a leather cap; swordsmen in blue with a steel helmet.)
                let tint = look(u, hurt).unwrap_or(if archer {
                    [0.25 + 0.5 * (1.0 - hurt), 0.55 * hurt + 0.1, 0.25 * hurt + 0.08, 1.0]
                } else {
                    [0.30 + 0.5 * (1.0 - hurt), 0.42 * hurt + 0.1, 0.85 * hurt + 0.1, 1.0]
                });
                cube(&mut rq, m, c, half * 2.0, rot, tint);
                eyes(&mut rq, m, c, half, rot, [0.1, 0.08, 0.06, 1.0]);
                let helmet = c + Vec3::Y * (half.y + 0.12);
                let cap = if archer { [0.5, 0.33, 0.18, 1.0] } else { [0.75, 0.78, 0.85, 1.0] };
                cube(&mut rq, m, helmet, Vec3::new(0.62, 0.25, 0.62), rot, cap);
                // (A plume on the helmet in the player's colour.)
                if multiplayer {
                    let [r, g, b] = colour(u.owner);
                    cube(&mut rq, m, helmet + Vec3::Y * 0.22, Vec3::new(0.2, 0.22, 0.5), rot, [r, g, b, 1.0]);
                }
                if archer {
                    // A bow: a tall curve of wood (three pieces) with its string.
                    let wood = [0.55, 0.36, 0.18, 1.0];
                    let bow = c + rot * Vec3::new(0.48, 0.15, 0.0);
                    cube(&mut rq, m, bow, Vec3::new(0.08, 0.7, 0.08), rot, wood);
                    cube(&mut rq, m, bow + rot * Vec3::new(-0.08, 0.4, 0.0), Vec3::new(0.08, 0.25, 0.08), rot, wood);
                    cube(&mut rq, m, bow + rot * Vec3::new(-0.08, -0.4, 0.0), Vec3::new(0.08, 0.25, 0.08), rot, wood);
                    cube(&mut rq, m, bow + rot * Vec3::new(-0.16, 0.0, 0.0), Vec3::new(0.02, 1.0, 0.02), rot, [0.9, 0.88, 0.8, 1.0]);
                    // A quiver on its back.
                    cube(&mut rq, m, c + rot * Vec3::new(-0.2, 0.25, 0.38), Vec3::new(0.22, 0.5, 0.16), rot, [0.45, 0.28, 0.14, 1.0]);
                } else {
                    let blade_len = if u.state == crate::view::UnitState::Fighting { 1.1 } else { 0.8 };
                    cube(&mut rq, m, c + rot * Vec3::new(0.45, 0.1, 0.0), Vec3::new(0.08, blade_len, 0.08), rot, [0.9, 0.9, 0.95, 1.0]);
                }
                if selected(u) {
                    let ring = c - Vec3::Y * (half.y - 0.03);
                    cube(&mut rq, m, ring, Vec3::new(1.2, 0.06, 1.2), Quat::IDENTITY, [0.4, 1.0, 0.4, 1.0]);
                    health_bar(&mut rq, m, c + Vec3::Y * (half.y + 0.25), &health(u));
                    if let Some(post) = u.guard.map(known::vec) {
                        ground_ring(&mut rq, m, &nav, post, crate::military::DEFEND_RADIUS, [1.0, 0.8, 0.3, 1.0]);
                        cube(&mut rq, m, post + Vec3::Y * 0.1, Vec3::new(0.5, 0.2, 0.5), Quat::IDENTITY, [1.0, 0.8, 0.3, 1.0]);
                    }
                }
            }
            (None, _) => {
                let big = half.x > crate::enemy::ENEMY_HALF.x + 0.01;
                let ranged = s.ranged;
                // Archers are purple; the rest red.
                let mut tint = look(u, hurt).unwrap_or(if big {
                    [0.5, 0.1 + 0.2 * (1.0 - hurt), 0.1, 1.0]
                } else if ranged {
                    [0.55, 0.16 + 0.2 * (1.0 - hurt), 0.7, 1.0]
                } else {
                    [0.85, 0.18 + 0.2 * (1.0 - hurt), 0.15, 1.0]
                });
                if u.effects.contains(&crate::view::UnitEffect::Slowed) {
                    tint = [0.45, 0.55, 1.0, 1.0];
                }
                if u.effects.contains(&crate::view::UnitEffect::Poisoned) {
                    tint[1] = 0.8;
                }
                cube(&mut rq, m, c, half * 2.0, rot, tint);
                eyes(&mut rq, m, c, half, rot, [1.0, 0.85, 0.2, 1.0]);
                if big {
                    // Broad shoulders and a dark horned helm.
                    cube(&mut rq, m, c + Vec3::Y * (half.y * 0.45), Vec3::new(1.5, 0.5, 0.8), rot, [0.3, 0.08, 0.08, 1.0]);
                    cube(&mut rq, m, c + Vec3::Y * (half.y + 0.1), Vec3::new(0.7, 0.35, 0.7), rot, [0.15, 0.12, 0.12, 1.0]);
                    for side in [-0.4, 0.4] {
                        cube(&mut rq, m, c + rot * Vec3::new(side, half.y + 0.4, 0.0), Vec3::new(0.12, 0.4, 0.12), rot, [0.9, 0.88, 0.8, 1.0]);
                    }
                }
                if ranged {
                    // A bow at its side: a tall thin stave and its string.
                    cube(&mut rq, m, c + rot * Vec3::new(0.48, 0.15, 0.0), Vec3::new(0.08, 1.3, 0.12), rot, [0.45, 0.3, 0.15, 1.0]);
                    cube(&mut rq, m, c + rot * Vec3::new(0.6, 0.15, 0.0), Vec3::new(0.02, 1.2, 0.02), rot, [0.9, 0.9, 0.85, 1.0]);
                }
                // Hurt enemies show how much they have left.
                if u.hp < u.max_hp && any_selected {
                    health_bar(&mut rq, m, c + Vec3::Y * half.y, &health(u));
                }
            }
        }
    }
    facings.forget_unseen();
}

fn draw_turrets(mesh: Res<UnitMesh>, mut rq: ResMut<RenderQueue>, records: Res<Records>, projectiles: Query<(&Projectile, &Position)>) {
    let _profile = vs_core::profile::scope("page: draw_turrets");
    let m = mesh.0;
    for (b, _) in records.buildings() {
        // Fortress guns: bigger heads in their kind's colour, a heavy barrel.
        for g in &b.guns {
            let (p, yaw) = (known::vec(g.pos), known::yaw(g.aim));
            cube(&mut rq, m, p, Vec3::splat(1.1), yaw, g.kind.color());
            let barrel = p + known::heading(g.aim) * 0.9 + Vec3::Y * 0.15;
            cube(&mut rq, m, barrel, Vec3::new(1.4, 0.32, 0.32), yaw, [0.22, 0.22, 0.26, 1.0]);
        }
        let (Some(t), crate::buildings::BuildingKind::Turret(kind)) = (&b.turret, b.kind) else { continue };
        if b.stage == crate::view::Stage::Ruin {
            continue;
        }
        let (p, yaw) = (known::vec(t.pos), known::yaw(t.aim));
        cube(&mut rq, m, p, Vec3::splat(0.9), yaw, kind.color());
        // Snipers get a long, thin barrel.
        let (reach, size) = if kind == crate::turrets::TurretKind::Sniper { (1.1, Vec3::new(1.9, 0.14, 0.14)) } else { (0.6, Vec3::new(0.9, 0.25, 0.25)) };
        let barrel = p + known::heading(t.aim) * reach + Vec3::Y * 0.1;
        cube(&mut rq, m, barrel, size, yaw, [0.25, 0.25, 0.3, 1.0]);
    }
    for (proj, p) in &projectiles {
        let (size, tint) = if proj.aoe_radius > 0.0 { (0.4, [1.0, 0.6, 0.2, 1.0]) } else { (0.22, [0.7, 0.95, 1.0, 1.0]) };
        cube(&mut rq, m, p.0, Vec3::splat(size), Quat::IDENTITY, tint);
    }
}

fn draw_jobs(mesh: Res<UnitMesh>, records: Res<Records>, mut rq: ResMut<RenderQueue>) {
    let _profile = vs_core::profile::scope("page: draw_jobs");
    use crate::view::JobKind as K;
    let m = mesh.0;
    // The blocks of unfinished buildings, which `draw_blueprints` draws (looked up only if needed).
    let mut blueprint_cells: Option<std::collections::BTreeSet<[i32; 3]>> = None;
    for j in records.jobs.values() {
        let p = IVec3::from_array(j.at);
        match j.kind {
            // Planned wall blocks: see-through blue, like building blueprints.
            K::Build => ghost(&mut rq, m, p),
            // Building blocks are drawn from the blueprint itself (`draw_blueprints`); any other
            // block to place, like the earth that levelling fills hollows with, is drawn here.
            K::Construct => {
                let cells = blueprint_cells.get_or_insert_with(|| records.buildings().flat_map(|(b, _)| b.plan.iter().copied()).collect());
                if !cells.contains(&j.at) {
                    ghost(&mut rq, m, p);
                }
            }
            K::Harvest => {
                let marker = p.as_vec3() + Vec3::new(2.0, 2.6, 2.0);
                cube(&mut rq, m, marker, Vec3::splat(0.45), Quat::IDENTITY, [1.0, 0.85, 0.3, 1.0]);
            }
            K::Dig => {
                let top = p.as_vec3() + Vec3::new(0.5, 1.02, 0.5);
                cube(&mut rq, m, top, Vec3::new(0.8, 0.05, 0.8), Quat::IDENTITY, [1.0, 0.55, 0.15, 1.0]);
            }
            K::Chop => {
                let marker = p.as_vec3() + Vec3::new(0.5, j.reach as f32 + 2.5, 0.5);
                cube(&mut rq, m, marker, Vec3::splat(0.5), Quat::IDENTITY, [1.0, 0.55, 0.15, 1.0]);
            }
            // Smiths at work show at the anvil; supply trips as goods in workers' hands.
            K::Smith | K::Supply | K::Bring => {}
        }
    }
}

fn draw_cursor(
    mesh: Res<UnitMesh>,
    controls: Res<Controls>,
    nav: Res<Navigation>,
    mut rq: ResMut<RenderQueue>,
    records: Res<Records>,
    world: Res<vs_voxel::VoxelWorld>,
    blocks: Res<crate::world::Blocks>,
) {
    let _profile = vs_core::profile::scope("page: draw_cursor");
    let m = mesh.0;
    let building = |id: u32| match records.things.get(&id) {
        Some(crate::view::Thing::Building(b)) => Some(b),
        _ => None,
    };
    // The selected store's route: a dotted line to its far end, and both ends' areas marked.
    if let Some(from) = controls.selected_building.and_then(|id| building(id.0))
        && let Some(to) = from.route.as_ref().and_then(|r| building(r.to))
    {
        let (a, b) = (known::centre(from) + Vec3::Y, known::centre(to) + Vec3::Y);
        let steps = (a.distance(b) / 1.5).ceil().max(1.0) as i32;
        for i in 0..=steps {
            let p = a.lerp(b, i as f32 / steps as f32);
            let y = nav.ground(p.x, p.z).map_or(p.y, |g| g as f32) + 0.6;
            cube(&mut rq, m, Vec3::new(p.x, y, p.z), Vec3::splat(0.22), Quat::IDENTITY, [0.45, 0.85, 1.0, 1.0]);
        }
        for end in [a, b] {
            for k in 0..24 {
                let t = k as f32 / 24.0 * std::f32::consts::TAU;
                let p = end + Vec3::new(t.cos(), 0.0, t.sin()) * crate::routes::AREA_RADIUS;
                let y = nav.ground(p.x, p.z).map_or(p.y, |g| g as f32) + 0.08;
                cube(&mut rq, m, Vec3::new(p.x, y, p.z), Vec3::new(0.35, 0.06, 0.35), Quat::IDENTITY, [0.45, 0.85, 1.0, 1.0]);
            }
        }
    }
    let tint_for = |tool: Tool| match tool {
        Tool::Select => [1.0, 1.0, 1.0, 1.0],
        Tool::Dig => [1.0, 0.6, 0.2, 1.0],
        Tool::Level => [0.75, 0.55, 1.0, 1.0],
        Tool::Chop => [0.5, 1.0, 0.4, 1.0],
        Tool::Wall | Tool::Stairs | Tool::Ladder | Tool::Door | Tool::Block | Tool::Bridge | Tool::Shape(_) => [0.55, 0.75, 1.0, 1.0],
        Tool::Tunnel | Tool::Dynamite => [1.0, 0.6, 0.2, 1.0],
        Tool::Deconstruct => [1.0, 0.3, 0.3, 1.0],
        Tool::Building(crate::buildings::BuildingKind::Turret(k)) => k.color(),
        Tool::Building(_) => [1.0, 0.86, 0.55, 1.0],
    };
    let tint = tint_for(controls.preview_tool);
    // Big areas show just their outline (a marker on every column would be hundreds of
    // thousands of draws).
    let edge = outline_filter(controls.preview_floors.iter().map(|&(c, _)| c).chain(controls.preview.iter().copied()));
    // Dig previews show the level the ground will end up at; ramp steps are lighter.
    if !controls.preview_floors.is_empty() {
        let floor = controls.preview_floors.iter().map(|&(_, f)| f).min().unwrap_or(0);
        for &(c, f) in controls.preview_floors.iter().filter(|(c, _)| edge(*c)) {
            let t = if f == floor { tint } else { [1.0, 0.85, 0.5, 1.0] };
            let center = Vec3::new(c.x as f32 + 0.5, f as f32 + 0.04, c.y as f32 + 0.5);
            cube(&mut rq, m, center, Vec3::new(0.92, 0.06, 0.92), Quat::IDENTITY, t);
        }
        return;
    }
    for &col in controls.preview.iter().filter(|c| edge(**c)) {
        let Some(s) = nav.surface_at(col) else { continue };
        match controls.preview_tool {
            Tool::Wall => {
                let c = s.as_vec3() + Vec3::new(0.5, 1.5, 0.5);
                cube(&mut rq, m, c, Vec3::new(0.7, 3.0, 0.7), Quat::IDENTITY, tint);
            }
            Tool::Door => door_ghost(&mut rq, m, &nav, col),
            Tool::Building(crate::buildings::BuildingKind::Turret(_)) => {
                let c = s.as_vec3() + Vec3::new(0.5, 1.0, 0.5);
                cube(&mut rq, m, c, Vec3::new(0.8, 2.0, 0.8), Quat::IDENTITY, tint);
            }
            _ => {
                let c = s.as_vec3() + Vec3::new(0.5, 0.03, 0.5);
                cube(&mut rq, m, c, Vec3::new(0.95, 0.05, 0.95), Quat::IDENTITY, tint);
            }
        }
    }
    if controls.drag.is_none()
        && controls.pending.is_none()
        && let Some(h) = controls.hover
    {
        if controls.tool == Tool::Door {
            // The doorway as it would go (R turns it): two door blocks in each of its two columns,
            // or across the whole gap it's in (a gate: in a wall, across a bridge).
            let at = vs_core::glam::IVec2::new(h.voxel.x, h.voxel.z);
            let gate = controls.door_axis.is_none().then(|| crate::workers::gate_gap(&nav, |top, floor| blocks.is_player_built(world.get(top)) && world.get(top) != world.get(floor), at)).flatten();
            let cols = gate.map_or_else(|| crate::workers::door_pair(&nav, at, controls.door_axis).to_vec(), |(cols, _)| cols);
            for c in cols {
                door_ghost(&mut rq, m, &nav, c);
            }
            return;
        }
        let top: IVec3 = h.voxel + IVec3::Y;
        let t = tint_for(controls.tool);
        cube(&mut rq, m, top.as_vec3() + Vec3::new(0.5, 0.03, 0.5), Vec3::new(1.02, 0.05, 1.02), Quat::IDENTITY, t);
    }
}

/// A planned door: two see-through blocks standing on the ground of `column`.
fn door_ghost(rq: &mut RenderQueue, mesh: MeshId, nav: &Navigation, column: vs_core::glam::IVec2) {
    if let Some(s) = nav.surface_at(column) {
        ghost(rq, mesh, s);
        ghost(rq, mesh, s + IVec3::Y);
    }
}

/// Ray vs box slab test; returns the entry distance.
pub fn ray_aabb(origin: Vec3, dir: Vec3, b: &Aabb) -> Option<f32> {
    let inv = dir.recip();
    let t1 = (b.min - origin) * inv;
    let t2 = (b.max - origin) * inv;
    let tmin = t1.min(t2).max_element();
    let tmax = t1.max(t2).min_element();
    (tmax >= tmin.max(0.0)).then_some(tmin.max(0.0))
}

fn draw_buildings(mesh: Res<UnitMesh>, time: Res<FrameTime>, mut rq: ResMut<RenderQueue>, records: Res<Records>, world: Res<vs_voxel::VoxelWorld>, blocks: Res<crate::world::Blocks>) {
    let _profile = vs_core::profile::scope("page: draw_buildings");
    use crate::buildings::BuildingKind as B;
    let m = mesh.0;
    // (Still once the game is over: nothing runs any more.)
    let over = records.player.as_ref().is_some_and(|p| p.over);
    let spin = if over { 0.0 } else { time.elapsed as f32 * 1.6 };
    for (b, _) in records.buildings() {
        let (lo, hi) = known::footprint(b);
        let origin = IVec3::new(lo.x, b.floor, lo.y);
        // Ruined turrets: a heap of rubble where the pillar stood.
        if b.stage == crate::view::Stage::Ruin && matches!(b.kind, B::Turret(_)) {
            let c = origin.as_vec3() + Vec3::new(0.5, 0.15, 0.5);
            for (i, d) in [Vec3::new(-0.25, 0.0, -0.15), Vec3::new(0.2, 0.0, 0.2), Vec3::new(0.1, 0.18, -0.2), Vec3::new(-0.15, 0.1, 0.25)].into_iter().enumerate() {
                let s = 0.35 - i as f32 * 0.05;
                cube(&mut rq, m, c + d, Vec3::splat(s), Quat::from_rotation_y(i as f32), [0.42, 0.40, 0.45, 1.0]);
            }
            continue;
        }
        if let Some(growth) = b.growth {
            // Young crops are short and green; ripe ones tall and golden (on its crop beds).
            let g = growth as f32 / 100.0;
            let color = [0.35 + 0.6 * g, 0.62 + 0.18 * g, 0.22, 1.0];
            let h = 0.15 + 0.55 * g;
            for z in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let p = IVec3::new(x, b.floor, z);
                    if world.get(p) == blocks.crop_bed {
                        let c = p.as_vec3() + Vec3::new(0.5, 0.5 + h * 0.5, 0.5);
                        cube(&mut rq, m, c, Vec3::new(0.55, h, 0.55), Quat::IDENTITY, color);
                    }
                }
            }
        }
        if b.kind == B::Windmill && b.stage == crate::view::Stage::Done {
            // An upgraded mill is two blocks taller, with longer sails.
            let (height, len) = if b.upgraded { (5.6, 1.45) } else { (3.6, 1.0) };
            let hub = origin.as_vec3() + Vec3::new(0.5, height, -0.15);
            for i in 0..4 {
                let rot = Quat::from_rotation_z(spin + i as f32 * std::f32::consts::FRAC_PI_2);
                let blade = hub + rot * Vec3::new(1.1 * len, 0.0, 0.0);
                cube(&mut rq, m, blade, Vec3::new(2.0 * len, 0.35 * len.sqrt(), 0.08), rot, [0.92, 0.90, 0.85, 1.0]);
            }
            cube(&mut rq, m, hub, Vec3::splat(0.3), Quat::IDENTITY, [0.35, 0.25, 0.18, 1.0]);
        }
        if let Some(t) = b.turret.filter(|t| !t.enabled) {
            cube(&mut rq, m, known::vec(t.pos) + Vec3::Y * 0.9, Vec3::splat(0.25), Quat::IDENTITY, [1.0, 0.15, 0.1, 1.0]);
        }
    }
}

/// Every keep in its player's colour: a flag on a pole above the roof, and a banner down the
/// middle of each wall (darker trim at the bottom).
fn draw_keep_colours(mesh: Res<UnitMesh>, records: Res<Records>, nav: Res<Navigation>, frame: Res<vs_core::FrameTime>, mut rq: ResMut<RenderQueue>) {
    let _profile = vs_core::profile::scope("page: draw_keep_colours");
    let m = mesh.0;
    let t = frame.elapsed as f32;
    for s in records.players.iter().filter(|s| !s.fallen) {
        let k = known::keep(s, None);
        let p = crate::players::PlayerId(s.player);
        let [r, g, b] = crate::players::color(p);
        let (cloth, trim) = ([r, g, b, 1.0], [r * 0.6, g * 0.6, b * 0.6, 1.0]);
        let c = k.base.as_vec3() + Vec3::new(0.5, 0.0, 0.5);
        let roof = nav.surface_at(IVec2::new(k.base.x, k.base.z)).map_or(k.base.y + k.height, |s| s.y) as f32;
        // The flag: a pole, and a cloth that flutters a little.
        cube(&mut rq, m, Vec3::new(c.x, roof + 1.6, c.z), Vec3::new(0.12, 3.2, 0.12), Quat::IDENTITY, [0.45, 0.32, 0.2, 1.0]);
        let wave = (t * 3.0 + p.0 as f32).sin() * 0.12;
        cube(&mut rq, m, Vec3::new(c.x + 0.65, roof + 2.75, c.z), Vec3::new(1.2, 0.75, 0.06), Quat::from_rotation_y(wave), cloth);
        // A banner down the middle of each wall, hanging from just under the battlements.
        let face = k.half as f32 + 0.53;
        let top = roof - 0.6;
        for (d, across) in [(Vec3::X, Vec3::Z), (Vec3::NEG_X, Vec3::Z), (Vec3::Z, Vec3::X), (Vec3::NEG_Z, Vec3::X)] {
            let at = Vec3::new(c.x, 0.0, c.z) + d * face;
            let size = across * 1.0 + d.abs() * 0.06;
            cube(&mut rq, m, at + Vec3::Y * (top - 1.2), size + Vec3::Y * 2.4, Quat::IDENTITY, cloth);
            cube(&mut rq, m, at + d * 0.01 + Vec3::Y * (top - 2.55), size + Vec3::Y * 0.3, Quat::IDENTITY, trim);
        }
    }
    // The keep's muster point (our own): a small flag on the ground in our colour.
    if let Some(at) = records.player.as_ref().and_then(|p| p.keep.muster) {
        let col = IVec2::from_array(at);
        if let Some(ground) = nav.surface_at(col) {
            let [r, g, b] = crate::players::color(known::me(&records));
            let foot = ground.as_vec3() + Vec3::new(0.5, 1.0, 0.5);
            cube(&mut rq, m, foot + Vec3::Y * 1.0, Vec3::new(0.1, 2.0, 0.1), Quat::IDENTITY, [0.45, 0.32, 0.2, 1.0]);
            let wave = (t * 3.0).sin() * 0.15;
            cube(&mut rq, m, foot + Vec3::new(0.4, 1.7, 0.0), Vec3::new(0.75, 0.5, 0.05), Quat::from_rotation_y(wave), [r, g, b, 1.0]);
            cube(&mut rq, m, foot + Vec3::Y * 0.03, Vec3::new(0.9, 0.06, 0.9), Quat::IDENTITY, [r * 0.6, g * 0.6, b * 0.6, 1.0]);
        }
    }
}

/// Doors as wooden panels with a yellow handle; they swing open when a friendly unit is close.
fn draw_doors(
    mesh: Res<UnitMesh>,
    doors: Res<crate::navigation::Doors>,
    world: Res<vs_voxel::VoxelWorld>,
    reg: Res<vs_voxel::BlockRegistry>,
    mut rq: ResMut<RenderQueue>,
    records: Res<Records>,
) {
    let _profile = vs_core::profile::scope("page: draw_doors");
    let m = mesh.0;
    let wood = [0.55, 0.36, 0.20, 1.0];
    let handle = [1.0, 0.82, 0.15, 1.0];
    let near: Vec<Vec3> = records.units().filter(|u| u.owner.is_some()).map(|u| known::vec(u.pos) + Vec3::Y * 0.5).collect();
    for &(x, y, z) in &doors.0 {
        let p = IVec3::new(x, y, z);
        let base = p.as_vec3();
        let center = base + Vec3::splat(0.5);
        // The panel runs along the wall: whichever horizontal axis has solid neighbours.
        let solid = |q: IVec3| reg.is_solid(world.get(q));
        let along_x = solid(p + IVec3::X) || solid(p - IVec3::X) || !(solid(p + IVec3::Z) || solid(p - IVec3::Z));
        let open = near.iter().any(|f| f.distance(center) < 2.0);
        let lower = world.get(p - IVec3::Y) != world.get(p);
        let (size, pos) = match (along_x, open) {
            (true, false) => (Vec3::new(1.0, 1.0, 0.16), center),
            (true, true) => (Vec3::new(0.16, 1.0, 1.0), base + Vec3::new(0.08, 0.5, 1.0)),
            (false, false) => (Vec3::new(0.16, 1.0, 1.0), center),
            (false, true) => (Vec3::new(1.0, 1.0, 0.16), base + Vec3::new(1.0, 0.5, 0.08)),
        };
        cube(&mut rq, m, pos, size, Quat::IDENTITY, wood);
        if lower && !open {
            // Handles on both faces at hand height, on the edge where the doorway's two doors
            // meet (like double doors); a lone door gets them on its + side.
            let along = if along_x { IVec3::X } else { IVec3::Z };
            let toward = if doors.0.contains(&((p - along).x, (p - along).y, (p - along).z)) { -0.32 } else { 0.32 };
            for side in [-1.0, 1.0] {
                let off = if along_x { Vec3::new(toward, 0.45, side * 0.12) } else { Vec3::new(side * 0.12, 0.45, toward) };
                cube(&mut rq, m, base + Vec3::new(0.5, 0.0, 0.5) + off, Vec3::splat(0.12), Quat::IDENTITY, handle);
            }
        }
    }
}

/// Ladders as two rails and rungs, against the face they're fixed to.
fn draw_ladders(
    mesh: Res<UnitMesh>,
    ladders: Res<crate::navigation::ladders::Ladders>,
    world: Res<vs_voxel::VoxelWorld>,
    reg: Res<vs_voxel::BlockRegistry>,
    blocks: Res<crate::world::Blocks>,
    mut rq: ResMut<RenderQueue>,
) {
    let _profile = vs_core::profile::scope("page: draw_ladders");
    let m = mesh.0;
    let wood = [0.62, 0.42, 0.22, 1.0];
    for &(x, y, z) in &ladders.0 {
        let p = IVec3::new(x, y, z);
        let Some(toward) = crate::navigation::ladders::facing(&world, &reg, &blocks, p) else { continue };
        let wall = IVec3::new(toward.x, 0, toward.y);
        let center = p.as_vec3() + Vec3::new(0.5, 0.5, 0.5) + wall.as_vec3() * 0.38;
        let across = if wall.x != 0 { Vec3::Z } else { Vec3::X };
        let thin = Vec3::new(1.0, 1.0, 1.0) - wall.abs().as_vec3() * 0.92 - across * 0.9;
        for side in [-0.32, 0.32] {
            cube(&mut rq, m, center + across * side, thin + Vec3::Y * 0.0, Quat::IDENTITY, wood);
        }
        let rung = Vec3::new(1.0, 1.0, 1.0) - wall.abs().as_vec3() * 0.92 - Vec3::Y * 0.92 - across * 0.28;
        for k in 0..3 {
            cube(&mut rq, m, center + Vec3::Y * (-0.33 + k as f32 * 0.33), rung, Quat::IDENTITY, wood);
        }
    }
}

/// Outline of the selected building, plus a turret's range as a ring on the ground.
fn draw_selection(mesh: Res<UnitMesh>, controls: Res<Controls>, nav: Res<Navigation>, mut rq: ResMut<RenderQueue>, records: Res<Records>) {
    let _profile = vs_core::profile::scope("page: draw_selection");
    let Some(id) = controls.selected_building else { return };
    let Some(crate::view::Thing::Building(b)) = records.things.get(&id.0) else { return };
    let m = mesh.0;
    let green = [0.45, 1.0, 0.45, 1.0];
    let (lo, hi) = known::footprint(b);
    for z in lo.y..=hi.y {
        for x in lo.x..=hi.x {
            let c = Vec3::new(x as f32 + 0.5, b.floor as f32 + 0.04, z as f32 + 0.5);
            cube(&mut rq, m, c, Vec3::new(1.04, 0.06, 1.04), Quat::IDENTITY, green);
        }
    }
    if let Some(t) = &b.turret {
        ground_ring(&mut rq, m, &nav, known::vec(t.pos) - Vec3::Y * 2.5, t.range, [0.55, 0.85, 1.0, 1.0]);
    }
}

/// Dynamite charges: a bundle of red sticks with a fuse; a lit one sparks.
fn draw_charges(mesh: Res<UnitMesh>, time: Res<vs_core::FrameTime>, mut rq: ResMut<RenderQueue>, records: Res<Records>) {
    let _profile = vs_core::profile::scope("page: draw_charges");
    let m = mesh.0;
    for t in records.things.values() {
        let crate::view::Thing::Charge(c) = t else { continue };
        let base = Vec3::new(c.at[0] as f32 + 0.5, c.height as f32, c.at[1] as f32 + 0.5);
        if !c.armed {
            // Waiting for its goods: a see-through outline of the bundle.
            let model = Mat4::from_scale_rotation_translation(Vec3::new(0.46, 0.62, 0.46), Quat::IDENTITY, base + Vec3::new(0.0, 0.31, 0.0));
            rq.draw_ghost(m, Instance::new(model, [0.95, 0.35, 0.25, 0.0]), 0.45);
            continue;
        }
        for (dx, dz) in [(-0.13, -0.08), (0.13, -0.08), (0.0, 0.13)] {
            cube(&mut rq, m, base + Vec3::new(dx, 0.3, dz), Vec3::new(0.2, 0.6, 0.2), Quat::IDENTITY, [0.85, 0.12, 0.1, 1.0]);
        }
        cube(&mut rq, m, base + Vec3::new(0.0, 0.3, 0.0), Vec3::new(0.46, 0.08, 0.46), Quat::IDENTITY, [0.25, 0.2, 0.15, 1.0]);
        cube(&mut rq, m, base + Vec3::new(0.0, 0.72, 0.0), Vec3::new(0.05, 0.25, 0.05), Quat::IDENTITY, [0.9, 0.85, 0.7, 1.0]);
        if let Some(fuse) = c.fuse {
            // A spark that flickers faster as the fuse runs down.
            let flick = vs_core::dmath::sin(time.elapsed as f32 * (10.0 + 20.0 * (1.0 - fuse / crate::dynamite::FUSE_SECS))) * 0.5 + 0.5;
            let s = 0.12 + 0.1 * flick;
            cube(&mut rq, m, base + Vec3::new(0.0, 0.9, 0.0), Vec3::splat(s), Quat::IDENTITY, [1.0, 0.85, 0.3, 1.0]);
        }
    }
}

/// Goods on pallets: a stack of crates in the resource's colour, one crate per 25 units, so a
/// full pallet (200) stands eight crates tall.
fn draw_pallets(mesh: Res<UnitMesh>, mut rq: ResMut<RenderQueue>, records: Res<Records>) {
    let _profile = vs_core::profile::scope("page: draw_pallets");
    use crate::buildings::BuildingKind as B;
    let m = mesh.0;
    for (b, _) in records.buildings().filter(|(b, _)| b.stage == crate::view::Stage::Done) {
        let (lo, _) = known::footprint(b);
        if b.kind == B::Dock {
            // Each resource on hand sits on its own pallet on the deck (up to four), stacked
            // like a pallet's crates.
            let deck_top = b.floor as f32 + 2.0;
            for (slot, (r, n)) in b.store.iter().filter(|(_, n)| *n > 0).take(4).enumerate() {
                let (sx, sz) = ((slot % 2) as f32, (slot / 2) as f32);
                let base = Vec3::new(lo.x as f32 + 1.0 + sx * 2.0, deck_top, lo.y as f32 + 1.0 + sz * 2.0);
                for i in 0..n.div_ceil(25).min(8) {
                    let jog = if i % 2 == 0 { 0.03 } else { -0.03 };
                    cube(&mut rq, m, base + Vec3::new(0.5 + jog, 0.37 + i as f32 * 0.78, 0.5 - jog), Vec3::splat(0.74), Quat::IDENTITY, resource_color(r.id()));
                }
            }
            continue;
        }
        if b.kind != B::Pallet {
            continue;
        }
        let Some((r, _)) = b.store.iter().find(|(_, n)| *n > 0) else { continue };
        let total: u32 = b.store.iter().map(|(_, n)| n).sum();
        let color = resource_color(r.id());
        let pos = Vec3::new(lo.x as f32 + 0.5, b.floor as f32 + 0.5, lo.y as f32 + 0.5);
        for i in 0..total.div_ceil(25) {
            // Alternate a little so the stack reads as separate crates.
            let jog = if i % 2 == 0 { 0.03 } else { -0.03 };
            let c = pos + Vec3::new(jog, -0.12 + i as f32 * 0.78, -jog);
            cube(&mut rq, m, c, Vec3::splat(0.74), Quat::IDENTITY, color);
        }
    }
}

/// Carts (a plank wagon on four wheels) and boats (a hull with crates on deck), each showing
/// its cargo as crates.
fn draw_vehicles(mesh: Res<UnitMesh>, mut rq: ResMut<RenderQueue>, records: Res<Records>) {
    let _profile = vs_core::profile::scope("page: draw_vehicles");
    use crate::view::VehicleKind as V;
    let m = mesh.0;
    let wood = [0.62, 0.45, 0.27, 1.0];
    let dark = [0.22, 0.18, 0.15, 1.0];
    for t in records.things.values() {
        let crate::view::Thing::Vehicle(v) = t else { continue };
        let yaw = v.heading.map_or(Quat::IDENTITY, known::yaw);
        match v.kind {
            V::Cart | V::TradeCart => {
                // (The body's middle, a little above its wheels.)
                let c = known::vec(v.pos) + Vec3::Y * 0.45;
                cube(&mut rq, m, c, Vec3::new(1.3, 0.45, 0.9), yaw, wood);
                for (dx, dz) in [(-0.45, -0.5), (0.45, -0.5), (-0.45, 0.5), (0.45, 0.5)] {
                    let w = c + yaw * Vec3::new(dx, -0.3, dz);
                    cube(&mut rq, m, w, Vec3::new(0.4, 0.4, 0.12), yaw, dark);
                }
                if let Some((r, n)) = v.cargo.first() {
                    let color = resource_color(r.id());
                    for i in 0..n.div_ceil(10).min(4) {
                        let off = Vec3::new(if i % 2 == 0 { -0.3 } else { 0.3 }, 0.45 + (i / 2) as f32 * 0.42, 0.0);
                        cube(&mut rq, m, c + yaw * off, Vec3::splat(0.4), yaw, color);
                    }
                }
            }
            V::Boat => {
                let c = known::vec(v.pos) + Vec3::Y * 0.1;
                cube(&mut rq, m, c, Vec3::new(3.2, 0.5, 1.4), yaw, [0.45, 0.32, 0.2, 1.0]);
                cube(&mut rq, m, c + yaw * Vec3::new(1.7, 0.1, 0.0), Vec3::new(0.4, 0.45, 1.0), yaw, [0.45, 0.32, 0.2, 1.0]);
                let mut slot = 0;
                for (r, n) in &v.cargo {
                    for _ in 0..n.div_ceil(40) {
                        if slot >= 6 {
                            break;
                        }
                        let off = Vec3::new(-1.0 + (slot % 3) as f32 * 0.8, 0.5 + (slot / 3) as f32 * 0.55, 0.0);
                        cube(&mut rq, m, c + yaw * off, Vec3::splat(0.5), yaw, resource_color(r.id()));
                        slot += 1;
                    }
                }
            }
        }
    }
}

/// Blueprint blue, and how see-through.
const GHOST_TINT: [f32; 4] = [0.35, 0.62, 1.0, 1.0];
const GHOST_OPACITY: f32 = 0.3;

/// A see-through blue cube where a block is planned.
fn ghost(rq: &mut RenderQueue, mesh: MeshId, p: IVec3) {
    let model = Mat4::from_translation(p.as_vec3() + Vec3::splat(0.5));
    rq.draw_ghost(mesh, Instance::new(model, GHOST_TINT), GHOST_OPACITY);
}

/// Buildings placed but not finished: every block not built yet, as a see-through blue cube
/// (from the moment it's placed, while its materials are still on the way).
fn draw_blueprints(mesh: Res<UnitMesh>, mut rq: ResMut<RenderQueue>, records: Res<Records>) {
    let _profile = vs_core::profile::scope("page: draw_blueprints");
    for (b, _) in records.buildings() {
        for &p in &b.plan {
            ghost(&mut rq, mesh.0, IVec3::from_array(p));
        }
    }
}

/// Previews of more columns than this show only the outline of their area.
const FULL_PREVIEW: usize = 4096;

/// Which preview columns to draw: all of them for small previews, otherwise only those on the
/// edge of their bounding rectangle.
fn outline_filter(cols: impl Iterator<Item = IVec2> + Clone) -> impl Fn(IVec2) -> bool {
    let n = cols.clone().count();
    let (lo, hi) = cols.fold((IVec2::MAX, IVec2::MIN), |(lo, hi), c| (lo.min(c), hi.max(c)));
    move |c: IVec2| n <= FULL_PREVIEW || c.x == lo.x || c.x == hi.x || c.y == lo.y || c.y == hi.y
}

/// Half-height blocks (crop beds, pallet boards): not meshed with the terrain, drawn here as
/// slabs on the floor of their cell.
fn draw_slabs(mesh: Res<UnitMesh>, mut rq: ResMut<RenderQueue>, world: Res<vs_voxel::VoxelWorld>, reg: Res<vs_voxel::BlockRegistry>, blocks: Res<crate::world::Blocks>, records: Res<Records>) {
    let _profile = vs_core::profile::scope("page: draw_slabs");
    let m = mesh.0;
    for (b, _) in records.buildings() {
        if !matches!(b.kind, crate::buildings::BuildingKind::Farm | crate::buildings::BuildingKind::Pallet) {
            continue;
        }
        let (lo, hi) = known::footprint(b);
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let p = IVec3::new(x, b.floor, z);
                let id = world.get(p);
                if id != blocks.crop_bed && id != blocks.pallet {
                    continue;
                }
                let [r, g, bl] = reg.get(id).color;
                cube(&mut rq, m, p.as_vec3() + Vec3::new(0.5, 0.25, 0.5), Vec3::new(1.0, 0.5, 1.0), Quat::IDENTITY, [r, g, bl, 1.0]);
            }
        }
    }
}

/// Short-lived effects the simulation started: arrows in flight, puffs of smoke.
fn draw_effects(time: Res<vs_core::FrameTime>, mut fx: ResMut<crate::effects::Effects>, mut rq: ResMut<RenderQueue>, mesh: Res<UnitMesh>) {
    let _profile = vs_core::profile::scope("page: draw_effects");
    use crate::effects::{ARROW_SECS, POOF_SECS};
    fx.advance(time.frame_dt);
    for (from, to, age) in fx.arrows() {
        let d = to - from;
        let len = d.length();
        if len < 1e-3 {
            continue;
        }
        let dir = d / len;
        let t = age / ARROW_SECS;
        // A slight arc, highest halfway.
        let pos = from + d * t + Vec3::Y * (len * 0.08 * 4.0 * t * (1.0 - t));
        let rot = Quat::from_rotation_arc(Vec3::Z, dir);
        cube(&mut rq, mesh.0, pos, Vec3::new(0.07, 0.07, 0.9), rot, [0.35, 0.25, 0.15, 1.0]);
    }
    for (at, age, color) in fx.poofs() {
        let t = age / POOF_SECS;
        let size = 0.45 * (1.0 - t) + 0.05;
        for i in 0..10 {
            let a = i as f32 * std::f32::consts::TAU / 10.0;
            let dir = Vec3::new(a.cos(), 0.35 + 0.25 * ((i % 3) as f32), a.sin());
            let pos = at + dir * (0.3 + 1.6 * t);
            cube(&mut rq, mesh.0, pos, Vec3::splat(size), Quat::from_rotation_y(a + t * 3.0), color);
        }
    }
}

/// Largest ground mask edge sent to the renderer (WebGL2 guarantees 2048): a bigger map's fog
/// is drawn a texel per few blocks.
const FOG_MASK_MAX: i32 = 2048;

/// How far the fog's edges are softened, texels either side.
const FOG_SOFT: usize = 2;

/// How long the fog takes to lift or settle after the sight changes, seconds.
const FOG_EASE: f32 = 0.35;

/// The fog is kept up in squares this many texels a side: only those whose sight changed are
/// worked out and sent to the GPU again.
const FOG_SQUARE: usize = 32;

/// The fog as last drawn, on its way to what the player sees now.
#[derive(Default)]
struct FogMask {
    /// The sight it was made from (`Fog::version`); `None`: none yet.
    version: Option<Option<u32>>,
    /// Blocks per texel, and texels across and down (0: no mask drawn).
    step: usize,
    width: usize,
    height: usize,
    /// The sight it was made from, tile by tile, and as texels (hard edges).
    tiles: Vec<u8>,
    hard: Vec<u8>,
    /// What's drawn now.
    shown: Vec<u8>,
    /// Squares still easing, by (row, column).
    easing: std::collections::BTreeMap<(usize, usize), Easing>,
}

/// A square of the fog easing from one picture to another.
struct Easing {
    from: Vec<u8>,
    to: Vec<u8>,
    /// How far along (1: there).
    t: f32,
}

impl FogMask {
    /// The texels of a square: columns and rows.
    fn square(&self, (row, col): (usize, usize)) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
        let (x, y) = (col * FOG_SQUARE, row * FOG_SQUARE);
        (x..(x + FOG_SQUARE).min(self.width), y..(y + FOG_SQUARE).min(self.height))
    }

    /// Take in the sight as it is now: the squares where it changed.
    fn look(&mut self, fog: &crate::vision::Fog) -> Vec<(usize, usize)> {
        let (w, d, step) = (fog.width as usize, fog.depth as usize, self.step);
        let mut changed = Vec::new();
        for row in 0..self.height.div_ceil(FOG_SQUARE) {
            for col in 0..self.width.div_ceil(FOG_SQUARE) {
                let (xs, ys) = self.square((row, col));
                let (tx, tz) = (xs.start * step..(xs.end * step).min(w), ys.start * step..(ys.end * step).min(d));
                if tz.clone().all(|z| self.tiles[z * w + tx.start..z * w + tx.end] == fog.tiles[z * w + tx.start..z * w + tx.end]) {
                    continue;
                }
                // (A texel shows the most anyone sees of its blocks.)
                for y in ys.clone() {
                    self.hard[y * self.width + xs.start..y * self.width + xs.end].fill(0);
                }
                for z in tz {
                    for x in tx.clone() {
                        let level = match fog.tiles[z * w + x] {
                            crate::vision::VISIBLE => 255u8,
                            crate::vision::EXPLORED => 128,
                            _ => 0,
                        };
                        let t = &mut self.hard[z / step * self.width + x / step];
                        *t = (*t).max(level);
                    }
                }
                changed.push((row, col));
            }
        }
        self.tiles.clone_from(&fog.tiles);
        changed
    }

    /// A square with its edges softened: each texel the mean of those `FOG_SOFT` round it (the
    /// map's edge repeats).
    fn soft(&self, at: (usize, usize)) -> Vec<u8> {
        let (xs, ys) = self.square(at);
        let r = FOG_SOFT as isize;
        let n = (2 * FOG_SOFT + 1) as u32;
        let clamp = |v: isize, len: usize| v.clamp(0, len as isize - 1) as usize;
        // Along the rows first (with the rows just above and below), then down the columns.
        let rows = ys.start as isize - r..ys.end as isize + r;
        let mut across: Vec<u32> = Vec::with_capacity(rows.len() * xs.len());
        for y in rows {
            let line = &self.hard[clamp(y, self.height) * self.width..][..self.width];
            across.extend(xs.clone().map(|x| (-r..=r).map(|d| line[clamp(x as isize + d, self.width)] as u32).sum::<u32>()));
        }
        let w = xs.len();
        (0..ys.len() * w).map(|i| (((0..n as usize).map(|k| across[i + k * w]).sum::<u32>() + n * n / 2) / (n * n)) as u8).collect()
    }
}

/// Fog of war over the ground (the local player's sight, `vision::Fog`, from the frames):
/// unseen ground under mist, explored ground faded, what's in sight as lit. Laid over the world
/// as the renderer's ground mask with soft edges, easing to the new sight whenever it changes;
/// none when everything is in sight (no fog) or without a sight (the page's own simulation,
/// `?worker=0`, sees everything).
fn draw_fog(fog: Option<Res<crate::vision::Fog>>, time: Res<FrameTime>, mut rq: ResMut<RenderQueue>, mut mask: Local<FogMask>) {
    let _profile = vs_core::profile::scope("page: draw_fog");
    let mask = &mut *mask;
    let version = fog.as_ref().map(|f| f.version);
    if mask.version != Some(version) {
        let Some(fog) = fog.filter(|f| f.width > 0 && f.depth > 0 && f.tiles.iter().any(|&s| s != crate::vision::VISIBLE)) else {
            *mask = FogMask { version: Some(version), ..Default::default() };
            rq.set_ground_mask(None);
            return;
        };
        mask.version = Some(version);
        let step = ((fog.width.max(fog.depth) + FOG_MASK_MAX - 1) / FOG_MASK_MAX).max(1) as usize;
        let (w, h) = ((fog.width as usize).div_ceil(step), (fog.depth as usize).div_ceil(step));
        // A new map: all of it, as it is at once.
        let fresh = (mask.step, mask.width, mask.height) != (step, w, h) || mask.tiles.len() != fog.tiles.len();
        if fresh {
            // (No tile has this state: every square counts as changed.)
            let tiles = vec![u8::MAX; fog.tiles.len()];
            *mask = FogMask { version: Some(version), step, width: w, height: h, tiles, hard: vec![0; w * h], shown: vec![0; w * h], ..Default::default() };
        }
        // (Softening reaches into the squares beside the changed ones.)
        let mut squares = std::collections::BTreeSet::new();
        for (row, col) in mask.look(&fog) {
            for r in row.saturating_sub(1)..=(row + 1).min((h - 1) / FOG_SQUARE) {
                for c in col.saturating_sub(1)..=(col + 1).min((w - 1) / FOG_SQUARE) {
                    squares.insert((r, c));
                }
            }
        }
        for at in squares {
            let to = mask.soft(at);
            let (xs, ys) = mask.square(at);
            if fresh {
                for (y, line) in ys.zip(to.chunks(xs.len())) {
                    mask.shown[y * w + xs.start..y * w + xs.end].copy_from_slice(line);
                }
                continue;
            }
            // (Already on its way there: let it carry on.)
            if mask.easing.get(&at).is_some_and(|e| e.to == to) {
                continue;
            }
            let from: Vec<u8> = ys.flat_map(|y| &mask.shown[y * w + xs.start..y * w + xs.end]).copied().collect();
            if from == to {
                mask.easing.remove(&at);
            } else {
                mask.easing.insert(at, Easing { from, to, t: 0.0 });
            }
        }
        if fresh {
            let origin = [fog.origin.x as f32, fog.origin.y as f32];
            rq.set_ground_mask(Some(vs_render::GroundMask { origin, texel: step as f32, width: w as u32, height: h as u32, data: mask.shown.clone() }));
        }
    }
    // The squares on their way, a step further.
    let mut easing = std::mem::take(&mut mask.easing);
    easing.retain(|&at, e| {
        e.t = (e.t + time.frame_dt / FOG_EASE).min(1.0);
        let k = (e.t * 256.0) as i32;
        let data: Vec<u8> = e.from.iter().zip(&e.to).map(|(&a, &b)| (a as i32 + (b as i32 - a as i32) * k / 256) as u8).collect();
        let (xs, ys) = mask.square(at);
        let patch = vs_render::MaskPatch { x: xs.start as u32, y: ys.start as u32, width: xs.len() as u32, height: ys.len() as u32, data };
        for (y, line) in ys.zip(patch.data.chunks(xs.len())) {
            mask.shown[y * mask.width + xs.start..y * mask.width + xs.end].copy_from_slice(line);
        }
        rq.patch_ground_mask(patch);
        e.t < 1.0
    });
    mask.easing = easing;
}

#[cfg(test)]
mod fog_tests {
    use super::*;
    use crate::vision::{EXPLORED, Fog, UNSEEN, VISIBLE};

    /// However the sight changed on the way, the fog kept up square by square ends as the fog
    /// made afresh from the same sight.
    #[test]
    fn fog_kept_up_in_squares_is_the_fog_made_afresh() {
        let sight = |cx: i32, cz: i32, version: u32| {
            let (width, depth) = (150, 101);
            let tiles = (0..depth).flat_map(|z| (0..width).map(move |x| {
                let d = (x - cx).pow(2) + (z - cz).pow(2);
                if d < 200 { VISIBLE } else if d < 900 { EXPLORED } else { UNSEEN }
            }));
            Fog { origin: IVec2::ZERO, width, depth, tiles: tiles.collect(), version }
        };
        let whole = |fog: &Fog| {
            let mut m = FogMask { step: 1, width: 150, height: 101, tiles: vec![u8::MAX; fog.tiles.len()], hard: vec![0; fog.tiles.len()], ..Default::default() };
            assert_eq!(m.look(fog).len(), 5 * 4, "all of it is new");
            m
        };
        let mut kept = whole(&sight(20, 20, 0));
        for step in 1..12 {
            let fog = sight(20 + step * 9, 20 + step * 5, step as u32);
            assert!(kept.look(&fog).len() < 20, "only round where it moved");
            let afresh = whole(&fog);
            for row in 0..4 {
                for col in 0..5 {
                    assert_eq!(kept.soft((row, col)), afresh.soft((row, col)), "square {row}, {col} after step {step}");
                }
            }
        }
    }
}
