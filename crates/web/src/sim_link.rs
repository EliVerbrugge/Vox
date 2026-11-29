//! The main thread's end of the simulation worker: spawns it, sends it requests and collects
//! what it sends back (see `vs_game::replica` for the protocol and `sim_worker.rs` for the
//! other end).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use vs_game::replica::{FromSim, ToSim};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{MessageEvent, Worker};

#[wasm_bindgen(module = "/js/sim_worker.js")]
extern "C" {
    #[wasm_bindgen(js_name = spawnSimWorker)]
    fn spawn_sim_worker() -> JsValue;
}

/// Shared with the worker's message handler.
struct Outbox {
    worker: Worker,
    ready: Cell<bool>,
    /// Requests waiting for the worker to come up.
    pending: RefCell<Vec<Vec<u8>>>,
}

impl Outbox {
    fn flush(&self) {
        if !self.ready.get() {
            return;
        }
        for bytes in self.pending.borrow_mut().drain(..) {
            let arr = js_sys::Uint8Array::from(bytes.as_slice());
            let transfer = js_sys::Array::of1(&arr.buffer());
            if let Err(e) = self.worker.post_message_with_transfer(&arr, &transfer) {
                log::error!("to the simulation: {e:?}");
            }
        }
    }
}

pub struct SimLink {
    out: Rc<Outbox>,
    inbox: Rc<RefCell<VecDeque<FromSim>>>,
}

impl SimLink {
    /// Start a simulation worker (`None` where this page can't).
    pub fn spawn() -> Option<Self> {
        let worker: Worker = spawn_sim_worker().dyn_into().ok()?;
        let out = Rc::new(Outbox { worker: worker.clone(), ready: Cell::new(false), pending: RefCell::default() });
        let inbox: Rc<RefCell<VecDeque<FromSim>>> = Rc::default();
        {
            let (inbox, out) = (inbox.clone(), out.clone());
            let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
                let bytes = js_sys::Uint8Array::new(&e.data()).to_vec();
                match FromSim::decode(&bytes) {
                    // Send what waited right away: frames may not be running (background tab).
                    Ok(FromSim::Ready) => {
                        out.ready.set(true);
                        out.flush();
                    }
                    Ok(m) => inbox.borrow_mut().push_back(m),
                    Err(err) => log::warn!("from the simulation: {err}"),
                }
            });
            worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
            on_message.forget();
        }
        {
            let on_error = Closure::<dyn FnMut(web_sys::ErrorEvent)>::new(move |e: web_sys::ErrorEvent| {
                log::error!("simulation worker: {} ({}:{})", e.message(), e.filename(), e.lineno());
            });
            worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
            on_error.forget();
        }
        Some(Self { out, inbox })
    }

    pub fn send(&mut self, msg: &ToSim) {
        self.out.pending.borrow_mut().push(msg.encode());
        self.out.flush();
    }

    /// Messages that arrived since the last call.
    pub fn poll(&mut self) -> Vec<FromSim> {
        self.inbox.borrow_mut().drain(..).collect()
    }
}
