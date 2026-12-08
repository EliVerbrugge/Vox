//! What came of a run: the match's costs, and per player what its steps did and whether its
//! expectations were met. One shape for every runner; printed for people, JSON for comparing.

use std::fmt;

use serde::Serialize;

use crate::Ticks;

/// Ticks as seconds of game.
pub fn secs(t: Ticks) -> f64 {
    t as f64 / vs_sim::FIXED_HZ as f64
}

/// Timings or sizes, summed up.
#[derive(Debug, Default, Clone)]
pub struct Samples(pub Vec<f64>);

impl Extend<f64> for Samples {
    fn extend<I: IntoIterator<Item = f64>>(&mut self, it: I) {
        self.0.extend(it);
    }
}

impl Samples {
    pub fn push(&mut self, v: f64) {
        self.0.push(v);
    }

    pub fn stat(&self) -> Stat {
        let mut v = self.0.clone();
        if v.is_empty() {
            return Stat::default();
        }
        v.sort_by(|a, b| a.total_cmp(b));
        let n = v.len();
        let at = |q: f64| v[((n as f64 * q) as usize).min(n - 1)];
        Stat { n, mean: v.iter().sum::<f64>() / n as f64, p50: at(0.5), p99: at(0.99), max: v[n - 1] }
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Stat {
    pub n: usize,
    pub mean: f64,
    pub p50: f64,
    pub p99: f64,
    pub max: f64,
}

impl Stat {
    fn line(&self, label: &str, unit: &str) -> String {
        if self.n == 0 {
            return format!("{label}: none");
        }
        format!("{label}: mean {:.2} {unit}, p50 {:.2}, p99 {:.2}, max {:.2} ({} samples)", self.mean, self.p50, self.p99, self.max, self.n)
    }
}

/// How an expectation came out.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Outcome {
    /// Met, this many seconds in.
    Met(f64),
    Failed,
    /// Its deadline is past the end of the run (a short run).
    NotReached,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExpectReport {
    pub label: String,
    /// Its deadline, seconds in.
    pub by: f64,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepReport {
    pub label: String,
    /// When it started, seconds in (`None`: it never did).
    pub started: Option<f64>,
    /// Its actions done, and refused (why).
    pub done: u32,
    pub refused: Vec<String>,
    /// Its actions had to be done (and it had to start, being due within the run).
    pub must_succeed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlayerReport {
    pub player: u8,
    pub steps: Vec<StepReport>,
    pub expectations: Vec<ExpectReport>,
    /// At the end, as the player's records tell it.
    pub workers: u32,
    pub soldiers: u32,
    pub enemies_seen: u32,
    pub jobs_left: u32,
    pub stock: Vec<(String, u32)>,
    pub over: bool,
    pub won: bool,
    /// What the script noted along the way.
    pub notes: Vec<String>,
}

impl PlayerReport {
    /// Problems: expectations failed, and refusals of steps that had to succeed.
    pub fn problems(&self) -> Vec<String> {
        let mut out: Vec<String> = self.expectations.iter().filter(|e| e.outcome == Outcome::Failed).map(|e| format!("player {}: \"{}\" not met by {:.0} s", self.player, e.label, e.by)).collect();
        for s in self.steps.iter().filter(|s| s.must_succeed) {
            if s.started.is_none() {
                out.push(format!("player {}: step \"{}\" never started", self.player, s.label));
            }
            out.extend(s.refused.iter().map(|r| format!("player {}: step \"{}\" refused: {r}", self.player, s.label)));
        }
        out
    }
}

/// What the match cost (local runs measure it all; server runs, what the server reports).
#[derive(Debug, Default, Clone, Serialize)]
pub struct Costs {
    /// A turn: its ticks and every player's feeds worked out, ms (the clock allows
    /// `turn_clock_ms`).
    pub turn_ms: Stat,
    pub turn_clock_ms: u64,
    pub tick_ms: Stat,
    /// The biggest player's blocks a turn, JSON, KB.
    pub blocks_kb: Stat,
    /// The biggest player's records a turn, JSON, KB.
    pub records_kb: Stat,
    /// The server runner: the records and blocks as they came over the wire (compressed), KB.
    pub records_wire_kb: Stat,
    pub blocks_wire_kb: Stat,
    /// What the records are made of, every player's together: (part, KB, times), biggest
    /// first. Parts are the update's fields (`changed`, …), a list's things by kind
    /// (`changed.Unit`) and their fields (`changed.Unit.pos`, the bytes of `"pos":[…]`).
    pub records_parts: Vec<(String, f64, u64)>,
    /// Where the ticks' time goes: (scope, share of the run's wall time %, total ms, times, worst ms).
    pub systems: Vec<(String, f64, f64, u32, f64)>,
    /// The server runner's clients: ticks behind the server's clock, round trips, between
    /// records updates (ms); with a mirror, applying blocks (ms).
    pub behind_ticks: Stat,
    pub rtt_ms: Stat,
    pub gap_ms: Stat,
    pub apply_ms: Stat,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub scenario: String,
    pub runner: String,
    pub players: u8,
    /// Seconds of game played, and the wall time it took.
    pub played: f64,
    pub wall: f64,
    pub costs: Costs,
    /// What the match was like at moments along the way (the runner's view, not a player's).
    pub census: Vec<String>,
    pub per_player: Vec<PlayerReport>,
}

impl Report {
    pub fn problems(&self) -> Vec<String> {
        self.per_player.iter().flat_map(|p| p.problems()).collect()
    }

    pub fn passed(&self) -> bool {
        self.problems().is_empty()
    }

    pub fn json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{} ({} runner): {} players, {:.0} s of game in {:.1} s", self.scenario, self.runner, self.players, self.played, self.wall)?;
        for c in &self.census {
            writeln!(f, "  {c}")?;
        }
        let c = &self.costs;
        if c.turn_ms.n > 0 {
            writeln!(f, "\n{}", c.turn_ms.line(&format!("turn (the clock allows {} ms)", c.turn_clock_ms), "ms"))?;
            writeln!(f, "{}", c.tick_ms.line("tick", "ms"))?;
            writeln!(f, "{}", c.records_kb.line("records a turn, JSON (biggest player's)", "KB"))?;
            writeln!(f, "{}", c.blocks_kb.line("blocks a turn, JSON (biggest player's)", "KB"))?;
        } else if c.records_kb.n > 0 {
            writeln!(f, "\nclients (all players together; the server's clock is {} ms a turn):", c.turn_clock_ms)?;
            writeln!(f, "{}", c.behind_ticks.line("behind the server's clock", "ticks"))?;
            writeln!(f, "{}", c.rtt_ms.line("round trip (the server's measure)", "ms"))?;
            writeln!(f, "{}", c.gap_ms.line("between records updates", "ms"))?;
            writeln!(f, "{}", c.records_kb.line("records update, JSON", "KB"))?;
            writeln!(f, "{}", c.records_wire_kb.line("records update, as sent (compressed)", "KB"))?;
            if c.apply_ms.n > 0 {
                writeln!(f, "{}", c.blocks_kb.line("blocks update, JSON", "KB"))?;
                writeln!(f, "{}", c.blocks_wire_kb.line("blocks update, as sent (compressed)", "KB"))?;
                writeln!(f, "{}", c.apply_ms.line("mirror: apply blocks", "ms"))?;
            }
        }
        if !c.records_parts.is_empty() {
            let all: f64 = c.records_parts.iter().filter(|(k, ..)| !k.contains('.')).map(|(_, kb, _)| kb).sum();
            writeln!(f, "\nwhat the records are made of (every player's, {:.0} KB in all):", all)?;
            for (k, kb, n) in c.records_parts.iter().filter(|(_, kb, _)| *kb >= all * 0.002) {
                writeln!(f, "  {k:<34} {:>5.1}%  {kb:>9.0} KB  {n:>8} times", kb / all * 100.0)?;
            }
        }
        if !c.systems.is_empty() {
            writeln!(f, "\nwhere the ticks' time goes (scopes nest: a system's time includes its parts):")?;
            for (name, share, total, count, max) in c.systems.iter().take(16) {
                writeln!(f, "  {name:<28} {share:>6.1}% of the time  {total:>8.0} ms total  {count:>7} times  max {max:>6.2} ms")?;
            }
        }
        for p in &self.per_player {
            writeln!(f, "\nplayer {}: {} workers, {} soldiers, {} enemies in sight, {} jobs left{}", p.player, p.workers, p.soldiers, p.enemies_seen, p.jobs_left, if p.won { ", won" } else if p.over { ", out" } else { "" })?;
            let stock: Vec<String> = p.stock.iter().map(|(r, n)| format!("{r} {n}")).collect();
            writeln!(f, "  stock: {}", stock.join(", "))?;
            for s in &p.steps {
                let when = s.started.map_or("never started".to_string(), |t| format!("at {t:.0} s"));
                writeln!(f, "  step {:<24} {when}: {} done, {} refused", format!("\"{}\"", s.label), s.done, s.refused.len())?;
                for r in &s.refused {
                    writeln!(f, "      refused: {r}")?;
                }
            }
            for e in &p.expectations {
                let how = match e.outcome {
                    Outcome::Met(t) => format!("met at {t:.0} s"),
                    Outcome::Failed => "FAILED".into(),
                    Outcome::NotReached => "not reached (past the end of this run)".into(),
                };
                writeln!(f, "  expect {:<22} by {:.0} s: {how}", format!("\"{}\"", e.label), e.by)?;
            }
            for n in &p.notes {
                writeln!(f, "  note: {n}")?;
            }
        }
        let problems = self.problems();
        if problems.is_empty() {
            writeln!(f, "\nPASS")
        } else {
            writeln!(f, "\nFAIL")?;
            for p in problems {
                writeln!(f, "  {p}")?;
            }
            Ok(())
        }
    }
}

/// Add what a `State` message's JSON is made of to `parts` (see `Costs::records_parts`).
pub fn count_parts(json: &str, parts: &mut std::collections::BTreeMap<String, (f64, u64)>) {
    let Ok(serde_json::Value::Object(msg)) = serde_json::from_str::<serde_json::Value>(json) else { return };
    let Some(serde_json::Value::Object(state)) = msg.get("State") else { return };
    let mut add = |k: String, bytes: usize| {
        let e = parts.entry(k).or_default();
        e.0 += bytes as f64 / 1024.0;
        e.1 += 1;
    };
    let size = |v: &serde_json::Value| serde_json::to_string(v).map_or(0, |s| s.len());
    for (field, v) in state {
        // (`"field":` and a comma, as in the message.)
        add(field.clone(), size(v) + field.len() + 4);
        let serde_json::Value::Array(list) = v else { continue };
        for item in list {
            let serde_json::Value::Object(o) = item else { continue };
            // A thing: `{"Unit": {…}}`.
            for (kind, inner) in o {
                add(format!("{field}.{kind}"), size(inner) + kind.len() + 5);
                if let serde_json::Value::Object(fields) = inner {
                    for (name, x) in fields {
                        add(format!("{field}.{kind}.{name}"), size(x) + name.len() + 4);
                    }
                }
            }
        }
    }
}

/// `parts` biggest first.
pub fn sorted_parts(parts: std::collections::BTreeMap<String, (f64, u64)>) -> Vec<(String, f64, u64)> {
    let mut v: Vec<_> = parts.into_iter().map(|(k, (kb, n))| (k, kb, n)).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v
}
