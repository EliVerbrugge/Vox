//! Helpers every test uses: running the game, issuing commands, placing and finding buildings.
//! Add a helper here when a second test file needs it; keep one-file helpers in their file.

#![allow(dead_code)] // not every test module uses every helper

use vs_core::App;
use vs_core::NetId;
use vs_core::glam::IVec2;
use vs_game::buildings::{Building, BuildingKind};
use vs_game::commands::{CommandQueue, PlayerCommand};

/// Simulate `seconds` of play: the simulation ticks only (none while paused), without drawing,
/// so tests stay fast. Use [`run_with_frames`] when a test reads what's drawn or shown (the HUD,
/// the camera, controls).
pub fn run(app: &mut App, seconds: f32) {
    for _ in 0..(seconds * vs_game::FIXED_HZ) as usize {
        if !app.world.resource::<vs_core::SimControl>().paused {
            app.run_tick();
        }
    }
}

/// Play `seconds` like the browser does: 60 frames a second, each drawing, with the
/// simulation's ticks in between.
pub fn run_with_frames(app: &mut App, seconds: f32) {
    for _ in 0..(seconds * 60.0) as usize {
        app.update(1.0 / 60.0);
    }
}

/// Issue a player command (it runs on the next tick).
pub fn send(app: &mut App, c: PlayerCommand) {
    app.world.resource_mut::<CommandQueue>().push(c);
}

/// Buildings of one kind, in `NetId` order.
pub fn buildings(app: &mut App, kind: BuildingKind) -> Vec<(NetId, Building)> {
    let mut q = app.world.query::<(&NetId, &Building)>();
    let mut v: Vec<_> = q.iter(&app.world).filter(|(_, b)| b.kind == kind).map(|(n, b)| (*n, b.clone())).collect();
    v.sort_by_key(|(n, _)| *n);
    v
}

/// Try to place `kind` at each column in turn until one sticks; returns its id.
pub fn place_somewhere(app: &mut App, kind: BuildingKind, columns: impl IntoIterator<Item = IVec2>) -> Option<NetId> {
    let before = buildings(app, kind).len();
    for column in columns {
        send(app, PlayerCommand::PlaceBuilding { kind, column });
        run(app, 0.1);
        let now = buildings(app, kind);
        if now.len() > before {
            return now.last().map(|(n, _)| *n);
        }
    }
    None
}

/// A turret that needs power: the keep upgraded to electricity (if it isn't yet), a windmill at
/// the first of `columns` that takes one, and the turret right beside it. Brings the goods for
/// the windmill. Returns the turret's id.
pub fn place_powered_turret(app: &mut App, kind: vs_game::turrets::TurretKind, columns: impl IntoIterator<Item = IVec2>) -> Option<NetId> {
    {
        let mut keep = p0_mut::<vs_game::keep::Keep>(&mut app.world);
        keep.level = keep.level.max(vs_game::keep::ELECTRICITY_LEVEL);
    }
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::WOOD, 30);
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::STONE, 12);
    for c in columns {
        if place_somewhere(app, BuildingKind::Windmill, [c]).is_some() {
            let beside = [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y, IVec2::new(2, 0), IVec2::new(0, 2)].map(|d| c + d);
            return place_somewhere(app, BuildingKind::Turret(kind), beside);
        }
    }
    None
}

/// Is the building with this id finished?
pub fn complete(app: &mut App, id: NetId) -> bool {
    let mut q = app.world.query::<(&NetId, &Building)>();
    q.iter(&app.world).any(|(n, b)| *n == id && b.complete)
}

/// Columns at distance `r` from the keep (a square ring, row by row): spots to try placing at.
pub fn ring(r: i32) -> Vec<IVec2> {
    let mut v = Vec::new();
    for z in -r..=r {
        for x in -r..=r {
            if x.abs().max(z.abs()) == r {
                v.push(IVec2::new(x, z));
            }
        }
    }
    v
}

/// Finish the enemies' first flow field now (it's worked out a slice per tick from the start,
/// and a wave waits for it): for tests that call a wave straight away.
pub fn field_ready(app: &mut App) {
    app.world.resource_mut::<vs_game::navigation::Navigation>().ensure_field();
}

/// No waves for the rest of the test (an undefended keep falls to the first one).
pub fn hold_off_waves(app: &mut App) {
    for (_, w) in app.world.resource_mut::<vs_game::players::PerPlayer<vs_game::enemy::Waves>>().iter_mut() {
        w.phase = vs_game::enemy::WavePhase::Intermission { remaining: 1e9 };
    }
}

/// Player 0's share of a per-player resource (`PerPlayer<T>`): the single player's keep,
/// stockpile, job board, …
pub fn p0<T: Send + Sync + 'static>(world: &bevy_ecs::world::World) -> &T {
    &world.resource::<vs_game::players::PerPlayer<T>>()[vs_game::players::PlayerId(0)]
}

pub fn p0_mut<T: Send + Sync + 'static>(world: &mut bevy_ecs::world::World) -> bevy_ecs::change_detection::Mut<'_, T> {
    world.resource_mut::<vs_game::players::PerPlayer<T>>().map_unchanged(|p| &mut p[vs_game::players::PlayerId(0)])
}
