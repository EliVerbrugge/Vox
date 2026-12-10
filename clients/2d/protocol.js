// Voxel Siege protocol, for clients written in JavaScript: what the server says, kept as a
// picture of the game. No game code: everything here comes from the documented messages
// (docs/protocol/README.md, docs/protocol/protocol.schema.json). Used by the 2D page
// (client.js) and the headless bot (bot.mjs); runs in browsers and in Node.

// Must match the server's (vs_net_protocol::PROTOCOL; a test checks).
export const PROTOCOL = 30;

// The game as the client knows it: the map's tiles, the things on it, the player's own state.
export class Game {
  constructor() {
    this.map = null; // { origin: [x, z], width, depth }
    this.tiles = null; // one tile record per column, row by row (x first)
    this.things = new Map(); // id -> { type: "Unit" | "Building" | "Vehicle" | "Charge", ...record }
    this.steps = new Map(); // id -> [dx, dy, dz]: units walking on (see applyState)
    this.player = null; // the player's own state (stock, keep, wave, …)
    this.orders = []; // the job panel
    this.tick = 0;
    this.changedTiles = []; // tiles changed since the last takeChangedTiles(), as [x, z]
    this.sight = null; // fog of war: per tile 0 unseen, 1 explored, 2 visible (row by row)
  }

  // A `Map` message: every tile, in regions of palette indices and runs.
  applyMap(m) {
    this.map = { origin: m.origin, width: m.width, depth: m.depth };
    this.tiles = new Array(m.width * m.depth);
    for (const r of m.regions) {
      let i = 0;
      for (const [p, n] of r.runs) {
        const tile = r.palette[p];
        for (let k = 0; k < n; k++, i++) {
          const x = r.at[0] + (i % r.size[0]);
          const z = r.at[1] + Math.floor(i / r.size[0]);
          this.tiles[this.index(x, z)] = tile;
        }
      }
    }
    this.tick = Math.max(this.tick, m.tick);
  }

  // A `Tiles` message: tiles that changed.
  applyTiles(c) {
    if (!this.tiles) return;
    for (const { at, tile } of c.tiles) {
      const i = this.index(at[0], at[1]);
      if (i >= 0) {
        this.tiles[i] = tile;
        this.changedTiles.push(at);
      }
    }
    this.tick = Math.max(this.tick, c.tick);
  }

  // A `State` message: things spawned, changed (whole) and gone, the player's state and job
  // panel when they changed. Returns its events.
  applyState(s) {
    if (s.full) {
      this.things.clear();
      this.steps.clear();
    }
    for (const t of [...s.spawned, ...s.changed]) {
      const [type, record] = Object.entries(t)[0];
      this.things.set(record.id, { type, ...record });
      // (Sent whole: it stands until listed in `moved`.)
      this.steps.delete(record.id);
    }
    // Units that only moved, four numbers each: the id's step from the one before (from 0),
    // then how far it moved along x, y and z in hundredths of a block. (Positions are whole
    // hundredths: worked in integers, they stay exactly the server's.) A unit not listed walks
    // on by the step it was last listed with, until listed with another ([0, 0, 0]: it stops).
    const m = s.moved ?? [];
    const move = (id, by) => {
      const t = this.things.get(id);
      if (t) t.pos = t.pos.map((c, k) => (Math.round(c * 100) + by[k]) / 100);
    };
    const listed = new Map();
    for (let i = 0, id = 0; i + 3 < m.length; i += 4) {
      id += m[i];
      listed.set(id, [m[i + 1], m[i + 2], m[i + 3]]);
    }
    for (const [id, step] of this.steps) if (!listed.has(id)) move(id, step);
    for (const [id, by] of listed) {
      move(id, by);
      if (by.every((d) => d === 0)) this.steps.delete(id);
      else this.steps.set(id, by);
    }
    for (const id of [...s.gone, ...(s.hidden ?? [])]) this.steps.delete(id);
    for (const id of s.gone) this.things.delete(id);
    // Out of sight: buildings stay as ghosts where they were last seen; the rest are forgotten.
    for (const id of s.hidden ?? []) {
      const t = this.things.get(id);
      if (t?.type === "Building") t.ghost = true;
      else this.things.delete(id);
    }
    if (s.sight) {
      const m = s.sight;
      this.sightMap = { origin: m.origin, width: m.width, depth: m.depth };
      this.sight = new Uint8Array(m.width * m.depth);
      let i = 0;
      for (const [state, n] of m.runs) {
        this.sight.fill(state, i, i + n);
        i += n;
      }
      this.changedTiles.push("all");
    }
    // Tiles whose sight changed, by what they are now: [x, z, x, z, …].
    const changes = s.sight_changes ?? {};
    for (const [list, state] of [[changes.unseen, 0], [changes.explored, 1], [changes.visible, 2]]) {
      for (let k = 0; k + 1 < (list?.length ?? 0); k += 2) {
        const at = [list[k], list[k + 1]];
        const i = this.sightIndex(at[0], at[1]);
        if (i >= 0) {
          this.sight[i] = state;
          this.changedTiles.push(at);
        }
      }
    }
    if (s.player) this.player = s.player;
    if (s.orders) this.orders = s.orders;
    this.tick = Math.max(this.tick, s.tick);
    return s.events;
  }

  sightIndex(x, z) {
    const m = this.sightMap;
    if (!m || !this.sight) return -1;
    const lx = x - m.origin[0], lz = z - m.origin[1];
    return lx >= 0 && lz >= 0 && lx < m.width && lz < m.depth ? lz * m.width + lx : -1;
  }

  // What the player sees of tile [x, z]: 0 unseen, 1 explored, 2 visible (no fog known yet:
  // visible if its tile is known).
  seen(x, z) {
    const i = this.sightIndex(x, z);
    if (i >= 0) return this.sight[i];
    return this.tile(x, z) ? 2 : 0;
  }

  index(x, z) {
    const m = this.map;
    const lx = x - m.origin[0], lz = z - m.origin[1];
    return lx >= 0 && lz >= 0 && lx < m.width && lz < m.depth ? lz * m.width + lx : -1;
  }

  tile(x, z) {
    const i = this.tiles ? this.index(x, z) : -1;
    return i >= 0 ? this.tiles[i] : null;
  }

  takeChangedTiles() {
    const c = this.changedTiles;
    this.changedTiles = [];
    return c;
  }

  // Things of a type (and owner, if given).
  list(type, owner) {
    return [...this.things.values()].filter((t) => t.type === type && (owner === undefined || t.owner === owner));
  }

  amount(resource) {
    const a = this.player?.stock.find(([r]) => r === resource);
    return a ? a[1] : 0;
  }
}

// Enum values in the JSON are either a string ("Idle") or a one-key object ({"Working": "Dig"}):
// the name either way.
export function variant(v) {
  return typeof v === "string" ? v : Object.keys(v)[0];
}

const GROUND = {
  Grass: [106, 168, 79],
  Dirt: [139, 107, 71],
  Sand: [227, 209, 143],
  Gravel: [140, 135, 128],
  Clay: [158, 140, 128],
  Snow: [240, 244, 248],
  Stone: [143, 143, 148],
  Keep: [184, 179, 199],
  Structure: [160, 82, 45],
};
const WOOD = /Plank|Log|Timber/;

// A tile's colour: its ground, lighter the higher it is, under its water, darker under a tree.
export function tileColor(t) {
  const g = t.ground;
  let c;
  if (typeof g === "string") c = GROUND[g] ?? GROUND.Stone;
  else if (g.Ore) c = g.Ore === "Gold" ? [242, 200, 75] : [173, 128, 107];
  else if (g.Built) c = WOOD.test(g.Built) ? [185, 139, 86] : [201, 194, 179];
  else c = GROUND.Stone;
  const shade = Math.min(1.25, Math.max(0.55, 0.5 + (t.height - 14) / 50));
  c = c.map((v) => v * shade);
  if (t.water > 0) {
    const k = Math.min(0.85, 0.45 + t.water * 0.08);
    c = c.map((v, i) => v * (1 - k) + [40, 100, 190][i] * k);
  }
  if (t.tree) c = c.map((v, i) => v * 0.45 + [30, 80, 30][i] * 0.55);
  const f = variant(t.feature);
  if (f === "Crops") c = [201, 162, 39];
  if (f === "Door") c = [110, 72, 40];
  return c.map((v) => Math.round(Math.min(255, v)));
}
