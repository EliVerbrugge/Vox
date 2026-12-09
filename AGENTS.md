# Voxel Siege — Agent Instructions

A browser voxel **top-down RTS / colony-defense** game: Rust → WASM, WebGPU (`wgpu`),
standalone `bevy_ecs`. The player commands workers (gather, carry to drop-offs, dig, build
castles from blocks) and places automated turrets against escalating enemy waves on fully
deformable terrain. Server-run multiplayer exists alongside single-player survival. Built for
scale: hundreds of workers, thousands of enemies, many chunks on screen.

## Determinism (the simulation must replay bit-for-bit)

Replays, saves and the hash checks depend on it. Multiplayer matches run on the server, which
streams them to clients (`docs/protocol-plan.md`).

- Fixed tick (`vs_game::FIXED_HZ`), seeded RNG, read `Time` only (`FrameTime` is wall clock,
  for presentation).
- Never iterate a `HashMap`/`HashSet` in simulation logic: use `BTreeMap`, `IndexMap` or sorted keys.
- `sin`/`cos`/`atan2`/`powf`/`exp` come from `vs_core::dmath` (std differs between native and
  WASM; clippy's `disallowed-methods` enforces it, presentation modules opt out with
  `#![allow(clippy::disallowed_methods)]`).
- Refer to units across the wire and in job claims by `NetId`, never `Entity`; break ties by `NetId`.
- Every player action is an `Action` (`vs_sim::actions`, the documented protocol) that becomes
  a `PlayerCommand` for the simulation, never a direct mutation from input or UI code. Controls
  push actions into the `ActionQueue`. A new action keeps `docs/protocol/protocol.schema.json`
  current (`UPDATE_SCHEMA=1 cargo test -p vs-net-protocol --test schema`).
- `crates/sim/src/golden_hashes.txt` is the expected hash stream of a scripted session, checked
  natively (`cargo tg determinism`) and in the browser (`?mode=hashcheck`, must say PASS). After an
  intended behaviour change: `UPDATE_GOLDEN_HASHES=1 cargo tg determinism`.

## Modular engine, no hidden coupling

Subsystems (mesher, renderer, physics, pathfinding, storage) must stay swappable. **Voxels are
a game-world representation, not an engine assumption**: generic crates work on shapes, AABBs,
meshes, cost grids and spatial queries, and the voxel world connects only through `voxel-adapters`.

- Dependencies point one way (table below). Generic crates never depend on `voxel` or on each other.
  If a change seems to need a forbidden edge, add a trait or an adapter instead and say so in
  the commit message.
- A subsystem that needs world data defines the query trait it needs (e.g. physics'
  `StaticGeometry`); the adapter implements it. No third-party types (`wgpu`, …) in a generic
  crate's public API beyond `render` itself.
- Algorithms sit behind traits so they can be swapped or benchmarked (meshing, flow fields, collision).
- Each module installs itself through one `Plugin`; `game` picks which to install.
- `core` holds shared vocabulary only (math, ids, tick, events) and stays small.

| Crate | Purpose | May depend on |
|---|---|---|
| `core` | Math, ids, fixed-tick time, events, common traits | external utility crates |
| `voxel` | Chunk storage, palettes, block registry, edits | `core` |
| `mesh` | Meshing over a generic occupancy source | `core` |
| `render` | Generic `wgpu` renderer (meshes, materials, culling); knows nothing of voxels | `core` |
| `physics` | Bodies, colliders, queries, `StaticGeometry` | `core` |
| `nav` | Flow fields (enemies), A* (workers) over a generic cost grid | `core` |
| `jobs` | Deterministic job board: post work at a site, agents claim the nearest | `core` |
| `economy` | Stockpiles and costs keyed by resource id | — |
| `combat` | Health, status effects, turrets, projectiles, AoE | `core` |
| `power` | Power networks: producers and consumers share supply by range | `core` |
| `voxel-adapters` | Implements `mesh`/`physics`/`nav` traits for the voxel world | `core`, `voxel`, those interfaces |
| `sim` | The simulation: gameplay, commands, saves, replication; installs the modules. No drawing, HUD or controls (what the server runs) | everything but `render`'s GPU backend |
| `game` | What the player sees and controls: drawing, HUD, controls, menus, chunk meshes, on top of `sim` (re-exports its modules) | anything |
| `net-protocol` | Messages between clients and the server (lobbies, commands, feeds), and the match both the server and single player run (`host`) | `core`, `sim` |
| `server` | `vs-server`: lobbies, runs matches and streams them to clients | `sim`, `net-protocol` |
| `bot` | `vs-bot`: the headless client. Simulated players who play only through the protocol, scenarios with expectations, local and server runners | `sim`, `net-protocol`, `server` (never `game`) |
| `web` | WASM entry, canvas, simulation worker, HTML UI bridge | `game` and what it wires up |

## Commands

Rust lives in `%USERPROFILE%\.cargo\bin` (not always on PATH).

- Browser: `trunk serve` → http://127.0.0.1:8080 (COOP/COEP headers come from `Trunk.toml`).
- Tests: `cargo t` (all), `cargo tg <filter>` (game integration tests). Lint: `cargo lint`.
- Headless client: `cargo bot list`, `cargo bot <scenario> [--short] [--profile]`, against a
  real server with `--server [URL]` (its own on a free port without a URL; `--turn-ms 5` plays
  fast, `--mirror` also keeps each player's world from the blocks feed) (`docs/headless-plan.md`). A feature a player can use gets a scenario step and an expectation
  in `crates/bot/src/scenarios.rs`, played through the protocol; whole-match performance claims
  are measured with `scripts/profile-server.sh` (the `siege` scenario; `--scenario horde` for the
  biggest game we aim to run well, which the browser plays as `?mode=survival&bench=horde`).
  Server sizing: `scripts/stress-server.sh` runs the real server on a few cores (`--cores 4`)
  with several matches at once (`--games 8` of `stress`: eight players of 500 workers) played
  in real time, and reports whether they kept up and the server's CPU against its cores.
  Web compile check: `cargo cw`. Aliases live in `.cargo/config.toml`.
- Skills: `game-tests` before writing or changing tests; `verify-in-browser` before calling a
  UI change done.
- Multiplayer: `cargo run --release -p vs-server` (port 9000), then `?mode=mp` in two tabs
  (one hosts a lobby, the other joins).
- Local git on `main`; commit finished, tested work.

## Save games and versions

Semver is the workspace version (`vs_game::save::VERSION`). Newer builds must load every older save.

- Patch bump: no change to the save format or its meaning.
- Format change: bump the minor, add a migration to `save::MIGRATIONS` that fills new fields
  with what older games actually had (e.g. `EnemySettings::LEGACY`), then
  `cargo tg -- --ignored saves::write_fixture` and commit the fixture. Never edit a released
  migration or regenerate a fixture. Saves from a newer minor are refused.
- Block ids are stored in saves: register new blocks after the existing ones (`world.rs`),
  never reorder or remove.
- World generation is part of the format: a change needs a new generation in `WorldSettings`
  (old code path kept, legacy value for old saves) and a new fingerprint in
  `tests/game/worldgen_compat.rs`. Never change an existing fingerprint.

## Simulation worker

In the browser the simulation runs in a Web Worker (`crates/web/src/sim_worker.rs`,
`js/sim_worker.js`). Single player there is a `vs_net_protocol::host::LocalMatch`, the server's match code spoken to
through the same protocol. The page holds a **mirror** `App` whose fixed schedule never runs; it hears of the
game only through the documented feeds, as any client does: the worker passes on the `Blocks`
feed (its world) and the `State` feed (records, sight, effects, shots), which
`vs_game::feed::{take_blocks, take_state}` write in, and drawing, HUD and controls read. Commands, pause, save and load go over
as `ToSim`. `?worker=0` runs everything on the page thread.

The worker also meshes changed chunks (`world::ChunkRemesher`, nearest the page's camera first,
a few ms per wake) and sends them as `FromSim::Meshes`; a mirror never meshes itself. The page's
performance line shows page CPU per frame and the worker's ms per tick and feed size (a
hidden or embedded pane throttles fps, so trust the CPU numbers there). Browser builds use
wasm SIMD (`.cargo/config.toml`); `?mode=hashcheck` must still say PASS after changes to it.

The feeds are made per player and filtered by what they see (fog of war, `vs_sim::vision`;
`view::Viewer`, `view::BlockViewer`): a multiplayer mirror holds only the blocks its player has
seen, and its sight as `vision::Fog`.

Presentation and input read the records (`vs_game::records::Records`, from `vs_sim::view`),
never mirrored components. State a player sees or uses:

- goes into a record in `view.rs` (`#[serde(default)]` only: postcard carries records through
  the worker, so no `skip_serializing_if`), then the schema;
- shared algorithms needing simulation types get them built from records (`vs_game::known`);
- effects started by the simulation go through `Effects`.

`cargo tg replica` checks a mirror fed only the feeds has the simulation's world and sight,
and that the page's records are the game's as its player sees it.

## Conventions

- Hot paths are data-oriented: flat arrays, no per-voxel allocations, voxels are not entities.
- Performance claims need a measurement, not a guess.
- Keep each crate buildable and testable on its own (`cargo test -p <crate>`).
