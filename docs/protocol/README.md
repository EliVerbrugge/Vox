# Voxel Siege protocol: actions

A client connects to the server's WebSocket (`/ws`), says hello, joins a lobby, and once the
match starts gives **actions**. The server runs every match; a client only shows it.

- `actions.schema.json` is the JSON Schema of the actions, their answers and plans,
  generated from the game's types (`crates/sim/src/actions.rs`) and checked by a test, so it's
  always current. Descriptions come from the code's own comments.
- Messages are JSON text. The state stream (what the client draws) is still the game's own
  binary frame for now; a documented one follows (`../protocol-plan.md`, step 4).
- The protocol number is `vs_net_protocol::PROTOCOL`; a client with another one is refused.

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
