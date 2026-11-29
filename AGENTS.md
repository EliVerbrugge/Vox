# Voxel Siege — Agent Instructions

A browser voxel **top-down RTS / colony-defense** game. Rust compiled to WASM, rendered with
WebGPU, with a focus on performance and physics.

## Game concept (from the design doc)

- **View and control:** top-down RTS camera. The player commands units and places structures;
  there is no first-person avatar.
- **World:** large voxel maps, mostly grassland and forest, with rivers and some mountains.
  Terrain is fully deformable.
- **Workers** are assigned to gathering, building and digging jobs. Gathered resources must be
  carried to the matching drop-off structure (Age of Empires style).
- **Castle building:** the player builds from a basic set of blocks; workers place them.
- **Automated turrets** (tower-defense style) have range, rate of fire and composable modifiers
  (slow, AoE blast, poison). Some need electricity.
- **Terrain deformation as strategy:** dig and build to slow enemies and create chokepoints for
  their pathfinding.
- **Enemies** come in escalating waves, cross rough terrain and slowly break castle blocks and
  walls. You lose when you are fully eliminated.
- **Day/night cycle.**
- **Rivers carry barges** that ferry resources.
- **Neutral trading posts** buy and sell goods for gold.
- **Multiplayer later.** Single-player wave survival comes first.

| Resource | Source | Use |
|---|---|---|
| Stone | Mining | Building |
| Wood | Chopping trees | Building |
| Iron | Mining | Building |
| Gold | Mining | Trading (buy/sell) |
| Electricity | Windmills | Powering turrets |
| Food | Farmland | More workers |

### Design constraints that follow from this

- **The simulation is deterministic** so lockstep multiplayer and replays stay possible:
  - fixed tick and seeded RNG only;
  - no iteration over `std::collections::HashMap`/`HashSet` in simulation logic (use
    `BTreeMap`, `IndexMap` or sorted keys);
  - no wall-clock time inside the simulation.
- **All player actions are `Command`s** submitted to the simulation, never direct mutations from
  input or UI code. This is the seam for networking and replays.
- **Determinism rules for simulation code** (see `docs/multiplayer-plan.md`):
  - Use `vs_core::dmath` for `sin`/`cos`/`atan2`/`powf`/`exp` (the std versions differ between
    the native server and WASM). The clippy `disallowed-methods` lint enforces this; only
    presentation modules opt out with `#![allow(clippy::disallowed_methods)]`.
  - Read `Time` (fixed tick) only. `FrameTime` is wall-clock time for presentation.
  - Refer to units across the wire and in job claims by `NetId`, never `Entity`. Break ties
    (nearest target, equal distances) by `NetId`.
  - `cargo tg determinism` replays a scripted command log and checks the
    state-hash stream. `?mode=hashcheck` runs the same session in the browser; its printed
    hashes must match the native test's `HASHES` line.
- **Built for scale:** hundreds of workers, thousands of enemies, and a camera that sees many
  chunks at once. Rendering needs LOD and GPU-driven culling.

## Core rule: modular engine, no hidden coupling

The engine is a set of **independent, swappable modules**. We must be able to pick and choose
subsystems and upgrade or replace any one of them (mesher, renderer, physics backend,
pathfinding, storage) without touching the others.

**Voxels are a game-world representation, not an engine assumption.** Physics, rendering,
navigation, audio and so on must not know that the world is made of voxels. They work on
generic concepts (shapes, AABBs, meshes, cost fields, spatial queries). The voxel world
connects to them only through **adapter crates**.

### Rules

1. **Dependency direction is one-way.** Generic subsystem crates (`physics`, `render`, `nav`, …)
   must never depend on `voxel` or on each other's implementations. Only adapter crates
   (`*-voxel`, `*-rapier`, …) and the `game` crate may depend on more than one subsystem.
2. **Talk through interfaces, not implementations.** Each subsystem exposes traits and plain
   data types in its own interface crate. Consumers depend on the interface. The implementation
   (e.g. Rapier) lives in a separate backend crate or behind a cargo feature.
3. **No third-party types in public interfaces.** `rapier3d`, `wgpu`, `parry` and similar types
   must not appear in the public API of an interface crate. Wrap or convert at the boundary so a
   backend can be replaced without a ripple through the codebase.
4. **The world provides data; subsystems ask for it.** A subsystem that needs world information
   defines the query trait it needs (for example, physics defines `StaticGeometry` with
   "give me the solid boxes overlapping this region"). The voxel adapter implements that trait.
   The subsystem never reaches into chunk storage directly.
5. **Algorithms are replaceable behind a trait.** Meshing (naive → greedy → binary greedy),
   flow fields (CPU → GPU compute), collision (custom swept-AABB → Rapier voxel shape) each sit
   behind a trait so implementations can be swapped or A/B benchmarked.
6. **Each module registers itself.** A module exposes one entry point (e.g. a `Plugin` with
   `fn build(&self, app: &mut App)`) that adds its resources and systems. The `game` crate
   chooses which modules to install. Removing a module must not break unrelated ones.
7. **Shared vocabulary lives in `core`.** Math types, IDs, time/tick, events and small common
   traits go in `core`. Keep it small and free of subsystem logic.
8. **Before adding a dependency between workspace crates, check it against the graph below.**
   If a change seems to need a forbidden edge, add a trait or an adapter instead, and say so
   in the PR/commit message.

### Crate layout and allowed dependencies

| Crate | Purpose | May depend on |
|---|---|---|
| `core` | Math, IDs, fixed-tick time, events, common traits | external utility crates only |
| `voxel` | Chunk storage, palette compression, block registry, edits | `core` |
| `mesh` | Meshing traits + implementations (greedy, binary greedy) over a generic "occupancy source" | `core` |
| `render` | Generic GPU renderer on `wgpu`: buffers, pipelines, GPU-driven culling, indirect draws. Knows meshes and materials, not voxels | `core` |
| `physics` | Physics interface: bodies, colliders, queries, `StaticGeometry`, character controller | `core` |
| `physics-rapier` | Rapier backend for `physics` | `core`, `physics` |
| `nav` | Flow fields (enemies) and A* (workers) over a generic cost-grid trait | `core` |
| `jobs` | Deterministic job board: post work at a site, agents claim the nearest | `core` |
| `economy` | Resource stockpiles and costs keyed by small resource ids | — |
| `combat` | Health, status effects (slow, poison), turrets, projectiles, AoE | `core` |
| `power` | Power networks: producers/consumers connect by range and share supply | `core` |
| `voxel-adapters` (or one `*-voxel` crate each) | Implements `mesh`, `physics` and `nav` traits for the voxel world | `core`, `voxel`, and the interfaces it adapts |
| `game` | Gameplay: commands, RTS controls, workers, keep, turrets, enemies, waves, HUD. Picks which modules to install | anything |
| `net-protocol` | Lockstep messages and the client-side turn driver | `core`, `game` |
| `server` | Dedicated lockstep server binary (`vs-server`): lobby, turn clock, desync detection | `game`, `net-protocol` |
| `web` | WASM entry point, canvas/worker setup, HTML UI bridge | `game` and anything it wires up |

Forbidden examples: `physics → voxel`, `render → voxel`, `nav → physics-rapier`,
`physics → render`.

## Tech stack

- **Language/build:** Rust → `wasm32-unknown-unknown`, `wasm-bindgen`, `trunk` or `wasm-pack`.
- **Rendering:** `wgpu` (WebGPU in browsers), WGSL shaders, GPU-driven (vertex pulling,
  compute culling, indirect draws).
- **ECS:** `bevy_ecs` standalone (or `hecs`).
- **Physics:** Rapier via the `physics-rapier` backend; custom swept-AABB character collision
  behind the same interface.
- **Threads:** WASM threads with `SharedArrayBuffer` + `wasm-bindgen-rayon`. The dev server and
  hosting **must** send `Cross-Origin-Opener-Policy: same-origin` and
  `Cross-Origin-Embedder-Policy: require-corp`.
  Today the simulation runs on its own **worker thread** (message passing, no shared memory);
  see "Simulation worker" below.
- **UI:** HTML/CSS over the canvas; `egui` only for debug tools.
- **Persistence:** IndexedDB / OPFS.

## Commands

Rust lives in `%USERPROFILE%\.cargo\bin` (it may not be on PATH in every shell).

- Run in the browser: `trunk serve` from the repo root → http://127.0.0.1:8080 (serves with the
  COOP/COEP headers from `Trunk.toml`). Needs a WebGPU browser; pointer lock needs a real browser
  tab, not an embedded preview.
- Tests (native, headless, includes a full-game smoke test): `cargo t` (all; aliases in
  `.cargo/config.toml`), `cargo tg <filter>` (the game's integration tests, e.g. `cargo tg water`).
  They build into `target/test` with the `fast` profile, so a rebuild after an edit takes seconds
  and never waits on the dev server's wasm build.
- Lints: `cargo lint`. Web compile check: `cargo cw`.
- Writing or updating tests: the `game-tests` skill (`.claude/skills/game-tests`). Checking a
  change in the game UI: the `verify-in-browser` skill.
- Multiplayer locally: `cargo run --release -p vs-server -- --players 2` (port 9000), then
  open `?mode=mp` in two tabs (or Multiplayer on the main menu).
- Version control: local git repo on `main`. Commit finished, tested pieces of work.

## Save games and versions

The game is versioned by semver through the workspace version in the root `Cargo.toml`
(`vs_game::save::VERSION`, shown on the main menu). Save files record the version that wrote
them, and newer builds must keep loading older saves.

- **Patch release (0.1.0 → 0.1.1):** no change to the save format or its meaning.
- **Format change:** bump the minor version (0.1 → 0.2; the major after 1.0) and add a
  migration to `save::MIGRATIONS` that rewrites older JSON into the new shape. Fill new
  fields with what older games actually had (e.g. `EnemySettings::LEGACY`), not new defaults.
  Never edit a released migration.
- **New fixture:** after the bump, run `cargo tg -- --ignored saves::write_fixture` to
  write `crates/game/tests/saves/<version>.json`, and commit it. Never regenerate a fixture.
  Every fixture must keep loading (`tests/saves.rs`).
- Saves from a newer major/minor version are refused with a message; newer patches load.
- **Block ids are stored in saves.** Register new block types after all existing ones
  (`world.rs`); never reorder or remove one.
- **World generation is part of the format.** Anything that changes the generated world for a
  given config (terrain, trees, keep shape) needs a setting in `GameConfig` with a legacy value
  for older saves, as `WorldSettings::LEGACY` does. Bumping a generation (like
  `terrain_features`) keeps the old one's code path; `tests/worldgen_compat.rs` pins a
  fingerprint of every generated block for each released generation - add one for a new
  generation, never change an existing one.

## Simulation worker

In the browser the simulation runs in a Web Worker (`crates/web/src/sim_worker.rs`, started by
`js/sim_worker.js`, which loads the same build). The page keeps a **mirror**: an `App` built from
the same config (or save) whose fixed schedule never runs. After each batch of ticks the worker
sends a `replica::Frame` (changed entity records keyed by `NetId`, changed resources, block edits,
projectiles, effects) and the page applies it with `Mirror::apply`, so drawing, the HUD, the
minimap and the controls read the same components and resources as before. Commands, pause,
save and load go to the worker as `ToSim` messages. In multiplayer the worker owns the WebSocket,
so a background tab keeps up with turns. `?worker=0` runs everything on the main thread as
before (also the fallback where workers can't start); `?mode=hashcheck` always runs on the main
thread.

When adding state that presentation or input reads:

- a **component**: derive `serde::Serialize, Deserialize` and add it to `entity_records!` in
  `replica.rs` (mark simulation-only fields `#[serde(skip)]`);
- a **resource**: derive serde and add it to `replicated_resources!` with a new tag;
- **effects** the simulation starts go through `Effects` (drained and replayed).

`tests/replica.rs` checks that a mirror fed only frames matches the simulation; extend it if a
new kind of state needs special handling.

## Determinism check

`crates/game/src/golden_hashes.txt` is the expected hash stream of the 10-minute scripted
session. The native test, `cargo run -p vs-game --bin hashcheck` and `?mode=hashcheck` in the
browser all compare against it. When the simulation changes on purpose (new rules, new
defaults), regenerate it with
`UPDATE_GOLDEN_HASHES=1 cargo tg determinism`, then check the
browser page still says PASS.

## Engineering conventions

- Simulation runs on a fixed tick (30–60 Hz); rendering interpolates between ticks.
- Hot paths are data-oriented: flat arrays, no per-voxel allocations, voxels are not ECS entities.
- Performance claims need a measurement (benchmark or in-game timing), not a guess.
- Keep each crate buildable and testable on its own (`cargo test -p <crate>`), including on
  native targets where possible, so subsystems can be developed without the browser.
