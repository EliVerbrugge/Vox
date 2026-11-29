//! The simulation worker: runs the game off the main thread and sends each tick's changes to
//! the page (which keeps a mirror to draw; see `vs_game::replica`).
//!
//! Single player, it keeps its own clock. In multiplayer it owns the connection to the
//! lockstep server, so the game keeps up with the other players even while the page's tab is
//! in the background (browsers throttle a worker's timers far less than a page's).

use std::cell::RefCell;
use std::rc::Rc;

use vs_game::replica::{FromSim, SimCore, ToSim};
use vs_net_protocol::ServerMsg;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent};

use crate::net::NetSession;

/// How often the worker wakes up to run ticks (ms).
const WAKE_MS: i32 = 8;

struct Worker {
    scope: DedicatedWorkerGlobalScope,
    core: SimCore,
    net: Option<NetSession>,
    last: f64,
    /// Connection status last sent to the page.
    status: String,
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
        let frame = match self.net.take() {
            Some(mut session) => {
                let ran = self.pump(&mut session);
                self.net = Some(session);
                if ran { self.core.capture() } else { None }
            }
            None => self.core.advance(dt),
        };
        if let Some(f) = frame {
            self.post(&FromSim::Frame(f));
        }
    }

    /// Multiplayer: handle what the server sent, send our commands, run the turns that are in.
    /// True if any ticks ran.
    fn pump(&mut self, session: &mut NetSession) -> bool {
        for msg in session.poll() {
            match msg {
                ServerMsg::Welcome { player, connected, needed } => {
                    session.player = player;
                    session.status = format!("You are player {player} · waiting for players ({connected}/{needed})");
                }
                ServerMsg::Lobby { connected, needed } if !session.started => {
                    session.status = format!("You are player {} · waiting for players ({connected}/{needed})", session.player);
                }
                ServerMsg::Start { config, players, turn_ticks } => match config.to_config() {
                    Ok(c) => {
                        self.core.set_app(vs_game::build_app_with(&c));
                        self.post(&FromSim::Started(c));
                        session.lock = vs_net_protocol::Lockstep::new(turn_ticks);
                        session.started = true;
                        session.status = format!("Multiplayer · player {} of {players}", session.player);
                    }
                    Err(e) => session.status = format!("Can't start: {e}"),
                },
                ServerMsg::Turn { n, cmds } => session.lock.push_turn(n, cmds),
                ServerMsg::Desync { tick, hashes } => {
                    log::error!("desync at tick {tick}: {hashes:?}");
                    session.desynced = true;
                    session.status = format!("Out of sync with the other players at tick {tick} (reload to rejoin a new game)");
                }
                ServerMsg::Refused(why) => session.status = format!("The server refused: {why}"),
                _ => {}
            }
        }
        let mut ran = false;
        if session.started
            && let Some(app) = self.core.app.as_mut()
        {
            // Local orders go to the server; they come back in a turn, for everyone at once.
            if let Some(m) = session.lock.outgoing_commands(app) {
                session.send(&m);
            }
            // Catch up quickly when behind (e.g. after a stall).
            let max = if session.lock.backlog() > 4 { 30 } else { 3 };
            ran = session.lock.run(app, max) > 0;
            for h in session.lock.outgoing_hashes() {
                session.send(&h);
            }
        }
        let status = if session.started {
            format!("{} · turn {} · {} behind", session.status, session.lock.next_turn(), session.lock.backlog())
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
    let worker = Rc::new(RefCell::new(Worker { scope: scope.clone(), core: SimCore::default(), net: None, last: 0.0, status: String::new() }));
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
