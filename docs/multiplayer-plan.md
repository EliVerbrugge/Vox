# Multiplayer plan

> **Superseded in part:** lockstep is being retired; every match runs on the server, which
> streams state to clients through a documented protocol. See `protocol-plan.md`. Determinism
> (§2) still applies: replays, saves and the hash checks depend on it.

Target: a dedicated Rust server on a VPS. Players load the static client from it and play on one
shared map. Each player has a keep and their own enemy waves, and players interact through
soldiers and trading. Single player keeps working and stays deterministic.

## 1. Networking model: deterministic lockstep, server-paced, with a shadow sim

- **Clients send only `PlayerCommand`s.** The server groups them into turns and broadcasts them, and every client runs the full simulation.
- **The server also runs a headless copy of the sim (the "shadow sim").** It is the reference for checksums and supplies snapshots when someone joins or rejoins.
- **Why lockstep:**
  - The command seam already exists: `apply_commands` is the only way intent enters the sim.
  - `JobBoard` and A* tie-breaking are already deterministic.
  - Streaming state for thousands of enemies plus voxel edits would cost about 0.5 MB/s per client; commands cost bytes.
- **Main risk:** the native server and WASM clients must compute bit-identical floats. Basic IEEE operations and `sqrt` match; transcendentals (`sin`, `cos`, `powf`) don't.
  - **Fallback:** run the server's sim as wasm32 inside `wasmtime`.
- **Deadline lockstep:** the server emits a turn every 66 ms no matter what, and late commands slip to the next turn. A slow client only lags itself.

## 2. Determinism work needed first

- **Transcendentals in sim code** (enemy spawn ring, worker spawn positions, terrain `sin`/`powi`).
  - Add `vs_core::dmath` built on the pure-Rust `libm` crate.
  - Add a clippy `disallowed-methods` lint for `f32::sin`/`cos`/`powf`/`powi`/`exp` in sim crates.
- **Entities on the wire:** `MoveUnits { units: Vec<Entity> }` and `AgentId = entity bits` break after a snapshot restore.
  - Add a `NetId(u32)` component from a sim-owned counter, and use it in commands and job claims.
- **Query-order-dependent results:** the turret target tie, the enemy victim `find`, and the separation sum order.
  - Break ties by `NetId`, or restore snapshots in `NetId` order.
- **Local pause and tick count:** the menu pauses locally, and `App::update` derives ticks from wall time.
  - Add `App::run_tick()` plus a `TickSource` (a local accumulator in single player, network turns in multiplayer). Pause becomes a command in multiplayer.
- **Wall clock in the sim:** move `Time.elapsed`, `frame_dt` and `alpha` into a separate `FrameTime` resource.
- **Lookup-only `HashMap`s are safe for now.**
  - Make `BlockDamage` a `BTreeMap`, because snapshots iterate it.
  - Sort keys whenever hashing or snapshotting.
- **No glam SIMD types in sim code.** Chain the system sets explicitly and run the fixed schedule single-threaded.
- **RNG:** give each player's wave director its own RNG stream.

## 3. Transport

- **WebSocket, not WebTransport.** Lockstep needs reliable, ordered delivery anyway, so QUIC datagrams buy little.
- **Server:** `tokio` + `axum` (ws) + `tower-http::ServeDir`. One task per room; shadow sims on blocking threads.
- **Client:** `web-sys::WebSocket` (binary frames). A native `tokio-tungstenite` client for bots and tests.
- **Serialization:** `serde` + `postcard`, with protocol version and build hash in `Hello`. Snapshots: `postcard` + `lz4_flex`.
- **Timing:**
  - Sim at 30 Hz; one turn = 2 ticks (66 ms).
  - Input delay 3 turns (~200 ms), adapted per client from RTT, capped at 6.
- **Lagging clients:** catch up without rendering (up to about 4×). More than 10 s behind, they get a snapshot.
- **Join and rejoin:** a snapshot at turn T (match seed plus voxel edit delta, not raw chunks) plus the command log from T onward.
- **Desync detection:** every 30 ticks, an `xxh3` hash of tick, RNG, per-player stock, keep and waves, `NetId`-sorted entities, the job board and a rolling hash of voxel edits. The server's hash wins: the client resyncs from a snapshot, and both sides dump debug state.

## 4. Crate layout

| Crate | Change |
|---|---|
| `core` | `PlayerId`, `NetId`, `dmath`, `App::run_tick()`, `FrameTime` |
| `game-sim` (new, split from `game`) | Deterministic plugins only. No renderer dependency, so the server builds without `wgpu` |
| `game` | Presentation: controls, draw, hud, menus, effects, meshing |
| `net-protocol` (new) | `ClientMsg`, `ServerMsg`, `Turn { n, cmds: Vec<(PlayerId, PlayerCommand)> }`, `Snapshot` |
| `net` (new) | `NetSession` (WebSocket on wasm, tungstenite on native), implementing `TickSource` |
| `server` (new binary) | Lobby, rooms, relay, shadow sim, static files |
| `web` | Chooses the local tick source or `NetSession` |

## 5. Game-model changes

- **Commands:** `CommandQueue(Vec<(PlayerId, PlayerCommand)>)`, with ownership checked in `apply_commands`.
- **Per-player state:** `Players(Vec<PlayerState>)` replaces the singleton `Keep`, `Waves`, `Stockpile`, `WorkerOrders` and RNG.
  - Sim entities get `Owner(PlayerId)`.
  - One flow field per keep.
- **Waves:** waves loop over players, and mobs carry `WaveOf(PlayerId)`. When a player is eliminated, their mobs retarget the nearest keep.
- **Combat:** a generic `Faction` replaces `Hostile`.
  - Wave mobs are hostile to everyone; soldiers and turrets are hostile to other players.
  - A generic `MeleeAttacker`.
  - Soldiers reuse the dig logic to break other players' blocks.
- **Trading:** escrowed `OfferTrade`, `AcceptTrade` and `CancelTrade`, swapped atomically, with expiry.
- **Win/lose:** a player is eliminated when their keep falls; the last keep standing wins. Optional co-op: survive N waves.
- **Spawn placement:**
  - Keeps sit at symmetric positions; `flat_area` becomes a list.
  - Each player's waves come from the outward arc of their quadrant.
- **Fog of war:** none in v1. Lockstep clients have full state anyway.

## 6. Map and performance

- **Map size:** 4 players at `half_chunks: 8` gives 512×512 (768 chunks). Every client holds all sim chunks; streaming applies only to meshing and LOD.
- **Flow fields:** 4 fields over 262k columns are the bottleneck. Limit each to its owner's quadrant plus a margin.
- **Enemies:** wave 20 means 4 × 84 = 336 mobs. Budget ≤ 8 ms per tick in WASM, with a benchmark test.

## 7. Roadmap

0. **Determinism hardening, no networking.** Done when a scripted 10-minute command log gives identical hash streams natively, in wasm (node/wasmtime), and in Chrome and Firefox (in CI).
   - **Status (0.2.0): done except running it in more places.** The 10-minute check
     (`determinism::run_check`) compares against the committed golden stream
     (`crates/game/src/golden_hashes.txt`) in three places: the native test
     (`cargo tg determinism`), the headless binary
     (`cargo run -p vs-game --bin hashcheck`, exit code 1 on a desync), and the browser
     (`?mode=hashcheck`, prints PASS/FAIL). Verified in Chromium (wasm32).
   - **Still to run:** Firefox (not installed on the dev machine), and wasmtime/node via
     `cargo build --target wasm32-wasip1 --bin hashcheck` (needs that target and a runtime).
     There is no CI yet; when it exists, run the binary and the browser page there.
   - **Instead of the `game-sim` crate split:** `vs-render`'s wgpu backend is now an optional
     `gpu` feature, so `vs-game` (and anything built on it, like the server) builds without a GPU
     stack. Split the crate later only if the presentation code gets in the server's way.
1. **Two browser tabs in lockstep on a local server,** sharing one colony. Done when 30 minutes run without desync and a throttled tab doesn't stall the other.
   - **Status (0.3.0): working.** `crates/net-protocol` (messages + the client `Lockstep`
     driver), `crates/server` (`vs-server`: lobby, 66 ms turn clock, hash comparison, optional
     static files with COOP/COEP), and the browser client (`?mode=mp[&server=ws://…]`, or
     Multiplayer on the main menu). JSON messages for now.
   - **Tested:** `cargo test -p vs-server` runs a real server with two headless clients over
     WebSockets: a minute of game time with orders, identical hash streams, no desync; and a
     client that stalls for 1.5 s doesn't slow the other, then catches up in step. In Chromium,
     two tabs joined, ran turns at the same pace and agreed on every hash.
   - **Soak:** two Chromium tabs ran 31 minutes of wall-clock time (23,500 turns, 26 minutes of
     game time: Windows timer resolution stretches the 66 ms clock) with every one of ~1,560
     hash comparisons agreeing. Nobody gave orders and the keep was undefended, so the colony
     may have fallen at the first wave and the rest been a paused game; the native tests cover
     orders and combat. A soak with players actively playing is still worth doing.
   - **Not yet:** Firefox. Late join and reconnect need snapshots
     (phase 3); for now a game starts when `--players` have joined and refuses newcomers.
   - Background tabs: frames stop, so a timer keeps pumping turns whenever frames have stopped
     for 250 ms (checking frame times, not `document.hidden`, which some embedded views get
     wrong).
2. **Per-player state.** Players, keeps, waves and flow fields, ownership checks, multi-keep worldgen. Done when 4 bot clients survive independent waves.
   - **Step 1 (refactor, done):** `PlayerId`, `Owner` on units, buildings, stores, demands and vehicles, `PerPlayer<T>` for each player's keep, stock, jobs, orders, stats and upgrades; commands carry their player and are checked for ownership. One-player games unchanged (golden hashes identical).
   - **Step 2 (done, 0.7.0):** a keep per player round a ring (`world::keep_sites`: evenly spaced, nudged to dry, level ground), every flattened keep site respected by terrain, lakes, mesas, ores, trees and markets; the map grows with the players (`WorldSettings::for_players`: 1152 blocks up to 2, 1280 for 3-4, 1408 for 5-8). The server numbers players 0, 1, … and sends the scaled world; each client plays as its number (`build_app_as`) and turns run each command for its sender. Saves hold every player (`other_players`, `owner` on entities). Single-player worlds and saves are unchanged; a four-player world has a pinned fingerprint.
   - **Step 3 (done):** waves per player (`PerPlayer<Waves>`, enemies carry `WaveOf`), each player's waves spawning on an arc beyond their keep (`enemy::spawn_points`). One flow field leads to the nearest standing keep (cheaper than a field per keep: one graph snapshot, one rebuild); when a keep falls its goals drop out and its attackers go on to the next nearest. A player is out when their keep falls (their waves stop). `GameConfig.mode`: `Survival` (alone), `LastKeepStanding`, `Coop { waves }`; `vs-server --mode last-keep|coop:N|survival`. The end screen says "Victory!" for winners. Single player unchanged (golden hashes identical).
   - **Step 4 (done):** the HUD counts the local player's workers, soldiers, population, houses and their own waves' enemies; only your own units can be selected; the minimap marks rival keeps and your own wave spawns. The Multiplayer menu asks how the match is won (last keep standing, co-op 10 or 20 waves); the first player to join picks (sent in their `Hello`), unless `vs-server --mode` fixed it, and every status line shows the mode. `four_bots_survive_their_own_waves_together`: four headless bot clients on a real server each build turrets and beat their own first wave, a co-op win for all, in step. Phase 2 is done.
   - The server tests run on a small map and the timing-sensitive ones one at a time (they were flaky when the machine was busy, and a two-client test assumed join order).
3. **Robustness.** Snapshot and rejoin, catch-up, desync resync. Done when snapshot → restore → continue gives identical hashes, and reconnecting mid-match works.
   - **Status (0.10.0): rejoin and desync repair work, without a shadow sim.** Each player gets a
     token at the start (kept in the tab's session storage and the browser's local storage). A
     player who drops out (closed tab, reload, lost connection: the client reconnects every 3 s
     by itself) sends `Rejoin { code, token }`; the server asks a player who stayed for a
     snapshot (a save game, `ClientMsg::Snapshot`) and sends it with the turns since to
     *everyone* (`ServerMsg::Resync`). All clients reload the same state, so they agree even
     though a save leaves out some running state (worker paths, AI timers). A desync is mended the
     same way from a player who agrees with the most others (up to three times a match).
     `ServerMsg::Presence` drives "(disconnected)" in the players panel.
   - **Tested:** room unit tests (rejoin, a provider who leaves, desync repair) and
     `a_player_who_drops_out_rejoins_and_everyone_stays_in_step` (real server, two headless
     clients, one drops at turn 200 and rejoins; identical hashes after). In Chromium a reloaded
     tab came back into its seat; the server logged the snapshot and no desync.
   - **Not yet:** joining a match that started without you (needs a new keep), resuming a saved
     match on the server, and a cost: everyone hitches for the second or two a reload takes.
4. **Soldiers and PvP.** Factions, melee, breaking blocks.
5. **Trading.** UI plus a property test that total resources are conserved.
6. **Deploy.** Lobby and room codes, VPS, TLS, metrics.

## 8. Hosting

- **Box:** one VPS (2 vCPU / 4 GB).
- **TLS and static files:** Caddy handles TLS and proxies `/ws`. Static `dist/` is served with the COOP/COEP headers and cache-busting file names.
- **Supervision:** systemd (`Restart=always`), JSON logs, a `/health` endpoint.
- **Capacity (estimates, to be measured):** the relay is negligible. Shadow sims at an assumed 2–5 ms per tick allow roughly 10–20 concurrent matches; at about 100–200 MB per match, RAM caps it near 15.
