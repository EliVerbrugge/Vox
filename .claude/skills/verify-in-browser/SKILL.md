---
name: verify-in-browser
description: How to check a Voxel Siege change in the real game UI in the built-in browser pane - which dev server to use, waiting for the build, URL shortcuts, driving the game with keys and clicks, reading HUD state with JavaScript, testing multiplayer with two tabs, and the pitfalls (hidden pane, stale refs, off-screen elements). Use after changing anything the player sees, before saying a UI change works.
---

# Verify in the browser

Tests cover game logic; this is for what the player sees and does. Check the specific thing
you changed, then say exactly what you looked at and what you didn't.

## 1. Serve the build

- **Port 8080** serves `main` (the user plays it; don't stop it).
- **Port 8081** serves the feature worktree: `trunk serve --port 8081` from the worktree
  (launch config `web-branch`). It rebuilds on save; test-only edits don't trigger a build.
- Wait for the build before looking: the newest `dist/*_bg.wasm` must be newer than your last
  edit (or the trunk log's last line says `success` after your edit). A failed build keeps
  serving the old one and logs `Build failed` to the page console.

## 2. Open it

- Show the pane first (`show_pane` "preview"). **A hidden pane gets no animation frames**: the
  HUD stays empty and screenshots are stale, though the simulation worker keeps running.
- The pane is small. For layout checks emulate a desktop (`resize_window` 1280x800) and reset
  it (`preset: "desktop"`) when done.
- URLs: `/` main menu - `?mode=survival[&map=N][&fog=1]` straight into a game (fog of war is off unless asked for) - `?mode=mp&server=ws://127.0.0.1:9001/ws`
  multiplayer - `?mode=hashcheck` determinism check in the browser (must say PASS) -
  `&bench=horde` (with `?mode=survival`) the biggest game we aim to run well: eight players in
  co-op with 200 workers and 20 soldiers each, all at work, waves of hundreds (each calls
  theirs; `hud-perf` for the cost, its `cpu` line splitting the page's time into feeds, game,
  render and HUD; the display caps fps, so judge by ms of cpu and GPU a frame). Natively:
  `perf::horde_worker` (the worker's ms a tick) and `perf::horde_page` (the page's frame) -
  `&worker=0` run the simulation on the page thread instead of the worker - `&time=<hour>` draw the
  lighting at that hour (`&time=0` midnight, `&time=18` dusk; lighting only, not the simulation).
- The world takes a few seconds to generate ("Generating the world…"); wait before acting.

## 3. Drive it

- Click the canvas once to focus it, then keys: tools `1`-`9`/`0` (1 Select, 2 Dig, 3 Chop,
  4 Wall, 5 Stairs, 6 Doorway, …), `Space` build menu (grouped: Construction, Economy,
  Defense, Units), `T` train worker, `Y` recruit, `R` recall (turns a doorway when that tool is
  selected), `N` call the wave, `K` tech tree, `M` building material (Wall/Block tools), `Esc` pause menu /
  close panels.
- Area tools: `left_click_drag` across the ground, then confirm the bubble: the
  `Confirm (Enter)` button (`find "Confirm"`), or press Enter.
- Screenshot coordinates are in the latest screenshot's frame; take one before clicking by
  coordinate after anything changed.

## 4. Read state

Prefer JavaScript over screenshots for facts:

```js
[document.getElementById('resources').innerText,      // stock, power, population
 document.getElementById('hud-banner').innerText,     // wave / build phase
 document.getElementById('jobs').innerText,           // job panel
 document.getElementById('jobs').scrollWidth <= document.getElementById('jobs').clientWidth] // no sideways scroll
```

Other ids: `hud-status`, `keep-text`, `building-card` (`bc-*` buttons, `bc-trades`), `materials`, `confirm` /
`confirm-text`, `tech-tree` / `tech-body`, `upgrade-toast`, `menu` (pause), `gameover`,
`saves-menu`, `radial`, `overlay`. Check `read_console_messages` (`onlyErrors`) for panics; the
log line `simulation: worker thread` confirms the worker started.

To drive an `<input type=range>`: set `.value`, then dispatch `input` and `change` events
(bubbling) - that's what the page listens for.

## 5. Multiplayer

Run a throwaway server on another port (never restart the user's on 9000):
`target/release/vs-server --port 9001` (build it with
`cargo build --release -p vs-server`). Open two tabs on
`?mode=mp&server=ws://127.0.0.1:9001/ws` (`tabs_create` makes a background tab - a good test of
a hidden tab keeping up). One tab hosts a lobby, the other joins, the host starts. Expect the
status `Multiplayer · player 1 of 2 · … · ping N ms`, and no errors in the server log. In a
match Enter opens the chat box: confirm bubbles with their button, and blur the chat input
(`document.activeElement.blur()`) if keys stop reaching the game. Reloading a tab rejoins.
Stop the server and close the extra tab after.

## Performance

`hud-perf`'s `Worker` line reads e.g. `30 ticks/s × 0.19 ms · feeds 0.01 ms (0.1 KB)`:
the simulation worker's time per tick, relaying the feeds and their size per tick; `Page` is
the main thread's time per frame (smoothed, so give it ~30 s after loading). The pane reports itself hidden, so
its fps is throttled (~30): compare the cpu numbers, not fps. For simulation-side costs without
the browser: `cargo tg -- --ignored perf::replication_cost --nocapture --test-threads=1` and the
`stutter::` benchmarks.

## Pitfalls

- `find` only matches visible elements: check `innerHTML` for things scrolled out of view.
- The pane is small and the HUD covers most of it. To look at the world itself, hide the panels
  for the screenshot (`['right','bottom','top','minimap'].forEach(id => document.getElementById(id).style.visibility = 'hidden')`,
  after the game has started) and zoom the camera with the wheel.
- `ref_N` handles go stale when the HUD re-renders (often every 0.1 s): `find` again right
  before using one.
- Panels re-render from game state; a click that does nothing usually means the command was
  refused (not affordable, locked, no room) - read the button's `title` or the card text.
- Folder pickers and other browser dialogs need the user's click: leave saving to a folder
  unverified rather than working around it, and say so.
