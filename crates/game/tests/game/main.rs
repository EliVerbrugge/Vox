//! All of vs-game's integration tests, as one test binary: the game is linked once, and every
//! test runs in parallel with the others (`cargo t`, see `.cargo/config.toml`).
//!
//! Run one area with a filter, e.g. `cargo t water` or `cargo t -- features::doorways`.
//! Shared helpers live in `support`; see `.claude/skills/game-tests` for how tests are written.

mod support;

mod commands;
mod determinism;
mod economy;
mod enemy_ai;
mod features;
mod fog;
mod industry;
mod logistics;
mod meshing;
mod perf;
mod players;
mod replica;
mod rules;
mod saves;
mod smoke;
mod structures;
mod tiles;
mod view;
mod stutter;
mod transport;
mod water;
mod worldgen_compat;
