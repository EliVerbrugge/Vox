//! RTS controls: camera, picking, tools, selection. Runs in the frame schedule and only *reads*
//! the simulation; every action the player gives becomes an [`Action`].
//!
//! Task orders (dig, chop, wall, deconstruct, turret, cancel) are not sent right away: finishing
//! a drag creates a [`PendingOrder`] that the player confirms (Enter / ✓) or discards
//! (Esc / ✕). Unit moves are immediate, as is usual for RTS games.

#![allow(clippy::disallowed_methods)] // camera math only: not simulation state

use bevy_ecs::prelude::*;
use vs_core::glam::{IVec2, IVec3, Mat4, Vec2, Vec3};
use vs_core::{App, FrameTime, Input, Key, MouseButton, NetId, Plugin};
use vs_render::RenderQueue;
use vs_voxel::{BlockRegistry, RayHit, VoxelWorld, raycast};

use crate::FrameSet;
use crate::known;
use crate::records::Records;
use crate::actions::{Action, ActionQueue, Dir, LineKind, Rect, Resource, UpgradeTarget};
use crate::keep::Keep;
use crate::materials::Material;
use crate::menu::Menu;
use crate::navigation::Navigation;
use crate::resources::{self, Stockpile};
use crate::buildings::{self, BuildingKind};
use crate::turrets::TurretKind;
use crate::workers::{Jobs, wall_cost};
use crate::world_edits::{MAX_AREA, Planner, clamp_rect, line as grid_line};
use crate::world::{Blocks, Forest};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Select,
    Dig,
    /// Level an area: dig what's above a height and fill what's below with earth.
    Level,
    Chop,
    Wall,
    Stairs,
    Door,
    Deconstruct,
    /// Single blocks (a 1-high wall); stack them by clicking on top.
    Block,
    Bridge,
    /// A tunnel under water between two shores.
    Tunnel,
    /// Place dynamite charges (and set them off with X).
    Dynamite,
    /// A shaped run of blocks: pillars, arches, battlements, windows.
    Shape(crate::materials::Shape),
    Building(BuildingKind),
    /// A wooden ladder up a wall (see `ladders`).
    Ladder,
}

impl Tool {
    /// Every tool, in menu order. The first ten have number-key shortcuts (1–9, 0).
    pub const ALL: [Tool; 34] = [
        Tool::Select,
        Tool::Dig,
        Tool::Chop,
        Tool::Wall,
        Tool::Stairs,
        Tool::Door,
        Tool::Deconstruct,
        Tool::Building(BuildingKind::Turret(TurretKind::Bolt)),
        Tool::Building(BuildingKind::Turret(TurretKind::Frost)),
        Tool::Building(BuildingKind::Farm),
        Tool::Block,
        Tool::Bridge,
        Tool::Building(BuildingKind::Windmill),
        Tool::Building(BuildingKind::Pallet),
        Tool::Building(BuildingKind::CartDepot),
        Tool::Building(BuildingKind::Dock),
        Tool::Building(BuildingKind::Turret(TurretKind::Blast)),
        Tool::Building(BuildingKind::Turret(TurretKind::Sniper)),
        Tool::Building(BuildingKind::House),
        Tool::Building(BuildingKind::TradingPost),
        Tool::Building(BuildingKind::Workshop),
        Tool::Building(BuildingKind::Lamp),
        Tool::Building(BuildingKind::Blacksmith),
        Tool::Level,
        Tool::Building(BuildingKind::Turret(TurretKind::Naval)),
        Tool::Building(BuildingKind::TownCenter),
        Tool::Building(BuildingKind::Fortress),
        Tool::Tunnel,
        Tool::Dynamite,
        Tool::Shape(crate::materials::Shape::Pillars),
        Tool::Shape(crate::materials::Shape::Arches),
        Tool::Shape(crate::materials::Shape::Battlements),
        Tool::Shape(crate::materials::Shape::Windows),
        Tool::Ladder,
    ];

    /// Number key for the tool at `index` in [`Tool::ALL`], if it has one.
    pub fn hotkey(index: usize) -> Option<u8> {
        match index {
            0..=8 => Some(index as u8 + 1),
            9 => Some(0),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Dig => "Dig",
            Tool::Level => "Level",
            Tool::Chop => "Chop",
            Tool::Wall => "Wall",
            Tool::Stairs => "Stairs",
            Tool::Door => "Doorway",
            Tool::Block => "Block",
            Tool::Bridge => "Bridge",
            Tool::Tunnel => "Tunnel",
            Tool::Dynamite => "Dynamite",
            Tool::Ladder => "Ladder",
            Tool::Shape(s) => s.name(),
            Tool::Deconstruct => "Deconstruct",
            Tool::Building(k) => k.name(),
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Tool::Select => "Click or drag to select workers and soldiers · Right-click to move them",
            Tool::Dig => "Drag an area to dig it level · ↑/↓ change depth, F steps on/off before confirming · Ctrl+drag cancels",
            Tool::Level => "Drag an area to make it flat at the height you start on: higher ground is dug away, hollows filled with earth · ↑/↓ change the height",
            Tool::Chop => "Drag over trees to fell them for wood · Ctrl+drag cancels orders",
            Tool::Wall => "Drag a line for a wall (3 high; ↑/↓ change height before confirming) · M: material",
            Tool::Stairs => "Drag from the ground toward a wall to build stairs up onto it",
            Tool::Door => "Click for a 2-wide doorway (R turns it, or drag a line): workers pass, enemies must break it",
            Tool::Block => "Click to place single blocks; click on top of one to stack · M: material",
            Tool::Bridge => "Drag from bank to bank: a paved stone bridge with parapets, piers and arches",
            Tool::Tunnel => "Drag from land on one shore to land on the other: a passage dug deep under the water, with steps down at each end (the stone comes back)",
            Tool::Dynamite => "Click against the ground or a wall to place a charge · X sets them all off (everyone close by gets hurt, yours too)",
            Tool::Ladder => "Click the side of a wall or cliff: a wooden ladder from the ground up that face, as high as it goes (enemies can climb it too)",
            Tool::Shape(s) => s.hint(),
            Tool::Deconstruct => "Drag over walls, buildings or turrets to take them down",
            Tool::Building(BuildingKind::Pallet) => "Click for one pallet, drag for a row, Shift+drag to fill an area · hold Ctrl to place without asking",
            Tool::Building(_) => "Click to place the blueprint; workers build it · Ctrl+click places without asking, so you can keep placing",
        }
    }

    /// Its icon, by name (`crates/web/icons.svg`).
    pub fn icon(self) -> &'static str {
        match self {
            Tool::Select => "select",
            Tool::Dig => "dig",
            Tool::Level => "level",
            Tool::Chop => "chop",
            Tool::Wall => "wall",
            Tool::Stairs => "stairs",
            Tool::Door => "door",
            Tool::Block => "block",
            Tool::Bridge => "bridge",
            Tool::Tunnel => "tunnel",
            Tool::Dynamite => "dynamite",
            Tool::Ladder => "ladder",
            Tool::Shape(s) => s.icon(),
            Tool::Deconstruct => "deconstruct",
            Tool::Building(k) => k.icon(),
        }
    }

    /// Menu category.
    pub fn group(self) -> &'static str {
        match self {
            Tool::Select => "Command",
            Tool::Dig | Tool::Level | Tool::Chop | Tool::Deconstruct | Tool::Dynamite => "Work",
            Tool::Wall | Tool::Stairs | Tool::Ladder | Tool::Door | Tool::Block | Tool::Bridge | Tool::Tunnel | Tool::Building(BuildingKind::Lamp) => "Construction",
            Tool::Shape(_) => "Shapes",
            Tool::Building(BuildingKind::Turret(_) | BuildingKind::Fortress) => "Defense",
            // (Houses make room for more workers and soldiers.)
            Tool::Building(BuildingKind::House) => "Units",
            Tool::Building(_) => "Economy",
        }
    }

    /// Tools that lay blocks of a chosen material (the material picker shows with them).
    pub fn lays_blocks(self) -> bool {
        matches!(self, Tool::Wall | Tool::Block | Tool::Shape(_))
    }

    /// Does this tool select an area (vs. a line or a single spot)?
    fn is_area(self) -> bool {
        matches!(self, Tool::Dig | Tool::Level | Tool::Chop | Tool::Deconstruct)
    }
}

#[derive(Resource, Debug, Clone, Copy)]
pub struct RtsCamera {
    pub focus: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    /// How far the camera is raised straight up (blocks), looking the same way (Shift+wheel).
    pub lift: f32,
}

impl RtsCamera {
    fn offset(&self) -> Vec3 {
        Vec3::new(self.yaw.sin() * self.pitch.cos(), self.pitch.sin(), self.yaw.cos() * self.pitch.cos()) * self.distance
    }
}

/// An order waiting for the player's approval.
#[derive(Debug, Clone)]
pub struct PendingOrder {
    pub action: Action,
    /// One-line description, e.g. "Dig 24 blocks".
    pub summary: String,
    /// The tool that created it (decides the preview colour).
    pub tool: Tool,
    /// Columns to highlight while waiting.
    pub preview: Vec<IVec2>,
    /// World point the approval bubble is anchored to.
    pub anchor: Vec3,
    /// False when the order can't be carried out (e.g. too expensive); only "discard" is offered.
    pub allowed: bool,
    /// For dig orders: the parameters, so the depth can still be changed before confirming.
    pub dig: Option<DigOrder>,
    /// For wall orders: the parameters, so the height can still be changed.
    pub wall: Option<WallOrder>,
    /// For dig orders: the height each column will end up at.
    pub floors: Vec<(IVec2, i32)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DigOrder {
    pub a: IVec2,
    pub b: IVec2,
    /// Height of the block the drag started on.
    pub start_y: i32,
    /// Layers to remove, counting the one the drag started on.
    pub depth: i32,
    /// Levelling (dig and fill) rather than digging: the ground ends up at standing height
    /// `start_y + 2 - depth` (depth 1: level with the top of the block the drag started on;
    /// lower depths raise it).
    pub level: bool,
    /// Leave steps down into a deep pit (F toggles it).
    pub steps: bool,
}

pub const MAX_DIG_DEPTH: i32 = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallOrder {
    pub a: IVec2,
    pub b: IVec2,
    pub height: i32,
    pub material: Material,
    pub shape: crate::materials::Shape,
}

pub const MAX_WALL_HEIGHT: i32 = 8;

/// Units a train or recruit press asks for with Shift held.
pub const SHIFT_TRAIN: u32 = 5;

/// UI state (not simulation state).
#[derive(Resource, Debug)]
pub struct Controls {
    /// X-ray on: the world above this level round the cursor is cut away.
    pub xray: Option<i32>,
    pub tool: Tool,
    /// Doorway direction the player picked with R (`None`: along the wall it's put in).
    pub door_axis: Option<IVec2>,
    /// The units picked (the local player's own), by id.
    pub selection: Vec<NetId>,
    /// Voxel under the cursor.
    pub hover: Option<RayHit>,
    /// Where a left-drag started: screen position and the voxel under it.
    pub drag: Option<(Vec2, Option<IVec3>)>,
    /// Current drag rectangle in screen pixels (selection box), for the HUD.
    pub select_rect: Option<(Vec2, Vec2)>,
    /// Columns the current drag (or pending order) would affect, for previews.
    pub preview: Vec<IVec2>,
    /// Tool whose colour the preview should use.
    pub preview_tool: Tool,
    /// For dig previews: final ground height per column.
    pub preview_floors: Vec<(IVec2, i32)>,
    pub pending: Option<PendingOrder>,
    /// Screen position of the pending order's bubble (None if off-screen or no order).
    pub pending_screen: Option<Vec2>,
    /// A building picked with the Select tool (shows its card; turrets show their range).
    pub selected_building: Option<NetId>,
    /// Choosing a new spot for this building.
    pub moving: Option<NetId>,
    /// Picking where the selected store's route goes: the next store clicked.
    pub routing: Option<NetId>,
    /// Screen position for the selected building's card.
    pub selected_screen: Option<Vec2>,
    /// Soldiers among the selected units.
    pub selected_soldiers: usize,
    /// Waiting for a click on the spot the selected soldiers should defend (G).
    pub defending: bool,
    /// The keep is selected (shows its card with the upgrade button).
    pub keep_selected: bool,
    /// Waiting for a click on the ground: the keep's new muster point.
    pub mustering: bool,
    /// What the Wall and Block tools build with (M cycles it).
    pub material: Material,
    /// The last thing clicked with the Select tool, of any player's: a tag says what it is and
    /// whose it is.
    pub inspected: Option<Inspected>,
    /// Screen position of that tag.
    pub inspected_screen: Option<Vec2>,
}

/// A unit, building or keep that was clicked, for the "whose is it" tag.
#[derive(Debug, Clone, PartialEq)]
pub struct Inspected {
    pub what: String,
    pub owner: crate::players::PlayerId,
    /// Where the tag points (a little above it).
    pub anchor: Vec3,
    /// A unit, which the tag follows (and goes when it dies).
    pub unit: Option<NetId>,
}

const PAN_SPEED: f32 = 1.1;
const ROTATE_SPEED: f32 = 1.8;
const MIN_DISTANCE: f32 = 12.0;
const MAX_DISTANCE: f32 = 320.0;
const CLICK_PIXELS: f32 = 6.0;
pub const WALL_HEIGHT: i32 = 3;


pub struct ControlsPlugin;

impl Plugin for ControlsPlugin {
    fn build(&self, app: &mut App) {
        let local = app.world.resource::<crate::players::LocalPlayer>().0;
        let focus = app.world.resource::<crate::players::PerPlayer<Keep>>()[local].center();
        // Facing north (yaw 0): screen up is up on the minimap, and the keys pan along the map's
        // axes rather than diagonally.
        app.world.insert_resource(RtsCamera { focus, yaw: 0.0, pitch: 0.95, distance: 48.0, lift: 0.0 });
        app.world.insert_resource(Controls {
            xray: None,
            tool: Tool::Select,
            selection: Vec::new(),
            hover: None,
            drag: None,
            select_rect: None,
            preview: Vec::new(),
            preview_tool: Tool::Select,
            preview_floors: Vec::new(),
            door_axis: None,
            pending: None,
            pending_screen: None,
            selected_building: None,
            moving: None,
            routing: None,
            selected_screen: None,
            selected_soldiers: 0,
            defending: false,
            keep_selected: false,
            mustering: false,
            material: Material::default(),
            inspected: None,
            inspected_screen: None,
        });
        app.frame.add_systems((camera_control, pick, tool_input, dynamite_input, inspect_click, place_bubble).chain().in_set(FrameSet::Controls));
    }
}

fn camera_control(input: Res<Input>, time: Res<FrameTime>, nav: Res<Navigation>, mut cam: ResMut<RtsCamera>, mut rq: ResMut<RenderQueue>) {
    let _profile = vs_core::profile::scope("page: camera_control");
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
    if input.scroll != 0.0 && input.key_down(Key::Shift) {
        // Shift + wheel: raise or lower the camera itself, looking the same way.
        cam.lift = (cam.lift - input.scroll.signum() * (2.0 + cam.distance * 0.05)).clamp(-8.0, 120.0);
    } else if input.scroll != 0.0 {
        cam.distance = (cam.distance * (1.0 + input.scroll.signum() * 0.12)).clamp(MIN_DISTANCE, MAX_DISTANCE);
    }
    // Two fingers: the map follows them (drag), pinch zooms, twist turns the view.
    if input.touch_pan != Vec2::ZERO {
        let per_pixel = cam.distance * 1.1 / input.viewport.y.max(1.0);
        cam.focus -= right * input.touch_pan.x * per_pixel;
        let ahead = per_pixel / cam.pitch.sin().max(0.4);
        cam.focus += fwd * input.touch_pan.y * ahead;
    }
    if input.pinch != 0.0 {
        cam.distance = (cam.distance * (-input.pinch).exp()).clamp(MIN_DISTANCE, MAX_DISTANCE);
    }
    if input.twist != 0.0 {
        cam.yaw += input.twist;
    }

    // Keep the focus inside the map and glide its height along the terrain.
    let (origin, size) = nav.extent();
    let (o, size) = (origin.as_vec2(), size.as_vec2());
    cam.focus.x = cam.focus.x.clamp(o.x + 8.0, o.x + size.x - 8.0);
    cam.focus.z = cam.focus.z.clamp(o.y + 8.0, o.y + size.y - 8.0);
    if let Some(h) = nav.ground(cam.focus.x, cam.focus.z) {
        cam.focus.y += (h as f32 - cam.focus.y) * (dt * 4.0).min(1.0);
    }

    rq.camera.position = cam.focus + cam.offset() + Vec3::Y * cam.lift;
    rq.camera.forward = -cam.offset().normalize();
    rq.camera.fov_y_radians = 45f32.to_radians();
    // (Far enough to see the ground however far out it's zoomed.)
    rq.camera.far = (cam.distance * 3.0).max(600.0);
    // Shadows cover what's on screen around the focus point.
    rq.shadow_focus = cam.focus;
    rq.shadow_radius = cam.distance * 1.1 + 24.0;
    rq.time = time.elapsed as f32;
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

fn pick(input: Res<Input>, mut rq: ResMut<RenderQueue>, world: Res<VoxelWorld>, reg: Res<BlockRegistry>, menu: Res<Menu>, mut controls: ResMut<Controls>) {
    let _profile = vs_core::profile::scope("page: pick");
    let (origin, dir) = cursor_ray(&rq, &input);
    // X-ray: V toggles it (cutting from just below the ground under the cursor), [ and ] move
    // the cut down and up. Everything above the cut round the cursor isn't drawn, and the
    // cursor reaches through it (into pits and tunnels).
    if !menu.open {
        if input.key_pressed(Key::Char('V')) {
            controls.xray = match controls.xray {
                Some(_) => None,
                None => Some(controls.hover.map_or(crate::world::WATER_LEVEL, |h| h.voxel.y - 1)),
            };
        }
        if let Some(level) = controls.xray.as_mut() {
            *level += input.key_pressed(Key::Char(']')) as i32 - input.key_pressed(Key::Char('[')) as i32;
        }
    }
    // Centred where the cursor's ray meets the cut.
    let cut = controls.xray.and_then(|level| {
        let top = level as f32 + 1.0;
        (dir.y.abs() > 1e-4).then(|| (top - origin.y) / dir.y).filter(|t| *t > 0.0).map(|t| (origin + dir * t, top))
    });
    rq.cutaway = cut.map(|(c, top)| vs_render::Cutaway { x: c.x, z: c.z, radius: XRAY_RADIUS, top });
    controls.hover = raycast(origin, dir, 1000.0, |p| {
        if let Some((c, top)) = cut
            && p.y as f32 >= top
            && Vec2::new(p.x as f32 + 0.5 - c.x, p.z as f32 + 0.5 - c.z).length() < XRAY_RADIUS
        {
            return false;
        }
        let b = world.get(p);
        reg.is_solid(b) || reg.is_liquid(b)
    });
}

/// How far round the cursor (blocks) x-ray cuts the world away.
pub const XRAY_RADIUS: f32 = 14.0;

/// Columns covered by a drag from `a` to `b` for `tool`.
/// Columns a drag from `a` to `b` covers with `tool`. `fill` (Shift held): pallets fill the
/// rectangle instead of a line.
fn drag_columns(tool: Tool, a: IVec2, b: IVec2, fill: bool) -> Vec<IVec2> {
    if tool == Tool::Building(BuildingKind::Pallet) {
        if fill {
            let (lo, hi) = clamp_rect(a, b);
            return (lo.y..=hi.y).flat_map(|z| (lo.x..=hi.x).map(move |x| IVec2::new(x, z))).collect();
        }
        let mut l = grid_line(a, b);
        l.truncate(MAX_AREA as usize);
        return l;
    }
    if tool.is_area() {
        let (lo, hi) = clamp_rect(a, b);
        (lo.y..=hi.y).flat_map(|z| (lo.x..=hi.x).map(move |x| IVec2::new(x, z))).collect()
    } else if tool == Tool::Door && a == b {
        vec![a, a + IVec2::X] // refined by the planner; good enough for the drag preview
    } else if matches!(tool, Tool::Wall | Tool::Stairs | Tool::Door | Tool::Block | Tool::Bridge | Tool::Tunnel | Tool::Shape(_)) {
        let mut l = grid_line(a, b);
        l.truncate(MAX_AREA as usize);
        l
    } else {
        vec![b]
    }
}

pub fn cost_text(c: &vs_economy::Cost) -> String {
    c.0.iter().map(|(r, n)| format!("{n} {}", resources::name(*r).to_lowercase())).collect::<Vec<_>>().join(", ")
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Turn a finished drag into an order awaiting approval. `None` if it would do nothing.
#[allow(clippy::too_many_arguments)]
fn make_order(
    tool: Tool,
    a: IVec2,
    b: IVec2,
    cancel: bool,
    fill: bool,
    planner: &Planner,
    stock: &Stockpile,
    taken: &[(IVec2, IVec2)],
    start_y: i32,
    keep_level: u8,
    material: Material,
    hover: Option<RayHit>,
) -> Option<PendingOrder> {
    if tool == Tool::Dig && !cancel {
        return dig_order(DigOrder { a, b, start_y, depth: 1, level: false, steps: true }, planner);
    }
    if tool == Tool::Level && !cancel {
        return dig_order(DigOrder { a, b, start_y, depth: 1, level: true, steps: true }, planner);
    }
    if tool.lays_blocks() && !cancel {
        let shape = if let Tool::Shape(s) = tool { s } else { crate::materials::Shape::Solid };
        let height = match tool {
            Tool::Block => 1,
            Tool::Shape(s) => s.default_height(),
            _ => WALL_HEIGHT,
        };
        // A single click on Arches makes one arch (five wide), not a lone pillar.
        let (a, b) = if shape == crate::materials::Shape::Arches && a == b { (a - IVec2::X * 2, a + IVec2::X * 2) } else { (a, b) };
        return wall_order(WallOrder { a, b, height, material, shape }, tool, planner, stock);
    }
    let mut preview = drag_columns(tool, a, b, fill);
    let (action, summary, allowed) = if cancel && tool != Tool::Select {
        let n = planner.jobs_in(a, b);
        if n == 0 {
            return None;
        }
        (Action::Cancel { area: rect(a, b) }, format!("Cancel {} here?", plural(n, "order", "orders")), true)
    } else {
        match tool {
            Tool::Select => return None,
            Tool::Dig | Tool::Level => unreachable!("handled by dig_order"),
            Tool::Chop => {
                let n = planner.chop_targets(a, b).len();
                if n == 0 {
                    return None;
                }
                let cmd = Action::Chop { area: rect(a, b) };
                (cmd, format!("Fell {}?", plural(n, "tree", "trees")), true)
            }
            Tool::Deconstruct => {
                let n = planner.deconstruct_targets(a, b).len();
                if n == 0 {
                    return None;
                }
                let cmd = Action::Deconstruct { area: rect(a, b) };
                (cmd, format!("Deconstruct {}? (+{n} stone)", plural(n, "block", "blocks")), true)
            }
            Tool::Wall | Tool::Block | Tool::Shape(_) => unreachable!("handled by wall_order"),
            Tool::Dynamite => return None,
            Tool::Tunnel => match planner.tunnel_targets(a, b) {
                Ok(t) if !t.is_empty() => (line(LineKind::Tunnel, a, b), format!("Dig a tunnel: {} (+{} stone)?", plural(t.len(), "block", "blocks"), t.len()), true),
                Ok(_) => return None,
                Err(why) => (line(LineKind::Tunnel, a, b), why.to_string(), false),
            },
            Tool::Bridge => {
                let n = planner.bridge_targets(a, b).len();
                if n == 0 {
                    return None;
                }
                let (r, _) = wall_cost();
                let cmd = line(LineKind::Bridge, a, b);
                (cmd, format!("Build bridge: {} for {} {}?", plural(n, "block", "blocks"), crate::world_edits::bridge_cost(n), resources::name(r).to_lowercase()), true)
            }
            Tool::Door => {
                let n = planner.door_targets(a, b).len();
                if n == 0 {
                    return None;
                }
                let (r, per) = wall_cost();
                preview = planner.door_columns(a, b);
                let cmd = line(LineKind::Door, a, b);
                (cmd, format!("Build doorway: {} for {} {}?", plural(n, "block", "blocks"), n as u32 * per, resources::name(r).to_lowercase()), true)
            }
            Tool::Ladder => {
                let (at, toward) = hover.and_then(|h| ladder_face(h, planner.world, planner.reg)).unwrap_or((IVec3::new(b.x, start_y + 1, b.y), IVec2::ZERO));
                // (No face to climb: the plan below refuses it, so the direction doesn't matter.)
                let cmd = Action::Ladder { at: [at.x, at.z], height: at.y, facing: Dir::of(toward).unwrap_or(Dir::N) };
                match crate::navigation::ladders::plan_for(planner.nav, planner.keep, planner.keeps, planner.world, planner.reg, at, toward) {
                    Ok(cells) => {
                        let n = cells.len();
                        (cmd, format!("Build a ladder: {} for {n} wood?", plural(n, "rung", "rungs")), true)
                    }
                    Err(why) => (cmd, why.to_string(), false),
                }
            }
            Tool::Stairs => {
                let n = planner.stair_targets(a, b).len();
                if n == 0 {
                    return None;
                }
                let (r, per) = wall_cost();
                let cmd = line(LineKind::Stairs, a, b);
                (cmd, format!("Build stairs: {} for {} {}?", plural(n, "block", "blocks"), n as u32 * per, resources::name(r).to_lowercase()), true)
            }
            Tool::Building(BuildingKind::Pallet) if preview.len() > 1 => {
                // A row (or, with Shift, a rectangle) of pallets: one order for the lot.
                let kind = BuildingKind::Pallet;
                let mut spots = Vec::new();
                for &c in &preview {
                    if buildings::plan(kind, c, planner, taken).is_ok() {
                        spots.push(c);
                    }
                }
                let n = spots.len() as u32;
                let cost = vs_economy::Cost(planner.book.cost(kind).0.iter().map(|&(r, k)| (r, k * n)).collect());
                let price = cost_text(&cost);
                let skipped = preview.len() - spots.len();
                let note = if skipped > 0 { format!(" ({skipped} spots blocked)") } else { String::new() };
                let (text, ok) = if n == 0 {
                    ("Pallets: nowhere here to put them".to_string(), false)
                } else if stock.0.can_afford(&cost) {
                    (format!("Build {} for {price}?{note}", plural(n as usize, "pallet", "pallets")), true)
                } else {
                    (format!("{} need {price} — not enough resources", plural(n as usize, "pallet", "pallets")), false)
                };
                preview.clone_from(&spots);
                (Action::Place { kind, tiles: spots.iter().map(|c| c.to_array()).collect() }, text, ok)
            }
            Tool::Building(kind) => {
                let cost = planner.book.cost(kind);
                let price = cost_text(&cost);
                let plan = match kind.keep_level() {
                    need if keep_level >= need => buildings::plan(kind, b, planner, taken),
                    2 => Err("upgrade the keep first (level 2: electricity)"),
                    _ => Err("upgrade the keep first (level 3: logistics)"),
                };
                let (text, ok) = match plan {
                    Err(why) => (format!("{}: {why}", kind.name()), false),
                    Ok(placement) => {
                        preview = placement.columns;
                        if stock.0.can_afford(&cost) {
                            (format!("Build {} for {price}?", kind.name()), true)
                        } else {
                            (format!("{} needs {price} — not enough resources", kind.name()), false)
                        }
                    }
                };
                (Action::Place { kind, tiles: vec![b.to_array()] }, text, ok)
            }
        }
    };
    let last = *preview.last()?;
    let anchor = planner.nav.surface_at(last).map_or(Vec3::ZERO, |s| s.as_vec3() + Vec3::new(0.5, 1.5, 0.5));
    Some(PendingOrder { action, summary, tool, preview, anchor, allowed, dig: None, wall: None, floors: Vec::new() })
}

/// A dig order at a given depth. Kept even when there's nothing to dig at this depth, so the
/// player can make it deeper.
fn dig_order(d: DigOrder, planner: &Planner) -> Option<PendingOrder> {
    if d.level {
        return level_order(d, planner);
    }
    let floor = d.start_y - d.depth + 1;
    let plan = planner.dig_plan(d.a, d.b, floor, d.steps);
    let n = plan.blocks.len();
    let ramp = plan.floors.iter().any(|&(_, f)| f != floor);
    let mut summary = if !plan.steps_ok {
        format!("Too deep for its size: no room for steps down to the floor. Make it wider, or at most {} deep", plan.max_depth)
    } else if n == 0 {
        format!("Nothing to dig at depth {}", d.depth)
    } else {
        format!("Dig {} · {} deep", plural(n, "block", "blocks"), d.depth)
    };
    if ramp {
        summary.push_str(" · with ramp");
    } else if !d.steps && d.depth > 1 {
        summary.push_str(" · no steps");
    }
    if n >= crate::world_edits::MAX_DIG_BLOCKS {
        summary.push_str(" (capped)");
    }
    let preview: Vec<IVec2> = plan.floors.iter().map(|&(c, _)| c).collect();
    let center = (d.a + d.b) / 2;
    let anchor = planner.nav.surface_at(center).map_or(Vec3::ZERO, |s| s.as_vec3() + Vec3::new(0.5, 1.5, 0.5));
    Some(PendingOrder {
        action: Action::Dig { area: rect(d.a, d.b), floor, steps: d.steps },
        summary,
        tool: Tool::Dig,
        preview,
        anchor,
        allowed: n > 0 && plan.steps_ok,
        dig: Some(d),
        wall: None,
        floors: plan.floors,
    })
}

/// A levelling order: the ground in the area ends up at one height.
fn level_order(d: DigOrder, planner: &Planner) -> Option<PendingOrder> {
    let height = d.start_y + 2 - d.depth;
    let (dig, fill) = planner.level_plan(d.a, d.b, height);
    let (lo, hi) = crate::world_edits::clamp_rect(d.a, d.b);
    let floors: Vec<(IVec2, i32)> = (lo.y..=hi.y).flat_map(|z| (lo.x..=hi.x).map(move |x| (IVec2::new(x, z), height))).collect();
    let offset = 1 - d.depth;
    let at = match offset {
        0 => String::new(),
        o if o > 0 => format!(" · {o} higher"),
        o => format!(" · {} lower", -o),
    };
    let summary = match (dig.len(), fill.len()) {
        (0, 0) => format!("Already level here{at}"),
        (n, 0) => format!("Level: dig {}{at}", plural(n, "block", "blocks")),
        (0, m) => format!("Level: fill {} with earth{at}", plural(m, "block", "blocks")),
        (n, m) => format!("Level: dig {}, fill {}{at}", plural(n, "block", "blocks"), m),
    };
    let center = (d.a + d.b) / 2;
    let anchor = planner.nav.surface_at(center).map_or(Vec3::ZERO, |s| s.as_vec3() + Vec3::new(0.5, 1.5, 0.5));
    Some(PendingOrder {
        action: Action::Level { area: rect(d.a, d.b), height },
        summary,
        tool: Tool::Level,
        preview: floors.iter().map(|&(c, _)| c).collect(),
        anchor,
        allowed: dig.len() + fill.len() > 0,
        dig: Some(d),
        wall: None,
        floors,
    })
}

/// A wall (or single block) order at a given height. Building on top of an existing wall
/// extends it upward.
fn wall_order(w: WallOrder, tool: Tool, planner: &Planner, stock: &Stockpile) -> Option<PendingOrder> {
    let n = planner.shaped_targets(w.a, w.b, w.height, w.shape).len();
    let (r, per) = w.material.cost();
    let need = n as u32 * per;
    let have = stock.0.get(r);
    let what = match tool {
        Tool::Block => "Place".to_string(),
        Tool::Shape(s) => format!("Build {}:", s.name().to_lowercase()),
        _ => "Build wall:".to_string(),
    };
    let summary = if n == 0 {
        format!("Nothing to build at height {}", w.height)
    } else {
        let short = if have < need { format!(" (have {have})") } else { String::new() };
        let stuff = w.material.name().to_lowercase();
        format!("{what} {} of {stuff} · {} high · {need} {}{short}", plural(n, "block", "blocks"), w.height, resources::name(r).to_lowercase())
    };
    let preview = drag_columns(tool, w.a, w.b, false);
    let last = *preview.last()?;
    let anchor = planner.nav.surface_at(last).map_or(Vec3::ZERO, |s| s.as_vec3() + Vec3::new(0.5, 1.5, 0.5));
    Some(PendingOrder {
        action: Action::BuildLine {
            kind: if w.shape == crate::materials::Shape::Solid { LineKind::Wall } else { LineKind::Shaped(w.shape) },
            from: w.a.to_array(),
            to: w.b.to_array(),
            height: Some(w.height),
            material: Some(w.material),
        },
        summary,
        tool,
        preview,
        anchor,
        allowed: n > 0,
        dig: None,
        wall: Some(w),
        floors: Vec::new(),
    })
}

/// Everything a [`Planner`] reads, as one system parameter.
#[derive(bevy_ecs::system::SystemParam)]
pub struct PlannerParams<'w> {
    world: Res<'w, VoxelWorld>,
    reg: Res<'w, BlockRegistry>,
    blocks: Res<'w, Blocks>,
    nav: Res<'w, Navigation>,
    forest: Res<'w, Forest>,
    book: Res<'w, crate::rules::RuleBook>,
    records: Res<'w, Records>,
}

/// What a [`Planner`] reads that the records say (keeps, the job board), in the game's terms.
pub struct PlanParts {
    keep: Keep,
    keeps: Vec<Keep>,
    jobs: Jobs,
    docks: Vec<IVec2>,
}

impl PlannerParams<'_> {
    pub fn parts(&self) -> PlanParts {
        let r = &*self.records;
        let me = known::me(r);
        // (Naval turrets go near one of this player's finished docks.)
        let docks = r
            .buildings()
            .filter(|(b, _)| b.owner == me.0 && b.kind == BuildingKind::Dock && b.stage == crate::view::Stage::Done)
            .map(|(b, _)| {
                let (lo, hi) = known::footprint(b);
                (lo + hi) / 2
            })
            .collect();
        PlanParts { keep: known::my_keep(r), keeps: known::keeps(r), jobs: known::jobs(r), docks }
    }

    pub fn planner<'a>(&'a self, parts: &'a PlanParts) -> Planner<'a> {
        Planner {
            world: &self.world,
            reg: &self.reg,
            blocks: &self.blocks,
            nav: &self.nav,
            forest: &self.forest,
            keep: &parts.keep,
            keeps: &parts.keeps,
            jobs: &parts.jobs,
            docks: &parts.docks,
            book: &self.book,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn tool_input(input: Res<Input>, rq: Res<RenderQueue>, pp: PlannerParams, mut controls: ResMut<Controls>, mut queue: ResMut<ActionQueue>, menu: Res<Menu>, hud: Res<crate::hud::HudState>) {
    let _profile = vs_core::profile::scope("page: tool_input");
    let c = &mut *controls;
    if menu.open {
        c.drag = None;
        c.select_rect = None;
        return;
    }
    // Train/recruit: one per press, five with Shift held (no more than there's room for: the
    // rest would be refused).
    let batch = if input.key_down(Key::Shift) { SHIFT_TRAIN.min(hud.room).max(1) } else { 1 };
    let parts = pp.parts();
    let planner = pp.planner(&parts);
    let nav = &*pp.nav;
    let records = &*pp.records;
    let book = &*pp.book;
    let me = known::me(records);
    let keep = &parts.keep;
    let stock = known::stockpile(records);
    let player = records.player.as_ref();
    // Buildings by the records: all of them, and the one picked.
    let building = |id: NetId| match records.things.get(&id.0) {
        Some(crate::view::Thing::Building(b)) => Some(b),
        _ => None,
    };
    // The player's own units, with their bodies; soldiers among them.
    let mine: Vec<(&crate::view::Unit, vs_core::Aabb)> = records.units().filter(|u| u.owner == Some(me.0)).map(|u| (u, known::body(book, u))).collect();
    let is_soldier = |id: &NetId| mine.iter().any(|(u, _)| u.id == id.0 && known::stats(book, u).is_some_and(|s| s.role != crate::rules::Role::Worker));

    // --- Pending order: confirm or discard. -----------------------------------------------
    let up_down = input.key_pressed(Key::Up) as i32 - input.key_pressed(Key::Down) as i32;
    if up_down != 0 {
        if let Some(d) = c.pending.as_ref().and_then(|o| o.dig) {
            // Up = shallower, down = deeper.
            let lowest = if d.level { 1 - MAX_WALL_HEIGHT } else { 1 };
            let depth = (d.depth - up_down).clamp(lowest, MAX_DIG_DEPTH);
            c.pending = dig_order(DigOrder { depth, ..d }, &planner);
        } else if let Some((w, tool)) = c.pending.as_ref().and_then(|o| o.wall.map(|w| (w, o.tool))) {
            let height = (w.height + up_down).clamp(1, MAX_WALL_HEIGHT);
            c.pending = wall_order(WallOrder { height, ..w }, tool, &planner, &stock);
        }
    }
    if input.key_pressed(Key::Char('F'))
        && let Some(d) = c.pending.as_ref().and_then(|o| o.dig).filter(|d| !d.level)
    {
        c.pending = dig_order(DigOrder { steps: !d.steps, ..d }, &planner);
    }
    if c.pending.is_some() {
        if input.key_pressed(Key::Enter) {
            let order = c.pending.take().unwrap();
            if order.allowed {
                queue.push(order.action);
            }
        } else if input.key_pressed(Key::Escape) {
            c.pending = None;
        }
    } else if input.key_pressed(Key::Escape) {
        if std::mem::take(&mut c.defending)
            || std::mem::take(&mut c.mustering)
            || std::mem::take(&mut c.keep_selected)
            || c.moving.take().is_some()
            || c.routing.take().is_some()
            || c.selected_building.take().is_some()
        {
            // Esc first backs out of moving / deselects the building.
        } else {
            c.tool = Tool::Select;
            c.selection.clear();
            c.drag = None;
        }
    }

    let taken: Vec<(IVec2, IVec2)> = records.buildings().filter(|(_, ghost)| !ghost).map(|(b, _)| known::footprint(b)).collect();

    // --- Selected building: card actions. --------------------------------------------------
    let selected = c.selected_building.and_then(building).cloned();
    if selected.is_none() {
        c.selected_building = None;
        c.moving = None;
        c.routing = None;
    }
    if let (Some(id), Some(b)) = (c.selected_building, &selected) {
        if input.key_pressed(Key::Ui(crate::hud::UI_BUILDING_MOVE)) && b.kind.footprint() == IVec2::ONE {
            c.moving = Some(id);
            c.pending = None;
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_BUILDING_DESTROY)) {
            let (lo, hi) = known::footprint(b);
            let preview = (lo.y..=hi.y).flat_map(|z| (lo.x..=hi.x).map(move |x| IVec2::new(x, z))).collect();
            c.pending = Some(PendingOrder {
                action: Action::Destroy { id: id.0 },
                summary: format!("Destroy {}? Workers take it down", b.kind.name()),
                tool: Tool::Deconstruct,
                preview,
                anchor: known::centre(b) + Vec3::Y * 3.0,
                allowed: true,
                dig: None,
                wall: None,
                floors: Vec::new(),
            });
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_BUILDING_REPAIR)) {
            queue.push(Action::Repair { id: id.0 });
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_BUILDING_REBUILD)) {
            queue.push(Action::Rebuild { id: id.0 });
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_BUILD_VEHICLE)) {
            queue.push(Action::BuildVehicle { at: id.0 });
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_BUILDING_UPGRADE)) {
            queue.push(Action::Upgrade { target: UpgradeTarget::Building(id.0) });
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_ROUTE_NEW)) {
            c.routing = Some(id);
            c.pending = None;
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_ROUTE_STOP)) {
            queue.push(Action::SetRoute { from: id.0, to: None });
        }
        for (i, (resource, _)) in crate::resources::ALL.iter().enumerate() {
            if input.key_pressed(Key::Ui(crate::hud::UI_ROUTE_GOOD + i as u8))
                && let Some(resource) = Resource::of(*resource)
            {
                let now = b.route.as_ref().and_then(|r| r.caps.iter().find(|(g, _)| *g == resource)).map_or(0, |(_, n)| *n);
                queue.push(Action::SetRouteCap { from: id.0, resource, cap: crate::routes::Route::next_cap(now) });
            }
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_CENTER_TRAIN)) {
            for _ in 0..batch {
                queue.push(Action::Train { unit: "worker".into(), at: Some(id.0) });
            }
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_CENTER_RECRUIT)) {
            for _ in 0..batch {
                queue.push(Action::Train { unit: "soldier".into(), at: Some(id.0) });
            }
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_CENTER_ARCHER)) {
            for _ in 0..batch {
                queue.push(Action::Train { unit: "archer".into(), at: Some(id.0) });
            }
        }
        if b.kind == BuildingKind::Workshop {
            for (i, &upgrade) in crate::workshop::Upgrade::ALL.iter().enumerate() {
                if input.key_pressed(Key::Ui(crate::hud::UI_UPGRADE + i as u8)) {
                    queue.push(Action::Research { workshop: id.0, upgrade });
                }
            }
        }
        if b.kind == BuildingKind::Blacksmith {
            for (code, delta) in [(crate::hud::UI_SMITH_LESS, -1), (crate::hud::UI_SMITH_MORE, 1)] {
                if input.key_pressed(Key::Ui(code)) {
                    let now = b.smiths.map_or(0, |s| s.assigned);
                    let count = (now as i16 + delta).clamp(0, crate::forge::MAX_SMITHS as i16) as u8;
                    queue.push(Action::SetSmiths { building: id.0, count });
                }
            }
        }
        if b.kind == BuildingKind::TradingPost {
            for i in 0..5u8 {
                if input.key_pressed(Key::Ui(crate::hud::UI_MARKET + i)) {
                    queue.push(Action::TradeCart { post: id.0, market: i });
                }
            }
            for (i, &(resource, ..)) in crate::trade::GOODS.iter().enumerate() {
                for buy in [false, true] {
                    if input.key_pressed(Key::Ui(crate::hud::UI_TRADE + i as u8 * 2 + buy as u8))
                        && let Some(resource) = Resource::of(resource)
                    {
                        queue.push(Action::Market { post: id.0, resource, buy });
                    }
                }
            }
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_BUILDING_CLOSE)) {
            c.selected_building = None;
            c.moving = None;
            c.routing = None;
        }
    }
    if c.keep_selected {
        if input.key_pressed(Key::Ui(crate::hud::UI_KEEP_UPGRADE)) {
            queue.push(Action::Upgrade { target: UpgradeTarget::Keep });
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_KEEP_MUSTER)) {
            c.mustering = true;
            c.pending = None;
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_KEEP_MUSTER_CLEAR)) {
            queue.push(Action::SetMuster { at: None });
        }
        if input.key_pressed(Key::Ui(crate::hud::UI_BUILDING_CLOSE)) {
            c.keep_selected = false;
        }
    }
    if !c.keep_selected {
        c.mustering = false;
    }
    for (i, &tool) in Tool::ALL.iter().enumerate() {
        let by_key = Tool::hotkey(i).is_some_and(|k| input.key_pressed(Key::Digit(k)));
        if by_key || input.key_pressed(Key::Ui(i as u8)) {
            c.tool = tool;
            c.drag = None;
            c.pending = None;
        }
    }
    // Building material: M cycles (Shift+M backwards), or pick a swatch.
    let picked = Material::ALL.iter().enumerate().find(|(i, _)| input.key_pressed(Key::Ui(crate::hud::UI_MATERIAL + *i as u8))).map(|(_, m)| *m);
    let cycled = input.key_pressed(Key::Char('M')).then(|| c.material.cycle(if input.key_down(Key::Shift) { -1 } else { 1 }));
    if let Some(m) = picked.or(cycled) {
        c.material = m;
        if !c.tool.lays_blocks() {
            c.tool = Tool::Wall;
            c.drag = None;
        }
        // An order waiting for confirmation takes the new material too.
        if let Some((w, tool)) = c.pending.as_ref().and_then(|o| o.wall.map(|w| (w, o.tool))) {
            c.pending = wall_order(WallOrder { material: m, ..w }, tool, &planner, &stock);
        }
    }
    if input.key_pressed(Key::Char('T')) || input.key_pressed(Key::Ui(crate::hud::UI_TRAIN_WORKER)) {
        for _ in 0..batch {
            queue.push(Action::Train { unit: "worker".into(), at: None });
        }
    }
    if input.key_pressed(Key::Char('Y')) || input.key_pressed(Key::Ui(crate::hud::UI_RECRUIT_SOLDIER)) {
        for _ in 0..batch {
            queue.push(Action::Train { unit: "soldier".into(), at: None });
        }
    }
    if input.key_pressed(Key::Char('U')) || input.key_pressed(Key::Ui(crate::hud::UI_RECRUIT_ARCHER)) {
        for _ in 0..batch {
            queue.push(Action::Train { unit: "archer".into(), at: None });
        }
    }
    if input.key_pressed(Key::Char('R')) {
        if c.tool == Tool::Door {
            // Turn the doorway: from whichever way it'd go by itself at the cursor.
            let at = c.hover.map(|h| IVec2::new(h.voxel.x, h.voxel.z)).unwrap_or_default();
            let [a, b] = crate::workers::door_pair(planner.nav, at, c.door_axis);
            c.door_axis = Some(if (b - a).x != 0 { IVec2::Y } else { IVec2::X });
            c.pending = None;
        } else {
            queue.push(Action::Shelter { on: !player.is_some_and(|p| p.recall) });
        }
    }
    if c.tool != Tool::Door {
        c.door_axis = None;
    }
    if input.key_pressed(Key::Char('N')) && player.is_some_and(|p| p.wave.phase == crate::view::WavePhase::Waiting) {
        queue.push(Action::CallWave);
    }
    c.selection.retain(|id| mine.iter().any(|(u, _)| u.id == id.0));
    c.selected_soldiers = c.selection.iter().filter(|id| is_soldier(id)).count();
    if c.selected_soldiers == 0 || c.tool != Tool::Select {
        c.defending = false;
    } else if input.key_pressed(Key::Char('G')) {
        c.defending = !c.defending;
    }

    let hover_col = c.hover.map(|h| IVec2::new(h.voxel.x, h.voxel.z));

    if input.button_pressed(MouseButton::Left) && !input.over_ui {
        // Starting something new discards an order that was never confirmed.
        c.pending = None;
        if std::mem::take(&mut c.defending) {
            // Defend mode: this click picks the spot.
            if let Some(col) = hover_col.filter(|col| nav.surface_at(*col).is_some()) {
                let units: Vec<u32> = c.selection.iter().filter(|id| is_soldier(id)).map(|id| id.0).collect();
                queue.push(Action::Defend { units, at: col.to_array() });
            }
        } else {
            c.drag = Some((input.cursor, c.hover.map(|h| h.voxel)));
        }
    }

    // --- Previews. -------------------------------------------------------------------------
    c.select_rect = None;
    c.preview.clear();
    c.preview_floors.clear();
    c.preview_tool = c.tool;
    if let Some(order) = &c.pending {
        c.preview.clone_from(&order.preview);
        c.preview_floors.clone_from(&order.floors);
        c.preview_tool = order.tool;
    } else if let Some((start_px, start_voxel)) = c.drag {
        if c.tool == Tool::Select {
            if start_px.distance(input.cursor) > CLICK_PIXELS {
                c.select_rect = Some((start_px.min(input.cursor), start_px.max(input.cursor)));
            }
        } else if let (Some(a), Some(b)) = (start_voxel, hover_col) {
            c.preview = drag_columns(c.tool, IVec2::new(a.x, a.z), b, input.key_down(Key::Shift));
        }
    } else if let (Some(b), Some(col)) = (selected.as_ref().filter(|_| c.moving.is_some()), hover_col) {
        c.preview = vec![col];
        c.preview_tool = Tool::Building(b.kind);
    } else if let (Tool::Building(kind), Some(col)) = (c.tool, hover_col) {
        c.preview = match buildings::plan(kind, col, &planner, &taken) {
            Ok(p) => p.columns,
            Err(_) => vec![col],
        };
    }

    // --- Finish a drag. --------------------------------------------------------------------
    if input.button_released(MouseButton::Left)
        && let Some((start_px, start_voxel)) = c.drag.take()
    {
        if let (Some(id), Some(b), Some(col)) = (c.moving, selected.as_ref(), hover_col) {
            // Pick the new spot for the building being moved.
            let others: Vec<(IVec2, IVec2)> = records.buildings().filter(|(o, ghost)| o.id != id.0 && !ghost).map(|(o, _)| known::footprint(o)).collect();
            let (summary, allowed) = match buildings::plan(b.kind, col, &planner, &others) {
                Ok(_) => (format!("Move {} here?", b.kind.name()), true),
                Err(why) => (format!("Can't move here: {why}"), false),
            };
            let anchor = planner.nav.surface_at(col).map_or(Vec3::ZERO, |s| s.as_vec3() + Vec3::new(0.5, 2.5, 0.5));
            c.pending = Some(PendingOrder {
                action: Action::Relocate { id: id.0, to: col.to_array() },
                summary,
                tool: Tool::Building(b.kind),
                preview: vec![col],
                anchor,
                allowed,
                dig: None,
                wall: None,
                floors: Vec::new(),
            });
            c.moving = None;
        } else if c.tool == Tool::Select {
            let vp = view_proj(&rq, &input);
            if start_px.distance(input.cursor) <= CLICK_PIXELS {
                let (origin, dir) = cursor_ray(&rq, &input);
                if std::mem::take(&mut c.mustering) {
                    // Picking the keep's muster point: the ground clicked (the card stays up).
                    if let Some(col) = hover_col.filter(|&col| nav.surface_at(col).is_some()) {
                        queue.push(Action::SetMuster { at: Some(col.to_array()) });
                    }
                    return;
                }
                if let Some(from) = c.routing.take() {
                    // Picking a route's far end: the store building clicked (the card stays on
                    // the near end).
                    let hit = records
                        .buildings()
                        .filter(|(b, ghost)| !ghost && b.id != from.0 && b.stage == crate::view::Stage::Done && crate::routes::can_route(b.kind))
                        .filter_map(|(b, _)| {
                            let bx = known::building_box(nav, b);
                            crate::draw::ray_aabb(origin, dir, &vs_core::Aabb::new(bx.min, bx.max + Vec3::Y * 0.5)).map(|t| (t, b.id))
                        })
                        .min_by(|a, b| a.0.total_cmp(&b.0));
                    if let Some((_, to)) = hit {
                        queue.push(Action::SetRoute { from: from.0, to: Some(to) });
                    }
                    c.selected_building = Some(from);
                    return;
                }
                // (Only your own units: other players' aren't yours to order.)
                let hit = mine
                    .iter()
                    .filter(|(u, _)| u.state != crate::view::UnitState::Sheltered)
                    .filter_map(|(u, b)| crate::draw::ray_aabb(origin, dir, &b.inflate(0.2)).map(|t| (t, NetId(u.id))))
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                c.selection = hit.map(|(_, id)| vec![id]).unwrap_or_default();
                // No unit under the cursor: maybe a building.
                c.selected_building = if hit.is_some() {
                    None
                } else {
                    records
                        .buildings()
                        .filter_map(|(b, _)| {
                            let bx = known::building_box(nav, b);
                            // Turret heads float above their pillar.
                            let hi = if matches!(b.kind, BuildingKind::Turret(_)) { bx.max + Vec3::Y * 1.2 } else { bx.max };
                            crate::draw::ray_aabb(origin, dir, &vs_core::Aabb::new(bx.min, hi)).map(|t| (t, NetId(b.id)))
                        })
                        .min_by(|a, b| a.0.total_cmp(&b.0))
                        .map(|(_, id)| id)
                };
                // Nothing else under the cursor: maybe the keep.
                c.keep_selected = hit.is_none() && c.selected_building.is_none() && {
                    let lo = (keep.base - IVec3::new(keep.half, 0, keep.half)).as_vec3();
                    let hi = (keep.base + IVec3::new(keep.half + 1, keep.height + 3, keep.half + 1)).as_vec3();
                    crate::draw::ray_aabb(origin, dir, &vs_core::Aabb::new(lo, hi)).is_some()
                };
            } else {
                let (lo, hi) = (start_px.min(input.cursor), start_px.max(input.cursor));
                c.selection = mine
                    .iter()
                    .filter(|(u, _)| u.state != crate::view::UnitState::Sheltered)
                    .filter(|(_, b)| world_to_screen(vp, &input, b.center()).is_some_and(|s| s.cmpge(lo).all() && s.cmple(hi).all()))
                    .map(|(u, _)| NetId(u.id))
                    .collect();
            }
        } else if let Some(b) = hover_col {
            let a = start_voxel.map_or(b, |v| IVec2::new(v.x, v.z));
            // (Pallets can be dragged out in rows; other buildings go where you let go.)
            let a = if matches!(c.tool, Tool::Building(k) if k != BuildingKind::Pallet) { b } else { a };
            let start_y = start_voxel.or(c.hover.map(|h| h.voxel)).map_or(0, |v| v.y);
            let fill = input.key_down(Key::Shift);
            // A single-click doorway the player rotated: the two columns it covers.
            let b = if c.tool == Tool::Door && a == b && c.door_axis.is_some() { crate::workers::door_pair(planner.nav, a, c.door_axis)[1] } else { b };
            // Ctrl cancels orders with the area tools; with a building tool it means "place it
            // now, and keep going": no approval bubble, and the tool stays for the next one.
            let ctrl = input.key_down(Key::Ctrl);
            let placing = matches!(c.tool, Tool::Building(_));
            c.pending = make_order(c.tool, a, b, ctrl && !placing, fill, &planner, &stock, &taken, start_y, keep.level, c.material, c.hover);
            // (A spot that can't be built on, or too little stock, keeps its bubble to say why.)
            if ctrl && placing && let Some(order) = c.pending.take_if(|o| o.allowed) {
                queue.push(order.action);
            }
        }
    }

    if input.button_pressed(MouseButton::Right) {
        if c.pending.is_some() {
            c.pending = None;
        } else if c.moving.is_some() {
            c.moving = None;
        } else if c.routing.is_some() {
            c.routing = None;
        } else if std::mem::take(&mut c.mustering) {
            // Right-click backs out of picking a muster point.
        } else if std::mem::take(&mut c.defending) {
            // Right-click backs out of defend mode.
        } else if c.tool != Tool::Select {
            c.tool = Tool::Select;
            c.drag = None;
        } else if let (false, Some(col)) = (c.selection.is_empty(), hover_col)
            && nav.surface_at(col).is_some()
        {
            queue.push(Action::Move { units: c.selection.iter().map(|u| u.0).collect(), to: col.to_array() });
        } else if let (true, true, Some(col)) = (c.selection.is_empty(), c.keep_selected, hover_col)
            && nav.surface_at(col).is_some()
        {
            // The keep selected: right-click sets where its fighters muster.
            queue.push(Action::SetMuster { at: Some(col.to_array()) });
        }
    }
}

/// Where a ladder goes for a click on a block (`ladders::plan`): in front of a side face,
/// fixed to it; on top of the ground, against the highest wall beside that spot.
fn ladder_face(h: RayHit, world: &VoxelWorld, reg: &BlockRegistry) -> Option<(IVec3, IVec2)> {
    if h.normal.y == 0 {
        Some((h.voxel + h.normal, IVec2::new(-h.normal.x, -h.normal.z)))
    } else if h.normal.y > 0 {
        let cell = h.voxel + IVec3::Y;
        crate::navigation::ladders::face_from_ground(world, reg, cell).map(|d| (cell, d))
    } else {
        None
    }
}

/// Dynamite: a click with the tool puts a charge in the cell in front of the face clicked; X
/// (or the Detonate button) sets off all of the player's charges.
fn dynamite_input(input: Res<Input>, controls: Res<Controls>, menu: Res<Menu>, mut queue: ResMut<ActionQueue>) {
    let _profile = vs_core::profile::scope("page: dynamite_input");
    if menu.open {
        return;
    }
    if controls.tool == Tool::Dynamite
        && input.button_pressed(MouseButton::Left)
        && !input.over_ui
        && let Some(h) = controls.hover
    {
        let at = h.voxel + h.normal;
        queue.push(Action::PlaceCharge { at: [at.x, at.z], height: at.y });
    }
    if input.key_pressed(Key::Char('X')) || input.key_pressed(Key::Ui(crate::hud::UI_DETONATE)) {
        queue.push(Action::Detonate);
    }
}

/// A click (not a drag) with the Select tool on anything of any player's: remember it, so the HUD
/// can say what it is and whose it is. Clicking nothing clears it.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn inspect_click(
    input: Res<Input>,
    rq: Res<RenderQueue>,
    mut controls: ResMut<Controls>,
    mut pressed_at: Local<Option<Vec2>>,
    records: Res<Records>,
    book: Res<crate::rules::RuleBook>,
    nav: Res<Navigation>,
) {
    let _profile = vs_core::profile::scope("page: inspect_click");
    // Players' units (not enemies), with their bodies.
    let units: Vec<(&crate::view::Unit, vs_core::Aabb)> = records.units().filter(|u| u.owner.is_some() && u.state != crate::view::UnitState::Sheltered).map(|u| (u, known::body(&book, u))).collect();
    let above = |b: &vs_core::Aabb| b.center() + Vec3::Y * ((b.max.y - b.min.y) * 0.5 + 1.0);
    // A tag on a unit follows it, and goes when it does.
    if let Some(id) = controls.inspected.as_ref().and_then(|i| i.unit) {
        controls.inspected = match units.iter().find(|(u, _)| u.id == id.0) {
            Some((_, body)) => controls.inspected.take().map(|i| Inspected { anchor: above(body), ..i }),
            None => None,
        };
    }
    if input.button_pressed(MouseButton::Left) {
        *pressed_at = Some(input.cursor);
    }
    if !input.button_released(MouseButton::Left) {
        return;
    }
    let started = pressed_at.take();
    if controls.tool != Tool::Select || input.over_ui || started.is_none_or(|p| p.distance(input.cursor) > CLICK_PIXELS) {
        return;
    }
    let (origin, dir) = cursor_ray(&rq, &input);
    let mut best: Option<(f32, Inspected)> = None;
    let mut consider = |t: f32, what: String, owner: crate::players::PlayerId, anchor: Vec3, unit: Option<NetId>| {
        if best.as_ref().is_none_or(|(bt, _)| t < *bt) {
            best = Some((t, Inspected { what, owner, anchor, unit }));
        }
    };
    for (u, body) in &units {
        if let Some(t) = crate::draw::ray_aabb(origin, dir, &body.inflate(0.2)) {
            let worker = known::stats(&book, u).is_some_and(|s| s.role == crate::rules::Role::Worker);
            consider(t, (if worker { "Worker" } else { "Soldier" }).into(), crate::players::PlayerId(u.owner.unwrap_or(0)), above(body), Some(NetId(u.id)));
        }
    }
    for (b, _) in records.buildings() {
        let bx = known::building_box(&nav, b);
        let hi = if matches!(b.kind, BuildingKind::Turret(_)) { bx.max + Vec3::Y * 1.2 } else { bx.max };
        if let Some(t) = crate::draw::ray_aabb(origin, dir, &vs_core::Aabb::new(bx.min, hi)) {
            consider(t, b.kind.name().to_string(), crate::players::PlayerId(b.owner), known::centre(b) + Vec3::Y * 3.5, None);
        }
    }
    for (p, k) in known::keeps(&records).iter().enumerate().map(|(i, k)| (crate::players::PlayerId(i as u8), k)) {
        let lo = (k.base - IVec3::new(k.half, 0, k.half)).as_vec3();
        let hi = (k.base + IVec3::new(k.half + 1, k.height + 3, k.half + 1)).as_vec3();
        if let Some(t) = crate::draw::ray_aabb(origin, dir, &vs_core::Aabb::new(lo, hi)) {
            consider(t, "Keep".into(), p, k.base.as_vec3() + Vec3::new(0.5, k.height as f32 + 4.0, 0.5), None);
        }
    }
    controls.inspected = best.map(|(_, i)| i);
}

/// Keep the approval bubble attached to its spot in the world as the camera moves.
fn place_bubble(input: Res<Input>, rq: Res<RenderQueue>, records: Res<Records>, mut controls: ResMut<Controls>) {
    let _profile = vs_core::profile::scope("page: place_bubble");
    let vp = view_proj(&rq, &input);
    let keep = known::my_keep(&records);
    controls.pending_screen = controls.pending.as_ref().and_then(|o| world_to_screen(vp, &input, o.anchor));
    let sel = controls.selected_building;
    controls.selected_screen = sel
        .and_then(|id| match records.things.get(&id.0) {
            Some(crate::view::Thing::Building(b)) => Some(b),
            _ => None,
        })
        .and_then(|b| world_to_screen(vp, &input, known::centre(b) + Vec3::Y * 3.5));
    controls.inspected_screen = controls.inspected.as_ref().and_then(|i| world_to_screen(vp, &input, i.anchor));
    if controls.keep_selected {
        let top = keep.base.as_vec3() + Vec3::new(0.5, keep.height as f32 + 4.0, 0.5);
        controls.selected_screen = world_to_screen(vp, &input, top);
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

/// The rectangle between two corners, as an action names it.
fn rect(a: IVec2, b: IVec2) -> Rect {
    Rect { min: a.to_array(), max: b.to_array() }
}

/// Build `kind` along the line from `a` to `b` (doorways, stairs, bridges, tunnels).
fn line(kind: LineKind, a: IVec2, b: IVec2) -> Action {
    Action::BuildLine { kind, from: a.to_array(), to: b.to_array(), height: None, material: None }
}
