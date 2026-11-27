//! RTS controls: camera, picking, tools, selection. Runs in the frame schedule and only *reads*
//! the simulation; every action becomes a [`PlayerCommand`].

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, Mat4, Vec2, Vec3};
use vs_core::{App, Input, Key, MouseButton, Plugin, Position, Time};
use vs_physics::CharacterBody;
use vs_render::RenderQueue;
use vs_voxel::{BlockRegistry, RayHit, VoxelWorld, raycast};

use crate::FrameSet;
use crate::commands::{CommandQueue, DesignationKind, PlayerCommand};
use crate::enemy::{WavePhase, Waves};
use crate::workers::line as grid_line;
use crate::keep::Keep;
use crate::nav::Navigation;
use crate::turrets::TurretKind;
use crate::workers::Worker;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Select,
    Dig,
    Chop,
    Wall,
    Turret(TurretKind),
}

impl Tool {
    /// Tools in hotkey order (key 1 = first).
    pub const ALL: [Tool; 6] =
        [Tool::Select, Tool::Dig, Tool::Chop, Tool::Wall, Tool::Turret(TurretKind::Frost), Tool::Turret(TurretKind::Blast)];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Dig => "Dig",
            Tool::Chop => "Chop",
            Tool::Wall => "Wall",
            Tool::Turret(k) => k.name(),
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Tool::Select => "Click or drag to select workers · Right-click to move them",
            Tool::Dig => "Drag to dig the top layer (stone, ore) · Ctrl+drag cancels",
            Tool::Chop => "Drag over trees to fell them for wood · Ctrl+drag cancels",
            Tool::Wall => "Drag a line to blueprint a 3-high stone wall (1 stone per block)",
            Tool::Turret(_) => "Click the ground to place",
        }
    }
}

#[derive(Resource, Debug, Clone, Copy)]
pub struct RtsCamera {
    pub focus: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
}

impl RtsCamera {
    fn offset(&self) -> Vec3 {
        Vec3::new(self.yaw.sin() * self.pitch.cos(), self.pitch.sin(), self.yaw.cos() * self.pitch.cos()) * self.distance
    }
}

/// UI state (not simulation state).
#[derive(Resource, Debug)]
pub struct Controls {
    pub tool: Tool,
    pub selection: Vec<Entity>,
    /// Voxel under the cursor.
    pub hover: Option<RayHit>,
    /// Where a left-drag started: screen position and the voxel under it.
    pub drag: Option<(Vec2, Option<IVec3>)>,
    /// Current drag rectangle in screen pixels (selection box), for the HUD.
    pub select_rect: Option<(Vec2, Vec2)>,
    /// Columns the current drag would affect, for previews.
    pub preview: Vec<IVec2>,
}

const PAN_SPEED: f32 = 1.1;
const ROTATE_SPEED: f32 = 1.8;
const MIN_DISTANCE: f32 = 12.0;
const MAX_DISTANCE: f32 = 140.0;
const CLICK_PIXELS: f32 = 6.0;

pub struct ControlsPlugin;

impl Plugin for ControlsPlugin {
    fn build(&self, app: &mut App) {
        let focus = app.world.resource::<Keep>().center();
        app.world.insert_resource(RtsCamera { focus, yaw: 0.6, pitch: 0.95, distance: 48.0 });
        app.world.insert_resource(Controls {
            tool: Tool::Select,
            selection: Vec::new(),
            hover: None,
            drag: None,
            select_rect: None,
            preview: Vec::new(),
        });
        app.frame.add_systems((camera_control, pick, tool_input).chain().in_set(FrameSet::Controls));
    }
}

fn camera_control(input: Res<Input>, time: Res<Time>, nav: Res<Navigation>, mut cam: ResMut<RtsCamera>, mut rq: ResMut<RenderQueue>) {
    let dt = time.frame_dt;
    let fwd = Vec3::new(-cam.yaw.sin(), 0.0, -cam.yaw.cos());
    let right = Vec3::new(-fwd.z, 0.0, fwd.x);
    let mut pan = Vec3::ZERO;
    for (k, d) in [('W', fwd), ('S', -fwd), ('D', right), ('A', -right)] {
        if input.key_down(Key::Char(k)) {
            pan += d;
        }
    }
    let boost = if input.key_down(Key::Shift) { 2.5 } else { 1.0 };
    let speed = PAN_SPEED * cam.distance * boost;
    cam.focus += pan.normalize_or_zero() * speed * dt;
    if input.key_down(Key::Char('Q')) {
        cam.yaw += ROTATE_SPEED * dt;
    }
    if input.key_down(Key::Char('E')) {
        cam.yaw -= ROTATE_SPEED * dt;
    }
    if input.button_down(MouseButton::Middle) {
        cam.yaw -= input.mouse_delta.x * 0.006;
        cam.pitch = (cam.pitch + input.mouse_delta.y * 0.004).clamp(0.45, 1.45);
    }
    if input.scroll != 0.0 {
        cam.distance = (cam.distance * (1.0 + input.scroll.signum() * 0.12)).clamp(MIN_DISTANCE, MAX_DISTANCE);
    }

    // Keep the focus inside the map and glide its height along the terrain.
    let half = nav.grid.size.as_vec2() * 0.5;
    let o = nav.grid.origin.as_vec2();
    cam.focus.x = cam.focus.x.clamp(o.x + 8.0, o.x + half.x * 2.0 - 8.0);
    cam.focus.z = cam.focus.z.clamp(o.y + 8.0, o.y + half.y * 2.0 - 8.0);
    if let Some(h) = nav.ground(cam.focus.x, cam.focus.z) {
        cam.focus.y += (h as f32 - cam.focus.y) * (dt * 4.0).min(1.0);
    }

    rq.camera.position = cam.focus + cam.offset();
    rq.camera.forward = -cam.offset().normalize();
    rq.camera.fov_y_radians = 45f32.to_radians();
}

fn view_proj(rq: &RenderQueue, input: &Input) -> Mat4 {
    let aspect = (input.viewport.x / input.viewport.y.max(1.0)).max(0.1);
    rq.camera.view_proj(aspect)
}

/// World-space ray under the cursor.
fn cursor_ray(rq: &RenderQueue, input: &Input) -> (Vec3, Vec3) {
    let inv = view_proj(rq, input).inverse();
    let ndc = input.cursor_ndc();
    let near = inv.project_point3(ndc.extend(0.0));
    let far = inv.project_point3(ndc.extend(1.0));
    (near, (far - near).normalize())
}

fn pick(input: Res<Input>, rq: Res<RenderQueue>, world: Res<VoxelWorld>, reg: Res<BlockRegistry>, mut controls: ResMut<Controls>) {
    let (origin, dir) = cursor_ray(&rq, &input);
    controls.hover = raycast(origin, dir, 1000.0, |p| {
        let b = world.get(p);
        reg.is_solid(b) || reg.is_liquid(b)
    });
}

#[allow(clippy::too_many_arguments)]
fn tool_input(
    input: Res<Input>,
    rq: Res<RenderQueue>,
    nav: Res<Navigation>,
    mut controls: ResMut<Controls>,
    mut queue: ResMut<CommandQueue>,
    waves: Res<Waves>,
    workers: Query<(Entity, &Position, &CharacterBody), With<Worker>>,
) {
    let c = &mut *controls;
    for (i, &tool) in Tool::ALL.iter().enumerate() {
        if input.key_pressed(Key::Digit(i as u8 + 1)) {
            c.tool = tool;
            c.drag = None;
        }
    }
    if input.key_pressed(Key::Escape) {
        c.tool = Tool::Select;
        c.selection.clear();
        c.drag = None;
    }
    if input.key_pressed(Key::Char('T')) {
        queue.push(PlayerCommand::TrainWorker);
    }
    if input.key_pressed(Key::Char('N')) && matches!(waves.phase, WavePhase::Intermission { .. }) {
        queue.push(PlayerCommand::CallWave);
    }
    c.selection.retain(|e| workers.contains(*e));

    let hover_col = c.hover.map(|h| IVec2::new(h.voxel.x, h.voxel.z));

    if input.button_pressed(MouseButton::Left) && !input.over_ui {
        c.drag = Some((input.cursor, c.hover.map(|h| h.voxel)));
    }

    // Live previews while dragging.
    c.select_rect = None;
    c.preview.clear();
    if let Some((start_px, start_voxel)) = c.drag {
        match c.tool {
            Tool::Select => {
                if start_px.distance(input.cursor) > CLICK_PIXELS {
                    c.select_rect = Some((start_px.min(input.cursor), start_px.max(input.cursor)));
                }
            }
            Tool::Dig | Tool::Chop => {
                if let (Some(a), Some(b)) = (start_voxel, hover_col) {
                    let (lo, hi) = (IVec2::new(a.x, a.z).min(b), IVec2::new(a.x, a.z).max(b));
                    let hi = hi.min(lo + IVec2::splat(63));
                    for z in lo.y..=hi.y {
                        for x in lo.x..=hi.x {
                            c.preview.push(IVec2::new(x, z));
                        }
                    }
                }
            }
            Tool::Wall => {
                if let (Some(a), Some(b)) = (start_voxel, hover_col) {
                    c.preview = grid_line(IVec2::new(a.x, a.z), b);
                    c.preview.truncate(64);
                }
            }
            Tool::Turret(_) => {}
        }
    } else if let (Tool::Turret(_), Some(col)) = (c.tool, hover_col) {
        c.preview.push(col);
    }

    if input.button_released(MouseButton::Left)
        && let Some((start_px, start_voxel)) = c.drag.take() {
            let start_col = start_voxel.map(|v| IVec2::new(v.x, v.z));
            match c.tool {
                Tool::Select => {
                    let vp = view_proj(&rq, &input);
                    if start_px.distance(input.cursor) <= CLICK_PIXELS {
                        let (origin, dir) = cursor_ray(&rq, &input);
                        let hit = workers
                            .iter()
                            .filter_map(|(e, _, b)| crate::draw::ray_aabb(origin, dir, &b.aabb().inflate(0.2)).map(|t| (t, e)))
                            .min_by(|a, b| a.0.total_cmp(&b.0));
                        c.selection = hit.map(|(_, e)| vec![e]).unwrap_or_default();
                    } else {
                        let (lo, hi) = (start_px.min(input.cursor), start_px.max(input.cursor));
                        c.selection = workers
                            .iter()
                            .filter(|(_, p, _)| {
                                world_to_screen(vp, &input, p.0).is_some_and(|s| s.cmpge(lo).all() && s.cmple(hi).all())
                            })
                            .map(|(e, _, _)| e)
                            .collect();
                    }
                }
                Tool::Dig | Tool::Chop => {
                    if let (Some(a), Some(b)) = (start_col, hover_col) {
                        if input.key_down(Key::Ctrl) {
                            queue.push(PlayerCommand::Cancel { min: a, max: b });
                        } else {
                            let kind = if c.tool == Tool::Dig { DesignationKind::Dig } else { DesignationKind::Chop };
                            queue.push(PlayerCommand::Designate { kind, min: a, max: b });
                        }
                    }
                }
                Tool::Wall => {
                    if let (Some(a), Some(b)) = (start_col, hover_col) {
                        if input.key_down(Key::Ctrl) {
                            queue.push(PlayerCommand::Cancel { min: a, max: b });
                        } else {
                            queue.push(PlayerCommand::BuildWall { from: a, to: b, height: 3 });
                        }
                    }
                }
                Tool::Turret(kind) => {
                    if let Some(col) = hover_col {
                        queue.push(PlayerCommand::PlaceTurret { kind, column: col });
                    }
                }
            }
        }

    if input.button_pressed(MouseButton::Right) {
        if c.tool != Tool::Select {
            c.tool = Tool::Select;
            c.drag = None;
        } else if let (false, Some(col)) = (c.selection.is_empty(), hover_col)
            && nav.surface_at(col).is_some() {
                queue.push(PlayerCommand::MoveUnits { units: c.selection.clone(), to: col });
            }
    }
}

/// Project a world point to screen pixels; `None` if behind the camera.
pub fn world_to_screen(view_proj: Mat4, input: &Input, p: Vec3) -> Option<Vec2> {
    let clip = view_proj * p.extend(1.0);
    if clip.w <= 0.0 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    Some(Vec2::new((ndc.x + 1.0) * 0.5 * input.viewport.x, (1.0 - ndc.y) * 0.5 * input.viewport.y))
}
