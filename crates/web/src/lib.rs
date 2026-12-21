//! Browser entry point. Owns the canvas, DOM input events, the frame loop, the renderer and the
//! HTML HUD, and forwards everything to the platform-neutral game `App`.

#![allow(clippy::disallowed_methods)] // UI only: not simulation state

#![cfg(target_arch = "wasm32")]

mod disk;
mod graphics;
mod icons;
mod menus;
mod net;
mod radial;
mod sim_link;
mod sim_worker;
mod touch;

use std::cell::RefCell;
use std::rc::Rc;

use radial::Radial;
use vs_core::{App, Input, Key, MouseButton, SimControl};
use vs_game::hud::HudState;
use vs_game::menu::MenuAction;
use vs_render::{RenderQueue, Renderer};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{Document, Element, HtmlCanvasElement, HtmlElement, KeyboardEvent, MouseEvent, WheelEvent};

struct State {
    app: App,
    renderer: Renderer,
    canvas: HtmlCanvasElement,
    /// Graphics settings (this device's).
    graphics: graphics::Graphics,
    /// When the last frame was drawn (ms), for the frame-rate cap.
    last_drawn: f64,
    last_time: f64,
    fps: f32,
    /// Milliseconds the page spends per frame on the main thread (smoothed).
    frame_cpu: f32,
    /// This frame's main-thread time so far by part (ms): taking what came in (the feeds,
    /// meshes), the game's frame (controls, drawing lists), rendering.
    frame_parts: [f64; 3],
    /// [`State::frame_parts`] and the rest (HUD and panels), smoothed (ms).
    parts_avg: [f32; 4],
    hud_timer: f32,
    last_tool: Option<usize>,
    radial: Radial,
    /// Last HTML written to panels that are rebuilt wholesale (skip DOM work if unchanged).
    last_resources: String,
    last_players: String,
    last_offers: String,
    /// The player the trade dialog is open for.
    trade_with: Option<u8>,
    /// Tried to rejoin a match from before a reload (once per page).
    rejoin_tried: bool,
    /// Out of the match (or it's over) but watching on: the game-over screen stays away.
    watching: bool,
    /// Forgot the way back into this match (it's over for us).
    rejoin_forgotten: bool,
    last_gameover: String,
    last_jobs: String,
    last_materials: String,
    last_trades: String,
    /// The simulation worker's latest timings (ms per tick, ms capturing, KB per frame).
    sim_perf: Option<SimPerf>,
    /// The simulation's costliest systems over its last second (name, ms a tick, worst ms).
    sim_systems: Vec<(String, f32, f32)>,
    /// The performance overlay is showing (F3, or the graphics dialog).
    show_perf: bool,
    /// Always daytime light (the graphics dialog), put into whichever game is running.
    always_day: bool,
    /// `?slow=N`: act as if the CPU were N times slower (development aid).
    slowdown: Option<f32>,
    /// Frames handed to the GPU that it hasn't finished.
    gpu_queued: u64,
    /// How long the GPU takes to finish a frame after it's handed over (ms, smoothed).
    gpu_ms: f32,
    /// Camera focus last sent to the simulation worker (for its meshing order).
    sent_focus: Option<vs_core::glam::Vec3>,
    /// The single-player screen's choices: creative (else survival), and the map.
    creative_pick: bool,
    map_pick: menus::MapPick,
    /// This state itself, for async work (save files) to come back to.
    me: std::rc::Weak<RefCell<State>>,
    /// Save files listed on the saved-games screen, and where its Back button goes.
    save_files: Vec<disk::SaveFile>,
    saves_back: menus::Screen,
    /// Minimap terrain version last uploaded, and the offscreen canvas holding it.
    minimap_version: u32,
    minimap_terrain: Option<HtmlCanvasElement>,
    /// The start-picking map: the config it's of (as JSON), its picture, the map's half-size in
    /// blocks, and the suggested sites.
    pick_map: Option<(String, HtmlCanvasElement, i32, Vec<vs_core::glam::IVec2>)>,
    /// Settings of the current game (reused by Restart).
    config: vs_game::maps::GameConfig,
    screen: menus::Screen,
    editor: Option<menus::Editor>,
    saved: Vec<menus::SavedMap>,
    /// Playing over the network (`?mode=mp`).
    net: Option<net::NetSession>,
    /// The simulation worker, when the game runs on one: `app` is then a mirror that only
    /// draws (see `vs_game::replica`).
    sim: Option<sim_link::SimLink>,
    /// Pause state last sent to the worker.
    sent_paused: Option<bool>,
    /// A multiplayer game (through the worker or `net`).
    multiplayer: bool,
    /// Multiplayer through the worker, before the server has said anything.
    mp_waiting: bool,
    /// What the lobby screens show, and when the list of open lobbies was last asked for.
    lobby_ui: vs_net_protocol::LobbyUi,
    last_list: f64,
    /// The server has started the match: the lobby screens are over.
    mp_started: bool,
    /// Waiting for the simulation worker to send the world of a game it started or loaded.
    awaiting_world: bool,
    /// The level a keep upgrade in progress leads to (to say when it's done).
    upgrading_to: Option<u8>,
    /// The tech tree panel is open (and the HTML last written to it).
    tech_open: bool,
    last_tech: String,
}

impl State {
    fn in_menu(&self) -> bool {
        self.screen != menus::Screen::None
    }

    fn show(&mut self, screen: menus::Screen) {
        self.screen = screen;
        slop_playing(screen == menus::Screen::None);   // playtime counts in the game, not the menus
        if let Some(d) = doc() {
            menus::show(&d, screen);
            // The in-game HUD hides behind front-end screens.
            if let Some(body) = d.body() {
                let _ = body.class_list().toggle_with_force("in-menu", screen != menus::Screen::None);
            }
        }
        // The world behind the menus doesn't run.
        if screen != menus::Screen::None {
            if self.tech_open {
                self.set_tech_open(false);
            }
            *self.app.world.resource_mut::<vs_game::menu::Menu>() = Default::default();
            self.app.world.resource_mut::<SimControl>().paused = true;
            self.close_radial();
        }
    }

    fn start_game(&mut self, config: vs_game::maps::GameConfig) {
        self.show(menus::Screen::None);
        // With a simulation worker it generates the world and sends it (see `sim_frame`).
        if let Some(sim) = &mut self.sim {
            sim.send(&vs_game::replica::ToSim::Start(config.clone()));
            // `?bench=busy`: a busy game to measure; `?bench=horde`: the biggest game we aim to
            // run well, eight players with 50 units each and waves of hundreds (development aids).
            match menus::url_flag("bench").as_deref() {
                Some("busy") => sim.send(&vs_game::replica::ToSim::Bench { horde: false }),
                Some("horde") => sim.send(&vs_game::replica::ToSim::Bench { horde: true }),
                _ => {}
            }
            self.config = config;
            self.await_world("Generating the world…");
            return;
        }
        self.app = vs_game::build_app_with(&config);
        self.config = config;
        self.reset_views();
    }

    /// The single-player screen, with this map picked.
    fn show_single(&mut self, pick: menus::MapPick) {
        self.map_pick = pick;
        if let Some(d) = doc() {
            menus::render_maps(&d, &self.saved, pick);
            menus::render_mode(&d, self.creative_pick);
        }
        self.show(menus::Screen::Single);
    }

    /// Show or hide the tech tree.
    fn set_tech_open(&mut self, open: bool) {
        self.tech_open = open;
        if let Some(el) = element("tech-tree") {
            let _ = el.style().set_property("display", if open { "flex" } else { "none" });
        }
        if open {
            self.last_tech.clear();
            self.render_tech();
        }
    }

    /// Fill the tech tree: each keep level with what it unlocks, marked done, current or
    /// locked; the next one with its upgrade button (or the upgrade's progress).
    fn render_tech(&mut self) {
        let world = &self.app.world;
        let records = world.resource::<vs_game::records::Records>();
        let keep = &vs_game::known::my_keep(records);
        let stock = &vs_game::known::stockpile(records);
        let mut html = String::from(r#"<div class="tech-tiers">"#);
        for t in vs_game::tech::tiers(world.resource::<vs_game::rules::RuleBook>()).iter() {
            let (class, state) = match t.level {
                l if l < keep.level => ("done", ":check: Unlocked".to_string()),
                l if l == keep.level => ("current", ":star: Your keep".to_string()),
                l if l == keep.level + 1 => ("next", format!(":lock: {}", t.cost.clone().unwrap_or_default())),
                _ => ("locked", format!(":lock: {}", t.cost.clone().unwrap_or_default())),
            };
            html.push_str(&format!(
                r#"<div class="tier {class}"><div class="tier-head" title="{}"><span class="lvl">Level {}</span><b>{}</b><span class="state">{}</span></div><ul>"#,
                escape(t.summary),
                t.level,
                escape(t.name),
                icons::rich(&state)
            ));
            for u in &t.unlocks {
                html.push_str(&format!(r#"<li title="{}"><span class="icon">{}</span><span class="what"><b>{}</b><small>{}</small></span></li>"#, escape(&format!("{}: {}", u.group, u.detail)), icons::icon(u.icon), escape(&u.name), escape(&u.detail)));
            }
            html.push_str("</ul>");
            if t.level == keep.level + 1 {
                match keep.upgrading {
                    Some(left) => {
                        let done = (1.0 - left / vs_game::keep::UPGRADE_SECS).clamp(0.0, 1.0);
                        html.push_str(&format!(r#"<div class="tier-progress"><div style="width:{:.0}%"></div></div><p class="tier-sum">Upgrading… {:.0}s left</p>"#, done * 100.0, left.ceil()));
                    }
                    None => {
                        let ok = keep.next_upgrade().is_some_and(|(c, _)| stock.0.can_afford(&c));
                        html.push_str(&format!(
                            r#"<button class="primary{}" data-ui="tech:upgrade" title="{}">Upgrade keep</button>"#,
                            if ok { "" } else { " disabled" },
                            if ok { "Workers bring the materials, then the upgrade takes a while" } else { "Not enough materials yet" }
                        ));
                    }
                }
            }
            html.push_str("</div>");
        }
        html.push_str("</div>");
        if html != self.last_tech
            && let Some(body) = element("tech-body")
        {
            body.set_inner_html(&html);
            self.last_tech = html;
        }
    }

    /// Wait for the simulation worker's world (the mirror is built from it when it arrives).
    fn await_world(&mut self, what: &str) {
        self.awaiting_world = true;
        show_overlay(what);
    }

    /// Forget what was drawn for the previous game.
    fn reset_views(&mut self) {
        self.renderer.clear_meshes();
        self.last_tool = None;
        self.last_resources.clear();
        self.last_players.clear();
        self.last_gameover.clear();
        self.last_jobs.clear();
        self.minimap_version = u32::MAX;
    }

    /// Continue a save game, given as the save file's text. With a simulation worker, the
    /// worker loads it and sends its world back; otherwise it loads here.
    fn load_json(&mut self, json: String) {
        if let Some(sim) = &mut self.sim {
            sim.send(&vs_game::replica::ToSim::Load(json));
            self.show(menus::Screen::None);
            self.await_world("Loading the saved game…");
            return;
        }
        match vs_game::save::load_json(&json) {
            Ok(app) => self.load_game(app),
            Err(e) => alert(&format!("Could not load that save: {e}")),
        }
    }

    /// Switch to a game loaded from a save file (without a simulation worker).
    fn load_game(&mut self, app: App) {
        self.config = app.world.resource::<vs_game::maps::GameConfig>().clone();
        self.app = app;
        self.renderer.clear_meshes();
        self.last_tool = None;
        self.last_resources.clear();
        self.last_players.clear();
        self.last_gameover.clear();
        self.last_jobs.clear();
        self.show(menus::Screen::None);
    }

    /// Save the running game: into the save folder (asking for it the first time), or as a
    /// download where browsers can't write to folders.
    fn save_game(&mut self) {
        // The simulation worker has the whole game (the mirror only what's drawn): it writes the
        // save and sends it back (see `write_save`).
        if let Some(sim) = &mut self.sim {
            sim.send(&vs_game::replica::ToSim::Save);
            return;
        }
        let json = vs_game::save::to_json(&mut self.app.world);
        self.write_save(json);
    }

    /// Troubleshooting: the game's state (workers, jobs, a save) as a download.
    fn capture_state(&mut self) {
        if let Some(sim) = &mut self.sim {
            sim.send(&vs_game::replica::ToSim::Capture);
            return;
        }
        let json = vs_game::replica::capture(&mut self.app.world);
        self.write_capture(json);
    }

    fn write_capture(&mut self, json: String) {
        let tick = self.app.world.resource::<vs_core::Time>().tick;
        match download(&format!("voxel-siege-state-tick{tick}.json"), &json) {
            Ok(()) => toast("State captured: send that file along with what you saw"),
            Err(e) => alert(&format!("Could not save the state: {e}")),
        }
    }

    /// Store a save game: in the save folder, or as a download.
    fn write_save(&mut self, json: String) {
        let wave = self.app.world.resource::<vs_game::records::Records>().player.as_ref().map_or(0, |p| p.wave.number);
        let mins = self.app.world.resource::<vs_core::Time>().tick / (vs_game::FIXED_HZ as u64 * 60);
        if !disk::supported() {
            if let Err(e) = download(&format!("voxel-siege-wave{wave}-{mins}min.json"), &json) {
                alert(&format!("Could not save: {e}"));
            }
            return;
        }
        let name = disk::file_name(wave, mins);
        wasm_bindgen_futures::spawn_local(async move {
            match disk::write(&name, &json).await {
                Ok(folder) => toast(&format!("Saved to {folder}/{name}")),
                Err(e) if e.contains("abort") => toast("Not saved: no folder chosen"),
                Err(e) => alert(&format!("Could not save: {e}")),
            }
        });
    }

    /// The saved-games screen (save folder), or the file picker where there are no folders.
    fn open_saves(&mut self) {
        if !disk::supported() {
            if let Some(input) = element("load-file") {
                input.click();
            }
            return;
        }
        if self.screen != menus::Screen::Saves {
            self.saves_back = self.screen;
        }
        self.save_files.clear();
        menus::render_saves(&self.save_files, None, "Reading the save folder…");
        self.show(menus::Screen::Saves);
        self.refresh_saves();
    }

    /// Read the save folder again and redraw the list.
    fn refresh_saves(&self) {
        let me = self.me.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let folder = disk::folder().await;
            let (files, note) = match (&folder, disk::list().await) {
                (None, _) => (Vec::new(), "No save folder yet: choose one, or save a game to pick it.".to_string()),
                (Some(_), Ok(f)) if f.is_empty() => (f, "No saved games in this folder yet.".to_string()),
                (Some(_), Ok(f)) => (f, String::new()),
                (Some(_), Err(e)) => (Vec::new(), format!("Can't read the folder: {e}")),
            };
            menus::render_saves(&files, folder.as_deref(), &note);
            if let Some(s) = me.upgrade() {
                s.borrow_mut().save_files = files;
            }
        });
    }

    /// Load the `i`th listed save file.
    fn load_save_file(&mut self, i: usize) {
        let Some(file) = self.save_files.get(i).cloned() else { return };
        let me = self.me.clone();
        wasm_bindgen_futures::spawn_local(async move {
            match (disk::read(&file.name).await, me.upgrade()) {
                (Ok(json), Some(s)) => s.borrow_mut().load_json(json),
                (Err(e), _) => alert(&format!("Could not load {}: {e}", file.name)),
                _ => {}
            }
        });
    }

    /// A request to the multiplayer server (through the worker, or on this thread without one).
    fn send_lobby(&mut self, msg: vs_net_protocol::ClientMsg) {
        if let Some(sim) = &mut self.sim {
            if let Ok(json) = serde_json::to_string(&msg) {
                sim.send(&vs_game::replica::ToSim::Lobby(json));
            }
        } else if let Some(net) = &self.net {
            net.send(&msg);
        }
    }

    /// Clicks on the lobby screens (`data-ui="lobby:<what>[:<code>]"`).
    fn lobby_action(&mut self, action: &str) {
        use vs_net_protocol::ClientMsg;
        let Some(d) = doc() else { return };
        let (what, arg) = action.split_once(':').unwrap_or((action, ""));
        let form = menus::read_lobby_form(&d);
        match what {
            "refresh" => self.send_lobby(ClientMsg::ListLobbies),
            "create" => self.send_lobby(ClientMsg::CreateLobby { name: form.lobby_name, player: form.player, max_players: form.max_players, mode: form.mode, private: form.private }),
            "join" => self.send_lobby(ClientMsg::JoinLobby { code: arg.to_string(), player: form.player }),
            "joincode" => self.send_lobby(ClientMsg::JoinLobby { code: form.code, player: form.player }),
            "leave" => {
                store_rejoin(None);
                self.send_lobby(ClientMsg::LeaveLobby)
            }
            "start" => self.send_lobby(ClientMsg::StartGame),
            "end" => self.send_lobby(ClientMsg::EndMatch),
            "back" => set_search(""),
            _ => {}
        }
    }

    /// The lobby side of the server connection changed: show the lobby screens (the list of
    /// lobbies, or the lobby we're in), unless the match has already started.
    fn apply_lobby(&mut self, ui: vs_net_protocol::LobbyUi) {
        if self.mp_started {
            return;
        }
        // Back after a reload in the middle of a match: try to get into it again first.
        if ui.ready && ui.lobby.is_none() && !self.rejoin_tried {
            self.rejoin_tried = true;
            if let Some((code, token)) = load_rejoin() {
                self.lobby_ui = ui;
                self.mp_waiting = true;
                show_overlay("Getting you back into your game…");
                if let Some(sim) = &mut self.sim {
                    sim.send(&vs_game::replica::ToSim::Rejoin(code, token));
                } else if let Some(net) = &mut self.net {
                    net.try_rejoin(code, token);
                }
                return;
            }
        }
        if self.mp_waiting && self.rejoin_tried && load_rejoin().is_some() {
            // (Still waiting to hear whether the rejoin worked.)
            self.lobby_ui = ui;
            return;
        }
        self.mp_waiting = false;
        hide_overlay();
        if let Some(d) = doc() {
            menus::render_lobby(&d, &ui, &self.saved);
        }
        self.render_start_pick(&ui);
        let screen = if ui.lobby.is_some() { menus::Screen::LobbyRoom } else { menus::Screen::LobbyBrowser };
        self.lobby_ui = ui;
        if self.screen != screen {
            self.show(screen);
        }
    }

    /// Picking starts: the map with suggested sites, everyone's picks, the time left.
    fn render_start_pick(&mut self, ui: &vs_net_protocol::LobbyUi) {
        let Some(el) = element("start-pick") else { return };
        let Some((lobby, p)) = ui.lobby.as_ref().and_then(|l| l.picking.as_ref().map(|p| (l, p))) else {
            let _ = el.class_list().remove_1("open");
            return;
        };
        let _ = el.class_list().add_1("open");
        set_text("pick-timer", &format!("{} s left · the match starts when time is up or everyone has picked", p.seconds_left));
        // The map's picture, made once per match config.
        let key = serde_json::to_string(&p.config).unwrap_or_default();
        if self.pick_map.as_ref().is_none_or(|m| m.0 != key)
            && let Ok(config) = p.config.to_config()
        {
            const N: u32 = 220;
            let plugin = vs_game::world::WorldPlugin::for_config(&config);
            let half = (config.world.half_chunks * vs_voxel::CHUNK_SIZE) as i32;
            let t = &plugin.terrain;
            let mut px = Vec::with_capacity((N * N * 4) as usize);
            for z in 0..N {
                for x in 0..N {
                    let wx = -half + ((x as f32 + 0.5) * (2 * half) as f32 / N as f32) as i32;
                    let wz = -half + ((z as f32 + 0.5) * (2 * half) as f32 / N as f32) as i32;
                    let c = t.column(wx, wz);
                    let rgb = if c.river || c.height <= t.water_level {
                        [40, 95, 160]
                    } else if c.beach {
                        [214, 196, 140]
                    } else {
                        let up = (c.height - t.water_level).clamp(0, 40) as f32 / 40.0;
                        if up > 0.55 { [(120.0 + 80.0 * up) as u8, (118.0 + 70.0 * up) as u8, (110.0 + 70.0 * up) as u8] } else { [(80.0 + 60.0 * up) as u8, (140.0 - 20.0 * up) as u8, (70.0 + 20.0 * up) as u8] }
                    };
                    px.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                }
            }
            if let Some(off) = doc().and_then(|d| d.create_element("canvas").ok()).map(|c| c.unchecked_into::<HtmlCanvasElement>()) {
                off.set_width(N);
                off.set_height(N);
                if let (Some(ctx), Ok(img)) = (
                    off.get_context("2d").ok().flatten().and_then(|c| c.dyn_into::<web_sys::CanvasRenderingContext2d>().ok()),
                    web_sys::ImageData::new_with_u8_clamped_array_and_sh(wasm_bindgen::Clamped(&px), N, N),
                ) {
                    let _ = ctx.put_image_data(&img, 0.0, 0.0);
                }
                self.pick_map = Some((key, off, half, plugin.keep_sites.clone()));
            }
        }
        let Some((_, picture, half, suggested)) = &self.pick_map else { return };
        let Some(canvas) = element("pick-map").and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok()) else { return };
        let Some(ctx) = canvas.get_context("2d").ok().flatten().and_then(|c| c.dyn_into::<web_sys::CanvasRenderingContext2d>().ok()) else { return };
        let (w, h) = (canvas.width() as f64, canvas.height() as f64);
        ctx.set_image_smoothing_enabled(false);
        let _ = ctx.draw_image_with_html_canvas_element_and_dw_and_dh(picture, 0.0, 0.0, w, h);
        let to_px = |x: i32, z: i32| (((x + half) as f64 / (2 * half) as f64) * w, ((z + half) as f64 / (2 * half) as f64) * h);
        // Good spots, ringed.
        ctx.set_stroke_style_str("rgba(255,255,255,0.75)");
        ctx.set_line_width(2.0);
        for s in suggested {
            let (x, y) = to_px(s.x, s.y);
            ctx.begin_path();
            let _ = ctx.arc(x, y, 9.0, 0.0, std::f64::consts::TAU);
            ctx.stroke();
        }
        // Everyone's picks, in their colours (yours with a white ring).
        for (i, pick) in p.picks.iter().enumerate() {
            let Some([x, z]) = pick else { continue };
            let (px, py) = to_px(*x, *z);
            let [r, g, b] = vs_game::players::color_rgb(vs_game::players::PlayerId(i as u8));
            ctx.set_fill_style_str(&format!("rgb({r},{g},{b})"));
            ctx.begin_path();
            let _ = ctx.arc(px, py, 7.0, 0.0, std::f64::consts::TAU);
            ctx.fill();
            ctx.set_stroke_style_str(if i == lobby.you as usize { "#ffffff" } else { "rgba(0,0,0,0.7)" });
            ctx.set_line_width(if i == lobby.you as usize { 3.0 } else { 1.5 });
            ctx.stroke();
        }
        let rows: String = lobby
            .players
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let [r, g, b] = vs_game::players::color_rgb(vs_game::players::PlayerId(i as u8));
                let state = if p.picks.get(i).copied().flatten().is_some() { "picked" } else { "choosing…" };
                format!(
                    r#"<div class="lobby-row"><div class="lobby-info"><b><span class="dot" style="background:rgb({r},{g},{b})"></span>{}{}</b><span>{state}</span></div></div>"#,
                    escape(name),
                    if i == lobby.you as usize { " (you)" } else { "" }
                )
            })
            .collect();
        if let Some(list) = element("pick-players") {
            list.set_inner_html(&rows);
        }
    }

    /// The host ended the match: out of the game, into the lobby room again.
    fn back_to_lobby(&mut self) {
        self.mp_started = false;
        self.watching = false;
        self.rejoin_forgotten = false;
        if let Some(el) = element("gameover") {
            let _ = el.style().set_property("display", "none");
        }
        let ui = self.lobby_ui.clone();
        self.apply_lobby(ui);
    }

    /// The server wouldn't let us back into the match: on to the lobbies as usual.
    fn rejoin_failed(&mut self) {
        self.mp_waiting = false;
        let ui = self.lobby_ui.clone();
        self.apply_lobby(ui);
    }

    /// The match started: out of the lobby screens, into the game.
    fn lobby_over(&mut self) {
        self.mp_started = true;
        if let Some(el) = element("start-pick") {
            let _ = el.class_list().remove_1("open");
        }
        self.mp_waiting = false;
        hide_overlay();
        self.show(menus::Screen::None);
    }

    /// Show or hide the performance overlay (remembered).
    fn set_show_perf(&mut self, on: bool) {
        self.show_perf = on;
        store_flag(PERF_KEY, on);
        if let Some(body) = doc().and_then(|d| d.body()) {
            let _ = body.class_list().toggle_with_force("perf", on);
        }
        if let Some(c) = element("gfx-perf").and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok()) {
            c.set_checked(on);
        }
    }

    /// Always daytime light, or the day/night cycle (remembered).
    fn set_always_day(&mut self, on: bool) {
        store_flag(DAY_KEY, on);
        self.always_day = on;
        if let Some(c) = element("gfx-day").and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok()) {
            c.set_checked(on);
        }
    }

    /// Use (and remember) these graphics settings.
    fn set_graphics(&mut self, g: graphics::Graphics) {
        self.graphics = g;
        g.store();
        self.renderer.set_quality(g.quality());
        if let Some(d) = doc() {
            g.show(&d);
        }
    }

    /// Clicks on menu elements carrying `data-ui="…"`.
    fn handle_ui(&mut self, action: &str) {
        let Some(d) = doc() else { return };
        let mut parts = action.split(':');
        match (parts.next(), parts.next(), parts.next().and_then(|n| n.parse::<usize>().ok())) {
            (Some("main-menu"), ..) => {
                // Leaving on purpose: don't drop back into the match on the next visit.
                store_rejoin(None);
                self.show(menus::Screen::Main);
            }
            (Some("gameover"), Some("watch"), _) => self.watching = true,
            (Some("graphics"), ..) => {
                self.graphics.show(&d);
                if let Some(el) = element("graphics") {
                    let _ = el.class_list().add_1("open");
                }
            }
            (Some("graphics-close"), ..) => {
                if let Some(el) = element("graphics") {
                    let _ = el.class_list().remove_1("open");
                }
            }
            (Some("gfx"), Some(name), _) => {
                if let Some(g) = graphics::Graphics::preset(name) {
                    self.set_graphics(g);
                }
            }
            (Some("save-game"), ..) => self.save_game(),
            (Some("capture-state"), ..) => self.capture_state(),
            // Multiplayer is a page of its own (reload with ?mode=mp): it connects to the server
            // and the lobby screens take over.
            (Some("multiplayer"), ..) => set_search("mode=mp"),
            (Some("lobby"), ..) => self.lobby_action(action.strip_prefix("lobby:").unwrap_or_default()),
            (Some("load-game"), ..) if self.multiplayer => {
                alert("Loading a save isn't possible in a multiplayer game.");
            }
            (Some("load-game"), ..) => self.open_saves(),
            (Some("saves"), Some("load"), Some(i)) => self.load_save_file(i),
            (Some("saves"), Some("delete"), Some(i)) => {
                let Some(file) = self.save_files.get(i).cloned() else { return };
                let sure = web_sys::window().and_then(|w| w.confirm_with_message(&format!("Delete {}? This can't be undone.", file.name)).ok());
                if sure == Some(true) {
                    let me = self.me.clone();
                    wasm_bindgen_futures::spawn_local(async move {
                        if let Err(e) = disk::delete(&file.name).await {
                            alert(&format!("Could not delete {}: {e}", file.name));
                        }
                        if let Some(s) = me.upgrade() {
                            s.borrow().refresh_saves();
                        }
                    });
                }
            }
            (Some("saves"), Some("folder"), _) => {
                let me = self.me.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    match disk::pick_folder().await {
                        Ok(_) => {
                            if let Some(s) = me.upgrade() {
                                s.borrow().refresh_saves();
                            }
                        }
                        Err(e) if e.contains("abort") => {}
                        Err(e) => alert(&format!("Could not use that folder: {e}")),
                    }
                });
            }
            (Some("saves"), Some("file"), _) => {
                if let Some(input) = d.get_element_by_id("load-file").and_then(|e| e.dyn_into::<HtmlElement>().ok()) {
                    input.click();
                }
            }
            // Buttons in rebuilt lists that act like a UI key: data-ui="ui:<code>".
            (Some("ui"), Some(code), _) => {
                if let Ok(code) = code.parse::<u8>() {
                    self.app.world.resource_mut::<Input>().tap_key(Key::Ui(code));
                }
            }
            (Some("tech"), Some("open"), _) if !self.in_menu() => self.set_tech_open(true),
            (Some("tech"), Some("close"), _) => self.set_tech_open(false),
            (Some("tech"), Some("upgrade"), _) => {
                self.app.world.resource_mut::<vs_game::actions::ActionQueue>().push(vs_game::actions::Action::Upgrade { target: vs_game::actions::UpgradeTarget::Keep });
            }
            (Some("saves"), Some("back"), _) => {
                let back = self.saves_back;
                self.show(back);
                if back == menus::Screen::None {
                    self.app.world.resource_mut::<SimControl>().paused = false;
                }
            }
            (Some("singleplayer"), ..) => {
                menus::render_enemy_settings(&d, &menus::load_enemy_settings());
                set_checked("single-fog", load_flag(FOG_KEY));
                self.saved = menus::load_saved();
                self.show_single(self.map_pick);
            }
            (Some("mode"), Some(mode), _) => {
                self.creative_pick = mode == "creative";
                store_flag(CREATIVE_KEY, self.creative_pick);
                menus::render_mode(&d, self.creative_pick);
            }
            (Some("pick"), Some(kind), Some(i)) => {
                let pick = if kind == "saved" { menus::MapPick::Saved(i) } else { menus::MapPick::Preset(i) };
                self.show_single(pick);
            }
            (Some("start"), ..) => {
                let map = match self.map_pick {
                    menus::MapPick::Preset(i) => vs_game::maps::presets().into_iter().nth(i).map(|p| p.map),
                    menus::MapPick::Saved(i) => self.saved.get(i).and_then(|(_, d)| vs_game::maps::painted_from_digits(d)).map(vs_game::maps::MapChoice::Painted),
                };
                let fog = is_checked("single-fog");
                store_flag(FOG_KEY, fog);
                if let Some(map) = map {
                    self.start_game(vs_game::maps::GameConfig { map, enemies: chosen_enemies(&d), creative: self.creative_pick, fog, ..Default::default() });
                }
            }
            (Some("enemies"), Some(n), _) => {
                if let Some((_, s)) = n.parse::<usize>().ok().and_then(|i| vs_game::maps::EnemySettings::presets().get(i).copied()) {
                    menus::render_enemy_settings(&d, &s);
                }
            }
            (Some("editor"), ..) => {
                let ed = menus::Editor::new(vs_game::maps::blank_map(), None);
                menus::set_map_name(&d, &format!("My map {}", self.saved.len() + 1));
                self.show(menus::Screen::Editor);
                menus::render_editor(&d, &ed);
                self.editor = Some(ed);
            }
            (Some("edit"), Some("saved"), Some(i)) => {
                if let Some((name, digits)) = self.saved.get(i).cloned()
                    && let Some(m) = vs_game::maps::painted_from_digits(&digits)
                {
                    let ed = menus::Editor::new(m, Some(i));
                    menus::set_map_name(&d, &name);
                    self.show(menus::Screen::Editor);
                    menus::render_editor(&d, &ed);
                    self.editor = Some(ed);
                }
            }
            (Some("delete"), Some("saved"), Some(i)) => {
                if i < self.saved.len() {
                    self.saved.remove(i);
                    menus::store_saved(&self.saved);
                    // (The maps after it move up one.)
                    let pick = match self.map_pick {
                        menus::MapPick::Saved(p) if p == i => menus::MapPick::Preset(0),
                        menus::MapPick::Saved(p) if p > i => menus::MapPick::Saved(p - 1),
                        pick => pick,
                    };
                    self.show_single(pick);
                }
            }
            (Some("brush"), Some(b), _) => {
                if let (Some(ed), Some(biome)) = (self.editor.as_mut(), b.parse::<u8>().ok().and_then(vs_voxel::biomes::Biome::from_u8)) {
                    ed.brush = biome;
                    menus::render_editor(&d, ed);
                }
            }
            (Some("clear-map"), ..) => {
                if let Some(ed) = self.editor.as_mut() {
                    ed.map = vs_game::maps::blank_map();
                    menus::redraw_editor(&d, ed);
                }
            }
            (Some("save-map"), ..) => {
                if let Some(ed) = self.editor.take() {
                    let mut name = menus::map_name(&d);
                    if name.is_empty() {
                        name = format!("My map {}", self.saved.len() + 1);
                    }
                    let entry = (name, ed.map.to_digits());
                    let i = ed.editing.filter(|&i| i < self.saved.len()).unwrap_or(self.saved.len());
                    if i < self.saved.len() {
                        self.saved[i] = entry;
                    } else {
                        self.saved.push(entry);
                    }
                    menus::store_saved(&self.saved);
                    // Ready to play it.
                    menus::render_enemy_settings(&d, &menus::load_enemy_settings());
                    set_checked("single-fog", load_flag(FOG_KEY));
                    self.show_single(menus::MapPick::Saved(i));
                }
            }
            (Some("order"), Some("look"), Some(id)) if !self.in_menu() => {
                // Point the camera at where this job's work is.
                let focus = self.app.world.resource::<HudState>().orders.iter().find(|o| o.id == id as u32).and_then(|o| o.focus);
                if let Some([x, _, z]) = focus {
                    let mut cam = self.app.world.resource_mut::<vs_game::controls::RtsCamera>();
                    cam.focus.x = x;
                    cam.focus.z = z;
                }
            }
            (Some("order"), Some(what), Some(id)) if !self.in_menu() => {
                use vs_game::actions::{Action, ActionQueue};
                let order = id as u32;
                let set = |priority, workers, max| Action::SetOrder { order, priority, workers, max };
                let cmd = match what {
                    "up" | "down" => {
                        // One place up or down the list (the top stays the top).
                        let list = &self.app.world.resource::<vs_game::records::Records>().orders;
                        let Some(rank) = list.iter().position(|o| o.order == order) else { return };
                        set(Some(if what == "up" { rank.saturating_sub(1) } else { rank + 1 } as u32), None, None)
                    }
                    "capdown" | "capup" => {
                        let Some(o) = self.app.world.resource::<HudState>().orders.iter().find(|o| o.id == order).cloned() else { return };
                        // From "no limit" a step down starts at the workers there are; a step up
                        // to or past them is "no limit" again.
                        let workers = o.all_workers.max(1);
                        let up = what == "capup";
                        let next = if up { o.cap.unwrap_or(workers) + 1 } else { o.cap.unwrap_or(workers).saturating_sub(1) };
                        set(None, None, Some(if up && (o.cap.is_none() || next >= workers) { None } else { Some(next) }))
                    }
                    "workers-" | "workers+" | "max-" | "max+" => {
                        let Some(o) = self.app.world.resource::<HudState>().orders.iter().find(|o| o.id == order).cloned() else { return };
                        let (mut reserved, mut max) = (o.reserved, o.cap);
                        match what {
                            "workers-" => reserved = reserved.saturating_sub(1),
                            "workers+" => reserved += 1,
                            // Down from "all" starts at the workers there are.
                            "max-" => max = Some(max.unwrap_or(o.all_workers).saturating_sub(1)),
                            // Up past the workers there are is "all" again.
                            _ => max = max.map(|m| m + 1).filter(|&m| m < o.all_workers),
                        }
                        set(None, Some(reserved), Some(max))
                    }
                    "cancel" => Action::CancelOrder { order },
                    _ => return,
                };
                self.app.world.resource_mut::<ActionQueue>().push(cmd);
            }
            _ => log::warn!("unknown ui action {action}"),
        }
    }
    fn viewport(&self) -> (f32, f32) {
        (self.canvas.client_width() as f32, self.canvas.client_height() as f32)
    }

    fn open_radial(&mut self, x: f32, y: f32) {
        let Some(d) = doc() else { return };
        let hud = self.app.world.resource::<HudState>();
        let (tools, active) = (hud.tools.clone(), hud.tool);
        let vp = self.viewport();
        self.radial.open_at(&d, &tools, active, x, y, vp, now());
    }

    fn close_radial(&mut self) {
        if let Some(d) = doc() {
            self.radial.close(&d);
        }
    }

    /// Act on the radial entry under the pointer: pick a tool (and close), or open/leave a
    /// group (and stay open). Nothing under the pointer just closes the menu.
    fn choose_radial(&mut self) {
        let Some(d) = doc() else { return };
        match self.radial.hovered_action() {
            Some(radial::Action::Pick(i)) => {
                self.app.world.resource_mut::<Input>().tap_key(Key::Ui(i));
                // Training and recruiting keep the menu open for more (until a click elsewhere).
                if ![vs_game::hud::UI_TRAIN_WORKER, vs_game::hud::UI_RECRUIT_SOLDIER, vs_game::hud::UI_RECRUIT_ARCHER].contains(&i) {
                    self.close_radial();
                }
            }
            Some(radial::Action::Open(g)) => self.radial.show_group(&d, Some(g)),
            Some(radial::Action::Back) => self.radial.show_group(&d, None),
            None => self.close_radial(),
        }
    }
}

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    let _ = console_log::init_with_level(log::Level::Info);
    // Loaded inside the simulation worker: no page here; `sim_worker_main` takes over.
    if web_sys::window().is_none() {
        return;
    }
    wasm_bindgen_futures::spawn_local(async {
        if let Err(e) = run().await {
            log::error!("{e}");
            show_overlay(&format!("Could not start: {e}"));
        }
    });
}

async fn run() -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    if menus::hashcheck_requested() {
        // The ten-minute standard check, compared with the golden hashes (same as the native
        // test and the headless `hashcheck` binary).
        show_overlay("Running the 10-minute determinism check…");
        // Let the browser paint the message before the long synchronous run.
        let _ = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::new(&mut |resolve, _| {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 50);
        }))
        .await;
        let start = now();
        let result = vs_game::determinism::run_check();
        let secs = (now() - start) / 1000.0;
        let text = match result {
            Ok(line) => format!("PASS: matches the golden hashes ({secs:.1}s)\nHASHES {line}"),
            Err(e) => format!("FAIL: {e} ({secs:.1}s)"),
        };
        log::info!("{text}");
        show_overlay(&text);
        return Ok(());
    }
    // The main menu shows right away (the renderer and the rest start behind it); nothing is
    // generated until a game is started.
    if menus::url_shortcut().is_none() && net::server_url().is_none() {
        menus::show(&document, menus::Screen::Main);
        if let Some(body) = document.body() {
            let _ = body.class_list().add_1("in-menu");
        }
        hide_overlay();
    }
    let canvas: HtmlCanvasElement = document
        .get_element_by_id("game")
        .ok_or("missing <canvas id=game>")?
        .dyn_into()
        .map_err(|_| "#game is not a canvas")?;

    let mut gfx = graphics::Graphics::load();
    let (w, h) = canvas_pixel_size(&canvas, gfx.pixel_ratio());
    canvas.set_width(w);
    canvas.set_height(h);

    // `?gl=1`: WebGL2 even where WebGPU works (to try the fallback).
    let mut renderer = Renderer::new(wgpu::SurfaceTarget::Canvas(canvas.clone()), w, h, menus::url_flag("gl").as_deref() == Some("1")).await?;
    // No graphics card (drawn by the CPU), and nothing chosen yet: start on Low.
    if !graphics::Graphics::saved() && graphics::Graphics::software(renderer.backend()) {
        log::info!("graphics: {} draws on the CPU: starting on Low", renderer.backend());
        gfx = graphics::Graphics::LOW;
        let (w, h) = canvas_pixel_size(&canvas, gfx.pixel_ratio());
        canvas.set_width(w);
        canvas.set_height(h);
        renderer.resize(w, h);
    }
    renderer.set_quality(gfx.quality());
    renderer.set_clock(now);
    // `?mode=survival[&map=N][&fog=1]` jumps straight into a game; otherwise the menu shows over a
    // paused world.
    let shortcut = menus::url_shortcut();
    let config = shortcut
        .and_then(|i| vs_game::maps::presets().into_iter().nth(i))
        .map(|p| vs_game::maps::GameConfig { map: p.map, enemies: menus::load_enemy_settings(), creative: menus::url_flag("mode").as_deref() == Some("creative"), fog: menus::url_flag("fog").as_deref() == Some("1"), ..Default::default() })
        .unwrap_or_default();
    // (`?bench=busy`: the first wave is a big one.)
    let mut config = config;
    match menus::url_flag("bench").as_deref() {
        Some("busy") => config.enemies.first_wave = 40,
        Some("horde") => config = vs_game::bench::horde_config(config.map),
        _ => {}
    }
    // The simulation runs on a worker thread unless the page can't start one (or
    // `?worker=0` asks it not to). The page's app is then a mirror for drawing, built from the
    // world the worker sends; until then, an empty stand-in.
    let mut sim = if menus::url_flag("worker").as_deref() == Some("0") { None } else { sim_link::SimLink::spawn() };
    // `?slow=N`: act as if the CPU were N times slower, and time the simulation's systems
    // (development aid; the F3 overlay shows the costliest).
    let slowdown = menus::url_flag("slow").and_then(|v| v.parse::<f32>().ok()).filter(|f| *f >= 1.0);
    if let (Some(f), Some(sim)) = (slowdown, sim.as_mut()) {
        sim.send(&vs_game::replica::ToSim::Slowdown(f));
    }
    log::info!("simulation: {}", if sim.is_some() { "worker thread" } else { "main thread" });
    // Nothing is generated until a game starts (from the menu, or right away with a
    // `?mode=survival` shortcut): until then the app is an empty stand-in.
    let app = vs_game::replica::build_mirror(vs_game::replica::WorldSnapshot::empty(&config));

    let state = Rc::new(RefCell::new(State {
        app,
        renderer,
        canvas: canvas.clone(),
        graphics: gfx,
        last_drawn: 0.0,
        last_time: now(),
        fps: 60.0,
        frame_cpu: 0.0,
        frame_parts: [0.0; 3],
        parts_avg: [0.0; 4],
        hud_timer: 0.0,
        last_tool: None,
        radial: Radial::default(),
        last_resources: String::new(),
        last_players: String::new(),
        last_offers: String::new(),
        trade_with: None,
        rejoin_tried: false,
        watching: false,
        rejoin_forgotten: false,
        last_gameover: String::new(),
        last_jobs: String::new(),
        last_materials: String::new(),
        last_trades: String::new(),
        sim_perf: None,
        sim_systems: Vec::new(),
        show_perf: load_flag(PERF_KEY) || slowdown.is_some(),
        always_day: load_flag(DAY_KEY),
        slowdown,
        gpu_queued: 0,
        gpu_ms: 0.0,
        sent_focus: None,
        creative_pick: load_flag(CREATIVE_KEY),
        map_pick: menus::MapPick::Preset(0),
        me: std::rc::Weak::new(),
        save_files: Vec::new(),
        saves_back: menus::Screen::Main,
        minimap_version: u32::MAX,
        minimap_terrain: None,
        pick_map: None,
        config,
        screen: menus::Screen::None,
        editor: None,
        saved: menus::load_saved(),
        net: None,
        sim,
        sent_paused: None,
        multiplayer: false,
        mp_waiting: false,
        lobby_ui: Default::default(),
        last_list: 0.0,
        mp_started: false,
        awaiting_world: false,
        upgrading_to: None,
        tech_open: false,
        last_tech: String::new(),
    }));
    state.borrow_mut().me = Rc::downgrade(&state);
    set_text("game-version", &format!("v{}", vs_game::save::VERSION));
    // The simulation runs on a worker thread unless the page can't start one (or
    // `?worker=0` asks it not to): `app` is then only a mirror for drawing.
    // `?mode=mp[&server=ws://…]`: join a multiplayer game.
    let multiplayer = net::server_url();
    install_input(&document, &canvas, state.clone())?;
    hide_overlay();
    {
        let mut s = state.borrow_mut();
        s.multiplayer = multiplayer.is_some();
        if s.multiplayer
            && let Some(body) = document.body()
        {
            let _ = body.class_list().add_1("mp");
        }
        match (&multiplayer, &mut s.sim) {
            // The worker connects and runs the game; the server starts it.
            (Some(url), Some(sim)) => {
                sim.send(&vs_game::replica::ToSim::Multiplayer(url.clone()));
                s.mp_waiting = true;
                show_overlay(&format!("Connecting to {url}…"));
            }
            (Some(url), None) => match net::NetSession::connect(url) {
                Ok(session) => {
                    s.net = Some(session);
                    s.mp_waiting = true;
                    show_overlay(&format!("Connecting to {url}…"));
                }
                Err(e) => show_overlay(&e),
            },
            (None, _) => {
                if shortcut.is_some() {
                    let config = s.config.clone();
                    s.start_game(config);
                } else {
                    s.show(menus::Screen::Main);
                }
            }
        }
    }
    if multiplayer.is_some() && state.borrow().net.is_some() {
        start_background_pump(state.clone());
    }
    start_frame_loop(state);
    Ok(())
}

fn canvas_pixel_size(canvas: &HtmlCanvasElement, dpr: f64) -> (u32, u32) {
    let w = (canvas.client_width() as f64 * dpr).round().max(1.0) as u32;
    let h = (canvas.client_height() as f64 * dpr).round().max(1.0) as u32;
    (w, h)
}

fn now() -> f64 {
    web_sys::window().and_then(|w| w.performance()).map_or(0.0, |p| p.now())
}

fn start_frame_loop(state: Rc<RefCell<State>>) {
    let callback: Rc<RefCell<Option<Closure<dyn FnMut()>>>> = Rc::new(RefCell::new(None));
    let cb = callback.clone();
    *callback.borrow_mut() = Some(Closure::new(move || {
        {
            let mut s = state.borrow_mut();
            let t = now();
            // Frame-rate cap (graphics settings): skip this one if it's too soon.
            if s.graphics.frame_due(t, s.last_drawn) {
                s.last_drawn = t;
                frame(&mut s);
                // `?slow=N`: a slower CPU takes N times as long over the frame.
                if let Some(f) = s.slowdown {
                    let until = now() + (now() - t) * (f as f64 - 1.0);
                    while now() < until {}
                }
            }
        }
        request_frame(cb.borrow().as_ref().unwrap());
    }));
    request_frame(callback.borrow().as_ref().unwrap());
}

fn request_frame(f: &Closure<dyn FnMut()>) {
    if let Some(w) = web_sys::window() {
        let _ = w.request_animation_frame(f.as_ref().unchecked_ref());
    }
}

fn frame(s: &mut State) {
    let t = now();
    let dt = (((t - s.last_time) / 1000.0) as f32).clamp(0.0, 0.1);
    s.last_time = t;
    // (Into whichever game is running: a new game or a load replaces the app.)
    if s.app.world.get_resource::<vs_game::daylight::AlwaysDay>().is_none_or(|d| d.0 != s.always_day) {
        s.app.world.insert_resource(vs_game::daylight::AlwaysDay(s.always_day));
    }
    if dt > 0.0 {
        s.fps += (1.0 / dt - s.fps) * 0.05;
    }

    let (w, h) = canvas_pixel_size(&s.canvas, s.graphics.pixel_ratio());
    if w != s.canvas.width() || h != s.canvas.height() {
        s.canvas.set_width(w);
        s.canvas.set_height(h);
        s.renderer.resize(w, h);
    }
    {
        let (vw, vh) = s.viewport();
        let mut input = s.app.world.resource_mut::<Input>();
        input.viewport.x = vw;
        input.viewport.y = vh;
    }
    // `?time=<hour>`: preview the lighting at that hour (development aid; lighting only).
    if let Some(hours) = menus::url_flag("time").and_then(|h| h.parse::<f32>().ok()) {
        let start = vs_game::daylight::time_of_day(0);
        s.app.world.insert_resource(vs_game::daylight::LightPreview((hours / 24.0 - start).rem_euclid(1.0)));
    }

    // While browsing lobbies, ask for the list every few seconds.
    if s.multiplayer && s.screen == menus::Screen::LobbyBrowser && t - s.last_list > 3000.0 {
        s.last_list = t;
        s.send_lobby(vs_net_protocol::ClientMsg::ListLobbies);
    }

    s.frame_parts = [0.0; 3];
    if s.sim.is_some() {
        sim_frame(s, dt);
    } else {
        match s.net.take() {
            Some(mut session) => {
                net_frame(s, &mut session, dt);
                s.net = Some(session);
            }
            None => {
                // Single player on this thread: the game answers here.
                s.app.update(dt);
                show_refusals(&vs_game::replica::local_answers(&mut s.app.world));
            }
        }
    }
    let t_render = now();
    s.renderer.render(&mut s.app.world.resource_mut::<RenderQueue>());
    s.frame_parts[2] = now() - t_render;
    // GPU lag: how long after each frame is handed over the GPU reports it finished, and how
    // many frames it still has to finish.
    for ms in s.renderer.take_gpu_times() {
        s.gpu_ms += (ms - s.gpu_ms) * 0.1;
    }
    let (submitted, done) = s.renderer.gpu_frames();
    s.gpu_queued = submitted.saturating_sub(done);

    if s.multiplayer && s.app.world.resource::<SimControl>().restart_requested {
        // Everyone shares one game: restarting it alone would split from the others.
        s.app.world.resource_mut::<SimControl>().restart_requested = false;
        alert("This is a multiplayer game: restarting isn't possible (reload the page to leave).");
    }
    if s.app.world.resource::<SimControl>().restart_requested {
        s.app.world.resource_mut::<SimControl>().restart_requested = false;
        s.close_radial();
        let config = s.config.clone();
        if let Some(sim) = &mut s.sim {
            sim.send(&vs_game::replica::ToSim::Start(config));
            s.await_world("Generating the world…");
            return;
        }
        s.app = vs_game::build_app_with(&s.config);
        s.reset_views();
        return;
    }

    // Game over screen.
    let game_over = s.app.world.resource::<HudState>().game_over.clone();
    if let Some(el) = element("gameover") {
        let _ = el.style().set_property("display", if game_over.is_some() && !s.in_menu() && !s.watching { "flex" } else { "none" });
    }
    // In a match only the host can bring everyone back to the lobby.
    if let Some(b) = element("go-lobby") {
        let host = s.lobby_ui.lobby.as_ref().is_some_and(|l| l.you == 0);
        let _ = b.style().set_property("display", if host { "block" } else { "none" });
    }
    if let Some(rows) = game_over {
        // A match that's over for us isn't one to come back to after a reload.
        if s.multiplayer && !s.rejoin_forgotten {
            s.rejoin_forgotten = true;
            store_rejoin(None);
        }
        let won = s.app.world.resource::<vs_game::records::Records>().player.as_ref().is_some_and(|p| p.won);
        set_text("gameover-title", if won { "Victory!" } else { "The keep has fallen" });
        let html: String = rows.iter().map(|(k, v)| format!("<tr><td>{}</td><td>{}</td></tr>", escape(k), escape(v))).collect();
        if html != s.last_gameover {
            if let Some(t) = element("gameover-stats") {
                t.set_inner_html(&html);
            }
            s.last_gameover = html;
        }
    }

    // Pause menu.
    let menu = s.app.world.resource::<HudState>().menu;
    if let Some(el) = element("menu") {
        let _ = el.style().set_property("display", if menu.is_some() { "flex" } else { "none" });
    }
    if let Some(m) = menu {
        let show = |id: &str, on: bool| {
            if let Some(e) = element(id) {
                let _ = e.style().set_property("display", if on { "flex" } else { "none" });
            }
        };
        show("menu-main", !m.confirm_restart);
        show("menu-confirm", m.confirm_restart);
        if s.radial.open {
            s.close_radial();
        }
    }

    // An open build menu follows the stock: entries light up as goods arrive.
    if s.radial.open
        && let Some(d) = doc()
    {
        let tools = s.app.world.resource::<HudState>().tools.clone();
        s.radial.refresh(&d, &tools);
    }

    // The selection box follows the mouse, so update it every frame.
    let rect = s.app.world.resource::<HudState>().select_rect;
    if let Some(el) = element("select-rect") {
        let style = el.style();
        match rect {
            Some([x0, y0, x1, y1]) => {
                let _ = style.set_property("display", "block");
                let _ = style.set_property("left", &format!("{x0}px"));
                let _ = style.set_property("top", &format!("{y0}px"));
                let _ = style.set_property("width", &format!("{}px", x1 - x0));
                let _ = style.set_property("height", &format!("{}px", y1 - y0));
            }
            None => {
                let _ = style.set_property("display", "none");
            }
        }
    }

    // The approval bubble follows its anchor in the world.
    let pending = s.app.world.resource::<HudState>().pending.clone();
    if let Some(el) = element("confirm") {
        let style = el.style();
        match pending.as_ref().and_then(|p| p.at.map(|at| (p, at))) {
            Some((p, [x, y])) => {
                let vw = s.canvas.client_width() as f32;
                let x = x.clamp(160.0_f32.min(vw * 0.5), (vw - 160.0).max(vw * 0.5));
                let _ = style.set_property("display", "block");
                let _ = style.set_property("left", &format!("{x}px"));
                let _ = style.set_property("top", &format!("{}px", y.max(90.0)));
                let mut class = String::new();
                if !p.allowed {
                    class.push_str("blocked ");
                }
                if p.adjustable {
                    class.push_str("adjustable ");
                }
                if let Some(steps) = p.steps {
                    class.push_str("has-steps");
                    set_text("confirm-steps", if steps { "Steps: on" } else { "Steps: off" });
                }
                el.set_class_name(class.trim());
                set_text("confirm-text", &p.text);
            }
            None => {
                let _ = style.set_property("display", "none");
            }
        }
    }

    draw_minimap(s);
    slop_achievements(s);

    // Selected building card (hidden while an order bubble is up, so they don't overlap).
    let card = s.app.world.resource::<HudState>().building.clone();
    if let Some(el) = element("building-card") {
        let style = el.style();
        match card.as_ref().filter(|_| pending.is_none()).and_then(|c| c.at.map(|at| (c, at))) {
            Some((c, [x, y])) => {
                let vw = s.canvas.client_width() as f32;
                let x = x.clamp(130.0_f32.min(vw * 0.5), (vw - 130.0).max(vw * 0.5));
                // Choosing a new spot: dock the card above the tool bar instead of over the
                // building, so it never hides where the player wants to click.
                let (x, y) = if c.moving { (vw * 0.5, s.canvas.client_height() as f32 - 130.0) } else { (x, y) };
                let _ = style.set_property("display", "block");
                let _ = style.set_property("left", &format!("{x}px"));
                let _ = style.set_property("top", &format!("{}px", y.max(110.0)));
                set_text("bc-name", &c.name);
                if let Some(o) = element("bc-owner") {
                    match &c.owner {
                        Some((name, [r, g, b])) => {
                            let html = format!(r#"<span class="dot" style="background:rgb({r},{g},{b})"></span>{}"#, escape(name));
                            if o.inner_html() != html {
                                o.set_inner_html(&html);
                            }
                            let _ = o.style().set_property("display", "block");
                        }
                        None => {
                            let _ = o.style().set_property("display", "none");
                        }
                    }
                }
                set_html("bc-detail", &if c.moving { "Click where to move it".to_string() } else { icons::rich(&c.detail) });
                if let Some(m) = element("bc-move") {
                    let _ = m.style().set_property("display", if c.can_move && !c.moving { "inline-block" } else { "none" });
                }
                if let Some(d) = element("bc-destroy") {
                    let _ = d.style().set_property("display", if c.can_destroy { "inline-block" } else { "none" });
                }
                if let Some(v) = element("bc-vehicle") {
                    let _ = v.style().set_property("display", if c.vehicle.is_some() { "inline-block" } else { "none" });
                    if let Some((label, ok)) = &c.vehicle {
                        v.set_inner_text(label);
                        let _ = v.class_list().toggle_with_force("disabled", !ok);
                    }
                }
                for (id, button) in [("bc-repair", &c.repair), ("bc-rebuild", &c.rebuild)] {
                    if let Some(el) = element(id) {
                        let _ = el.style().set_property("display", if button.is_some() { "inline-block" } else { "none" });
                        if let Some((label, ok)) = button {
                            if el.inner_text() != *label {
                                el.set_inner_text(label);
                            }
                            let _ = el.class_list().toggle_with_force("disabled", !ok);
                        }
                    }
                }
                // Extra buttons (trades, upgrades) in a grid, rebuilt only when they change so a
                // click isn't lost to a re-render.
                let trades: String = c
                    .actions
                    .iter()
                    .map(|t| {
                        format!(
                            r#"<button class="act {}{}" data-ui="ui:{}" title="{}">{}</button>"#,
                            t.style,
                            if t.available { "" } else { " disabled" },
                            t.code,
                            escape(&t.title),
                            icons::rich(&t.label)
                        )
                    })
                    .collect();
                if trades != s.last_trades {
                    if let Some(el) = element("bc-trades") {
                        el.set_inner_html(&trades);
                    }
                    s.last_trades = trades;
                }
                if let Some(u) = element("bc-upgrade") {
                    let _ = u.style().set_property("display", if c.upgrade.is_some() { "inline-block" } else { "none" });
                    if let Some((label, ok)) = &c.upgrade {
                        u.set_inner_text(label);
                        let _ = u.class_list().toggle_with_force("disabled", !ok);
                    }
                }
            }
            None => {
                let _ = style.set_property("display", "none");
            }
        }
    }

    // Keep upgrade in progress: the card on the left; a toast when it's done.
    let upgrade = s.app.world.resource::<HudState>().keep_upgrade;
    if let Some(el) = element("upgrade-toast") {
        let _ = el.style().set_property("display", if upgrade.is_some() { "block" } else { "none" });
        if let Some((level, done, left)) = upgrade {
            if let Some(label) = el.query_selector(".ut-label").ok().flatten() {
                let text = format!("Upgrading the keep to level {level} · {:.0}s", left.ceil());
                if label.text_content().as_deref() != Some(text.as_str()) {
                    label.set_text_content(Some(&text));
                }
            }
            if let Some(bar) = el.query_selector(".ut-bar div").ok().flatten().and_then(|b| b.dyn_into::<HtmlElement>().ok()) {
                let _ = bar.style().set_property("width", &format!("{:.1}%", done * 100.0));
            }
        }
    }
    match (s.upgrading_to, upgrade) {
        (Some(level), None) if s.app.world.resource::<vs_game::records::Records>().player.as_ref().is_some_and(|p| p.keep.level >= level) => toast(&format!("The keep is now level {level}")),
        _ => {}
    }
    s.upgrading_to = upgrade.map(|(level, ..)| level);

    s.hud_timer -= dt;
    if s.hud_timer <= 0.0 {
        let (orders, free, all) = {
            let hud = s.app.world.resource::<HudState>();
            (hud.orders.clone(), hud.free_workers, hud.orders.first().map_or(0, |o| o.all_workers))
        };
        let mut jobs_html = String::new();
        if !orders.is_empty() {
            jobs_html.push_str(&format!(r#"<h3>Jobs · priority order<span class="free" title="Workers no job has: they help the highest job with work">{free} of {all} free</span></h3>"#));
        }
        for o in &orders {
            let done = o.total.saturating_sub(o.remaining);
            let pct = if o.total > 0 { done as f32 / o.total as f32 * 100.0 } else { 0.0 };
            let cancel = if o.permanent { String::new() } else { format!(r#"<button class="x" data-ui="order:cancel:{}" title="Cancel">{}</button>"#, o.id, icons::icon("close")) };
            let look = if o.focus.is_some() { format!(r#"<button class="eye" data-ui="order:look:{}" title="Show where this job is"><svg viewBox="0 0 24 16" width="16" height="11" aria-hidden="true"><path d="M1 8C4 3 8 1 12 1s8 2 11 7c-3 5-7 7-11 7S4 13 1 8z" fill="none" stroke="currentColor" stroke-width="2"/><circle cx="12" cy="8" r="3.2" fill="currentColor"/></svg></button>"#, o.id) } else { String::new() };
            jobs_html.push_str(&format!(
                concat!(
                    r#"<div class="job"><div class="job-head">{look}<b title="{label}">{label}</b><span class="job-count">{done}/{total}</span>"#,
                    r#"<span class="arrows"><button data-ui="order:up:{id}" title="Higher priority">{up}</button><button data-ui="order:down:{id}" title="Lower priority">{down}</button>{cancel}</span></div>"#,
                    r#"<div class="job-bar"><div style="width:{pct:.0}%"></div></div>"#,
                    r#"<div class="job-ctrl"><input type="range" class="workers" min="0" max="{all}" step="1" value="{reserved}" data-staff="assign:{id}" title="Workers assigned to this job. More comes from free workers, then from the lowest jobs on the list">"#,
                    r#"<span class="staff">{worker} {reserved}<span class="busy"> · {busy} working</span></span></div></div>"#,
                ),
                label = escape(&o.label),
                total = o.total,
                id = o.id,
                look = look,
                busy = o.workers,
                done = done,
                pct = pct,
                reserved = o.reserved,
                all = all,
                cancel = cancel,
                up = icons::icon("up"),
                down = icons::icon("down"),
                worker = icons::icon("worker"),
            ));
        }
        // Not while someone is typing a number into the panel (it would be wiped).
        let typing = doc().and_then(|d| d.active_element()).is_some_and(|e| e.has_attribute("data-staff"));
        if jobs_html != s.last_jobs && !typing {
            if let Some(panel) = element("jobs") {
                panel.set_inner_html(&jobs_html);
            }
            s.last_jobs = jobs_html;
        }
        s.hud_timer = 0.1;
        if s.tech_open {
            s.render_tech();
        }
        let hud = s.app.world.resource::<HudState>();
        let st = s.renderer.stats;
        // (Small screens show the brief ones, and the rest when opened: wave and enemies, or in a
        // creative game the workers, and the time.)
        let brief = if hud.creative { 1 } else { 2 };
        let stat = |(i, r): (usize, &vs_game::hud::ResourceView)| {
            format!(r#"<span class="stat{}" title="{}">{}{}</span>"#, if i < brief { " brief" } else { "" }, escape(r.name), icons::icon(r.icon), escape(&r.value))
        };
        let clock = format!(r#"<span class="stat brief">{}</span>"#, icons::rich(&hud.clock));
        set_html("hud-status", &(hud.stats.iter().enumerate().map(stat).collect::<String>() + &clock));
        set_html("hud-short", &(hud.stats.iter().enumerate().take(brief).map(stat).collect::<String>() + &clock));
        set_html("hud-banner", &icons::rich(&hud.banner));
        place_banner();
        let (hp, max) = hud.keep_hp;
        let frac = (hp / max.max(1.0)).clamp(0.0, 1.0);
        if let Some(fill) = element("keep-fill") {
            let _ = fill.style().set_property("width", &format!("{:.1}%", frac * 100.0));
            fill.set_class_name(if frac < 0.3 { "low" } else { "" });
        }
        set_text("keep-text", &format!("Keep {hp:.0} / {max:.0}"));
        let resources: String = hud
            .resources
            .iter()
            .map(|r| {
                format!(
                    r#"<div class="res{}" title="{}"><span class="icon">{}</span><span class="name">{}</span><span class="value">{}</span></div>"#,
                    if r.warn { " warn" } else { "" },
                    escape(r.name),
                    icons::icon(r.icon),
                    escape(r.name.split(' ').next().unwrap_or(r.name)),
                    escape(&r.value)
                )
            })
            .collect();
        if resources != s.last_resources {
            if let Some(panel) = element("resources") {
                panel.set_inner_html(&resources);
            }
            s.last_resources = resources;
        }
        // Multiplayer: who is in the game (one row each: colour, name, keep health, units, wave).
        let players: String = hud
            .players
            .iter()
            .map(|p| {
                let [r, g, b] = p.color;
                format!(
                    r#"<div class="pl{}{}{}"><span class="dot" style="background:rgb({r},{g},{b})"></span><span class="pname">{}</span>{}<span class="pstat" title="Workers">{worker}{}</span><span class="pstat" title="Soldiers">{soldier}{}</span><span class="pstat" title="Wave">{wave}{}</span>{}<div class="pkeep" title="Keep health"><i style="width:{:.0}%"></i></div></div>"#,
                    if p.you { " you" } else { "" },
                    if p.fallen { " fallen" } else { "" },
                    if p.away { " away" } else { "" },
                    escape(&if p.you { format!("{} (you)", p.name) } else if p.away { format!("{} (disconnected)", p.name) } else { p.name.clone() }),
                    p.team.map_or(String::new(), |t| format!(r#"<span class="pteam" title="Allies">Team {t}</span>"#)),
                    p.workers,
                    p.soldiers,
                    p.wave,
                    if p.you || p.fallen { String::new() } else { format!(r#"<button class="ptrade" data-trade="{}" title="Trade or give goods">{}</button>"#, p.player, icons::icon("trade")) },
                    p.keep * 100.0,
                    worker = icons::icon("worker"),
                    soldier = icons::icon("soldier"),
                    wave = icons::icon("wave"),
                )
            })
            .collect();
        if players != s.last_players {
            if let Some(panel) = element("players") {
                panel.set_inner_html(&players);
                let _ = panel.style().set_property("display", if players.is_empty() { "none" } else { "block" });
            }
            s.last_players = players;
        }
        // Trade offers made to us (accept or decline) and by us (cancel).
        let offers: String = hud
            .offers
            .iter()
            .map(|o| {
                let buttons = if o.incoming {
                    format!(r#"<button class="primary" data-offer-accept="{0}">Accept</button><button data-offer-withdraw="{0}">Decline</button>"#, o.id)
                } else {
                    format!(r#"<button data-offer-withdraw="{}">Cancel</button>"#, o.id)
                };
                format!(r#"<div class="offer{}">{} <span class="when">· {}s</span><br>{buttons}</div>"#, if o.incoming { " incoming" } else { "" }, escape(&o.text), o.secs_left)
            })
            .collect();
        if offers != s.last_offers {
            if let Some(panel) = element("offers") {
                panel.set_inner_html(&offers);
            }
            s.last_offers = offers;
        }
        // The tag over the last thing clicked: what it is, and whose.
        if let Some(tag) = element("unit-tag") {
            match &hud.tag {
                Some(t) => {
                    let [r, g, b] = t.color;
                    let _ = tag.style().set_property("display", "block");
                    let _ = tag.style().set_property("left", &format!("{}px", t.at[0]));
                    let _ = tag.style().set_property("top", &format!("{}px", t.at[1]));
                    let _ = tag.style().set_property("border-color", &format!("rgb({r},{g},{b})"));
                    set_text("unit-tag", &t.text);
                }
                None => {
                    let _ = tag.style().set_property("display", "none");
                }
            }
        }
        if let Some(b) = element("detonate") {
            let (placed, lit) = hud.charges;
            let _ = b.style().set_property("display", if placed > 0 { "flex" } else { "none" });
            set_text("detonate-label", &if lit > 0 { format!("{lit} lit") } else { format!("Detonate {placed}") });
        }
        set_text("recall-label", if hud.recalled { "Send workers out" } else { "Recall workers" });
        set_text("xray-label", &match hud.xray {
            Some(level) => format!("X-ray: level {level} ([ ])"),
            None => "X-ray".to_string(),
        });
        if let Some(b) = element("xray-button") {
            let _ = b.class_list().toggle_with_force("on", hud.xray.is_some());
        }
        if let Some(b) = element("call-wave") {
            let _ = b.style().set_property("display", if hud.creative { "none" } else { "" });
        }
        if let Some(b) = element("recall-button") {
            b.set_class_name(if hud.recalled { "action on" } else { "action" });
        }
        set_text("hud-hint", &if is_touch() { touch_hint(&hud.hint) } else { hud.hint.clone() });
        // Material picker (Wall and Block tools).
        let materials: String = hud
            .materials
            .iter()
            .map(|m| {
                let [r, g, b] = m.color.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
                format!(
                    r#"<button class="mat{}" data-ui="ui:{}" title="{} · {} per block"><span style="background:rgb({r},{g},{b})"></span>{}</button>"#,
                    if m.active { " on" } else { "" },
                    vs_game::hud::UI_MATERIAL + m.index,
                    escape(m.name),
                    escape(&m.cost),
                    escape(m.name),
                )
            })
            .collect();
        if materials != s.last_materials {
            if let Some(panel) = element("materials") {
                panel.set_inner_html(&materials);
            }
            s.last_materials = materials;
        }
        if s.show_perf {
            set_text("hud-perf", &perf_text(s, &st));
        }
        let tool = hud.tool;
        if s.last_tool != Some(tool) {
            s.last_tool = Some(tool);
            if let Some(t) = hud.tools.get(tool) {
                set_html("current-icon", &icons::icon(t.icon));
                set_text("current-name", t.name);
            }
        }
    }
    // Main-thread time per frame (smoothed), next to fps: tells CPU-bound from GPU-bound.
    let total = now() - t;
    s.frame_cpu += (total as f32 - s.frame_cpu) * 0.05;
    let [feeds, app, render] = s.frame_parts;
    for (avg, ms) in s.parts_avg.iter_mut().zip([feeds, app, render, total - feeds - app - render]) {
        *avg += (ms as f32 - *avg) * 0.05;
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn doc() -> Option<Document> {
    web_sys::window()?.document()
}

fn element(id: &str) -> Option<HtmlElement> {
    doc()?.get_element_by_id(id)?.dyn_into::<HtmlElement>().ok()
}

/// A connection status that means the player can't go on (as opposed to progress).
fn is_problem(status: &str) -> bool {
    ["Disconnected", "Couldn't reach", "The server refused", "Can't start"].iter().any(|p| status.starts_with(p))
}

fn set_search(search: &str) {
    if let Some(w) = web_sys::window() {
        let _ = w.location().set_search(search);
    }
}

fn set_text(id: &str, text: &str) {
    if let Some(el) = element(id)
        && el.text_content().as_deref() != Some(text)
    {
        el.set_text_content(Some(text));
    }
}

/// Set an element's HTML, if it isn't that already (the browser writes it back its own way, so
/// what was set is kept beside it).
fn set_html(id: &str, html: &str) {
    if let Some(el) = element(id)
        && el.get_attribute("data-set").as_deref() != Some(html)
    {
        el.set_inner_html(html);
        let _ = el.set_attribute("data-set", html);
    }
}

/// On small screens the status bar is a short line you tap to open (`body.top-open`); the
/// banner then sits just under it, wherever its bottom edge is.
fn compact_hud() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(max-width: 820px), (max-height: 520px)").ok().flatten())
        .is_some_and(|m| m.matches())
}

fn place_banner() {
    let (Some(top), Some(banner)) = (element("top"), element("hud-banner")) else { return };
    let style = banner.style();
    if compact_hud() {
        let r = top.get_bounding_client_rect();
        let _ = style.set_property("top", &format!("{}px", r.bottom() + 6.0));
        let _ = style.set_property("left", &format!("{}px", r.left()));
    } else {
        let _ = style.remove_property("top");
        let _ = style.remove_property("left");
    }
}

/// The simulation worker's timings over its last second.
#[derive(Clone, Copy)]
struct SimPerf {
    tick_ms: f32,
    capture_ms: f32,
    frame_kb: f32,
    busy: f32,
    mesh_ms: f32,
    ticks: u32,
}

/// Whether the performance overlay shows (local storage).
const PERF_KEY: &str = "voxel-siege.perf";
/// Remembered "always daytime" setting (graphics dialog).
const DAY_KEY: &str = "voxel-siege-always-day";
/// The last single-player game set up: creative, and with fog of war.
const CREATIVE_KEY: &str = "voxel-siege.creative";
const FOG_KEY: &str = "voxel-siege.fog";

fn load_flag(key: &str) -> bool {
    web_sys::window().and_then(|w| w.local_storage().ok().flatten()).and_then(|s| s.get_item(key).ok().flatten()).is_some_and(|v| v == "1")
}

fn store_flag(key: &str, on: bool) {
    if let Some(s) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = s.set_item(key, if on { "1" } else { "0" });
    }
}

/// The performance overlay: the page, the GPU, drawing, the simulation worker, the network,
/// and which of them is holding the frame rate down.
fn perf_text(s: &State, st: &vs_render::gpu::FrameStats) -> String {
    let interval = 1000.0 / s.fps.max(1.0);
    let webgl = s.renderer.backend().starts_with("WebGL");
    let page_busy = s.frame_cpu / interval;
    let g = s.graphics;
    let mut lines = vec![
        format!("Page    {:.0} fps · {interval:.1} ms a frame · {:.1} ms cpu ({:.0}% busy)", s.fps, s.frame_cpu, page_busy * 100.0),
        format!("  cpu   feeds {:.1} · game {:.1} · render {:.1} · HUD {:.1} ms", s.parts_avg[0], s.parts_avg[1], s.parts_avg[2], s.parts_avg[3]),
        format!(
            "GPU     {} · {} · {}×{} ({}%) · shadows {} · lights {}",
            s.renderer.backend(),
            // (WebGL2 reports finished frames much later than they finish: no timing there.)
            if webgl { "frame timing not available on WebGL2".to_string() } else { format!("{:.1} ms to finish a frame · {} queued", s.gpu_ms, s.gpu_queued) },
            s.canvas.width(),
            s.canvas.height(),
            g.resolution,
            match g.shadows {
                0 => "off".to_string(),
                n => n.to_string(),
            },
            g.lights
        ),
        format!("Draw    {} draws · {} instances · {}k tris · {} meshes", st.draw_calls, st.instances, st.triangles / 1000, st.meshes),
    ];
    let sim_busy = match (s.sim.is_some(), s.sim_perf) {
        (true, Some(p)) => {
            lines.push(format!(
                "Worker  {:.0}% busy · {} ticks/s × {:.2} ms · feeds {:.2} ms ({:.1} KB) · meshing {:.0} ms/s",
                p.busy * 100.0,
                p.ticks,
                p.tick_ms,
                p.capture_ms,
                p.frame_kb,
                p.mesh_ms
            ));
            if !s.sim_systems.is_empty() {
                let list: Vec<String> = s.sim_systems.iter().map(|(n, avg, max)| format!("{n} {avg:.2} (≤{max:.1})")).collect();
                lines.push(format!("Systems {}", list.join(" · ")));
            }
            p.busy
        }
        (true, None) => {
            lines.push("Worker  starting…".into());
            0.0
        }
        (false, _) => {
            lines.push("Worker  off: the simulation runs on the page (counted in its cpu)".into());
            0.0
        }
    };
    if s.multiplayer
        && let Some(net) = element("net-status").and_then(|e| e.text_content())
    {
        let net = net.split(" · ").skip(1).collect::<Vec<_>>().join(" · ");
        lines.push(format!("Net     {net}"));
    }
    // What's holding the frame rate down, if anything is.
    let hidden = doc().is_some_and(|d| d.hidden());
    let limit = if hidden {
        "the tab is hidden (the browser slows it right down)"
    } else if s.fps >= 55.0 || (g.fps > 0 && s.fps >= g.fps as f32 * 0.9) {
        "nothing (running at full rate)"
    } else if sim_busy > 0.85 {
        "the simulation worker"
    } else if page_busy > 0.85 {
        "the page's cpu"
    } else if webgl {
        "probably the GPU (WebGL2 can't tell): try lower graphics settings"
    } else if s.gpu_ms > interval * 0.8 {
        "the GPU: try lower graphics settings"
    } else {
        "the browser (a hidden tab, or power saving)"
    };
    lines.push(format!("Limit   {limit} · F3 hides"));
    lines.join("\n")
}

/// Which panels are folded away on small screens (by panel id; "chat" for the chat).
const FOLDED_KEY: &str = "voxel-siege.folded";

fn load_folded() -> std::collections::BTreeMap<String, bool> {
    web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .and_then(|s| s.get_item(FOLDED_KEY).ok().flatten())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn store_folded(folded: &std::collections::BTreeMap<String, bool>) {
    if let (Some(s), Ok(raw)) = (web_sys::window().and_then(|w| w.local_storage().ok().flatten()), serde_json::to_string(folded)) {
        let _ = s.set_item(FOLDED_KEY, &raw);
    }
}

/// Open or fold the chat (`None`: the other way round), remembering it; opening clears the
/// unread count.
fn set_chat_open(open: Option<bool>) {
    let Some(body) = doc().and_then(|d| d.body()) else { return };
    let open = open.unwrap_or_else(|| body.class_list().contains("chat-closed"));
    let _ = body.class_list().toggle_with_force("chat-closed", !open);
    if open {
        set_text("chat-unread", "");
    }
    let mut folded = load_folded();
    folded.insert("chat".into(), !open);
    store_folded(&folded);
}

/// Chat lines kept in the log; older ones are dropped.
const CHAT_LINES: u32 = 60;
/// A line fades out of view this long after it arrived (it shows again while chatting).
const CHAT_FADE_MS: i32 = 15_000;

/// Show a chat line: the speaker's name in their player colour (once the match runs).
fn add_chat(from: &str, player: Option<u8>, text: &str) {
    let (Some(d), Some(log)) = (doc(), element("chat-log")) else { return };
    let Ok(line) = d.create_element("div") else { return };
    line.set_class_name("msg");
    let color = player.map_or("#e8eef6".to_string(), |p| {
        let [r, g, b] = vs_game::players::color_rgb(vs_game::players::PlayerId(p));
        format!("rgb({r},{g},{b})")
    });
    line.set_inner_html(&format!(r#"<b style="color:{color}">{}:</b>{}"#, escape(from), escape(text)));
    let _ = log.append_child(&line);
    while log.child_element_count() > CHAT_LINES {
        if let Some(first) = log.first_element_child() {
            first.remove();
        }
    }
    log.set_scroll_top(log.scroll_height());
    // Folded away: count it on the chat button.
    if doc().and_then(|d| d.body()).is_some_and(|b| b.class_list().contains("chat-closed"))
        && let Some(badge) = element("chat-unread")
    {
        let n = badge.text_content().and_then(|t| t.parse::<u32>().ok()).unwrap_or(0);
        badge.set_text_content(Some(&(n + 1).to_string()));
    }
    let fade = Closure::once_into_js(move || {
        let _ = line.class_list().add_1("old");
    });
    if let Some(w) = web_sys::window() {
        let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(fade.unchecked_ref(), CHAT_FADE_MS);
    }
}

/// Where the way back into a running match is kept between page loads.
const REJOIN_KEY: &str = "voxel-siege.rejoin";
/// How long the way back into a match is kept (ms).
const REJOIN_FOR_MS: f64 = 6.0 * 3600.0 * 1000.0;

/// The tab's own storage (survives a reload of this tab) and the browser's (survives closing
/// it), in that order: two tabs in one browser each get back into their own seat.
fn rejoin_stores() -> Vec<web_sys::Storage> {
    let Some(w) = web_sys::window() else { return Vec::new() };
    [w.session_storage().ok().flatten(), w.local_storage().ok().flatten()].into_iter().flatten().collect()
}

/// Remember (for this server) how to get back into the running match, or forget it.
fn store_rejoin(r: Option<(String, String)>) {
    for storage in rejoin_stores() {
        match (&r, net::server_url()) {
            (Some((code, token)), Some(url)) => {
                let _ = storage.set_item(REJOIN_KEY, &serde_json::json!({ "url": url, "code": code, "token": token, "at": js_sys::Date::now() }).to_string());
            }
            _ => {
                let _ = storage.remove_item(REJOIN_KEY);
            }
        }
    }
}

/// The way back into a match on this server, if one was kept (lobby code, token).
fn load_rejoin() -> Option<(String, String)> {
    let url = net::server_url()?;
    rejoin_stores().into_iter().find_map(|storage| {
        let raw = storage.get_item(REJOIN_KEY).ok().flatten()?;
        let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
        // (A match from hours ago is long over: forget it.)
        let fresh = v["at"].as_f64().is_some_and(|at| js_sys::Date::now() - at < REJOIN_FOR_MS);
        (fresh && v["url"].as_str()? == url).then(|| Some((v["code"].as_str()?.to_string(), v["token"].as_str()?.to_string())))?
    })
}

/// Is the main pointer a finger (a phone or tablet)?
fn is_touch() -> bool {
    thread_local! {
        static TOUCH: bool = web_sys::window()
            .and_then(|w| w.match_media("(pointer: coarse)").ok().flatten())
            .is_some_and(|m| m.matches());
    }
    TOUCH.with(|t| *t)
}

/// The hint line worded for fingers: no right button, no keys.
fn touch_hint(hint: &str) -> String {
    hint.replace(" · Space or hold right-click: build menu", " · tap the tool below for the build menu").replace("Right-click", "Hold").replace("right-click", "hold a finger down").replace("Click or drag", "Tap or drag").replace("Click ", "Tap ").replace("Esc or ", "")
}

fn show_overlay(text: &str) {
    if let Some(el) = element("overlay") {
        el.set_text_content(Some(text));
        let _ = el.style().set_property("display", "flex");
    }
}

fn hide_overlay() {
    if let Some(el) = element("overlay") {
        let _ = el.style().set_property("display", "none");
    }
}

fn map_key(code: &str) -> Option<Key> {
    Some(match code {
        "Space" => Key::Space,
        "ShiftLeft" | "ShiftRight" => Key::Shift,
        "ControlLeft" | "ControlRight" => Key::Ctrl,
        "Escape" => Key::Escape,
        "Enter" | "NumpadEnter" => Key::Enter,
        "ArrowUp" | "PageUp" => Key::Up,
        "ArrowDown" | "PageDown" => Key::Down,
        "BracketLeft" => Key::Char('['),
        "BracketRight" => Key::Char(']'),
        _ => {
            if let Some(d) = code.strip_prefix("Digit") {
                Key::Digit(d.parse().ok()?)
            } else if let Some(k) = code.strip_prefix("Key") {
                Key::Char(k.chars().next()?.to_ascii_uppercase())
            } else {
                return None;
            }
        }
    })
}

/// Map a button's `data-key` to a key.
fn map_data_key(k: &str) -> Option<Key> {
    match k {
        "Enter" => return Some(Key::Enter),
        "Escape" => return Some(Key::Escape),
        k if k.starts_with('U') && k.len() > 1 && k[1..].bytes().all(|b| b.is_ascii_digit()) => {
            return k[1..].parse().ok().map(Key::Ui);
        }
        "Up" => return Some(Key::Up),
        "Down" => return Some(Key::Down),
        _ => {}
    }
    match k.parse::<u8>() {
        Ok(d) => Some(Key::Digit(d)),
        Err(_) => k.chars().next().map(|c| Key::Char(c.to_ascii_uppercase())),
    }
}

/// The right button held this long without moving opens the radial menu.
const RIGHT_HOLD_MS: i32 = 450;
/// Moving the mouse further than this (CSS pixels) while holding it makes it a plain right-click.
const RIGHT_HOLD_PIXELS: f32 = 9.0;

/// A right button press waiting to become a click or a hold.
#[derive(Default)]
struct RightHold {
    /// Where it went down, until it's a click (let go or moved) or a hold (the menu opened).
    start: Option<(f32, f32)>,
    /// The hold opened the radial menu: letting go there may pick an entry.
    opened: bool,
    /// Bumped on every press and release, so a stale timer can tell it's out of date.
    generation: u32,
}

fn map_button(b: i16) -> Option<MouseButton> {
    match b {
        0 => Some(MouseButton::Left),
        1 => Some(MouseButton::Middle),
        2 => Some(MouseButton::Right),
        _ => None,
    }
}

fn with_state(state: &Rc<RefCell<State>>, f: impl FnOnce(&mut State)) {
    if let Ok(mut s) = state.try_borrow_mut() {
        f(&mut s);
    }
}

fn with_input(state: &Rc<RefCell<State>>, f: impl FnOnce(&mut Input)) {
    with_state(state, |s| {
        if !s.in_menu() {
            f(&mut s.app.world.resource_mut::<Input>());
        }
    });
}

fn checkbox(id: &str) -> Option<web_sys::HtmlInputElement> {
    element(id)?.dyn_into().ok()
}

fn is_checked(id: &str) -> bool {
    checkbox(id).is_some_and(|c| c.checked())
}

fn set_checked(id: &str, on: bool) {
    if let Some(c) = checkbox(id) {
        c.set_checked(on);
    }
}

/// The enemy settings in the single-player form; remembered for next time.
fn chosen_enemies(d: &Document) -> vs_game::maps::EnemySettings {
    let s = menus::read_enemy_settings(d, menus::load_enemy_settings());
    menus::store_enemy_settings(&s);
    s
}

/// A short message at the bottom of the screen that fades out by itself.
/// Tell the player why a command of theirs did nothing.
fn show_refusals(answers: &[vs_game::commands::Answer]) {
    for a in answers {
        if let vs_game::commands::Answer::Refused { reason, .. } = a {
            toast(&reason.text);
        }
    }
}

fn toast(text: &str) {
    if let Some(t) = element("toast") {
        t.set_text_content(Some(text));
        // Restart the fade animation.
        let _ = t.class_list().remove_1("show");
        let _ = t.offset_width();
        let _ = t.class_list().add_1("show");
    }
}

/// Tell the Slop library about an achievement (the list is crates/web/slop.json). The SDK keeps
/// it while signed out or offline and sends it once; this only saves asking it every frame. No-op
/// when the SDK isn't on the page (local play): then it is asked again next frame.
fn slop_unlock(id: &str) {
    thread_local! {
        static SENT: std::cell::RefCell<std::collections::HashSet<String>> = std::cell::RefCell::new(std::collections::HashSet::new());
    }
    if SENT.with(|sent| sent.borrow().contains(id)) {
        return;
    }
    let Some(w) = web_sys::window() else { return };
    let Ok(slop) = js_sys::Reflect::get(&w, &"Slop".into()) else { return };
    if slop.is_undefined() || slop.is_null() {
        return;
    }
    if let Ok(f) = js_sys::Reflect::get(&slop, &"unlock".into()).and_then(|v| v.dyn_into::<js_sys::Function>()) {
        let _ = f.call1(&slop, &id.into());
        SENT.with(|sent| sent.borrow_mut().insert(id.to_string()));
    }
}

thread_local! {
    /// Playtime: in the game (true) or in a menu, and what the SDK last heard.
    static SLOP_PLAYING: std::cell::Cell<(bool, Option<bool>)> = const { std::cell::Cell::new((false, None)) };
}

/// Whether the player is in the game, for the Slop library's playtime (index.html's
/// data-playtime="game"): only time in the game counts, not in the menus.
fn slop_playing(on: bool) {
    SLOP_PLAYING.with(|p| p.set((on, p.get().1)));
    slop_tell_playing();
}

/// Tells the SDK when that changed, once it is on the page (it loads after the game may start).
fn slop_tell_playing() {
    let (want, told) = SLOP_PLAYING.with(|p| p.get());
    if told == Some(want) {
        return;
    }
    let Some(w) = web_sys::window() else { return };
    let Ok(slop) = js_sys::Reflect::get(&w, &"Slop".into()) else { return };
    if slop.is_undefined() || slop.is_null() {
        return;
    }
    if let Ok(f) = js_sys::Reflect::get(&slop, &"playing".into()).and_then(|v| v.dyn_into::<js_sys::Function>()) {
        let _ = f.call1(&slop, &JsValue::from_bool(want));
        SLOP_PLAYING.with(|p| p.set((want, Some(want))));
    }
}

/// Slop achievements: the first wave called, and the waves reached.
fn slop_achievements(s: &State) {
    slop_tell_playing();
    let Some(p) = s.app.world.resource::<vs_game::records::Records>().player.as_ref() else { return };
    let wave = p.wave.number;
    if wave >= 1 { slop_unlock("first_wave"); }
    if wave >= 5 { slop_unlock("wave_5"); }
    if wave >= 10 { slop_unlock("wave_10"); }
}

fn alert(text: &str) {
    if let Some(w) = web_sys::window() {
        let _ = w.alert_with_message(text);
    }
}

/// Offer `text` to the user as a file download.
fn download(name: &str, text: &str) -> Result<(), String> {
    let parts = js_sys::Array::of1(&JsValue::from_str(text));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("application/json");
    let blob = web_sys::Blob::new_with_str_sequence_and_options(&parts, &opts).map_err(|_| "Blob failed")?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(|_| "createObjectURL failed")?;
    let a: web_sys::HtmlAnchorElement = doc().ok_or("no document")?.create_element("a").map_err(|_| "no <a>")?.unchecked_into();
    a.set_href(&url);
    a.set_download(name);
    a.click();
    let _ = web_sys::Url::revoke_object_url(&url);
    Ok(())
}

fn listen<E: JsCast + 'static>(target: &web_sys::EventTarget, name: &str, f: impl FnMut(E) + 'static) -> Result<(), String> {
    let mut f = f;
    let closure = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
        if let Ok(e) = e.dyn_into::<E>() {
            f(e);
        }
    });
    target
        .add_event_listener_with_callback(name, closure.as_ref().unchecked_ref())
        .map_err(|_| format!("addEventListener({name}) failed"))?;
    closure.forget(); // listeners live for the whole page
    Ok(())
}

fn install_input(document: &Document, canvas: &HtmlCanvasElement, state: Rc<RefCell<State>>) -> Result<(), String> {
    let window: web_sys::EventTarget = web_sys::window().ok_or("no window")?.into();
    let canvas_target: &web_sys::EventTarget = canvas.as_ref();

    let s = state.clone();
    listen(&window, "keydown", move |e: KeyboardEvent| {
        // Typing in a field (a job's worker count) isn't a game shortcut.
        if e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()).is_some() {
            return;
        }
        let code = e.code();
        if code == "F3" {
            e.prevent_default();
            with_state(&s, |st| st.set_show_perf(!st.show_perf));
            return;
        }
        // Multiplayer: Enter starts a chat line (unless it's confirming an order).
        if code == "Enter" || code == "NumpadEnter" {
            let mut chat = false;
            with_state(&s, |st| {
                chat = st.multiplayer && !st.radial.open && st.app.world.get_resource::<vs_game::controls::Controls>().is_none_or(|c| c.pending.is_none());
            });
            if chat && let Some(input) = element("chat-input") {
                e.prevent_default();
                set_chat_open(Some(true));
                let _ = input.focus();
                return;
            }
        }
        // K opens and closes the tech tree; Esc closes it (before Esc means anything else).
        if code == "KeyK" || code == "Escape" {
            let mut handled = false;
            with_state(&s, |st| {
                if st.in_menu() {
                    return;
                }
                if code == "KeyK" {
                    st.set_tech_open(!st.tech_open);
                    handled = true;
                } else if st.tech_open {
                    st.set_tech_open(false);
                    handled = true;
                }
            });
            if handled {
                e.prevent_default();
                return;
            }
        }
        let Some(k) = map_key(&e.code()) else { return };
        with_state(&s, |st| {
            if st.in_menu() {
                return; // menus (and text fields) get keys normally
            }
            if matches!(k, Key::Space) {
                e.prevent_default();
            }
            // Space toggles the radial build menu; while it's open, Esc closes it.
            if k == Key::Space {
                if !e.repeat() {
                    if st.radial.open {
                        st.choose_radial();
                    } else if st.app.world.resource::<HudState>().menu.is_none() {
                        let c = st.app.world.resource::<Input>().cursor;
                        st.open_radial(c.x, c.y);
                    }
                }
                return;
            }
            if st.radial.open {
                if k == Key::Escape {
                    st.close_radial();
                    return;
                }
                if matches!(k, Key::Digit(_)) {
                    st.close_radial();
                }
            }
            if !e.repeat() {
                st.app.world.resource_mut::<Input>().press_key(k);
            }
        });
    })?;
    let s = state.clone();
    listen(&window, "keyup", move |e: KeyboardEvent| {
        let Some(k) = map_key(&e.code()) else { return };
        with_state(&s, |st| {
            if k == Key::Space {
                // Hold-and-release picks whatever the pointer is on.
                if st.radial.open && st.radial.held_long_enough(now()) && st.radial.hovered_action().is_some() {
                    st.choose_radial();
                }
                return;
            }
            st.app.world.resource_mut::<Input>().release_key(k);
        });
    })?;
    let s = state.clone();
    listen(&window, "blur", move |_: web_sys::Event| with_input(&s, |i| i.release_all()))?;

    // Right button: a click acts when it's let go; held still a moment, it opens the radial
    // menu where it is (then point at an entry and let go, or let go and click one).
    let hold: Rc<RefCell<RightHold>> = Rc::default();
    let (s, h) = (state.clone(), hold.clone());
    listen(&window, "mousemove", move |e: MouseEvent| {
        let (x, y) = (e.client_x() as f32, e.client_y() as f32);
        // Moved away while held (before the menu opened): an ordinary right-click after all.
        let moved = {
            let mut hh = h.borrow_mut();
            let far = hh.start.is_some_and(|(sx, sy)| (x - sx).hypot(y - sy) > RIGHT_HOLD_PIXELS);
            far && hh.start.take().is_some()
        };
        if moved {
            with_input(&s, |i| i.press_button(MouseButton::Right));
        }
        with_state(&s, |st| {
            if st.radial.open
                && let Some(d) = doc()
            {
                st.radial.point(&d, x, y);
            }
            let mut i = st.app.world.resource_mut::<Input>();
            i.cursor.x = x;
            i.cursor.y = y;
            i.mouse_delta.x += e.movement_x() as f32;
            i.mouse_delta.y += e.movement_y() as f32;
        });
    })?;
    let (s, h) = (state.clone(), hold.clone());
    listen(canvas_target, "mousedown", move |e: MouseEvent| {
        if e.button() == 1 {
            e.prevent_default(); // no auto-scroll on middle click
        }
        if e.button() == 2 {
            let (x, y) = (e.client_x() as f32, e.client_y() as f32);
            with_input(&s, |i| {
                i.cursor.x = x;
                i.cursor.y = y;
            });
            let generation = {
                let mut hh = h.borrow_mut();
                hh.generation = hh.generation.wrapping_add(1);
                hh.start = Some((x, y));
                hh.opened = false;
                hh.generation
            };
            let (s2, h2) = (s.clone(), h.clone());
            let fire = Closure::once_into_js(move || {
                let at = {
                    let mut hh = h2.borrow_mut();
                    if hh.generation != generation {
                        return;
                    }
                    let at = hh.start.take();
                    hh.opened = at.is_some();
                    at
                };
                if let Some((x, y)) = at {
                    with_state(&s2, |st| {
                        if !st.in_menu() && !st.radial.open && st.app.world.resource::<HudState>().menu.is_none() {
                            st.open_radial(x, y);
                        }
                    });
                }
            });
            if let Some(w) = web_sys::window() {
                let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(fire.unchecked_ref(), RIGHT_HOLD_MS);
            }
            return;
        }
        if let Some(b) = map_button(e.button()) {
            with_input(&s, |i| {
                i.cursor.x = e.client_x() as f32;
                i.cursor.y = e.client_y() as f32;
                i.press_button(b);
            });
        }
    })?;
    let (s, h) = (state.clone(), hold);
    listen(&window, "mouseup", move |e: MouseEvent| {
        if e.button() == 2 {
            let (tap, opened) = {
                let mut hh = h.borrow_mut();
                hh.generation = hh.generation.wrapping_add(1);
                (hh.start.take().is_some(), std::mem::take(&mut hh.opened))
            };
            if tap {
                // Let go before the menu opened: a right-click.
                with_input(&s, |i| i.press_button(MouseButton::Right));
            } else if opened {
                // Let go over an entry of the menu the hold opened: pick it.
                with_state(&s, |st| {
                    if st.radial.open && st.radial.hovered_action().is_some() {
                        st.choose_radial();
                    }
                });
                return;
            }
        }
        if let Some(b) = map_button(e.button()) {
            with_input(&s, |i| i.release_button(b));
        }
    })?;
    let s = state.clone();
    listen(canvas_target, "wheel", move |e: WheelEvent| {
        e.prevent_default();
        with_input(&s, |i| i.scroll += e.delta_y().signum() as f32);
    })?;
    listen(canvas_target, "contextmenu", |e: web_sys::Event| e.prevent_default())?;
    touch::install(canvas_target, state.clone())?;

    // The radial menu covers the screen while open: a click picks the item under the pointer
    // (or just closes the menu); right-click closes it.
    if let Some(r) = document.get_element_by_id("radial") {
        let target: &web_sys::EventTarget = r.as_ref();
        let s = state.clone();
        listen(target, "mousedown", move |e: MouseEvent| {
            e.prevent_default();
            with_state(&s, |st| {
                if e.button() == 0
                    && let Some(d) = doc()
                {
                    st.radial.point(&d, e.client_x() as f32, e.client_y() as f32);
                    st.choose_radial();
                } else {
                    st.close_radial();
                }
            });
        })?;
        listen(target, "contextmenu", |e: web_sys::Event| e.prevent_default())?;
    }

    // Lobby: picking a team.
    if let Some(members) = document.get_element_by_id("room-members") {
        let s = state.clone();
        listen(members.as_ref(), "change", move |e: web_sys::Event| {
            let Some(select) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlSelectElement>().ok()) else { return };
            if let Ok(team) = select.value().parse::<u8>() {
                with_state(&s, |st| st.send_lobby(vs_net_protocol::ClientMsg::SetTeam(team)));
            }
        })?;
    }

    // Picking starts: a click on the map picks that spot.
    if let Some(map) = document.get_element_by_id("pick-map") {
        let s = state.clone();
        let canvas: HtmlElement = map.clone().unchecked_into();
        listen(map.as_ref(), "click", move |e: MouseEvent| {
            let r = canvas.get_bounding_client_rect();
            let (fx, fz) = ((e.client_x() as f64 - r.left()) / r.width(), (e.client_y() as f64 - r.top()) / r.height());
            with_state(&s, |st| {
                let Some((_, _, half, _)) = &st.pick_map else { return };
                let half = *half as f64;
                let at = [(-half + fx * 2.0 * half) as i32, (-half + fz * 2.0 * half) as i32];
                st.send_lobby(vs_net_protocol::ClientMsg::PickStart(at));
            });
        })?;
    }

    // Lobby: the host's map, difficulty and creative choices.
    if let Some(settings) = document.get_element_by_id("room-settings") {
        let s = state.clone();
        listen(settings.as_ref(), "change", move |_: web_sys::Event| {
            let pick = |id: &str| element(id).and_then(|e| e.dyn_into::<web_sys::HtmlSelectElement>().ok()).and_then(|s| s.value().parse::<u16>().ok()).unwrap_or(0);
            let small = |id: &str| u8::try_from(pick(id)).unwrap_or(u8::MAX);
            let checked = |id: &str| element(id).and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok()).is_some_and(|i| i.checked());
            // The map: a preset ("p<index>") or one of the host's own ("c<index>").
            let map = element("room-map").and_then(|e| e.dyn_into::<web_sys::HtmlSelectElement>().ok()).map(|s| s.value()).unwrap_or_default();
            let start = vs_game::maps::StartSettings { workers: pick("room-workers"), soldiers: small("room-soldiers"), goods_times: small("room-goods") };
            with_state(&s, |st| {
                let (preset, custom_map) = match map.split_at(map.len().min(1)) {
                    ("c", i) => (0, i.parse::<usize>().ok().and_then(|i| st.saved.get(i).cloned())),
                    (_, i) => (i.parse().unwrap_or(0), None),
                };
                let msg = vs_net_protocol::ClientMsg::LobbySettings { map: preset, difficulty: small("room-difficulty"), creative: checked("room-creative"), pick_starts: checked("room-pick"), fog: checked("room-fog"), custom_map, start };
                st.send_lobby(msg);
            });
        })?;
    }

    // Small screens: panels fold away (remembered); chat starts folded.
    {
        let folded = load_folded();
        if let Ok(list) = document.query_selector_all(".panel-toggle[data-panel]") {
            for i in 0..list.length() {
                let Some(b) = list.item(i).and_then(|n| n.dyn_into::<Element>().ok()) else { continue };
                let Some(id) = b.get_attribute("data-panel") else { continue };
                if folded.get(&id).copied().unwrap_or(false) {
                    let _ = b.class_list().add_1("collapsed");
                }
                let button = b.clone();
                listen(b.as_ref(), "click", move |_: MouseEvent| {
                    let now = button.class_list().toggle("collapsed").unwrap_or(false);
                    let mut folded = load_folded();
                    folded.insert(id.clone(), now);
                    store_folded(&folded);
                })?;
            }
        }
        if let Some(body) = document.body() {
            if folded.get("chat").copied().unwrap_or(true) {
                let _ = body.class_list().add_1("chat-closed");
            }
            if let Some(t) = document.get_element_by_id("chat-toggle") {
                listen(t.as_ref(), "click", move |_: MouseEvent| set_chat_open(None))?;
            }
        }
    }

    // Chat: Enter sends the line, Esc leaves the box.
    if let Some(input) = document.get_element_by_id("chat-input") {
        let s = state.clone();
        let field: web_sys::HtmlInputElement = input.clone().unchecked_into();
        listen(input.as_ref(), "keydown", move |e: KeyboardEvent| {
            e.stop_propagation();
            match e.code().as_str() {
                "Enter" | "NumpadEnter" => {
                    e.prevent_default();
                    let text = field.value();
                    if !text.trim().is_empty() {
                        with_state(&s, |st| st.send_lobby(vs_net_protocol::ClientMsg::Chat(text)));
                    }
                    field.set_value("");
                    let _ = field.blur();
                }
                "Escape" => {
                    field.set_value("");
                    let _ = field.blur();
                }
                _ => {}
            }
        })?;
    }

    // Small screens: tap the status line to open or close the details.
    if let Some(top) = document.get_element_by_id("top") {
        listen(top.as_ref(), "click", move |_: MouseEvent| {
            if compact_hud()
                && let Some(body) = doc().and_then(|d| d.body())
            {
                let _ = body.class_list().toggle("top-open");
            }
        })?;
    }

    // The current-tool button opens the radial menu above itself.
    if let Some(b) = document.get_element_by_id("current-tool") {
        let target: &web_sys::EventTarget = b.as_ref();
        let s = state.clone();
        listen(target, "click", move |e: MouseEvent| {
            let (x, y) = (e.client_x() as f32, e.client_y() as f32 - 160.0);
            with_state(&s, |st| st.open_radial(x, y));
        })?;
    }

    // Enemy settings form: keep the difficulty highlight in step with what's typed.
    if let Some(form) = document.get_element_by_id("enemy-settings") {
        listen(form.as_ref(), "input", move |_: web_sys::Event| {
            if let Some(d) = doc() {
                let s = menus::read_enemy_settings(&d, menus::load_enemy_settings());
                menus::highlight_enemy_preset(&d, &s);
            }
        })?;
    }

    // Front-end screens: any click on an element with data-ui="…" (delegated, since lists are
    // rebuilt).
    let doc_target: web_sys::EventTarget = document.clone().into();
    let s = state.clone();
    listen(&doc_target, "click", move |e: MouseEvent| {
        let action = e
            .target()
            .and_then(|t| t.dyn_into::<Element>().ok())
            .and_then(|t| t.closest("[data-ui]").ok().flatten())
            .and_then(|t| t.get_attribute("data-ui"));
        if let Some(a) = action {
            with_state(&s, |st| st.handle_ui(&a));
        }
    })?;

    // Job panel sliders: the count beside one follows it while it's dragged (the assignment is
    // sent on release, below).
    listen(&doc_target, "input", move |e: web_sys::Event| {
        let Some(input) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) else { return };
        if !input.get_attribute("data-staff").is_some_and(|t| t.starts_with("assign:")) {
            return;
        }
        if let Some(label) = input.next_element_sibling() {
            let busy = label.query_selector(".busy").ok().flatten().map(|b| b.outer_html()).unwrap_or_default();
            label.set_inner_html(&format!("{} {}{busy}", icons::icon("worker"), input.value()));
        }
    })?;

    // Graphics dialog: the performance overlay box.
    if let Some(c) = document.get_element_by_id("gfx-perf") {
        let s = state.clone();
        listen(c.as_ref(), "change", move |e: web_sys::Event| {
            let on = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()).is_some_and(|i| i.checked());
            with_state(&s, |st| st.set_show_perf(on));
        })?;
    }
    {
        let on = state.borrow().show_perf;
        state.borrow_mut().set_show_perf(on);
    }
    // Graphics dialog: always daytime.
    if let Some(c) = document.get_element_by_id("gfx-day") {
        let s = state.clone();
        listen(c.as_ref(), "change", move |e: web_sys::Event| {
            let on = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()).is_some_and(|i| i.checked());
            with_state(&s, |st| st.set_always_day(on));
        })?;
    }
    state.borrow_mut().set_always_day(load_flag(DAY_KEY));

    // Graphics dialog: one setting changed.
    let s = state.clone();
    listen(&doc_target, "change", move |e: web_sys::Event| {
        let Some(sel) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlSelectElement>().ok()) else { return };
        let Some(field) = sel.get_attribute("data-gfx") else { return };
        let Ok(value) = sel.value().parse::<u32>() else { return };
        with_state(&s, |st| {
            let mut g = st.graphics;
            g.set(&field, value);
            st.set_graphics(g);
        });
    })?;

    // Job panel: worker counts typed in (Enter or leaving the field).
    let s = state.clone();
    listen(&doc_target, "change", move |e: web_sys::Event| {
        let Some(input) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) else { return };
        let Some(tag) = input.get_attribute("data-staff") else { return };
        let mut parts = tag.split(':');
        let (Some(field), Some(Ok(order))) = (parts.next(), parts.next().map(str::parse::<u32>)) else { return };
        let typed = input.value().trim().parse::<f64>().ok().map(|v| v.max(0.0).round() as u32);
        let _ = input.blur();
        with_state(&s, |st| {
            use vs_game::actions::{Action, ActionQueue};
            let Some(o) = st.app.world.resource::<HudState>().orders.iter().find(|o| o.id == order).cloned() else { return };
            let (workers, max) = match field {
                "assign" => (typed.unwrap_or(0), None),
                "workers" => (typed.unwrap_or(0), Some(o.cap)),
                // Blank, or as many as there are workers: no limit.
                _ => (o.reserved, Some(typed.filter(|&m| m < o.all_workers.max(1)))),
            };
            st.app.world.resource_mut::<ActionQueue>().push(Action::SetOrder { order, priority: None, workers: Some(workers), max });
            st.last_jobs.clear();
        });
    })?;

    // Loading a save game: the hidden file picker that "Load game" opens.
    if let Some(input) = document.get_element_by_id("load-file").and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok()) {
        let s = state.clone();
        let picker = input.clone();
        listen(input.as_ref(), "change", move |_: web_sys::Event| {
            let Some(file) = picker.files().and_then(|f| f.get(0)) else { return };
            picker.set_value(""); // so picking the same file again still fires
            let s = s.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let text = wasm_bindgen_futures::JsFuture::from(file.text()).await.ok().and_then(|t| t.as_string());
                with_state(&s, |st| match text {
                    Some(json) => st.load_json(json),
                    None => alert("Could not load that save: could not read the file"),
                });
            });
        })?;
    }

    // Minimap: click or drag to look somewhere else.
    if let Some(c) = document.get_element_by_id("minimap") {
        let look = |st: &mut State, e: &MouseEvent| {
            let Some(c) = e.target().and_then(|t| t.dyn_into::<HtmlElement>().ok()) else { return };
            let at = vs_core::glam::Vec2::new(
                e.offset_x() as f32 / c.client_width().max(1) as f32,
                e.offset_y() as f32 / c.client_height().max(1) as f32,
            );
            let world = st.app.world.resource::<vs_game::minimap::Minimap>().to_world(at);
            let mut cam = st.app.world.resource_mut::<vs_game::controls::RtsCamera>();
            cam.focus.x = world.x;
            cam.focus.z = world.y;
        };
        let target: &web_sys::EventTarget = c.as_ref();
        let s = state.clone();
        listen(target, "mousedown", move |e: MouseEvent| {
            e.prevent_default();
            e.stop_propagation();
            with_state(&s, |st| look(st, &e));
        })?;
        let s = state.clone();
        listen(target, "mousemove", move |e: MouseEvent| {
            if e.buttons() & 1 != 0 {
                with_state(&s, |st| look(st, &e));
            }
        })?;
    }

    // Map maker painting.
    if let Some(c) = document.get_element_by_id("editor-canvas") {
        let target: &web_sys::EventTarget = c.as_ref();
        let s = state.clone();
        listen(target, "mousedown", move |e: MouseEvent| {
            e.prevent_default();
            with_state(&s, |st| {
                if let (Some(ed), Some(d)) = (st.editor.as_mut(), doc()) {
                    ed.painting = true;
                    ed.last_cell = None;
                    menus::paint_at(&d, ed, e.offset_x() as f64, e.offset_y() as f64);
                }
            });
        })?;
        let s = state.clone();
        listen(target, "mousemove", move |e: MouseEvent| {
            with_state(&s, |st| {
                if let (Some(ed), Some(d)) = (st.editor.as_mut(), doc())
                    && ed.painting
                {
                    menus::paint_at(&d, ed, e.offset_x() as f64, e.offset_y() as f64);
                }
            });
        })?;
        let s = state.clone();
        listen(&window, "mouseup", move |_: MouseEvent| {
            with_state(&s, |st| {
                if let Some(ed) = st.editor.as_mut() {
                    ed.painting = false;
                    ed.last_cell = None;
                }
            });
        })?;
    }

    // Pause-menu buttons.
    if let Ok(list) = document.query_selector_all("button[data-menu]") {
        for idx in 0..list.length() {
            let Some(node) = list.item(idx) else { continue };
            let Some(el) = node.dyn_ref::<Element>() else { continue };
            let Some(action) = el.get_attribute("data-menu").as_deref().and_then(MenuAction::parse) else { continue };
            let s = state.clone();
            let target: &web_sys::EventTarget = node.as_ref();
            listen(target, "click", move |_: MouseEvent| {
                with_state(&s, |st| vs_game::menu::apply(&mut st.app.world, action));
            })?;
        }
    }

    // Trading between players: the 🤝 buttons in the players panel, the offer cards, the dialog.
    {
        let resources: String = vs_game::resources::ALL.iter().enumerate().map(|(i, (_, name))| format!(r#"<option value="{i}">{}</option>"#, escape(name))).collect();
        for id in ["trade-give-r", "trade-want-r"] {
            if let Some(sel) = document.get_element_by_id(id) {
                sel.set_inner_html(&resources);
            }
        }
        let s = state.clone();
        listen(&doc_target, "click", move |e: MouseEvent| {
            let Some(t) = e.target().and_then(|t| t.dyn_into::<Element>().ok()) else { return };
            let attr = |name: &str| t.closest(&format!("[{name}]")).ok().flatten().and_then(|el| el.get_attribute(name)).and_then(|v| v.parse::<u32>().ok());
            let push = |st: &mut State, a: vs_game::actions::Action| {
                st.app.world.resource_mut::<vs_game::actions::ActionQueue>().push(a);
            };
            if let Some(p) = attr("data-trade") {
                with_state(&s, |st| {
                    st.trade_with = Some(p as u8);
                    let name = st.app.world.resource::<vs_game::records::Records>().players.iter().find(|s| s.player == p as u8).map_or_else(|| format!("Player {}", p + 1), |s| s.name.clone());
                    set_text("trade-title", &format!("Trade with {name}"));
                    if let Some(d) = element("trade-dialog") {
                        let _ = d.class_list().add_1("open");
                    }
                });
            } else if let Some(id) = attr("data-offer-accept") {
                with_state(&s, |st| push(st, vs_game::actions::Action::Answer { offer: id, accept: true }));
            } else if let Some(id) = attr("data-offer-withdraw") {
                with_state(&s, |st| push(st, vs_game::actions::Action::Answer { offer: id, accept: false }));
            } else if t.closest("#trade-send").ok().flatten().is_some() {
                let num = |id: &str| element(id).and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok()).and_then(|i| i.value().trim().parse::<u32>().ok()).unwrap_or(0);
                let res = |id: &str| {
                    let i = element(id).and_then(|e| e.dyn_into::<web_sys::HtmlSelectElement>().ok()).and_then(|s| s.value().parse::<usize>().ok()).unwrap_or(0);
                    vs_game::actions::Resource::ALL[i.min(vs_game::actions::Resource::ALL.len() - 1)]
                };
                let (give, want) = ((res("trade-give-r"), num("trade-give-n").min(9999)), (res("trade-want-r"), num("trade-want-n").min(9999)));
                with_state(&s, |st| {
                    if let Some(to) = st.trade_with.take() {
                        if give.1 > 0 {
                            let c = if want.1 == 0 {
                                vs_game::actions::Action::Gift { to, resource: give.0, amount: give.1 }
                            } else {
                                vs_game::actions::Action::Offer { to, give, want }
                            };
                            push(st, c);
                        }
                    }
                });
                if let Some(d) = element("trade-dialog") {
                    let _ = d.class_list().remove_1("open");
                }
            } else if t.closest("#trade-cancel").ok().flatten().is_some() {
                with_state(&s, |st| st.trade_with = None);
                if let Some(d) = element("trade-dialog") {
                    let _ = d.class_list().remove_1("open");
                }
            }
        })?;
    }

    // Buttons never take keyboard focus, so Space/Enter keep going to the game instead of
    // re-clicking the last button pressed.
    listen(&doc_target, "mousedown", |e: MouseEvent| {
        let on_button = e
            .target()
            .and_then(|t| t.dyn_into::<Element>().ok())
            .and_then(|t| t.closest("button").ok().flatten())
            .is_some();
        if on_button {
            e.prevent_default();
        }
    })?;

    // Buttons with a data-key act like that key.
    if let Ok(list) = document.query_selector_all("#bar button[data-key], #confirm button, #building-card button") {
        for idx in 0..list.length() {
            let Some(node) = list.item(idx) else { continue };
            let Some(el) = node.dyn_ref::<Element>() else { continue };
            let Some(key) = el.get_attribute("data-key").as_deref().and_then(map_data_key) else { continue };
            let s = state.clone();
            let target: &web_sys::EventTarget = node.as_ref();
            listen(target, "click", move |_: MouseEvent| with_input(&s, |i| i.tap_key(key)))?;
        }
    }
    Ok(())
}

/// Draw the minimap: the terrain picture (re-uploaded only when it changes) plus markers.
fn draw_minimap(s: &mut State) {
    use vs_game::minimap::{MarkerKind, Minimap, SIZE};
    let Some(canvas) = doc().and_then(|d| d.get_element_by_id("minimap")).and_then(|e| e.dyn_into::<HtmlCanvasElement>().ok()) else {
        return;
    };
    let ctx2d = |c: &HtmlCanvasElement| c.get_context("2d").ok().flatten().and_then(|c| c.dyn_into::<web_sys::CanvasRenderingContext2d>().ok());
    let map = s.app.world.resource::<Minimap>();
    if map.pixels.is_empty() {
        return;
    }
    if s.minimap_version != map.version {
        s.minimap_version = map.version;
        let off = s.minimap_terrain.get_or_insert_with(|| {
            let c: HtmlCanvasElement = doc().unwrap().create_element("canvas").unwrap().unchecked_into();
            c.set_width(SIZE);
            c.set_height(SIZE);
            c
        });
        if let (Some(ctx), Ok(img)) = (ctx2d(off), web_sys::ImageData::new_with_u8_clamped_array_and_sh(wasm_bindgen::Clamped(&map.pixels), SIZE, SIZE)) {
            let _ = ctx.put_image_data(&img, 0.0, 0.0);
        }
    }
    let (Some(ctx), Some(terrain)) = (ctx2d(&canvas), s.minimap_terrain.as_ref()) else { return };
    let (w, h) = (canvas.width() as f64, canvas.height() as f64);
    ctx.set_image_smoothing_enabled(false);
    let _ = ctx.draw_image_with_html_canvas_element_and_dw_and_dh(terrain, 0.0, 0.0, w, h);
    // Units first, then the more important markers on top.
    let style = |k: MarkerKind| match k {
        MarkerKind::Worker => ("#ffe066", 2.0),
        MarkerKind::Soldier => ("#7aa8ff", 2.5),
        MarkerKind::Enemy => ("#ff4040", 2.5),
        MarkerKind::Cart => ("#c08a50", 3.0),
        MarkerKind::Boat => ("#ffffff", 3.5),
        MarkerKind::Spawn => ("#ff3030", 6.0),
        MarkerKind::Market => ("#3ee07a", 5.5),
        MarkerKind::RivalKeep => ("#ff8a3d", 5.0),
        MarkerKind::Iron => ("#d9825b", 4.5),
        MarkerKind::Gold => ("#ffd21f", 4.5),
        MarkerKind::Keep => ("#ffffff", 5.0),
    };
    let order = [MarkerKind::Spawn, MarkerKind::Market, MarkerKind::RivalKeep, MarkerKind::Worker, MarkerKind::Cart, MarkerKind::Boat, MarkerKind::Soldier, MarkerKind::Enemy, MarkerKind::Iron, MarkerKind::Gold, MarkerKind::Keep];
    for kind in order {
        let (color, r) = style(kind);
        ctx.set_fill_style_str(color);
        ctx.set_stroke_style_str("rgba(0,0,0,0.75)");
        for m in map.markers.iter().filter(|m| m.kind == kind) {
            let (x, y) = (m.at[0] as f64 * w, m.at[1] as f64 * h);
            ctx.begin_path();
            if matches!(kind, MarkerKind::Iron | MarkerKind::Gold | MarkerKind::Keep | MarkerKind::Spawn | MarkerKind::Market | MarkerKind::RivalKeep) {
                // Diamonds for places, dots for units.
                ctx.move_to(x, y - r);
                ctx.line_to(x + r, y);
                ctx.line_to(x, y + r);
                ctx.line_to(x - r, y);
                ctx.close_path();
                ctx.fill();
                ctx.stroke();
            } else {
                let _ = ctx.arc(x, y, r, 0.0, std::f64::consts::TAU);
                ctx.fill();
            }
        }
    }
    let [vx, vy, hw, hh] = map.view;
    ctx.set_stroke_style_str("rgba(255,255,255,0.85)");
    ctx.set_line_width(1.5);
    ctx.stroke_rect((vx - hw) as f64 * w, (vy - hh) as f64 * h, (hw * 2.0) as f64 * w, (hh * 2.0) as f64 * h);
    ctx.set_line_width(1.0);
}

/// Multiplayer bookkeeping without drawing: handle server messages (the feeds go into the
/// mirror as they come), send local commands. Called every frame, and by a timer while the tab
/// is hidden (animation frames don't run then).
fn net_pump(s: &mut State, session: &mut net::NetSession) {
    let mut lobby_changed = false;
    for msg in session.poll() {
        lobby_changed |= session.lobby.apply(&msg);
        let app = session.started.then_some(&mut s.app);
        for event in session.handle(msg, app) {
            match event {
                net::NetEvent::NewGame(app) => {
                    let camera = s.mp_started.then(|| s.app.world.get_resource::<vs_game::controls::RtsCamera>().cloned()).flatten();
                    s.config = app.world.resource::<vs_game::maps::GameConfig>().clone();
                    s.app = app;
                    // (Back in the match: keep looking where we were.)
                    if let Some(c) = camera {
                        s.app.world.insert_resource(c);
                    }
                    s.reset_views();
                }
                net::NetEvent::Rejoin(r) => {
                    let failed = r.is_none();
                    store_rejoin(r);
                    if failed && !s.mp_started {
                        s.rejoin_failed();
                    }
                }
                net::NetEvent::Chat(from, player, text) => add_chat(&from, player, &text),
                net::NetEvent::BackToLobby => s.back_to_lobby(),
                net::NetEvent::Answers(list) => show_refusals(&list),
                net::NetEvent::State(state) => {
                    vs_game::feed::take_state(&mut s.app.world, &state);
                    session.last_turn_at = now();
                }
                net::NetEvent::Blocks(blocks) => vs_game::feed::take_blocks(&mut s.app.world, &blocks),
            }
        }
    }
    if lobby_changed {
        s.apply_lobby(session.lobby.clone());
    }
    if session.started && !s.mp_started {
        s.lobby_over();
    }
    if !session.started {
        return;
    }
    // Local orders go to the server; its feeds show what came of them.
    if let Some(m) = vs_net_protocol::outgoing_actions(&mut s.app) {
        session.send(&m);
    }
    set_text("net-status", &session.status_line());
}

/// One frame with the simulation on its worker: bring the mirror up to date with what the
/// worker sent, pass on commands and pausing, then draw.
fn sim_frame(s: &mut State, dt: f32) {
    use vs_game::replica::{FromSim, ToSim};
    let t_feeds = now();
    let Some(sim) = s.sim.as_mut() else { return };
    for msg in sim.poll() {
        match msg {
            FromSim::Blocks(blocks) => vs_game::feed::take_blocks(&mut s.app.world, &blocks),
            FromSim::Saved(json) => s.write_save(json),
            FromSim::Captured(json) => s.write_capture(json),
            FromSim::World(snapshot) => {
                // A game started or loaded (here or by the multiplayer server): the mirror is
                // built from its world, without generating it again.
                s.config = snapshot.config.clone();
                let camera = (s.multiplayer && s.mp_started).then(|| s.app.world.get_resource::<vs_game::controls::RtsCamera>().cloned()).flatten();
                s.app = vs_game::replica::build_mirror(*snapshot);
                // (Everyone reloading mid-match keeps looking where they were.)
                if let Some(c) = camera {
                    s.app.world.insert_resource(c);
                }
                s.reset_views();
                s.sent_paused = None;
                if s.awaiting_world {
                    hide_overlay();
                }
                s.awaiting_world = false;
                if s.multiplayer {
                    s.lobby_over();
                }
            }
            FromSim::Lobby(json) => {
                if let Ok(ui) = serde_json::from_str(&json) {
                    s.apply_lobby(ui);
                }
            }
            FromSim::Chat(from, player, text) => add_chat(&from, player, &text),
            FromSim::BackToLobby => s.back_to_lobby(),
            FromSim::Rejoin(r) => {
                let failed = r.is_none();
                store_rejoin(r);
                if failed && !s.mp_started {
                    s.rejoin_failed();
                }
            }
            FromSim::Status(text) => {
                if s.mp_waiting || (s.multiplayer && !s.mp_started && is_problem(&text)) {
                    show_overlay(&text);
                }
                set_text("net-status", &text);
            }
            FromSim::Failed(e) => alert(&e),
            FromSim::Answers(list) => show_refusals(&list),
            FromSim::State(state) => vs_game::feed::take_state(&mut s.app.world, &state),
            FromSim::Perf { tick_ms, capture_ms, frame_kb, busy, mesh_ms, ticks, systems } => {
                s.sim_perf = Some(SimPerf { tick_ms, capture_ms, frame_kb, busy, mesh_ms, ticks });
                s.sim_systems = systems;
            }
            FromSim::Meshes(meshes) => s.app.world.resource_mut::<vs_game::world::IncomingMeshes>().0.extend(vs_game::replica::unpack_meshes(meshes)),
            FromSim::Ready => {}
        }
    }
    let actions = s.app.world.resource_mut::<vs_game::actions::ActionQueue>().drain();
    let paused = s.app.world.resource::<SimControl>().paused;
    let Some(sim) = s.sim.as_mut() else { return };
    if !actions.is_empty() {
        sim.send(&ToSim::Actions(actions));
    }
    if s.sent_paused != Some(paused) && !s.multiplayer {
        sim.send(&ToSim::Paused(paused));
        s.sent_paused = Some(paused);
    }
    // The worker meshes chunks near what the camera looks at first.
    let focus = s.app.world.resource::<RenderQueue>().shadow_focus;
    if s.sent_focus.is_none_or(|f: vs_core::glam::Vec3| f.distance_squared(focus) > 16.0) {
        sim.send(&ToSim::Focus(focus));
        s.sent_focus = Some(focus);
    }
    let t_app = now();
    s.frame_parts[0] = t_app - t_feeds;
    s.app.run_frame(dt, 0.0);
    s.frame_parts[1] = now() - t_app;
}

/// One frame of a multiplayer game: draw, then pump (commands issued while drawing go out,
/// frames that arrived are applied).
fn net_frame(s: &mut State, session: &mut net::NetSession, dt: f32) {
    if !session.started {
        net_pump(s, session);
        // Nothing runs until the game starts; the lobby screens are up, or the overlay says
        // why not (connecting, or a connection that failed).
        if s.mp_waiting || (!s.mp_started && is_problem(&session.status)) {
            show_overlay(&session.status);
        }
        s.app.run_frame(dt, 0.0);
        return;
    }
    // Smooth motion between ticks: how far into the next tick we are.
    let tick_ms = vs_net_protocol::TURN_MS as f64 / vs_net_protocol::TURN_TICKS as f64;
    let alpha = (((now() - session.last_turn_at) / tick_ms) as f32).clamp(0.0, 1.0);
    let t_app = now();
    s.app.run_frame(dt, alpha);
    let t_feeds = now();
    s.frame_parts[1] = t_feeds - t_app;
    net_pump(s, session);
    s.frame_parts[0] = now() - t_feeds;
}

/// While the tab is hidden, browsers stop animation frames and slow timers to about once a
/// second; keep the game in step anyway by running everything that has arrived.
fn start_background_pump(state: Rc<RefCell<State>>) {
    let tick = Closure::<dyn FnMut()>::new(move || {
        // Frames stopped (hidden tab, minimized window, hidden embedded view)? Then keep the
        // game in step from here. Checking frame times works even where `document.hidden`
        // still says the page is visible.
        if let Ok(mut s) = state.try_borrow_mut()
            && now() - s.last_time > 250.0
            && let Some(mut session) = s.net.take()
        {
            net_pump(&mut s, &mut session);
            s.net = Some(session);
        }
    });
    if let Some(w) = web_sys::window() {
        let _ = w.set_interval_with_callback_and_timeout_and_arguments_0(tick.as_ref().unchecked_ref(), 100);
    }
    tick.forget();
}
