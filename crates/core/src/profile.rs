//! Named timing scopes, for finding out what's slow where a profiler can't reach (the browser's
//! simulation worker). Off (nothing measured, next to no cost) until a host sets a clock; the
//! numbers are presentation only and never feed back into the simulation.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::OnceLock;

static CLOCK: OnceLock<fn() -> f64> = OnceLock::new();

thread_local! {
    // By the name's address, not its text: a server measures all the time, some scopes run
    // once a unit a tick (millions a minute), and comparing names took longer than the timing.
    // (One name can sit at more than one address: `take` adds those up.)
    static STATS: RefCell<crate::hash::FastHashMap<usize, (&'static str, Stat)>> = RefCell::new(Default::default());
}

/// Add `ms` to scope `name`'s statistics.
fn add(name: &'static str, ms: f64) {
    STATS.with(|s| {
        let mut s = s.borrow_mut();
        let (_, st) = s.entry(name.as_ptr() as usize).or_insert((name, Stat::default()));
        st.total_ms += ms;
        st.max_ms = st.max_ms.max(ms);
        st.count += 1;
    });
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

static FINE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Also measure the [`fine`] scopes (off by default: they run once a unit a tick, and timing
/// them cost a server 14% of its turn).
pub fn set_fine(on: bool) {
    FINE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Like [`scope`], for a scope that runs once a unit a tick or more: measured only when
/// [`set_fine`] turned that on. (Two clock reads and a table update each time: with eight
/// players of 500 workers, 8,000 of them a tick took a turn from 15.5 ms to 18.)
pub fn fine(name: &'static str) -> Option<Scope> {
    if !FINE.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    scope(name)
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
        add(self.name, (self.clock)() - self.start);
    }
}

/// Add a measurement made elsewhere (e.g. on a helper thread, whose own scopes this thread
/// doesn't see) under `name`.
pub fn record(name: &'static str, ms: f64) {
    if CLOCK.get().is_none() {
        return;
    }
    add(name, ms);
}

/// The clock's time now (ms), if measuring is on.
pub fn now() -> Option<f64> {
    CLOCK.get().map(|c| c())
}

/// Everything measured since the last call (and start again).
pub fn take() -> Vec<(&'static str, Stat)> {
    let all = STATS.with(|s| std::mem::take(&mut *s.borrow_mut()));
    // (By name, in name order.)
    let mut by_name: BTreeMap<&'static str, Stat> = BTreeMap::new();
    for (_, (name, st)) in all {
        let e = by_name.entry(name).or_default();
        e.total_ms += st.total_ms;
        e.max_ms = e.max_ms.max(st.max_ms);
        e.count += st.count;
    }
    by_name.into_iter().collect()
}
