# Headless client plan

Goal: one standard way to play the game without a screen, used every time something is built:
to test it, to load the server with it, and to measure it. Simulated players see and do only
what the documented protocol lets any client see and do.

## 1. Where we were

- `crates/server/examples/profile_match.rs` scripted a load (chopping, two pits, a wall,
  soldiers marching, waves called) as `PlayerCommand`s straight into `MatchSim`, and added
  2,000 of each resource and 50 workers by editing the world.
- `crates/server/examples/load_clients.rs` scripted nearly the same load again, over WebSockets
  against the real server, as protocol `Action`s, but found keeps, soldiers and water crossings
  by reading the mirror's ECS world and planning with the game's own planner.
- `clients/2d/bot.mjs` is a third, separate script in JavaScript.
- None of them asserted anything: they only reported.

## 2. The design

**The bot sees only the protocol.** Each simulated player keeps a `View`: the match's start
(config, players, its number), the records (`vs_net_protocol::client::Records`, the same model
our page reads, step 8d of the protocol plan), the tile map (`client::Tiles`) and the answers to
its actions. `crates/bot` depends on `vs-net-protocol` and `vs-sim`, never on `vs-game`, so it
can't read the simulation's components.

**No cheats.** A match is set up only as a lobby can set it up (`MatchSetup`: players, mode,
map, difficulty, start settings, rules), and the server and the local runner build its config
with the same function.

**Plans through the protocol.** "Where would this go, what would it cost" is a `Plan` message.

**Helpers, written once,** on `View`: the keep, units by role, idle workers, rectangles round
the keep, the next player's keep, finding a water crossing, whether a tile can be reached. If a
helper can't be written from the protocol, the records lack something.

**Scenarios in Rust**, builders of steps and expectations:

```rust
Scenario::new("crossings")
    .players(4)
    .start(StartSettings { workers: 30, soldiers: 8, goods_times: 5 })
    .each_player(|p| p
        .at(secs(1), |v| v.chop(v.around_keep(40)))
        .at(secs(1), |v| v.cross_water(if v.me() % 2 == 0 { Bridge } else { Tunnel }))
        .at(mins(2), |v| v.attack(v.next_keep()))
        .expect("crossing walkable", within(mins(5)), |v| v.crossed()))
```

A step fires at a time or when a condition on the `View` holds. Every action's answer is kept:
refusals show in the report, and fail the run for steps marked `must_succeed`. Expectations are
what make a scenario a test.

**Two runners, one scenario.**

- *Local*: the match in this process (`vs_net_protocol::host::LocalMatch`, every seat played),
  as fast as it runs, deterministic. For tests and profiling.
- *Server*: the real `vs-server` over WebSockets at its turn clock (its own on a free port, or
  `--server URL`). `--mirror` also does our 3D client's frame work per client (apply and capture
  frames) while frames exist.

**One command, one report.** `cargo bot <scenario> [--server[=URL]] [--players N] [--minutes M]
[--profile] [--mirror] [--json out.json]`, `cargo bot list`. The report: the match's minute
reports (turn times, costliest systems, frame and record sizes), and per player the actions done
and refused by reason, each expectation and when it was met, and the census from the records.

**Scenarios are tests.** Each has a short form run locally by `cargo t`, its expectations
asserted; long forms run with `cargo bot`.

`clients/2d/bot.mjs` stays as the proof that a client with none of our code can play (a smoke
scenario), not as a second engine.

## 3. Using it

A feature a player can use gets a scenario step and an expectation, played through the
protocol. Anything the bot can't do from the records is missing from them, which is the same
list the protocol plan's step 8d must fill before frames can go. Performance claims about whole
matches are measured with `cargo bot … --profile`.

## 4. Steps

1. **The client model in `vs-net-protocol`.** `client::Records` (moved from `vs-game`, which
   re-exports it) and `client::Tiles` (the map kept up to date from `Map` and `Tiles`).
   `LocalMatch` plays any number of seats. `MatchSetup` builds a match's config from lobby
   settings, for the server's lobbies and for the local runner alike.
2. **`crates/bot` with the local runner (done).** `View`, helpers, `Scenario`, expectations,
   report; `cargo bot`. `profile_match`'s load became the `siege` scenario, without its cheats
   (30 workers and 12 soldiers each, the most a lobby gives, instead of 50 more workers added to
   the world); `scripts/profile-server.sh` runs it, and `profile_match` is gone. `smoke` and
   `siege` run short in `cargo t`. On its first run the bot found a server bug: the tile feed's
   changes per player (`tiles::changes_for`) were quadratic in the tiles coming into sight, and
   a march across the map stalled the match for minutes.
3. **The server runner, with `--mirror` (done).** `--server [URL]` plays a scenario over
   WebSockets: the host opens a private lobby set up as the scenario says, the others join by
   its code; without a URL it starts its own server (`--turn-ms` for a faster clock). The report
   adds the clients' side: how far behind the server's clock they run, gaps between records
   updates and their size, and with `--mirror` each frame mirror's apply and capture time.
   Records aren't sent while nothing changes, so a client keeps time from the documented clock
   (a heartbeat or a tick in each turn would make that exact). `load_clients` became the
   `crossings` scenario: a `CrossWater` task looks for water near the keep that a short walk
   doesn't get round (`View::reach`), asks the planner for a bridge or tunnel with its ends
   further and further inland, builds the first accepted (waiting for stone if that's all it
   lacks), and the expectation is that the crossing becomes walkable. `load_clients` is gone.
4. **In the workflow (done).** Short scenarios in `cargo t` (and `smoke` against our own server),
   the `cargo bot` alias, AGENTS.md and the `game-tests` skill. `clients/2d/bot.mjs` plays
   `smoke`'s steps and expectations in JavaScript.
5. **From then on**, each feature adds its scenario lines.
