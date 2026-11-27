//! Desync detection and replay: a hash of the whole simulation state, and a scripted session
//! that drives the game through a fixed command log.
//!
//! Lockstep multiplayer only works if every machine computes the exact same state from the
//! same commands. `sim_hash` makes that checkable: run the same command log natively, in WASM,
//! in different browsers, and compare the hash streams.

use bevy_ecs::prelude::*;
use vs_combat::Health;
use vs_core::glam::IVec2;
use vs_core::{App, NetId, Position, Time};
use vs_physics::CharacterBody;
use vs_voxel::VoxelWorld;

use crate::buildings::BuildingKind;
use crate::commands::{CommandQueue, DesignationKind, PlayerCommand};
use crate::enemy::{WavePhase, Waves};
use crate::keep::Keep;
use crate::maps::GameConfig;
use crate::nav::Navigation;
use crate::resources::{ALL, Stockpile};
use crate::rng::Rng;
use crate::turrets::TurretKind;
use crate::workers::{Jobs, WorkJob};

/// FNV-1a, 64-bit. Fixed and simple, so the hash is the same everywhere.
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= x as u64;
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.u32(v as u32);
    }
    /// Exact bit pattern, so any float divergence shows up.
    fn f32(&mut self, v: f32) {
        self.u32(v.to_bits());
    }
}

/// Hash of everything that matters to the simulation's future.
pub fn sim_hash(world: &mut World) -> u64 {
    let mut h = Fnv::new();
    h.u64(world.resource::<Time>().tick);
    h.u32(world.resource::<Rng>().state());
    {
        let stock = world.resource::<Stockpile>();
        for (r, _) in ALL {
            h.u32(stock.0.get(r));
            h.u32(stock.1.get(r));
        }
    }
    h.f32(world.resource::<Keep>().hp);
    {
        let w = world.resource::<Waves>();
        h.u32(w.wave);
        match w.phase {
            WavePhase::Intermission { remaining } => {
                h.u32(0);
                h.f32(remaining);
            }
            WavePhase::Spawning { left, timer } => {
                h.u32(1);
                h.u32(left);
                h.f32(timer);
            }
            WavePhase::Fighting => h.u32(2),
            WavePhase::GameOver => h.u32(3),
        }
    }
    h.u64(world.resource::<VoxelWorld>().edit_hash());
    for (id, job) in world.resource::<Jobs>().board.iter() {
        h.u32(id.0);
        h.u64(job.claimed_by.unwrap_or(u64::MAX));
        match job.data {
            WorkJob::Dig(p) | WorkJob::Build(p, _) | WorkJob::Construct(p, _) | WorkJob::Harvest(p) => {
                h.i32(p.x);
                h.i32(p.y);
                h.i32(p.z);
            }
            WorkJob::Chop(i) => h.u32(i as u32),
        }
    }
    let mut q = world.query::<(&NetId, Option<&Position>, Option<&CharacterBody>, Option<&Health>)>();
    let mut ents: Vec<_> = q
        .iter(world)
        .map(|(id, p, b, hp)| (*id, p.map(|p| p.0), b.map(|b| (b.position, b.velocity)), hp.map(|h| h.hp)))
        .collect();
    ents.sort_by_key(|e| e.0);
    for (id, p, b, hp) in ents {
        h.u32(id.0);
        if let Some(p) = p {
            h.f32(p.x);
            h.f32(p.y);
            h.f32(p.z);
        }
        if let Some((pos, vel)) = b {
            for v in [pos.x, pos.y, pos.z, vel.x, vel.y, vel.z] {
                h.f32(v);
            }
        }
        if let Some(hp) = hp {
            h.f32(hp);
        }
    }
    h.0
}

/// The fixed command log for replay tests: at which tick each command is issued.
fn script(app: &mut App) -> Vec<(u64, PlayerCommand)> {
    let nav = app.world.resource::<Navigation>();
    let floor = nav.surface_at(IVec2::new(9, 0)).map_or(20, |s| s.y - 2);
    vec![
        (1, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-40, -40), max: IVec2::new(23, 23) }),
        (30, PlayerCommand::DigArea { min: IVec2::new(7, -3), max: IVec2::new(12, 3), floor }),
        (60, PlayerCommand::BuildWall { from: IVec2::new(-6, -4), to: IVec2::new(-6, 4), height: 3 }),
        (90, PlayerCommand::PlaceBuilding { kind: BuildingKind::Farm, column: IVec2::new(8, 8) }),
        (120, PlayerCommand::CallWave),
        (150, PlayerCommand::PlaceBuilding { kind: BuildingKind::Turret(TurretKind::Frost), column: IVec2::new(4, -8) }),
        (200, PlayerCommand::TrainWorker),
        (900, PlayerCommand::SetRecall(true)),
        (1200, PlayerCommand::SetRecall(false)),
    ]
}

/// Run the scripted session for `ticks` ticks and return `sim_hash` every `every` ticks.
/// `frame_every` runs the presentation schedule every N ticks (it must not affect the result).
pub fn scripted_session(config: &GameConfig, ticks: u64, every: u64, frame_every: u64) -> Vec<u64> {
    let mut app = crate::build_app_with(config);
    let mut commands = script(&mut app);
    commands.reverse();
    let mut hashes = Vec::new();
    for t in 1..=ticks {
        while commands.last().is_some_and(|(at, _)| *at == t) {
            let (_, c) = commands.pop().unwrap();
            app.world.resource_mut::<CommandQueue>().push(c);
        }
        app.run_tick();
        if frame_every > 0 && t % frame_every == 0 {
            app.run_frame(1.0 / 60.0, 0.0);
        }
        if t % every == 0 {
            hashes.push(sim_hash(&mut app.world));
        }
    }
    hashes
}

/// Hex form for logs and the browser check.
pub fn format_hashes(hashes: &[u64]) -> String {
    hashes.iter().map(|h| format!("{h:016x}")).collect::<Vec<_>>().join(" ")
}
