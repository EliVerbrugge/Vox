# Voxel Siege protocol

A client connects to the server's WebSocket (`/ws`), says hello, joins a lobby, and once the
match starts asks for what it wants to see and gives **actions**. The server runs every match;
a client only shows it. Clients can be written in any language: nothing here needs our code.

- `protocol.schema.json` is the JSON Schema of every message (`ClientMsg`, what a client
  sends; `ServerMsg`, what the server sends), generated from the game's types and checked by a
  test, so it's always current. Descriptions come from the code's own comments. Generate types
  from it for your language (e.g. quicktype, json-schema-to-typescript, datamodel-code-generator).
- Messages are JSON text. Enums are a string (`"Idle"`) or an object with one key
  (`{"Working": "Dig"}`); pairs and fixed-size tuples are arrays.
- A client that says `"compress": true` in its hello gets the bigger messages (512 bytes of
  JSON and up) compressed: a binary WebSocket frame holding the message's JSON as raw DEFLATE
  (RFC 1951; in a browser, `new DecompressionStream("deflate-raw")`; anywhere zlib's inflate
  without a header). The rest still come as text. Busy turns' records shrink about tenfold.
- `../../clients/2d/` is a reference client in plain JavaScript: a page that draws the map and
  sends actions (served by the server at `/2d/`), and a headless bot (`bot.mjs`) the server's
  tests run. Start there.

## Connecting

```json
{"Hello": {"protocol": 27}}
```

`protocol` must be the server's (`vs_net_protocol::PROTOCOL`), or the server answers
`{"Refused": "…"}` and hangs up. The server then sends the open lobbies. Then:

- `"ListLobbies"`, `{"CreateLobby": {"name": "", "player": "Ann", "max_players": 2, "mode": {"Coop": {"waves": 10}}, "private": false}}`,
  `{"JoinLobby": {"code": "AB12", "player": "Bea"}}`; the server sends `{"Lobby": …}` whenever
  the lobby changes. The host sends `"StartGame"`.
- The host can pick the rules before starting: `{"LobbyRules": {"Preset": "glass cannons"}}` (the
  names are in the lobby's `rule_presets`) or `{"LobbyRules": {"Custom": {…a whole rule set…}}}`
  (`Rules` in the schema; see `../rules-plan.md`). Rules the game can't run are refused with a
  `Notice` saying what's wrong. The lobby shows everyone the rules' name (`rules`) and what
  differs from the standard ones (`rule_changes`).
- `{"Start": {"player": 0, "players": 2, "names": [...], …}}`: the match runs, you are `player`.
  Ask for the feeds you want (below).
- Answer `{"Ping": {"seq": 7, …}}` with `{"Pong": 7}`.
- `{"Rejoin": {"code": …, "token": …}}` (the token comes in `Start`) gets you back into a
  running match after dropping out: you're told `Start` again; ask for your feeds again.

(Our own 3D client also says the server's exact `"version"` in its hello: it builds the
world itself from `Start`'s config and keeps it with the blocks feed, below. Other clients
leave `version` out.)

## Coordinates

- A **tile** is `[x, z]`: one block, `x` east, `z` south. North is towards -z.
- A **height** is in blocks: the level a unit stands at.
- A **rect** is `{"min": [x, z], "max": [x, z]}`, both corners included, in any order.

## Giving actions

```json
{"Actions": [[1, {"Move": {"units": [12, 13], "to": [40, -8]}}],
             [2, {"Dig": {"area": {"min": [0, 0], "max": [3, 3]}, "floor": 10}}],
             [3, "CallWave"]]}
```

Buildings: `{"PlaceStructure": {"structure": "longhouse", "at": [12, 4]}}` places any structure
kind of the match's rules by its id (the game's own, like `"house"`, or the rules' own; the
rules, with each kind's cost and footprint, come in `Start`'s config).

Each action goes with a sequence number the client picks (0: no answer wanted). Actions run on
the server's next turn (every 66 ms). Values are absolute (a priority, a count of smiths), so
sending an action twice does no harm.

## Answers

After the turn they ran in, the client hears what came of its own actions:

```json
{"Answers": [{"Done": {"seq": 1}},
             {"Refused": {"seq": 2, "reason": {"code": "NotEnough", "text": "Not enough food: needs 20, have 0"}}}]}
```

`code` is for programs (`NotEnough`, `NoRoom`, `Blocked`, `Locked`, `NotFound`, `NotYours`,
`Busy`, `NothingToDo`, `Invalid`); `text` is a sentence to show the player.

## Plans

"What would this do?" without doing it:

```json
{"Plan": {"seq": 7, "action": {"BuildLine": {"kind": "Wall", "from": [10, 0], "to": [10, 6], "height": 2, "material": null}}}}
```

```json
{"Planned": {"seq": 7, "plan": {"cells": [[10, 31, 0], [10, 32, 0], …], "cost": [["Stone", 14]], "problem": null}}}
```

`cells` are the cells it would build, dig or fill (`[x, y, z]`; for felling trees, each tree's
foot). `problem` is the refusal the action would get now (`null`: it would be done). Actions that
place or change nothing plan only their cost.

## The world as tiles

Every column of the map is a **tile**. Ask for them once the match has started:

```json
{"Watch": "Tiles"}
```

The server answers with the whole map, then sends the tiles that changed after each turn that
changed any (`{"Unwatch": "Tiles"}` stops them; after rejoining, ask again):

```json
{"Map": {"tick": 120, "origin": [-576, -576], "width": 1152, "depth": 1152, "region": 32,
         "regions": [{"at": [-576, -576], "size": [32, 32],
                      "palette": [{"height": 27, "ground": "Grass", "water": 0, "tree": false, "feature": "None", "under": null}, …],
                      "runs": [[0, 14], [1, 3], …]}, …]}}
```

```json
{"Tiles": {"tick": 124, "tiles": [{"at": [40, -8], "tile": {"height": 26, "ground": "Dirt", …}}]}}
```

- The map comes in regions of 32×32 tiles. Each lists the different tiles in it (`palette`)
  and its tiles row by row from its north-west corner (x first, then z) as runs of
  `[palette index, count]`. The default map (1152 tiles across) is about 4 MB.
- `height` is where a unit stands: the highest place in the column with room for one. A
  wall's tile is the top of the wall.
- `ground`: `Grass`, `Dirt`, `Sand`, `Gravel`, `Clay`, `Snow`, `Stone` (any rock),
  `{"Ore": "Iron"|"Gold"}`, `{"Built": material}` (walls, floors, steps), `Keep`, `Structure`
  (other parts of buildings).
- `water`: blocks of water over the ground. `tree`: a tree grows there.
- `feature`: `None`, `Door`, `{"Ladder": dir}` (the foot of a ladder up the face of the block
  that way), `Crops`.
- `under`: a second place to stand beneath the top (`height`, `headroom`, `ground`, `water`,
  `feature`): the floor under a bridge or a deck, a doorway under a wall, a tunnel, a hollow
  under an overhang.

## The game as records

```json
{"Watch": "State"}
```

The server answers with everything (`"full": true`), then, after each turn that changed
something, what changed (`{"Unwatch": "State"}` stops them; after rejoining, ask again):

```json
{"State": {"tick": 124, "full": false,
           "spawned": [{"Unit": {"id": 51, "kind": "worker", "owner": 0, "pos": [3.5, 27.0, -2.5],
                                 "hp": 20.0, "max_hp": 20.0, "state": "Idle", "carrying": null}}],
           "changed": [{"Building": {"id": 40, "kind": "House", "owner": 0,
                                     "area": {"min": [9, -1], "max": [11, 1]}, "floor": 27,
                                     "stage": {"Building": 35}, "upgraded": false, "powered": null,
                                     "store": [], "demand": []}}],
           "moved": [12, 25, 0, -3, 39, 0, 0, 40],
           "gone": [17],
           "sight_changes": {"visible": [4, -9, 5, -9], "explored": [-12, 3]},
           "player": null, "orders": null,
           "events": [{"Built": {"id": 38}}, {"Arrow": {"from": [..], "to": [..]}}]}}
```

- **Things** are `Unit`, `Building`, `Vehicle` (carts, boats, trade carts) and `Charge`, each with
  an `id`. `spawned` are new, `changed` are sent whole, `gone` are ids to forget. A unit
  whose only change is where it is comes in `moved` instead (most changes are units walking),
  packed as four numbers a unit: its id as the step from the unit before (the first from 0),
  then how far it moved since you were last told, along x, y and z, in hundredths of a block.
  Above, unit 12 moved 0.25 along x and -0.03 along z, and unit 51 0.4 along z. Positions are
  whole hundredths, so work in hundredths (`(round(x * 100) + dx) / 100`) to stay exact. A unit
  making the same step again isn't listed: keep each unit's last step, and move every unit an
  update doesn't list by it, until it's listed with another (`0, 0, 0` when it stops), comes in
  `spawned` or `changed` (it then stands until listed) or goes (`gone`, `hidden`). A `full` update lists every thing: forget any it doesn't list.
- A unit's `kind` is its kind's id in the match's rules ("worker", "soldier", "archer", "enemy",
  "enemy_archer", "brute", or a kind of the rules' own; the rules come in `Start`'s config).
  Train one with `{"Train": {"unit": "spearman", "at": null}}`.
- A unit's `state`: `Idle`, `Moving`, `{"Working": job}` (`Dig`, `Chop`, `Build`, `Construct`,
  `Harvest`, `Supply`, `Smith`, `Bring`), `Fetching`, `Carrying`, `Fighting`, `Sheltered`.
  Enemies and neutrals (the rules' camps and roamers) have no `owner`.
- A building's `stage`: `Blueprint` (goods on their way: `demand`), `{"Building": percent}`,
  `Done`, `Ruin`, `Demolishing`.
- `player` is your own state (stock, population, keep, wave, research, offers, over and won,
  power supply and demand, workers no job has) and `orders` your job panel (each order's
  priority, workers, limit, jobs done of total, jobs being worked on, where its work is),
  each sent when it changed.
- `events`: `Arrow`, `Poof` (with its `color`, RGBA 0-255), `WaveStarted`, `Built`,
  `Destroyed`, `GameOver`.
- `shots`: every shot in flight the player sees (`at`, and the `blast` radius when it lands; 0
  hits one target), sent when that changed (`[]`: none any more).
- Positions are `[x, y, z]` with `y` the height, rounded to hundredths; health to tenths.

## The world as blocks

For a client that builds the world itself from `Start`'s config (world generation is part of
the game: it needs the server's exact `version` in its hello, or the server answers with a
`Notice`):

```json
{"Watch": "Blocks"}
```

The server answers with every block changed since the world was generated, where the player
sees (`"full": true`), then, after each turn that changed any they see, those
(`{"Unwatch": "Blocks"}` stops them; after rejoining, ask again):

```json
{"Blocks": {"tick": 124, "full": false, "set": [[40, 26, -8, 0], [40, 25, -8, 3]]}}
```

Each is `[x, y, z, block]`, the block numbered as the game's block registry numbers them (`0`
is air).

## Drawing the map

The map is a lattice of cells (`Map`'s `lattice`): today `"square8"`, square cells `[x, z]`
each next to the eight round it (`steps`, in the order the game walks them). Units move on it
that way whatever a client draws. How a client draws it is its own choice; three shapes are
defined so that every client puts every cell and unit in the same place (`vs_core::lattice` in
Rust, `../../clients/2d/layout.js` in JavaScript, checked against each other by a test):

- **Squares**: cell `[x, z]` is the unit square from `(x, z)` to `(x + 1, z + 1)`.
- **Octagons**: the same squares with their corners cut back by `(1 − 1/(1 + √2)) / 2` ≈ 0.2929,
  and a small square (a diamond) filling each corner gap (the gap at a cell's south-east corner
  belongs to that cell). Side neighbours share an edge, diagonal ones meet across a gap: it
  shows eight-way movement as it is.
- **Hexagons**: pointy-topped, one block across, odd rows (`z` odd) shifted half a cell east,
  rows `√3/2` apart: cell `[x, z]`'s middle is at `(x + 0.5 + shift(z), (z + 0.5)·√3/2)`. A
  hexagon shows six neighbours; the game's diagonal steps to the other two cross a corner.
  Positions (units) map with the shift blended linearly between row middles, so a unit moving
  across rows glides; `fromPlane` undoes it, and `cellAt` finds the hexagon under a point.

The 2D reference client switches between them (`?shape=hex`, or the picker by its tools).

## Fog of war

Each player sees what their units, buildings and keep see (and their allies'; a unit's or
structure's sight is in the rules). The feeds tell them only that:

- The first `Map` holds the tiles the player has seen; the rest are `null` in the palette.
  `Tiles` come only for tiles in sight, and for a tile that has just come into sight if the
  player hasn't seen it before or it changed while out of their sight (as it is now), as
  blocks do. A tile out of sight stays, for the player, as it was when last seen. When most of
  the map comes into sight at once (a player whose game is over sees everything), a whole
  `Map` comes instead of the `Tiles`: apply it as the first one.
- The first `State` lists only what the player sees, with their whole view (`sight`: runs of
  `[0 unseen | 1 explored | 2 visible, count]`); later ones carry `sight_changes`: the tiles
  that are now `visible`, `explored` or `unseen`, each list `[x, z, x, z, …]`. A thing
  leaving sight comes in `hidden` (keep a ghost of a building where it was last seen), one
  that's gone in `gone`. Events come only where the player can see them. A later `State`
  can carry `sight` too, instead of a very long `sight_changes` (the whole map coming into
  sight when a player's game is over): replace the view with it.
- A player whose game is over sees everything.
- In survival and co-op matches everyone is on one side, so everyone sees what anyone sees.

- `Blocks` come only for blocks in sight; a block that changed out of sight comes once its
  column comes into sight (as it is then).
