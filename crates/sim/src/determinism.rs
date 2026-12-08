//! Determinism checks and replay: a hash of the whole simulation state, and a scripted session
//! that drives the game through a fixed command log.
//!
//! Replays and saves only work if every run computes the exact same state from the same
//! commands, natively (the server) and in WASM (the browser). `sim_hash` makes that checkable:
//! run the same command log on each and compare the hash streams.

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
use crate::players::PerPlayer;
use crate::maps::GameConfig;
use crate::navigation::Navigation;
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
    for (_, stock) in world.resource::<PerPlayer<Stockpile>>().iter() {
        for (r, _) in ALL {
            h.u32(stock.0.get(r));
            h.u32(stock.1.get(r));
        }
    }
    for (_, k) in world.resource::<PerPlayer<Keep>>().iter() {
        h.f32(k.hp);
        h.f32(k.max_hp);
        h.u32(k.level as u32);
        h.f32(k.upgrading.unwrap_or(-1.0));
    }
    for (_, w) in world.resource::<PerPlayer<Waves>>().iter() {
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
    for &(x, y, z) in &world.resource::<crate::water::WaterSim>().active {
        h.i32(x);
        h.i32(y);
        h.i32(z);
    }
    for (id, job) in world.resource::<PerPlayer<Jobs>>().0.iter().flat_map(|j| j.board.iter()) {
        h.u32(id.0);
        h.u64(job.claimed_by.unwrap_or(u64::MAX));
        match job.data {
            WorkJob::Dig(p) | WorkJob::Build(p, _) | WorkJob::Construct(p, _) | WorkJob::Harvest(p) => {
                h.i32(p.x);
                h.i32(p.y);
                h.i32(p.z);
            }
            WorkJob::Chop(i) => h.u32(i as u32),
            WorkJob::Bring(d, r, n) => {
                h.u32(0xB419);
                h.u32(d.0);
                h.u32(r.0 as u32);
                h.u32(n);
            }
            WorkJob::Supply(d, r, n) => {
                h.u32(d.0);
                h.u32(r.0 as u32);
                h.u32(n);
            }
            WorkJob::Smith(p) => {
                h.u32(0x5317);
                h.i32(p.x);
                h.i32(p.y);
                h.i32(p.z);
            }
        }
    }
    // Where goods are stored, and what demands still need.
    {
        let mut q = world.query::<(&NetId, &crate::storage::Store)>();
        let mut stores: Vec<_> = q.iter(world).map(|(id, s)| (*id, ALL.map(|(r, _)| s.items.get(r)))).collect();
        stores.sort_by_key(|s| s.0);
        for (id, items) in stores {
            h.u32(id.0);
            items.iter().for_each(|&n| h.u32(n));
        }
        let mut q = world.query::<(&NetId, &crate::transport::Cart)>();
        let mut carts: Vec<_> = q.iter(world).map(|(id, c)| (*id, c.cargo.map_or((0, 0), |(r, n)| (r.0 as u32 + 1, n)))).collect();
        carts.sort_by_key(|c| c.0);
        for (id, (r, n)) in carts {
            h.u32(id.0);
            h.u32(r);
            h.u32(n);
        }
        let mut q = world.query::<(&NetId, &crate::transport::Boat)>();
        let mut boats: Vec<_> = q.iter(world).map(|(id, b)| (*id, ALL.map(|(r, _)| b.cargo.get(r)))).collect();
        boats.sort_by_key(|b| b.0);
        for (id, cargo) in boats {
            h.u32(id.0);
            cargo.iter().for_each(|&n| h.u32(n));
        }
        let mut q = world.query::<(&NetId, &crate::storage::Demand)>();
        let mut demands: Vec<_> = q.iter(world).map(|(id, d)| (*id, ALL.map(|(r, _)| d.needs.get(r)))).collect();
        demands.sort_by_key(|d| d.0);
        for (id, needs) in demands {
            h.u32(id.0);
            needs.iter().for_each(|&n| h.u32(n));
        }
    }
    let mut q = world.query::<(&NetId, Option<&Position>, Option<&CharacterBody>, Option<&Health>, Option<&crate::military::Soldier>, Option<&crate::enemy::Enemy>)>();
    let mut ents: Vec<_> = q
        .iter(world)
        .map(|(id, p, b, hp, s, e)| (*id, p.map(|p| p.0), b.map(|b| (b.position, b.velocity)), hp.map(|h| h.hp), s.and_then(|s| s.guard), e.map_or((false, false), |e| (e.ranged, e.big))))
        .collect();
    ents.sort_by_key(|e| e.0);
    for (id, p, b, hp, guard, archer) in ents {
        h.u32(id.0);
        if archer.0 {
            h.u32(0xa5c4);
        }
        if archer.1 {
            h.u32(0xb1c5);
        }
        if let Some(g) = guard {
            h.f32(g.x);
            h.f32(g.y);
            h.f32(g.z);
        }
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
pub fn script(app: &mut App) -> Vec<(u64, PlayerCommand)> {
    let nav = app.world.resource::<Navigation>();
    let floor = nav.surface_at(IVec2::new(9, 0)).map_or(20, |s| s.y - 2);
    vec![
        (1, PlayerCommand::Designate { kind: DesignationKind::Chop, min: IVec2::new(-40, -40), max: IVec2::new(23, 23) }),
        (30, PlayerCommand::DigArea { min: IVec2::new(7, -3), max: IVec2::new(12, 3), floor, steps: true }),
        (60, PlayerCommand::BuildWall { from: IVec2::new(-6, -4), to: IVec2::new(-6, 4), height: 3, material: crate::materials::Material::StoneWall }),
        (90, PlayerCommand::PlaceBuilding { kind: BuildingKind::Farm, column: IVec2::new(8, 8) }),
        (120, PlayerCommand::CallWave),
        (150, PlayerCommand::PlaceBuilding { kind: BuildingKind::Turret(TurretKind::Bolt), column: IVec2::new(4, -8) }),
        (200, PlayerCommand::TrainWorker),
        (900, PlayerCommand::SetRecall(true)),
        (1200, PlayerCommand::SetRecall(false)),
        // Commands that may or may not be affordable by then: either way the outcome must be
        // the same everywhere.
        (2400, PlayerCommand::UpgradeKeep),
        (3000, PlayerCommand::RecruitSoldier),
        (3300, PlayerCommand::MoveUnits { units: vec![NetId(2), NetId(3)], to: IVec2::new(10, 10) }),
        (3600, PlayerCommand::DefendSpot { units: vec![NetId(4), NetId(5)], at: IVec2::new(-8, 8) }),
        (4500, PlayerCommand::Designate { kind: DesignationKind::Deconstruct, min: IVec2::new(-6, -4), max: IVec2::new(-6, -2) }),
        (6000, PlayerCommand::CallWave),
        (9000, PlayerCommand::BuildWall { from: IVec2::new(-12, -6), to: IVec2::new(-12, 6), height: 2, material: crate::materials::Material::StoneWall }),
        (12000, PlayerCommand::CallWave),
        (15000, PlayerCommand::TrainWorker),
    ]
}

/// The standard check's game: default settings, but a keep that can't fall, so all ten minutes
/// are spent playing (waves, fights, digging) instead of on a game-over screen.
pub fn check_config() -> GameConfig {
    let mut c = GameConfig::default();
    c.world.keep_hp = 1.0e7;
    c
}

/// The standard check: ten minutes of play, hashed every 30 seconds.
pub const CHECK_TICKS: u64 = 18_000;
pub const CHECK_EVERY: u64 = 900;

/// The expected hash stream of the standard check (native build). Every platform must
/// reproduce it exactly. Regenerate it only when the simulation changes on purpose:
/// `UPDATE_GOLDEN_HASHES=1 cargo tg determinism`.
pub const GOLDEN: &str = include_str!("golden_hashes.txt");

pub fn golden() -> Vec<u64> {
    GOLDEN.lines().filter(|l| !l.starts_with('#')).flat_map(str::split_whitespace).filter_map(|h| u64::from_str_radix(h, 16).ok()).collect()
}

/// Run the standard check and compare it with [`GOLDEN`]. `Ok` carries the hash line.
pub fn run_check() -> Result<String, String> {
    let hashes = scripted_session(&check_config(), CHECK_TICKS, CHECK_EVERY, 0);
    compare(&hashes, &golden()).map(|_| format_hashes(&hashes))
}

/// Where two hash streams first differ.
pub fn compare(got: &[u64], want: &[u64]) -> Result<(), String> {
    if got.len() != want.len() {
        return Err(format!("expected {} hashes, got {}", want.len(), got.len()));
    }
    match got.iter().zip(want).position(|(a, b)| a != b) {
        None => Ok(()),
        Some(i) => Err(format!(
            "DESYNC at hash {} (tick {}): got {:016x}, expected {:016x}",
            i + 1,
            (i as u64 + 1) * CHECK_EVERY,
            got[i],
            want[i]
        )),
    }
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
