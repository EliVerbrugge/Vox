---
name: game-tests
description: How Voxel Siege's tests are organised and how to add or update them - where a test goes, the shared helpers, the fast commands, and the golden hashes, save fixtures and world-generation fingerprints that must be regenerated (or must never change) after gameplay edits. Use before writing or changing any test, or when a gameplay change makes tests fail.
---

# Game tests

## Commands (aliases in `.cargo/config.toml`)

| Command | What |
|---|---|
| `cargo t` | Every test in the workspace (optimised `fast` profile; rebuild after an edit ~5 s) |
| `cargo tg <filter>` | Only the game's integration tests, e.g. `cargo tg water`, `cargo tg features::doorways` |
| `cargo tg -- --ignored <filter>` | Opt-in jobs: `saves::write_fixture`, `perf::`, `stutter::` (add `--features profile` for stutter) |
| `cargo lint` | Clippy over everything, tests included |
| `cargo cw` | Does the browser (wasm) build compile? |

Tests build into `target/test`, so they never wait on the dev server's wasm build.

## Where a test goes

- **Pure logic** (a function, a small type): a `#[cfg(test)] mod tests` in that source file
  (e.g. `orders.rs`, `vs-jobs`). Instant, no game needed.
- **Gameplay** (anything that needs a running game): a test in `crates/game/tests/game/<area>.rs`.
  All of these are **one test binary** (`main.rs` lists the modules): the game is linked once
  and every test runs in parallel. **Never add a new file directly under `crates/game/tests/`**
  (that makes another binary to link); add a module to `tests/game/` and to `main.rs` if no
  existing area fits.
- Other crates keep their own `tests/` (e.g. `vs-voxel-adapters`, `vs-server`).
- **A feature a player can use, played through the protocol**: a step and an expectation in a
  scenario of `crates/bot/src/scenarios.rs` (a new scenario if none fits; list it in `all()`).
  Simulated players see only what the protocol tells them (`View`: records, tiles, answers,
  plans), and set up only as a lobby can: no cheats. `crates/bot/tests/scenarios.rs` plays
  each scenario's short form in `cargo t`; `cargo bot <name>` plays it in full and prints what
  each step did and was refused (`View::note` adds the script's own reasons), `--server` over
  WebSockets to a real server. Work that takes several turns (look, `plan`, wait, act) is a
  `Task` (`crates/bot/src/tasks.rs`, e.g. `CrossWater`). If a scenario can't be written from the
  protocol, the records lack something: add it there. `clients/2d/bot.mjs` plays `smoke` in
  JavaScript: change both together.

Pick the existing area file: `features` (player-facing mechanics), `enemy_ai`, `water`
(water, bridges), `logistics`, `transport` (carts, boats, docks), `economy`, `saves`,
`replica` (worker-thread mirror), `smoke`, `meshing`, `worldgen_compat`, `determinism`.

## Writing one

Start each file with `use crate::support::*;` and use its helpers instead of writing your own:

- `run(&mut app, secs)` - simulate (ticks only, no drawing: fast). `run_with_frames` only when
  the test reads the HUD, camera, controls or anything else the frame schedule computes.
- `send(&mut app, PlayerCommand::…)` - everything a player does goes through commands.
- `place_somewhere(&mut app, kind, columns)`, `buildings`, `complete`, `ring(r)`,
  `hold_off_waves` (an undefended keep falls to the first wave after 8 minutes).
- A helper a second file needs moves into `support.rs`; one file's helpers stay in that file.

Keep tests lean:

- **Simulate as little as possible.** Each simulated minute costs real seconds. Loop in short
  steps and stop as soon as the outcome holds (`for _ in 0..60 { run(.., 5.0); if done { break } }`)
  rather than one long `run`.
- **Assert outcomes, not incidental timing** ("the dock got built", not "built at tick 4123").
  If a test needs more time after a balance change, raise its limit and say why in a comment.
- **Set up directly** where the test isn't about the setup: `vs_game::storage::add_to_keep`
  for goods, `world.set` for terrain, settings in `GameConfig` (e.g. tougher enemies).
- One behaviour per test, named as a sentence: `the_keep_houses_ten_and_houses_make_room_for_more`.
- Measurements (benchmarks) are `#[ignore]`d tests that print (`perf`, `stutter`); they don't
  assert timings.
- When a failure points at a real bug, fix the game; don't loosen the test to pass.

## After a gameplay change: what else to regenerate

| Change | Do |
|---|---|
| Simulation behaviour changed on purpose (rules, defaults, AI) | `UPDATE_GOLDEN_HASHES=1 cargo tg determinism`, commit `crates/sim/src/golden_hashes.txt` |
| Save format changed | Follow AGENTS.md "Save games": bump the minor version, add a migration, then `cargo tg -- --ignored saves::write_fixture`. Never regenerate a released fixture. |
| Additive optional save field (`#[serde(default)]`) | No bump needed; old fixtures must still load |
| World generation changed | New generation number in `WorldSettings`, plus a new fingerprint in `worldgen_compat.rs`. Never change an existing fingerprint. |
| State the drawing side reads (component/resource) | Add it to `replica.rs` (see AGENTS.md "Simulation worker"); `cargo tg replica` must pass |

Before committing: `cargo t`, `cargo lint` (no new warnings in files you touched), `cargo cw`.
