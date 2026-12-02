//! The simulation worker: runs the game off the main thread and sends each tick's changes to
//! the page (which keeps a mirror to draw; see `vs_game::replica`).
//!
//! Single player, it keeps its own clock. In multiplayer it owns the connection to the
//! lockstep server, so the game keeps up with the other players even while the page's tab is
//! in the background (browsers throttle a worker's timers far less than a page's).

use std::cell::RefCell;
use std::rc::Rc;

use vs_game::replica::{FromSim, SimCore, ToSim};
use vs_net_protocol::{ClientMsg, decode};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent};

use crate::net::{NetEvent, NetSession};

/// How often the worker wakes up to run ticks (ms).
const WAKE_MS: i32 = 8;
/// Time spent meshing chunks per wake (ms).
const MESH_MS: f64 = 6.0;

struct Worker {
    scope: DedicatedWorkerGlobalScope,
    core: SimCore,
    net: Option<NetSession>,
    last: f64,
    /// Connection status last sent to the page.
    status: String,
    /// Timings since the last report: ms simulating, ms capturing, frame bytes, ticks, and when
    /// the report period started.
    perf: (f64, f64, usize, u64, f64),
    /// This second's work in all (ms) and meshing (ms).
    busy: (f64, f64),
    /// Development aid: act as if the CPU were this many times slower (`?slow=N`).
    slowdown: f32,
}

/// The worker's clock (ms), for `vs_core::profile`.
fn worker_now() -> f64 {
    js_sys::global().dyn_into::<DedicatedWorkerGlobalScope>().ok().and_then(|s| s.performance()).map_or(0.0, |p| p.now())
}

impl Worker {
    fn now(&self) -> f64 {
        self.scope.performance().map_or(0.0, |p| p.now())
    }

    fn post(&self, msg: &FromSim) {
        let arr = js_sys::Uint8Array::from(msg.encode().as_slice());
        let transfer = js_sys::Array::of1(&arr.buffer());
        if let Err(e) = self.scope.post_message_with_transfer(&arr, &transfer) {
            log::error!("to the page: {e:?}");
        }
    }

    fn on_message(&mut self, msg: ToSim) {
        match msg {
            ToSim::Multiplayer(url) => match NetSession::connect(&url) {
                Ok(s) => self.net = Some(s),
                Err(e) => self.post(&FromSim::Status(e)),
            },
            ToSim::Slowdown(f) => {
                self.slowdown = f.max(1.0);
                // (Also time the systems from now on: the overlay shows which cost most.)
                vs_core::profile::set_clock(worker_now);
            }
            ToSim::Rejoin(code, token) => {
                if let Some(session) = &mut self.net {
                    session.try_rejoin(code, token);
                }
            }
            ToSim::Lobby(json) => {
                // The page's lobby requests go to the server as they are.
                if let (Some(session), Ok(msg)) = (&self.net, decode::<ClientMsg>(&json)) {
                    session.send(&msg);
                }
            }
            // Everyone shares one game: these come from the server, not from here.
            ToSim::Start(_) | ToSim::Load(_) | ToSim::Paused(_) if self.net.is_some() => {}
            msg => {
                if let Some(reply) = self.core.handle(msg) {
                    self.post(&reply);
                }
            }
        }
    }

    fn wake(&mut self) {
        let t = self.now();
        let dt = (((t - self.last) / 1000.0) as f32).clamp(0.0, 0.25);
        self.last = t;
        let ticks_before = self.core.ticks_run;
        let ran = match self.net.take() {
            Some(mut session) => {
                let ran = self.pump(&mut session);
                self.net = Some(session);
                ran
            }
            None => self.core.run_ticks(dt),
        };
        let t_ticks = self.now();
        let frame = if ran { self.core.capture() } else { None };
        let t_capture = self.now();
        if let Some(f) = frame {
            let bytes = f.entities.iter().map(|(_, b)| b.len()).sum::<usize>() + f.resources.iter().map(|(_, b)| b.len()).sum::<usize>();
            self.post(&FromSim::Frame(f));
            self.perf.2 += bytes;
        }
        // Mesh changed chunks for the page (its frames stay free of it), a few ms a wake.
        let perf = self.scope.performance();
        let start = perf.as_ref().map_or(0.0, |p| p.now());
        let meshes = self.core.mesh_chunks(|| perf.as_ref().is_some_and(|p| p.now() - start < MESH_MS));
        if !meshes.is_empty() {
            self.post(&FromSim::Meshes(meshes));
        }
        let end = self.now();
        self.busy.0 += end - t;
        self.busy.1 += end - t_capture;
        // A slower CPU: wait out the rest of what this work would have taken.
        if self.slowdown > 1.0 {
            let until = end + (end - t) * (self.slowdown as f64 - 1.0);
            while self.now() < until {}
        }
        // Per-tick timings, reported once a second (shown in the page's performance line).
        if ran {
            self.perf.0 += t_ticks - t;
            self.perf.1 += t_capture - t_ticks;
            // (Network turns run ticks without `run_ticks`: count them as one tick a turn at least.)
            self.perf.3 += self.core.ticks_run - ticks_before;
        }
        if t_capture - self.perf.4 >= 1000.0 {
            let (sim, cap, bytes, n, since) = self.perf;
            let span = (t_capture - since).max(1.0);
            let k = n.max(1) as f64;
            self.post(&FromSim::Perf {
                tick_ms: (sim / k) as f32,
                capture_ms: (cap / k) as f32,
                frame_kb: (bytes as f64 / k / 1024.0) as f32,
                busy: (self.busy.0 / span) as f32,
                mesh_ms: (self.busy.1 * 1000.0 / span) as f32,
                ticks: (n as f64 * 1000.0 / span).round() as u32,
                systems: {
                    let mut v: Vec<(String, f32, f32)> = vs_core::profile::take().into_iter().map(|(name, st)| (name.to_string(), (st.total_ms / k) as f32, st.max_ms as f32)).collect();
                    v.sort_by(|a, b| b.1.total_cmp(&a.1));
                    v.truncate(8);
                    v
                },
            });
            self.perf = (0.0, 0.0, 0, 0, t_capture);
            self.busy = (0.0, 0.0);
        }
    }

    /// Multiplayer: handle what the server sent, send our commands, run the turns that are in.
    /// True if any ticks ran.
    fn pump(&mut self, session: &mut NetSession) -> bool {
        let mut lobby_changed = false;
        for msg in session.poll() {
            lobby_changed |= session.lobby.apply(&msg);
            for event in session.handle(msg, self.core.app.as_mut()) {
                match event {
                    NetEvent::NewGame(app) => {
                        let world = self.core.set_app(app);
                        self.post(&world);
                    }
                    NetEvent::Rejoin(r) => self.post(&FromSim::Rejoin(r)),
                    NetEvent::Chat(from, player, text) => self.post(&FromSim::Chat(from, player, text)),
                    NetEvent::BackToLobby => {
                        // No game to run until the next one starts.
                        self.core.app = None;
                        self.post(&FromSim::BackToLobby);
                    }
                }
            }
        }
        if lobby_changed {
            self.post(&FromSim::Lobby(serde_json::to_string(&session.lobby).unwrap_or_default()));
        }
        let mut ran = false;
        if session.started
            && let Some(app) = self.core.app.as_mut()
        {
            // Local orders go to the server; they come back in a turn, for everyone at once.
            if let Some(m) = session.lock.outgoing_commands(app) {
                session.send(&m);
            }
            if session.server_run {
                // The server runs the game: bring this copy up to date with its frames (the
                // usual capture then passes the changes on to the page, and meshing follows).
                while let Some(f) = session.frames.pop_front() {
                    if let Err(e) = vs_game::replica::Mirror::apply(&mut app.world, &f) {
                        log::warn!("{e}");
                    }
                    ran = true;
                }
            } else {
                // Catch up quickly when behind (e.g. after a stall).
                let max = if session.lock.backlog() > 4 { 30 } else { 3 };
                let turns = session.lock.run(app, max);
                ran = turns > 0;
                // (Counted for the performance line, as `run_ticks` would.)
                self.core.ticks_run += (turns as u32 * session.lock.turn_ticks()) as u64;
                for h in session.lock.outgoing_hashes() {
                    session.send(&h);
                }
            }
        }
        let status = if session.started {
            session.status_line()
        } else {
            session.status.clone()
        };
        if status != self.status {
            self.status = status.clone();
            self.post(&FromSim::Status(status));
        }
        ran
    }
}

/// Entry point inside the worker (called by the bootstrap in `js/sim_worker.js`).
#[wasm_bindgen]
pub fn sim_worker_main() {
    let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
    let worker = Rc::new(RefCell::new(Worker { scope: scope.clone(), core: SimCore::default(), net: None, last: 0.0, status: String::new(), perf: (0.0, 0.0, 0, 0, 0.0), busy: (0.0, 0.0), slowdown: 1.0 }));
    {
        let w = worker.clone();
        let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            let bytes = js_sys::Uint8Array::new(&e.data()).to_vec();
            match ToSim::decode(&bytes) {
                Ok(msg) => w.borrow_mut().on_message(msg),
                Err(err) => log::warn!("from the page: {err}"),
            }
        });
        scope.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        on_message.forget();
    }
    {
        let w = worker.clone();
        let tick = Closure::<dyn FnMut()>::new(move || {
            if let Ok(mut w) = w.try_borrow_mut() {
                w.wake();
            }
        });
        let _ = scope.set_interval_with_callback_and_timeout_and_arguments_0(tick.as_ref().unchecked_ref(), WAKE_MS);
        tick.forget();
    }
    let mut w = worker.borrow_mut();
    w.last = w.now();
    w.post(&FromSim::Ready);
}
