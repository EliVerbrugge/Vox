# Game protocol plan

Goal: the server speaks a documented protocol, and any client can render it however it likes.
Our 3D WebGPU client is one client. A 2D canvas client, a terminal client or a bot are others.
Nothing in the protocol assumes voxels, meshes or a camera.

## 1. Where we are

- **Server-run matches are already the default.** `vs-server` simulates each match and streams
  `replica::Frame`s (lockstep needed `--lockstep`, now removed). So the server is already
  authoritative.
- **The state stream is not a protocol.** A frame is postcard-encoded Rust structs:
  - bevy components (`CharacterBody`, `Worker`, `Building` with its full block list), whole
    resources (`PerPlayer<Jobs>`, which can be thousands of jobs), and raw voxel edits;
  - the only way to read it is to link `vs-sim` and build a mirror `App`.
- **Commands are close to a protocol.** `PlayerCommand` is already the only way intent reaches the
  simulation, and units are named by `NetId`. But:
  - several commands are UI gestures (`ShiftOrder { delta }`, `CapOrder { delta }`,
    `AdjustSmiths { delta }`);
  - several are the same action split by where it happens (`TrainWorker`/`TrainAt`,
    `RecruitSoldier`/`RecruitAt`/`RecruitArcher`, `BuildWall`/`BuildDoor`/`BuildBridge`/…);
  - and a refused command fails silently.
- **Clients plan locally.** Our client runs the simulation's `Planner` on its mirror world to show a
  blueprint and its cost before you confirm. A client without the simulation can't.
- **Navigation is a layered 3D graph.** Every standable surface is a node (several per column:
  ground, wall top, bridge deck, tunnel floor, ladder rungs in the air). Step cost is
  `length + 0.25·|Δy|`, ×4 in water, plus 12 per block dug through for enemies.

## 2. Shape of the protocol

Three channels over the one WebSocket:

| Channel | Direction | What |
|---|---|---|
| Session | both | hello, lobby, chat, start pick, presence (today's `ClientMsg`/`ServerMsg` lobby part, unchanged) |
| Actions | client → server | what the player wants (§3), each with a client sequence number |
| State | server → client | the world as tiles, typed entities, player state, events (§4) |

Rules:

- **The server is authoritative.** Clients never simulate. Lockstep is retired (step 0).
- **Actions use absolute values, not deltas** (set priority to 3, not "raise by 1"), so a resent
  or late action can't double-apply.
- **Every action gets an answer:** `Done { seq }` or `Refused { seq, reason }`, where `reason` is a
  short code plus English text (`not_enough { resource, need, have }`, `no_room`, `too_close_to_keep`,
  `locked`, `unreachable`, `not_yours`). Today these are silent.
- **Planning is a query.** `Plan { seq, action }` returns what the action would do without doing it
  (the tiles it touches, its cost, its problems), so any client can preview a wall or a bridge.
- **Coordinates:**
  - a **tile** is `[x, z]` (integers, one block);
  - **height** is in blocks;
  - entity positions are `[x, y, z]` floats with `y` the height (a 2D client ignores `y` or
    shades by it).
  - Directions are `N|E|S|W`.
- **Encoding:** one schema, two encodings, both always available: JSON (development, simple
  clients) and MessagePack (production; every language has it). The client picks one in `Hello`. The schema is generated from the Rust types and published
  as JSON Schema, so another client never needs our crates. The protocol number in `Hello` goes up
  whenever the schema changes.
- **Ids:** units, buildings, vehicles, charges and trade offers are `NetId`s. Orders keep their
  `u32` ids. Players are `0..8`.
- **No client trust measures for now.** The protocol version in `Hello` is the only check. The
  server already validates every action against the simulation (ownership, cost, placement), and
  fog of war (§4) keeps hidden state off the wire. Client ids and rate limits can come later.

## 3. Actions (client → server)

Grouped from the 46 `PlayerCommand`s we have, down to 32. All carry `seq`.

### Units

| Action | Fields | Replaces |
|---|---|---|
| `Move` | `units: [id], to: tile` | `MoveUnits` |
| `Defend` | `units: [id], at: tile` | `DefendSpot` |
| `Shelter` | `on: bool` (every worker into the keep, or back out) | `SetRecall` |
| `Train` | `unit: worker\|soldier\|archer, at: id?` (keep if absent) | `TrainWorker`, `TrainAt`, `RecruitSoldier`, `RecruitAt`, `RecruitArcher` |
| `BuildVehicle` | `at: id` (cart at a depot, boat at a dock) | same |

### Buildings

| Action | Fields | Replaces |
|---|---|---|
| `Place` | `kind, tiles: [tile]` (one order; one tile for a big building) | `PlaceBuilding`, `PlaceMany` |
| `Upgrade` | `target: keep \| id` | `UpgradeKeep`, `UpgradeBuilding` |
| `Destroy` | `id` (finished: workers take it down for 75%; blueprint: cancelled and refunded) | `DestroyBuilding` |
| `Relocate` | `id, to: tile` (1×1 buildings) | `MoveBuilding` |
| `Repair` | `id` | `RepairBuilding` |
| `Rebuild` | `id` (a ruin) | `RebuildBuilding` |

### Changing the world (`world_edits`)

| Action | Fields | Replaces |
|---|---|---|
| `Dig` | `area: rect, floor: height` | `DigArea` |
| `Level` | `area: rect, height` | `LevelArea` |
| `Chop` | `area: rect` | `Designate { Chop }` |
| `Deconstruct` | `area: rect` (player-built blocks) | `Designate { Deconstruct }` |
| `BuildLine` | `kind: wall\|door\|stairs\|bridge\|tunnel\|shaped(shape), from: tile, to: tile, height?, material?` | `BuildWall`, `BuildShaped`, `BuildDoor`, `BuildStairs`, `BuildBridge`, `BuildTunnel` |
| `Ladder` | `at: tile, facing: dir` (from the floor up the face) | `BuildLadder` |
| `Cancel` | `area: rect` (designations and blueprints) | `Cancel` |
| `PlaceCharge` | `at: tile, height, facing: dir` | `PlaceCharge` |
| `Detonate` | — | same |

### Orders (the job board)

| Action | Fields | Replaces |
|---|---|---|
| `SetOrder` | `order, priority?: rank, workers?: n, max?: n\|none` | `ShiftOrder`, `CapOrder`, `StaffOrder`, `AssignWorkers` |
| `CancelOrder` | `order` | same |

### Economy

| Action | Fields | Replaces |
|---|---|---|
| `Gift` | `to: player, resource, amount` | same |
| `Offer` | `to: player, give: [resource, n], want: [resource, n]` | `OfferTrade` |
| `Answer` | `offer, accept: bool` (accept, decline, or withdraw your own) | `AcceptTrade`, `WithdrawTrade` |
| `Market` | `post: id, resource, buy: bool` | `Trade` |
| `TradeCart` | `post: id, market: index` | `SendTradeCart` |
| `Research` | `workshop: id, upgrade` | same |
| `SetSmiths` | `building: id, count` | `AdjustSmiths` |
| `SetRoute` | `from: id, to: id?` | same |
| `SetRouteCap` | `from: id, resource, cap` | same |

### Match

| Action | Fields | Replaces |
|---|---|---|
| `CallWave` | — | same |

The server translates each action into today's `PlayerCommand`, so the simulation doesn't change
for this part. It does need to return a reason instead of quietly returning, which means every
command handler goes from `fn(..)` to `fn(..) -> Result<(), Refusal>`.

## 4. State (server → client)

### The world as tiles

The map is a grid of tiles. That's all a 2D client needs, and the 3D client builds on it.

```
Tile {
  height: i16          // standing level (top of the solid ground)
  ground: grass|dirt|stone|sand|ore(iron|gold)|built(material)|water
  water: u8            // depth (0: dry)
  tree: bool
  feature: none|wall|door|stairs(dir)|ladder(dir)|bridge|keep|building(id)
  under?: Passage      // a second level beneath, see §5 (tunnel, doorway, under a bridge)
  owner?: player       // built by
}
```

- `Map { width, depth, origin, tiles }` comes once at the start, in regions of 32×32 (compressed),
  and again on rejoin.
- `Tiles [{ tile, Tile }]` sends the changed tiles each tick.
- **Detail (opt-in):** a 3D client subscribes to `Blocks`, which are today's voxel edits plus chunk
  data, for the shape of battlements, arches and windows. A 2D client never asks for them.

### Entities

Typed records. No ECS components on the wire.

```
Unit     { id, kind: worker|soldier|archer|enemy(kind), owner?, pos, facing, hp, max_hp,
           state: idle|moving|working(job kind)|carrying|fighting|climbing|swimming|sheltered,
           carrying?: [resource, n], target?: id|tile }
Building { id, kind, owner, area: rect, height, level, stage: blueprint|supplied|building(%)|done|ruin|demolishing(%),
           hp, max_hp, powered?, store?: {resource: n}, demand?: {resource: n} }
Vehicle  { id, kind: cart|boat|trader, owner?, pos, cargo }
Charge   { id, owner, tile, height }
```

- `Spawned [entity]`, `Changed [{ id, fields that changed }]`, `Gone [id]`.
- Sent for every tick that changed something, stamped with the tick. Clients interpolate
  positions.
- Later, `View { rect }` limits unit updates to what a client looks at (big maps, many enemies).

### Player state

`Player { stock, population: [n, cap], power: [used, made], keep_level, next_upgrade, wave:
{ number, phase, seconds_left }, research, routes, offers }`, sent when it changes.

`Orders [{ order, label, priority, workers, max, done, total, waiting_for? }]` is a summary per
order instead of the whole job board. It's what the job panel shows, and it's a few hundred bytes
instead of the megabytes a big dig order costs today (the `BIG_BOARD` workaround in `replica.rs`).
A client that wants the individual jobs (markers on the map) subscribes to `Jobs { order }`.

### Fog of war

A choice of the host's (`LobbySettings.fog`; in single player, the game setup screen's), off
unless asked for (since 0.21.0). Without it every player's sight is the whole map, `visible`
from the start. With it:

Each player sees what their units and buildings see. The server filters the state stream per
player, so hidden state never reaches a client (a modified client can't reveal it).

- **Sight:** every unit and building has a sight radius in tiles (workers 8, soldiers 10,
  archers 12, turrets their range, the keep 16; to be tuned). Allies (same team) share sight.
- **Visibility grid:** per player, each tile is `unseen`, `explored` (seen before) or `visible`
  (seen now). It's recomputed from sight sources a few times a second (every 10 ticks), not every
  tick, and only around sources that moved a tile.
- **What each client gets:**
  - `Tiles` only for `visible` tiles. `explored` tiles keep what the client last saw (a rival's
    wall knocked down out of sight stays standing on your map until you look again).
  - `Spawned`/`Changed`/`Gone` only for entities on visible tiles. An entity leaving sight is sent
    as `Hidden [id]`, not `Gone`, so clients can keep a "last seen" ghost of buildings.
  - `Map` at the start holds the player's explored tiles only (their start area). The rest is
    `unseen`: the client knows the map size and nothing else.
  - `Vision [{ tile, state }]` sends changes to the player's visibility grid, so clients can shade
    the fog.
  - Events only when they happen on a visible tile (arrows, blasts) or concern the player
    (`under_attack`, `refused`).
- **Actions can still name what's out of sight** (move to an unseen tile, dig there). Ids a player
  has never seen are refused as `not_visible`.
- **Simulation:** visibility is computed by the simulation (deterministic, from positions), but
  in this first version no gameplay reads it. Enemies and turrets act as they do now. A later
  version could make turrets need sight.
- **Single player** can have fog too, against its waves: enemies appear as they come into sight.
- **Spectators and the end of a match** see everything.

### Events

`Event { tick, kind }`, where `kind` is one of:

- `arrow { from, to }`, `blast { at, radius }`, `poof { at }` (what `Effects` sends today);
- `wave_started`, `under_attack { at }`, `built { id }`, `destroyed { id }`, `refused { seq, … }`,
  `game_over { winner }`.

## 5. Navigation: elevation as tile cost

The nav graph becomes the tile grid from §4, so it is the same thing the protocol sends. A 2D client
sees the same costs the units use: it can show the route a move order takes, and why a wall
works.

### Costs

Moving from tile `a` to a neighbour `b` (diagonals only on the flat, as today):

```
cost = length × ground(b) + climb(Δh)        Δh = b.height − a.height
ground: 1 (dry), 4 (water)
climb:  Δh = +1 → +0.25          (step up; needs headroom, as today)
        Δh = −1..−3 → +0.25·|Δh| (drop down)
        Δh ≥ +2 → no edge        (a cliff or a wall), except
                  out of water up to +2, a ladder (1.5 per block), stairs (steps of 1 anyway)
        Δh < −3 → no edge
enemies: Δh ≥ +2 through a wall → 12 per block above one (dig/break), as `DIG_COST_PER_BLOCK`
doors:  friendly units pass; to enemies a door is a wall
```

These are today's numbers, so units choose the same routes on open ground.

**Walls fall out of the model.** A wall tile's height is the top of the wall, so walking into it
is a climb of the wall's height, which has no edge. Soldiers and archers on a wall walk along its
top tiles, reached by stairs or a ladder.

### The one problem: two levels in one place

One height per tile can't say "a tunnel under the river", "a boat under the bridge" or "a doorway
under a wall top". We use all three. So a tile may have **one passage beneath it** (`under` in §4):
its own height and headroom, joined to its neighbours by the same rules.

| Place | Tile (top) | `under` |
|---|---|---|
| Tunnel under a river | the river (water, depth) | tunnel floor |
| Bridge over a river | deck height | the water, for boats and swimmers |
| Doorway in a wall | wall top | the doorway |
| Inside the keep | roof | the floor inside |

That covers everything we build. Today's graph allows any number of levels per column. That
happens only with stacked player structures (a bridge over a tunnel over a cave), and the planner
can refuse those.

### Why it pays

- **Node id = tile index** (plus a small table of passages). Flat arrays, no per-column node
  lists, no renumbering splices.
- **An edit changes one tile's height**, not a column of surfaces. Repairing a flow field stays
  local and gets simpler.
- **Path searches cover fewer nodes:** no ladder rungs in the air, no separate surfaces on every
  wall course. Pathfinding has been the server's main CPU cost (worker AI path searches in the
  6-player profile, failed searches in the stutter logs). This needs measuring before and after
  (`scripts/profile-server.sh`, `water::crossing_sweep`).
- **The protocol and the nav agree** by construction.

### What doesn't change

- **The world stays voxels in the simulation.** Digging, building, water, collisions and
  `physics::walk` all stay. The tile grid is derived from the voxels (`voxel-adapters`, like the
  graph today) and updated on each edit.
- **`vs-nav` stays generic.** The tile grid is another `NavGraph` (a `TileNavGraph` in
  `voxel-adapters`), so the two can be swapped and benchmarked side by side before the old one
  goes.

This one **changes behaviour**: new golden hashes, and the tunnel, bridge, ladder and wall tests
have to pass on it. Saves are unaffected (the graph is rebuilt on load).

## 6. Steps

Each step is shippable on its own.

0. **Retire lockstep (done).** Remove `--lockstep`, the room's turn clock and command relay
   (`ServerMsg::Turn`), the client's turn driver, `ClientMsg::Hash`/`Snapshot`, desync detection
   and the page's lockstep path. Server-run matches stay as they are. Determinism stays required
   (replays, saves, `?mode=hashcheck`, `cargo tg determinism`). The protocol number goes up.
1. **Refusals (done).** Command handlers return `Result<(), Refusal>` (`vs_sim::commands`:
   a `RefusalCode` and a sentence). Commands carry a sequence number; answers are recorded in
   `CommandAnswers`, and the server sends each player theirs (`ServerMsg::Answers`, protocol 16).
   Our client toasts the reason. (Behaviour unchanged, hashes unchanged.)
2. **Actions (done).** `vs_sim::actions`: `Action`, each becoming one `PlayerCommand` (two new
   absolute commands, `SetOrder` and `SetSmiths`), and `plan()` behind `ClientMsg::Plan` /
   `ServerMsg::Planned`. Our client's controls give actions (`ActionQueue`). The JSON Schema is
   `docs/protocol/actions.schema.json` (generated, checked by a test; since 4b `protocol.schema.json`), with a guide in
   `docs/protocol/README.md`. Protocol 17. (In `vs-sim` rather than a crate of its own: the actions
   name the game's own kinds, so a separate crate would depend on the simulation anyway.)
3. **Tile view (done).** `vs_sim::tiles`: a `TileMap` resource derived from the voxels, built
   the first time someone reads it and kept up to date from then on (the voxel world logs the
   columns edited, so it doesn't matter which systems edit when). A client asks for it with
   `ClientMsg::Watch(Feed::Tiles)`: `ServerMsg::Map` (regions of 32×32, a palette and runs
   each; about 4 MB of JSON for the default map), then `ServerMsg::Tiles` after each turn that
   changed some. In the JSON Schema. Protocol 18. As built: no `owner` on tiles (blocks don't
   record who built them; buildings will carry their owner in step 4), and no
   `wall`/`stairs`/`bridge`/`building` features (a client sees those from `ground: Built`, the
   heights and `under`); features are `door`, `ladder(dir)` and `crops`. Tree trunks aren't
   ground: a tree's tile is the ground it grows from (the walking graph still stands on trunk
   tops; tiles and graph agree everywhere else, checked by a test).
4. **Typed state (done, as a feed).** `vs_sim::view`: records for units, buildings,
   vehicles and charges, the player's state, job panel summaries and events, as a feed a client
   watches (`ClientMsg::Watch(Feed::State)`: a full `ServerMsg::State`, then one per turn with
   what changed). Updates are per player (the player state and job panel; with fog of war the
   entities too). In the JSON Schema. Protocol 19. As built:
   - **`replica::Frame` stayed on the wire** for our 3D client, which mirrored the simulation
     from it, until steps 8d and 8e moved it onto the feeds.
   - Changed things are sent whole, not field by field (records are small; simpler clients).
   - The keep is in the player's state, not a `Building` (it isn't one in the simulation).
   - No `facing` or `target` on units yet, no `Blast`/`UnderAttack` events (the simulation
     has no such events yet), no routes in the player state. `refused` stays in `Answers`.
4b. **Clients in any language (done).** The JSON Schema covers every message
   (`docs/protocol/protocol.schema.json`: `ClientMsg` and `ServerMsg`, lobby included). Binary
   frames go only to clients that ask in their hello (`"frames": true`, ours), and only those
   must match the server's exact build version; any other client needs just the protocol
   number. The 2D reference client (step 6, early) is plain JavaScript in `clients/2d/`,
   served at `/2d/`: it draws the map from the tiles and the things from the records, and
   selects, moves, digs, places houses and trains. Its headless bot (`bot.mjs`) plays a match
   in the server's tests when Node is installed. Protocol 20.
5. **Tile navigation (done).** `TileNavGraph` in `vs_voxel_adapters::tile_nav` replaces the
   layered graph for navigation; same API, so `Navigation` switched by changing a type. Each
   column has two fixed node slots (its top and one place beneath), so node ids never move; an
   edit rewrites its column in place. Ladders are not nodes: a ladder is an edge from its foot
   onto the ledges beside it, costing 1.5 per block climbed plus 1.25 to step off. Builders put
   up a ladder from its foot, however tall. Everything else costs the same as before, and the
   golden hashes did not change. Measured on the default map (tiles against layers): building
   both graphs 142 ms against 112 ms (made from the layered scan), a full enemy flow field
   235 ms against 270 ms, 200 path searches the same (164 ms); 2,142 fewer places reachable
   (0.18% of columns, under natural arches, had a third level, now dropped). The layered graph
   stays for building the tiles and for comparison (`perf::tiles_against_layers`).
6. **A 2D reference client (started in 4b).** A small canvas page that draws tiles by height and ground, and units
   as dots, and sends actions. It proves nothing depends on our renderer, and makes a good
   debugging view of the server.
7. **Fog of war (done, for the feeds).** `vs_sim::vision`: each player's grid of unseen,
   explored and visible tiles, from their (and their allies') units, buildings and keep, each
   with a sight in the rules (defaults as §4), worked out every 10 ticks once anyone watches.
   The state feed is filtered per player (`hidden` for things leaving sight, the player's
   `sight` and `sight_changes`, events only where seen) and so are the tiles (`null` for unseen
   tiles in the first map; changes only in sight, plus tiles coming into sight). A player whose
   game is over sees everything. The 2D client draws the fog and keeps ghosts of buildings. As
   built: actions naming unseen ids aren't refused yet (every action's ids are the player's
   own things, which they always see). Our client's frames and single player came under fog
   with steps 8b and 8c.
8. **Single player through the same protocol.** The browser's simulation worker already plays
   "server" to the page. Make it speak the protocol too, so single player and multiplayer are one
   client path. In parts:
   - **8a. The match, shared (done).** `MatchSim` (the game run for its players: frames,
     answers, plans, the feeds with fog) moved from `vs-server` to `vs_net_protocol::host`.
     Single player in the worker is a `LocalMatch`: the same match with one player, given
     `ClientMsg`s and giving `ServerMsg`s like the server (actions answered as `Answers`, `Plan`
     answered, both feeds watchable). Multiplayer's actions now go straight from the worker to
     the server. Frames reach the page encoded, as the server sends them (single player's are
     passed on as they are, without decoding them). As built: the worker runs as many ticks as real time asks
     for in one run (the server: two a turn); pause, save, load and the development aids stay
     single player's own (they aren't in the protocol); the page's own fallback (`?worker=0`)
     still runs the game directly.
   - **8b. Fog for our client (done).** Each player's frames carry their sight (all of it
     first, then the changes; a big change, like the whole map at the end, whole), which the
     mirror keeps as `vision::Fog`. The 3D client lays it over the world as the renderer's
     ground mask (`vs_render::GroundMask`, a texture sampled where the world is shaded):
     unseen ground under drifting mist, explored ground faded, with soft edges that ease. The minimap too. In
     multiplayer the worker passes the sight on from its own mirror. As built: the page's own
     fallback (`?worker=0`) has no fog; the status line counts the enemies in sight.
   - **8c. Frames filtered per player (done).** `Replicator::capture_players` encodes every
     entity once, then makes each player's frame from what they see, by the feeds' rules
     (theirs and their allies' always; other units on a tile in sight, buildings when any of
     their area is). Things leaving sight go as despawned (out of the mirror; the blocks of a
     building stay as last seen); blocks changed out of sight are held back per column and
     sent, as they are then, when it comes into sight; projectiles and effects only where
     seen; other players' stockpiles, job boards, orders and turret upgrades blank. The server
     sends each player theirs; joining resets theirs (`restart_player`). Sight is now worked
     out for every match (about 0.1 ms a turn for four players; filtering the four frames
     about 0.25 ms). Protocol 25. As built: a rejoining player still starts from a save of the
     whole game, and block damage (`BlockDamage`) isn't filtered.
   - **8d. Our client on the records (done).** Drawing, controls, the HUD panels, the
     building card, the tech tree, the minimap and the game-over summary read the feeds'
     records (`vs_game::records::Records`) instead of mirrored components. The page watches
     `State` in single player (from its `LocalMatch`, through the worker) and in multiplayer
     (from the server); with `?worker=0` the page works its records out itself
     (`vs_game::feed`). Shared algorithms that need simulation types (the planner, job
     reservations) get them built from the records (`vs_game::known`). For that the records
     gained what drawing and the panels need: unit effects and guard posts; building stores,
     plans, growth, turret heads and guns, smiths, ferry routes; cart heading and posts; charge
     fuses; the player's recall, trades and stats; every player's summary (`players`, sent when
     it changes) and the job sites (`jobs`, `jobs_done`). All optional, protocol unchanged.
     Records grew from 7.5 to 9.1 KB of JSON per turn for the busiest of four players
     (`siege --profile`).
     **Frames now carry only the world**: block edits, projectiles, effects and the player's
     sight, no entity records and no resources. Measured with `perf::replication_cost`: a wave
     with chopping went from 2.7 KB a tick to under 0.05 KB, a 50 000-job dig order from
     19.5 KB, capture from 0.04 ms to under 0.01 ms.
   - **8e. Off the frames (done).** `replica::Frame`, the `Replicator`, `ServerMsg::Frame`,
     `ServerMsg::Resync` and the hello's `frames` flag are gone: every client, ours included,
     hears of the match only through the documented feeds (protocol 26). What frames still
     carried went into them:
     - **Blocks**: a new feed (`Feed::Blocks`, `view::Blocks`): every block changed since the
       world was generated, where the player sees, then each turn's (`[x, y, z, block]`); a
       block changed out of sight is told once its column comes into sight. Only for a client
       that builds the world from the config itself: it must say the server's `version` in
       its hello (others get a `Notice`).
     - **Shots** in flight: `State.shots`, sent when they change. Effects were already the
       records' `Arrow`/`Poof` events (`Poof` gained its colour); sight was already `sight` /
       `sight_changes`.
     - **Rejoining** gets `Start` again: the client builds the world from the config and
       watches its feeds again, which start with everything as it is. The whole-game save a
       rejoining player used to get (which held what fog hides) is gone.
     The page takes both feeds through `vs_game::feed::{take_state, take_blocks}`; in
     multiplayer the worker keeps its copy of the world from the blocks feed to mesh it.
     Measured (`perf::network_sizes`, the scripted session): 23.4 KB/s of JSON for a player,
     1.6 KB a turn on average, 12.3 KB at most; `cargo bot smoke --profile`: blocks 0.03 KB a
     turn on average, 2.7 KB at most. Found on the way, not fixed: with a 50 000-job order the
     records' job sites cost 3.3 ms and 21.5 KB a tick (`perf::replication_cost`): they are
     built whole every update.
     Single player still hands the page a snapshot of the whole world at the start
     (`WorldSnapshot`, worker to page, not the protocol), and the worker meshes the game's
     own world, so fog doesn't hide blocks there.
   - **8f. Smaller feeds (done).** Measured on the horde (`cargo bot horde --profile`, which
     now breaks the records down by field): units sent whole every turn they moved were 77% of
     the bytes, sight changes 19.5%. Protocol 27:
     - `State.moved`: a unit that only moved goes as `[id, [x, y, z]]` (about 27 bytes, not
       160). 94% of unit changes were that.
     - `sight_changes` is three lists of `[x, z, …]` (`visible`, `explored`, `unseen`): about
       a quarter of the size.
     - `"compress": true` in the hello: messages of 512 bytes and up come as binary frames of
       raw-DEFLATE JSON (level 6: 10× on busy records, 0.8 ms per 100 KB); our 3D client and
       the bot ask, the 2D client doesn't.
     Records over the horde's 248 s, every player's: 658 MB → 166 MB of JSON; the biggest
     player's mean a turn 26.5 KB → 6.8 KB.

9. **The lattice and its shapes (done).** `vs_core::lattice` is the one definition of the map's
   cells and neighbours (`Lattice::SQUARE8`, which navigation takes its steps from, in the same
   order: routes and the golden hashes are unchanged), and of three ways to draw it: squares,
   octagons (with corner gaps: eight-way adjacency as it is) and offset hexagons (six drawn
   neighbours; the diagonal steps cross a corner). `Map` names the lattice (protocol 24); the
   layouts are specified in `docs/protocol/README.md` and implemented in Rust and in
   `clients/2d/layout.js`, checked against each other. The 2D client draws any of the three.
   Presentation only: hex matches that move on six neighbours would be a gameplay change, for
   which this module is the place to add a `HEX6` lattice.

## 7. Decisions

- **Lockstep is retired** (step 0). Every multiplayer match runs on the server.
- **One passage beneath a tile.** Stacking more is refused by the planner.
- **Fog of war**, filtered per player on the server (§4).
- **JSON and MessagePack**, the client's choice.
- **No client trust measures for now** beyond the protocol version.
