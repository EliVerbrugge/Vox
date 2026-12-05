// Voxel Siege 2D reference client: draws the map from the tiles and the things from the state
// records, and sends actions. Only the documented protocol; see protocol.js.
//
// Served by vs-server at /2d/. Connects to the same server, or to ?server=ws://host:port/ws.

import { Game, PROTOCOL, tileColor, variant } from "./protocol.js";
import { SHAPES, HEX_ROW, toPlane, fromPlane, cellAt, polygon, gap } from "./layout.js";

const $ = (id) => document.getElementById(id);
const canvas = $("map");
const ctx = canvas.getContext("2d");
const params = new URLSearchParams(location.search);
const url = params.get("server") ?? `${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws`;

const game = new Game();
let ws;
let me = null; // my player number, once the match starts
let names = [];
let lobby = null;
let terrain = null; // an offscreen canvas, one pixel per tile
// How the map is drawn: squares, octagons or hexagons (layout.js; the game is the same).
let shape = SHAPES.includes(params.get("shape")) ? params.get("shape") : "square";
// The view: the point of the drawing plane at the middle of the screen, and pixels per block.
const view = { x: 0, z: 0, scale: 3 };
let selected = new Set();
let tool = null; // "dig" | "house" | null
let drag = null; // { kind: "select" | "pan" | "dig", from: [sx, sy], to: [sx, sy] }
let seq = 0;
let homed = false;

const COLORS = ["#4f8ef7", "#f59e0b", "#a855f7", "#14b8a6", "#eab308", "#ec4899", "#84cc16", "#f1f5f9"];
const ENEMY = "#ef4444";

function say(msg) {
  if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify(msg));
}

function act(...actions) {
  say({ Actions: actions.map((a) => [++seq, a]) });
}

function toast(text) {
  const d = document.createElement("div");
  d.textContent = text;
  $("toast").append(d);
  setTimeout(() => d.remove(), 4000);
}

function connect() {
  ws = new WebSocket(url);
  ws.onopen = () => {
    say({ Hello: { protocol: PROTOCOL } });
    $("status").textContent = "Connected";
  };
  ws.onclose = () => {
    $("status").textContent = "Disconnected (reload to reconnect)";
  };
  ws.onmessage = (e) => {
    if (typeof e.data !== "string") return; // frames are for clients that mirror the game
    const msg = JSON.parse(e.data);
    const [kind, body] = typeof msg === "string" ? [msg, null] : Object.entries(msg)[0];
    handle(kind, body);
  };
}

function handle(kind, body) {
  switch (kind) {
    case "Lobbies":
      showLobbies(body);
      break;
    case "Lobby":
      lobby = body;
      showLobby();
      break;
    case "Left":
      lobby = null;
      showLobby();
      break;
    case "Start":
      me = body.player;
      names = body.names;
      $("lobby").hidden = true;
      $("tools").hidden = false;
      trainButtons(body.config.rules);
      structureChoices(body.config.rules);
      say({ Watch: "Tiles" });
      say({ Watch: "State" });
      break;
    case "Map":
      game.applyMap(body);
      paintTerrain();
      break;
    case "Tiles":
      game.applyTiles(body);
      repaintTiles();
      break;
    case "State": {
      const events = game.applyState(body);
      repaintTiles();
      for (const ev of events) if (variant(ev) === "WaveStarted" && ev.WaveStarted.player === me) toast(`Wave ${ev.WaveStarted.wave} is coming`);
      for (const id of selected) if (!game.things.has(id)) selected.delete(id);
      if (!homed && game.player) home();
      updateHud();
      break;
    }
    case "Answers":
      for (const a of body) if (variant(a) === "Refused") toast(a.Refused.reason.text);
      break;
    case "Ping":
      say({ Pong: body.seq });
      break;
    case "BackToLobby":
      $("lobby").hidden = false;
      $("tools").hidden = true;
      break;
    case "Notice":
    case "Refused":
      toast(body);
      $("status").textContent = body;
      break;
  }
}

// --- Lobby -------------------------------------------------------------------------------

function showLobbies(list) {
  const ul = $("lobbies");
  ul.replaceChildren();
  if (!list.length) ul.innerHTML = `<li class="dim">None yet</li>`;
  for (const l of list) {
    const li = document.createElement("li");
    li.innerHTML = `<span>${escape(l.name)} <span class="dim">· ${l.players}/${l.max_players}</span></span>`;
    const b = document.createElement("button");
    b.textContent = "Join";
    b.onclick = () => say({ JoinLobby: { code: l.code, player: $("name").value } });
    li.append(b);
    ul.append(li);
  }
}

function showLobby() {
  const div = $("inlobby");
  div.hidden = !lobby;
  if (!lobby) return;
  const host = lobby.you === 0;
  div.innerHTML = `<b>${escape(lobby.name)}</b> <span class="dim">(code ${lobby.code})</span><br>${lobby.players.map(escape).join(", ")}<br>`;
  // The rules: the host picks a preset; everyone sees what differs from standard.
  const rules = document.createElement("div");
  rules.className = "row";
  if (host) {
    const pick = document.createElement("select");
    for (const name of lobby.rule_presets) pick.append(new Option(`Rules: ${name}`, name, false, name === lobby.rules));
    pick.onchange = () => say({ LobbyRules: { Preset: pick.value } });
    rules.append(pick);
  } else {
    rules.textContent = `Rules: ${lobby.rules}`;
  }
  div.append(rules);
  if (lobby.rule_changes.length) {
    const changes = document.createElement("div");
    changes.className = "dim";
    changes.textContent = lobby.rule_changes.join(" · ");
    div.append(changes);
  }
  if (host) {
    const b = document.createElement("button");
    b.textContent = "Start the match";
    b.disabled = lobby.players.length < lobby.min_to_start;
    b.onclick = () => say("StartGame");
    div.append(b);
  } else {
    div.append("Waiting for the host to start…");
  }
}

// A button for each kind of unit players train under the match's rules (from `Start`).
function trainButtons(rules) {
  const span = $("train");
  span.replaceChildren();
  for (const u of rules.units.filter((u) => u.side === "Player")) {
    const b = document.createElement("button");
    const cost = u.cost.map(([r, n]) => `${n} ${r}`).join(", ");
    b.textContent = `Train ${u.id.replace(/_/g, " ")}`;
    b.title = cost ? `Costs ${cost}` : "";
    b.onclick = () => act({ Train: { unit: u.id, at: null } });
    span.append(b, " ");
  }
}

function escape(s) {
  return String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
}

$("create").onclick = () => {
  const mode = { coop: { Coop: { waves: 10 } }, survival: "Survival", lks: "LastKeepStanding" }[$("mode").value];
  say({ CreateLobby: { name: "", player: $("name").value, max_players: $("mode").value === "survival" ? 1 : 4, mode, private: false } });
};
$("refresh").onclick = () => say("ListLobbies");

// --- Drawing -----------------------------------------------------------------------------

// Up close the map is drawn shape by shape, a region of CHUNK×CHUNK tiles at a time into a
// canvas of PX pixels a block, kept until one of its tiles changes (at most MAX_CHUNKS kept).
// Further out (or as squares) it's one picture with a pixel per tile.
const CHUNK = 32, PX = 8, MAX_CHUNKS = 400, SHAPES_FROM = 4;
const chunks = new Map(); // "cx,cz" -> { canvas, ox, oz, used }
let frameNo = 0;

// A tile's colour as the player sees it: black where unseen, dimmed where only explored
// (as it was when last seen).
function shade(x, z) {
  const seen = game.seen(x, z), tile = game.tile(x, z);
  if (!tile || seen === 0) return [12, 14, 18];
  const c = tileColor(tile);
  return seen === 1 ? c.map((v) => Math.round(v * 0.5)) : c;
}

function paintTerrain() {
  const m = game.map;
  if (!m) return;
  terrain = new OffscreenCanvas(m.width, m.depth);
  const tctx = terrain.getContext("2d");
  const img = tctx.createImageData(m.width, m.depth);
  for (let z = 0; z < m.depth; z++) {
    for (let x = 0; x < m.width; x++) {
      const [r, g, b] = shade(m.origin[0] + x, m.origin[1] + z);
      img.data.set([r, g, b, 255], (z * m.width + x) * 4);
    }
  }
  tctx.putImageData(img, 0, 0);
  chunks.clear();
  game.takeChangedTiles();
}

function repaintTiles() {
  if (!terrain) return;
  const changed = game.takeChangedTiles();
  if (changed.includes("all")) return paintTerrain();
  const tctx = terrain.getContext("2d");
  const px = tctx.createImageData(1, 1);
  const [ox, oz] = game.map.origin;
  for (const [x, z] of changed) {
    const [r, g, b] = shade(x, z);
    px.data.set([r, g, b, 255]);
    tctx.putImageData(px, x - ox, z - oz);
    chunks.delete(`${Math.floor((x - ox) / CHUNK)},${Math.floor((z - oz) / CHUNK)}`);
  }
}

// How far apart rows are on the plane (hex rows are closer).
const rowStep = () => (shape === "hex" ? HEX_ROW : 1);

// One region's tiles, drawn in the current shape (with thin outlines so the shape shows).
function chunk(cx, cz) {
  const key = `${cx},${cz}`;
  let c = chunks.get(key);
  if (c) {
    c.used = frameNo;
    return c;
  }
  const m = game.map;
  const x0 = m.origin[0] + cx * CHUNK, z0 = m.origin[1] + cz * CHUNK;
  const x1 = Math.min(x0 + CHUNK, m.origin[0] + m.width), z1 = Math.min(z0 + CHUNK, m.origin[1] + m.depth);
  const ox = x0 - 1, oz = (z0 - 1) * rowStep();
  const canvas = new OffscreenCanvas(Math.ceil((x1 - x0 + 2.5) * PX), Math.ceil((z1 - z0 + 2) * rowStep() * PX));
  const g = canvas.getContext("2d");
  const path = (pts) => {
    g.beginPath();
    pts.forEach(([px, pz], i) => (i ? g.lineTo : g.moveTo).call(g, (px - ox) * PX, (pz - oz) * PX));
    g.closePath();
  };
  g.lineWidth = 1;
  g.strokeStyle = "rgba(0, 0, 0, 0.22)";
  for (let z = z0; z < z1; z++) {
    for (let x = x0; x < x1; x++) {
      const [r, gr, b] = shade(x, z);
      path(polygon(shape, [x, z]));
      g.fillStyle = `rgb(${r},${gr},${b})`;
      g.fill();
      g.stroke();
      const corner = gap(shape, [x, z]);
      if (corner) {
        path(corner);
        g.fillStyle = `rgb(${r * 0.7},${gr * 0.7},${b * 0.7})`;
        g.fill();
      }
    }
  }
  c = { canvas, ox, oz, used: frameNo };
  chunks.set(key, c);
  if (chunks.size > MAX_CHUNKS) {
    const oldest = [...chunks.entries()].sort((a, b) => a[1].used - b[1].used)[0][0];
    chunks.delete(oldest);
  }
  return c;
}

function drawTerrain(w, h) {
  if (!terrain) return;
  const m = game.map, s = view.scale;
  if (shape === "square" || s < SHAPES_FROM) {
    ctx.imageSmoothingEnabled = false;
    const [sx, sy] = planeToScreen(m.origin[0], m.origin[1] * rowStep());
    ctx.drawImage(terrain, sx, sy, m.width * s, m.depth * s * rowStep());
    return;
  }
  // The regions on screen.
  const [ax, az] = screenToPlane(0, 0), [bx, bz] = screenToPlane(w, h);
  const span = (lo, hi, origin, size) => [Math.max(0, Math.floor((lo - origin) / CHUNK) - 1), Math.min(Math.ceil(size / CHUNK) - 1, Math.floor((hi - origin) / CHUNK) + 1)];
  const [cx0, cx1] = span(ax, bx, m.origin[0], m.width);
  const [cz0, cz1] = span(az / rowStep(), bz / rowStep(), m.origin[1], m.depth);
  ctx.imageSmoothingEnabled = true;
  for (let cz = cz0; cz <= cz1; cz++) {
    for (let cx = cx0; cx <= cx1; cx++) {
      const c = chunk(cx, cz);
      const [sx, sy] = planeToScreen(c.ox, c.oz);
      ctx.drawImage(c.canvas, sx, sy, (c.canvas.width / PX) * s, (c.canvas.height / PX) * s);
    }
  }
}

// The drawing plane (layout.js) <-> screen pixels, and world positions through it.
function planeToScreen(px, pz) {
  return [(px - view.x) * view.scale + canvas.width / 2, (pz - view.z) * view.scale + canvas.height / 2];
}
function screenToPlane(sx, sy) {
  return [(sx - canvas.width / 2) / view.scale + view.x, (sy - canvas.height / 2) / view.scale + view.z];
}
function toScreen(x, z) {
  return planeToScreen(...toPlane(shape, [x, z]));
}
function toWorld(sx, sy) {
  return fromPlane(shape, screenToPlane(sx, sy));
}
function tileAt(sx, sy) {
  return cellAt(shape, screenToPlane(sx, sy));
}

// The outline of tile [x, z] on screen, as the current path.
function tilePath(x, z) {
  ctx.beginPath();
  polygon(shape, [x, z]).forEach(([px, pz], i) => {
    const [sx, sy] = planeToScreen(px, pz);
    i ? ctx.lineTo(sx, sy) : ctx.moveTo(sx, sy);
  });
  ctx.closePath();
}

// Every tile of an area (a building, the keep) filled, outlined, or both.
function drawArea(area, fill, stroke, alpha) {
  for (let z = area.min[1]; z <= area.max[1]; z++) {
    for (let x = area.min[0]; x <= area.max[0]; x++) {
      tilePath(x, z);
      if (fill) {
        ctx.globalAlpha = alpha;
        ctx.fillStyle = fill;
        ctx.fill();
        ctx.globalAlpha = 1;
      }
      if (stroke) {
        ctx.strokeStyle = stroke;
        ctx.stroke();
      }
    }
  }
}

// Where to put an area's label: over its top middle.
function areaTop(area) {
  const [x, y] = toScreen((area.min[0] + area.max[0] + 1) / 2, area.min[1]);
  return [x, y - 3];
}

function draw() {
  frameNo++;
  const dpr = window.devicePixelRatio || 1;
  const w = Math.round(canvas.clientWidth * dpr), h = Math.round(canvas.clientHeight * dpr);
  if (canvas.width !== w || canvas.height !== h) [canvas.width, canvas.height] = [w, h];
  ctx.fillStyle = "#0d0f13";
  ctx.fillRect(0, 0, w, h);
  drawTerrain(w, h);
  const s = view.scale;
  for (const t of game.things.values()) {
    const color = t.owner == null ? ENEMY : COLORS[t.owner % COLORS.length];
    if (t.type === "Building") {
      const stage = variant(t.stage);
      ctx.setLineDash(stage === "Done" && !t.ghost ? [] : [4, 3]);
      // (A ghost: where a building was last seen, out of sight now.)
      drawArea(t.area, t.ghost ? "#777" : stage === "Ruin" ? "#555" : color, s >= 6 ? color : null, t.ghost ? 0.25 : stage === "Done" ? 0.75 : 0.35);
      ctx.setLineDash([]);
      if (s >= 8) label((t.structure ?? variant(t.kind)).replace(/_/g, " ") + (stage === "Building" ? ` ${t.stage.Building}%` : ""), ...areaTop(t.area));
    } else if (t.type === "Unit") {
      const [x, y] = toScreen(t.pos[0], t.pos[2]);
      const r = Math.max(2, s * (t.kind === "brute" ? 0.7 : 0.4));
      ctx.beginPath();
      ctx.arc(x, y, r, 0, Math.PI * 2);
      ctx.fillStyle = variant(t.state) === "Sheltered" ? "#666" : color;
      ctx.fill();
      if (t.kind === "soldier" || t.kind === "archer") {
        ctx.strokeStyle = "#fff";
        ctx.stroke();
      }
      if (selected.has(t.id)) {
        ctx.beginPath();
        ctx.arc(x, y, r + 3, 0, Math.PI * 2);
        ctx.strokeStyle = "#fff";
        ctx.lineWidth = 1.5;
        ctx.stroke();
        ctx.lineWidth = 1;
      }
    } else if (t.type === "Vehicle") {
      const [x, y] = toScreen(t.pos[0], t.pos[2]);
      const r = Math.max(3, s * 0.6);
      ctx.fillStyle = color;
      ctx.fillRect(x - r, y - r, r * 2, r * 2);
    } else if (t.type === "Charge") {
      const [x, y] = toScreen(t.at[0] + 0.5, t.at[1] + 0.5);
      ctx.fillStyle = t.lit ? "#f97316" : "#111";
      ctx.fillRect(x - 3, y - 3, 6, 6);
    }
  }
  if (game.player) {
    const k = game.player.keep.area;
    ctx.lineWidth = 2;
    drawArea(k, COLORS[me % COLORS.length], COLORS[me % COLORS.length], 0.3);
    ctx.lineWidth = 1;
    if (s >= 4) label("Keep", ...areaTop(k));
  }
  if (drag && drag.kind !== "pan") {
    const [ax, ay] = drag.from, [bx, by] = drag.to;
    ctx.strokeStyle = drag.kind === "dig" ? "#fbbf24" : "#fff";
    ctx.setLineDash([5, 4]);
    ctx.strokeRect(Math.min(ax, bx) + 0.5, Math.min(ay, by) + 0.5, Math.abs(bx - ax), Math.abs(by - ay));
    ctx.setLineDash([]);
  }
  requestAnimationFrame(draw);
}

function label(text, x, y) {
  ctx.font = "12px system-ui, sans-serif";
  ctx.textAlign = "center";
  ctx.fillStyle = "rgba(0,0,0,0.7)";
  ctx.fillText(text, x + 1, y + 1);
  ctx.fillStyle = "#fff";
  ctx.fillText(text, x, y);
}

function home() {
  homed = true;
  const k = game.player.keep.area;
  [view.x, view.z] = toPlane(shape, [(k.min[0] + k.max[0] + 1) / 2, (k.min[1] + k.max[1] + 1) / 2]);
  view.scale = 8;
}

// Draw the map in another shape, keeping the same place in the middle of the screen.
function setShape(next) {
  const middle = fromPlane(shape, [view.x, view.z]);
  shape = next;
  [view.x, view.z] = toPlane(shape, middle);
  chunks.clear();
}

function updateHud() {
  const p = game.player;
  if (!p) return;
  const stock = p.stock.map(([r, n]) => `${r} <b>${n}</b>`).join(" · ");
  const wave = p.wave.seconds_left != null ? `wave ${p.wave.number + 1} in <b>${p.wave.seconds_left}s</b>` : `wave <b>${p.wave.number}</b>: ${p.wave.phase}`;
  const mine = game.list("Unit", me);
  const workers = mine.filter((u) => u.kind === "worker");
  const busy = workers.filter((u) => variant(u.state) !== "Idle").length;
  $("hud").innerHTML = [
    `<span>${escape(names[me] ?? "")} <span class="dim">(player ${me})</span></span>`,
    `<span>${stock}</span>`,
    `<span>units <b>${p.population.units}</b>/${p.population.cap}</span>`,
    `<span>workers busy <b>${busy}</b>/${workers.length}</span>`,
    `<span>keep <b>${Math.round(p.keep.hp)}</b>/${p.keep.max_hp}</span>`,
    `<span>${wave}</span>`,
    `<span>tick <b>${game.tick}</b></span>`,
    selected.size ? `<span>selected <b>${selected.size}</b></span>` : "",
    p.over ? `<span><b>${p.won ? "You won" : "Game over"}</b></span>` : "",
  ].join("");
}

// --- Input -------------------------------------------------------------------------------

function pointer(e) {
  const r = canvas.getBoundingClientRect();
  const dpr = canvas.width / r.width;
  return [(e.clientX - r.left) * dpr, (e.clientY - r.top) * dpr];
}

canvas.addEventListener("contextmenu", (e) => e.preventDefault());
canvas.addEventListener("pointerdown", (e) => {
  const at = pointer(e);
  canvas.setPointerCapture(e.pointerId);
  if (e.button === 1) drag = { kind: "pan", from: at, to: at };
  else if (e.button === 2) moveSelected(at);
  else if (e.button === 0 && tool === "house") place(at);
  else if (e.button === 0) drag = { kind: tool === "dig" ? "dig" : "select", from: at, to: at };
});
canvas.addEventListener("pointermove", (e) => {
  if (!drag) return;
  const at = pointer(e);
  if (drag.kind === "pan") {
    view.x -= (at[0] - drag.to[0]) / view.scale;
    view.z -= (at[1] - drag.to[1]) / view.scale;
  }
  drag.to = at;
});
canvas.addEventListener("pointerup", () => {
  if (!drag) return;
  if (drag.kind === "select") select(drag.from, drag.to);
  if (drag.kind === "dig") dig(drag.from, drag.to);
  drag = null;
});
canvas.addEventListener("wheel", (e) => {
  e.preventDefault();
  const at = pointer(e);
  const before = screenToPlane(...at);
  view.scale = Math.min(48, Math.max(0.5, view.scale * (e.deltaY < 0 ? 1.2 : 1 / 1.2)));
  const after = screenToPlane(...at);
  view.x += before[0] - after[0];
  view.z += before[1] - after[1];
}, { passive: false });
window.addEventListener("keydown", (e) => {
  const step = 40 / view.scale;
  if (e.key === "Escape") setTool(null);
  if (e.key === "ArrowLeft" || e.key === "a") view.x -= step;
  if (e.key === "ArrowRight" || e.key === "d") view.x += step;
  if (e.key === "ArrowUp" || e.key === "w") view.z -= step;
  if (e.key === "ArrowDown" || e.key === "s") view.z += step;
});

// My units (workers, soldiers, archers) inside the dragged box, or the nearest to a click.
function select(a, b) {
  // (On screen, so it's the same whatever shape the map is drawn in.)
  const [x0, x1] = [Math.min(a[0], b[0]), Math.max(a[0], b[0])], [y0, y1] = [Math.min(a[1], b[1]), Math.max(a[1], b[1])];
  const mine = game.list("Unit", me).map((u) => [u, toScreen(u.pos[0], u.pos[2])]);
  selected = new Set(mine.filter(([, [x, y]]) => x >= x0 && x <= x1 && y >= y0 && y <= y1).map(([u]) => u.id));
  if (!selected.size) {
    const near = mine.map(([u, [x, y]]) => [u, Math.hypot(x - a[0], y - a[1])]).filter(([, d]) => d < 14 + view.scale * 0.6).sort((p, q) => p[1] - q[1])[0];
    if (near) selected.add(near[0].id);
  }
  updateHud();
}

function moveSelected(at) {
  if (selected.size) act({ Move: { units: [...selected], to: tileAt(...at) } });
}

// Dig the dragged area a block below its lowest tile.
function dig(a, b) {
  const [x0, z0] = tileAt(Math.min(a[0], b[0]), Math.min(a[1], b[1]));
  const [x1, z1] = tileAt(Math.max(a[0], b[0]), Math.max(a[1], b[1]));
  let low = Infinity;
  for (let z = z0; z <= z1; z++) for (let x = x0; x <= x1; x++) low = Math.min(low, game.tile(x, z)?.height ?? Infinity);
  if (low !== Infinity) act({ Dig: { area: { min: [x0, z0], max: [x1, z1] }, floor: low - 1 } });
  setTool(null);
}

function place(at) {
  act({ PlaceStructure: { structure: $("structure").value || "house", at: tileAt(...at) } });
  setTool(null);
}

// The structure kinds the Build tool can place, from the match's rules (the server says if one
// can't be built: locked, retired, not affordable).
function structureChoices(rules) {
  const pick = $("structure");
  pick.replaceChildren();
  for (const s of rules.structures) {
    const cost = (s.cost ?? []).map(([r, n]) => `${n} ${r}`).join(", ");
    const size = s.footprint ? ` ${s.footprint[0]}x${s.footprint[1]}` : "";
    pick.append(new Option(`${s.id.replace(/_/g, " ")}${size}${cost ? ` (${cost})` : ""}`, s.id, false, s.id === "house"));
  }
}

function setTool(t) {
  tool = t;
  for (const b of document.querySelectorAll("[data-tool]")) b.classList.toggle("on", b.dataset.tool === t);
}

for (const b of document.querySelectorAll("[data-tool]")) b.onclick = () => setTool(tool === b.dataset.tool ? null : b.dataset.tool);
for (const b of document.querySelectorAll("[data-act]")) {
  b.onclick = () => {
    const a = b.dataset.act;
    if (a === "wave") act("CallWave");
    if (a === "home" && game.player) home();
  };
}

$("shape").value = shape;
$("shape").onchange = () => setShape($("shape").value);

connect();
requestAnimationFrame(draw);
