# Game rules plan

Goal: the host of a lobby sends a **rule set** with the match settings, and the server runs the
match by it: what kinds of units there are and what they can do, the structures and their
sizes, and whether neutral enemies roam the map. Today's game is the `standard` rule set, so a
match with standard rules plays exactly as now.

## 1. Where we are

The numbers are scattered through the simulation as constants:

- **Units** are fixed kinds with their own components and systems: workers (`workers.rs`,
  `WORKER_HP`, `SPEED`), soldiers and archers (`military.rs`: `SOLDIER_HP`, `DAMAGE`,
  `ATTACK_INTERVAL`, `ARCHER_RANGE`, `ARROW_DAMAGE`, …), enemies (`enemy.rs`: ranged and brute
  flags, `BRUTE_DAMAGE`, `ARCHER_RANGE`, …).
- **Turrets** already have a data record (`vs_combat::TurretStats`: range, fire interval, damage,
  projectile speed, area, effects such as slow and poison), filled in by `TurretKind::stats()`.
- **Enemy waves** have a host-chosen record already (`EnemySettings` in `GameConfig`: health and
  its growth, speed, wave sizes, damage, when archers and brutes start), sent in the lobby,
  saved, migrated. The rules follow the same path.
- **Buildings** have fixed footprints (`BuildingKind::footprint`) and hand-made block layouts
  (`BuildingKind::layout`), costs, capacities, power and ranges as constants.
- **Neutral enemies** don't exist.

## 2. The rule set

One serde type, `vs_sim::rules::Rules`, in `GameConfig` (and `ConfigWire`), saved with the game.
Every number is validated against limits when the host sends it (`Rules::check`: a refusal
naming the field and the limit), so a rule set can't make the server do unbounded work.

```
Rules {
  name: String                        // "standard", or the host's
  units: [UnitKind]                   // every kind of unit, by id
  structures: [StructureKind]         // buildings and turrets
  waves: WaveRules                    // what each player's waves are made of
  neutrals: NeutralRules              // camps and roamers (none in standard)
}

UnitKind {
  id: String                          // "worker", "soldier", "archer", "enemy", "brute", …
  side: player | enemy | neutral
  role: worker | fighter              // the behaviour it uses (the simulation's own)
  mobile: bool                        // false: stays where it's put (a guard post)
  speed, health, size: [w, h]         // blocks per second, hit points, body size
  heal: { delay, rate }?
  attacks: [Attack]                   // tried in order: the first that reaches
  cost?: [resource, n], trained_at?: keep | town_center | both
  look: { colour, shape }             // for clients: draw an unknown kind
}

Attack {
  kind: melee | ranged | area
  damage, range, interval             // per hit, blocks, seconds
  projectile_speed?, radius?          // ranged, area
  effects: [slow(factor, secs) | poison(dps, secs)]
  against: { units, structures, keep } // damage multipliers (1: as is, 0: can't hurt it)
}

StructureKind {
  id: String                          // "house", "bolt_turret", …
  footprint: [x, z]                   // within limits per kind; layouts are made to fit (stage R4)
  cost, health, build_time?
  role-specific: capacity, room, power (made or needed), power range, attacks (turrets)
}
```

- **Ids are names, not numbers**, so a rule set reads well and a client can show it. The
  simulation turns them into indices once at the start.
- **Roles are the simulation's behaviours.** A kind picks one and the numbers; it can't
  define new behaviour. (A scripting language is out of scope: hard to keep deterministic
  and bounded on the server.)
- **Presets**: `standard` (today's numbers) and a few others; the host picks one or sends a
  whole rule set. The lobby shows everyone the rule set's name and what differs from standard.

## 3. Neutrals

Units of the `neutral` side fight every player and are fought by everyone (their own team).

- **Camps**: groups of neutral units at map sites, either fixed points in the rules or a count
  spread by the world generator (away from keeps and each other). They guard: anyone within
  `alert` blocks is attacked, chased to `leash` blocks, then they go back.
- **Roamers**: every `interval` seconds (from `start`), a group spawns at a camp or the map's
  edge and raids the nearest keep (the enemies' flow field), separate from each player's waves.
- **Rewards**: clearing a camp gives its goods to the player whose units finished it.

## 4. Steps

Each step is shippable on its own and keeps `standard` playing exactly as today (golden hashes
unchanged) until a step says otherwise.

- **R1. The rule set, read by today's kinds (done).** `rules.rs` with the types, `standard()`, limits
  and `check`. Rules go in `GameConfig`/`ConfigWire`, into saves (minor version bump, migration
  fills in `standard`), and into the lobby: `ClientMsg::LobbyRules` (a preset or a whole rule
  set), refused with a reason if it fails the checks, shown in `LobbyView`. Workers, soldiers,
  archers, enemies, brutes and turrets read their numbers from the rules instead of constants.
  In the JSON Schema. As built: save format 0.16.0, protocol 21; presets `standard`, `glass
  cannons` (half health, double damage) and `long bows` (ranged attacks reach half as far
  again). Enemy kinds' health, speed and damage are multiples of their wave's (the difficulty
  still sets those); an enemy archer fights hand to hand like an ordinary enemy. Kinds use their
  first attack. Not yet in the rules: costs, building numbers and footprints (R4, R5), wave
  make-up (R2). Clients don't offer a rules picker yet (the protocol does).
- **R2. Units by kind (done).** Units carry their kind; spawning, fighting, healing and moving
  go by its numbers and attack. A kind has a role (worker or fighter: the simulation's
  behaviours), mobility, a training cost and a look (a colour our client draws it in). Players
  train any kind of their side (`Train { unit: kind id }`; the game's own kinds keep their own
  commands). The rules can say what waves are made of (`WaveRules`: a base kind, kinds mixed
  in every nth or last from a wave on); without a table the difficulty's archers and brutes
  come as before. The view's unit kind is the kind id. Save format 0.17.0, protocol 22. The
  `skirmish` preset shows it: spearmen, sentries (archers that hold their ground) and runners.
  As built: the game's own kinds keep their side and role; a kind uses its first attack.
- **R3. Neutrals (done).** Camps, guarding, roamers, rewards (§3): `rules::NeutralRules`
  (camps at listed tiles or spread over open land away from the keeps; roamer groups on a
  timer) and `vs_sim::neutrals`. Neutrals are enemies without a wave: turrets and soldiers
  fight them, they don't fight the waves. As built: their health, speed and damage are
  multiples of a first-wave enemy's (the difficulty's); a camp's reward goes to the player whose
  unit is nearest when its last guard falls (nothing records who struck the blow), else to the
  nearest keep's; roamers start at a camp still standing or a corner of the map. The `wilds`
  preset shows it. Save format 0.18.0.
- **R4. Footprints (done).** Rules give footprints to ten buildings (`rules::RESIZABLE`:
  camps, trading post, farm, cart depot, workshop, dock, house, town center, fortress, each
  within limits); layouts are generated to fit (corner posts and roofs over the whole of it,
  walls round the edge with a doorway in the middle of the front, ridges and towers in the
  middle), the standard sizes exactly as before (golden hashes unchanged). Each building keeps
  the size it was placed with (`Building::size`), and supply sites, town center doors, fortress
  guns and dock berths follow it. As built: the blacksmith keeps its 3x3 (its smiths find the
  anvil by the building's corner) and the one-block buildings theirs; a bigger farm or house
  doesn't yet harvest or house more (R5's numbers). The `grand halls` preset shows it. Save
  format 0.19.0.
- **R5. Structures by kind (done).** Every building and turret of the game is a structure kind
  in the rules (`rules::structure_id`), with its numbers: cost, room (houses, town centers),
  capacity (camps, docks, town centers), harvest and growing time (farms), footprint, and a
  turret's attack and power. A rule set can add kinds of its own built on one of them (`base`):
  they behave like their base with their own numbers. `PlaceStructure { structure, at }` places
  any kind by id; a building remembers its kind (`Building::structure`), and its numbers come
  from it everywhere (costs and refunds, room, store capacity, harvests, turret stats with
  workshop upgrades on top). The `outposts` preset shows it (longhouses, watchtowers,
  granaries). Save format 0.20.0, protocol 23. As built: kinds can't be built on the retired
  camps; a building's keep level and upgrade are its base's.

## 5. Decisions

- **Data-defined kinds** over the simulation's own behaviours; no scripting.
- **Neutral camps, roamers and rewards.**
- **Footprints are rules too**, with generated layouts (R4).
- **Host-sent, server-checked**: limits on every number, refusals with reasons.
