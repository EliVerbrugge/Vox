//! Named timing scopes, for finding out what's slow where a profiler can't reach (the browser's
//! simulation worker). Off (nothing measured, next to no cost) until a host sets a clock; the
//! numbers are presentation only and never feed back into the simulation.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::OnceLock;

static CLOCK: OnceLock<fn() -> f64> = OnceLock::new();

thread_local! {
    static STATS: RefCell<BTreeMap<&'static str, Stat>> = const { RefCell::new(BTreeMap::new()) };
}

/// Time spent in one named scope since the last [`take`].
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Stat {
    pub total_ms: f64,
    pub max_ms: f64,
    pub count: u32,
}

/// Turn measuring on, with this clock (milliseconds).
pub fn set_clock(clock: fn() -> f64) {
    let _ = CLOCK.set(clock);
}

/// Measures until dropped (if measuring is on).
pub struct Scope {
    name: &'static str,
    start: f64,
    clock: fn() -> f64,
}

/// Time the rest of the enclosing block under `name`.
pub fn scope(name: &'static str) -> Option<Scope> {
    let clock = *CLOCK.get()?;
    Some(Scope { name, start: clock(), clock })
}

impl Drop for Scope {
    fn drop(&mut self) {
        let ms = (self.clock)() - self.start;
        STATS.with(|s| {
            let mut s = s.borrow_mut();
            let st = s.entry(self.name).or_default();
            st.total_ms += ms;
            st.max_ms = st.max_ms.max(ms);
            st.count += 1;
        });
    }
}

/// Add a measurement made elsewhere (e.g. on a helper thread, whose own scopes this thread
/// doesn't see) under `name`.
pub fn record(name: &'static str, ms: f64) {
    if CLOCK.get().is_none() {
        return;
    }
    STATS.with(|s| {
        let mut s = s.borrow_mut();
        let st = s.entry(name).or_default();
        st.total_ms += ms;
        st.max_ms = st.max_ms.max(ms);
        st.count += 1;
    });
}

/// The clock's time now (ms), if measuring is on.
pub fn now() -> Option<f64> {
    CLOCK.get().map(|c| c())
}

/// Everything measured since the last call (and start again).
pub fn take() -> Vec<(&'static str, Stat)> {
    STATS.with(|s| std::mem::take(&mut *s.borrow_mut()).into_iter().collect())
}
