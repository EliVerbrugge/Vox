// A headless Voxel Siege client in plain JavaScript, using only the documented protocol: it
// opens a lobby, starts a match, watches the tiles and the state, then finds its keep on the
// map, trains a worker and digs a pit beside the keep, and waits to see both happen.
//
//   node --experimental-websocket clients/2d/bot.mjs ws://127.0.0.1:9000/ws
//
// (Node 22 and later have WebSocket without the flag.) Exits 0 once both are seen, 1 on
// anything wrong or after a minute. The server's tests run it when Node is installed.

import { Game, PROTOCOL, variant } from "./protocol.js";

const url = process.argv[2] ?? "ws://127.0.0.1:9000/ws";
const game = new Game();
const ws = new WebSocket(url);
const say = (msg) => ws.send(JSON.stringify(msg));
let started = false, ordered = false, workersBefore = 0, pit = [];

const fail = (why) => {
  console.error(`bot: ${why}`);
  process.exit(1);
};
setTimeout(() => fail("not done within a minute"), 60_000);

const workers = () => game.list("Unit", game.player?.player).filter((u) => u.kind === "worker").length;

ws.onopen = () => {
  say({ Hello: { protocol: PROTOCOL } });
  say({ CreateLobby: { name: "", player: "Bot", max_players: 1, mode: { Coop: { waves: 5 } }, private: true } });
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
  if (ordered && workers() > workersBefore && pit.every(([x, z, h]) => game.tile(x, z).height < h)) {
    console.log(`bot: tick ${game.tick}: ${workers()} workers (trained one), the pit is dug; ${game.things.size} things, map ${game.map.width}×${game.map.depth}`);
    process.exit(0);
  }
};

// A worker, and a 3×3 pit a block deep, eight tiles east of the keep.
function order() {
  ordered = true;
  workersBefore = workers();
  const keep = game.player.keep.area;
  const c = [keep.max[0] + 8, Math.round((keep.min[1] + keep.max[1]) / 2)];
  for (let dz = -1; dz <= 1; dz++) for (let dx = -1; dx <= 1; dx++) pit.push([c[0] + dx, c[1] + dz, game.tile(c[0] + dx, c[1] + dz).height]);
  const floor = Math.min(...pit.map((p) => p[2])) - 1;
  say({
    Actions: [
      [1, { Train: { unit: "worker", at: null } }],
      [2, { Dig: { area: { min: [c[0] - 1, c[1] - 1], max: [c[0] + 1, c[1] + 1] }, floor } }],
    ],
  });
}
