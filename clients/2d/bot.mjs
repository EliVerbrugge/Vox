// A headless Voxel Siege client in plain JavaScript, using only the documented protocol. It
// plays the headless client's `smoke` scenario (crates/bot/src/scenarios.rs: keep the two
// alike), to show that a client with none of the game's code can play: one player, no waves;
// it trains a worker, fells the trees within 25 tiles of the keep and digs a pit beside it, and
// waits to see the worker, the wood come in and the pit dug.
//
//   node --experimental-websocket clients/2d/bot.mjs ws://127.0.0.1:9000/ws
//
// (Node 22 and later have WebSocket without the flag.) Exits 0 once all three are seen, 1 on
// anything refused or wrong, or after a minute of real time (the server's tests run it on a
// fast turn clock, when Node is installed).

import { Game, PROTOCOL, variant } from "./protocol.js";

const url = process.argv[2] ?? "ws://127.0.0.1:9000/ws";
const game = new Game();
const ws = new WebSocket(url);
const say = (msg) => ws.send(JSON.stringify(msg));
let started = false, ordered = false, workersBefore = 0, woodBefore = 0, pit = null;

const fail = (why) => {
  console.error(`bot: ${why}`);
  process.exit(1);
};
setTimeout(() => fail("not done within a minute"), 60_000);

const workers = () => game.list("Unit", game.player?.player).filter((u) => u.kind === "worker").length;

ws.onopen = () => {
  say({ Hello: { protocol: PROTOCOL } });
  // As the scenario's lobby: survival, River Valley, normal enemies, no waves.
  say({ CreateLobby: { name: "", player: "Bot", max_players: 1, mode: "Survival", private: true } });
  say({ LobbySettings: { map: 0, difficulty: 1, creative: true, pick_starts: false } });
};
ws.onerror = (e) => fail(`connection: ${e.message ?? e}`);
ws.onclose = () => fail("the server closed the connection");

ws.onmessage = (e) => {
  if (typeof e.data !== "string") fail("a binary message: frames are only for clients that ask");
  const msg = JSON.parse(e.data);
  const [kind, body] = typeof msg === "string" ? [msg, null] : Object.entries(msg)[0];
  switch (kind) {
    case "Lobby":
      if (!started) {
        started = true;
        say("StartGame");
      }
      break;
    case "Start":
      say({ Watch: "Tiles" });
      say({ Watch: "State" });
      break;
    case "Map":
      game.applyMap(body);
      break;
    case "Tiles":
      game.applyTiles(body);
      break;
    case "State":
      game.applyState(body);
      break;
    case "Answers":
      for (const a of body) if (variant(a) === "Refused") fail(`refused: ${a.Refused.reason.text}`);
      break;
    case "Ping":
      say({ Pong: body.seq });
      break;
    case "Refused":
    case "Notice":
      fail(`${kind}: ${body}`);
  }
  if (!ordered && game.tiles && game.player) order();
  if (ordered && workers() > workersBefore && game.amount("Wood") >= woodBefore + 20 && dug()) {
    console.log(`bot: tick ${game.tick}: ${workers()} workers (trained one), ${game.amount("Wood")} wood (felled trees), the pit is dug; ${game.things.size} things, map ${game.map.width}×${game.map.depth}`);
    process.exit(0);
  }
};

// The keep's middle tile, and a tile [dx, dz] from it.
function fromKeep(dx, dz) {
  const k = game.player.keep.area;
  return [Math.floor((k.min[0] + k.max[0]) / 2) + dx, Math.floor((k.min[1] + k.max[1]) / 2) + dz];
}

function order() {
  ordered = true;
  workersBefore = workers();
  woodBefore = game.amount("Wood");
  const k = game.player.keep.area;
  const around = { min: [k.min[0] - 25, k.min[1] - 25], max: [k.max[0] + 25, k.max[1] + 25] };
  const [min, max, mid] = [fromKeep(10, -3), fromKeep(14, 3), fromKeep(12, 0)];
  pit = { min, max, floor: game.tile(mid[0], mid[1]).height - 2 };
  say({
    Actions: [
      [1, { Train: { unit: "worker", at: null } }],
      [2, { Chop: { area: around } }],
      [3, { Dig: { area: { min, max }, floor: pit.floor } }],
    ],
  });
}

// Is the pit dug down to its floor? (It keeps its steps down: nine tiles in ten count.)
function dug() {
  let all = 0, down = 0;
  for (let z = pit.min[1]; z <= pit.max[1]; z++) {
    for (let x = pit.min[0]; x <= pit.max[0]; x++) {
      all++;
      if ((game.tile(x, z)?.height ?? Infinity) <= pit.floor) down++;
    }
  }
  return down * 10 >= all * 9;
}
