//! Scenarios: what each simulated player does and when ([`Script`] steps), and what must come of
//! it ([`Script::expect`]). The same scenario runs locally (tests, profiling) or against a real
//! server.

use std::sync::Arc;

use vs_net_protocol::MatchSetup;
use vs_sim::commands::{Answer, Refusal};
use vs_sim::maps::{MatchMode, StartSettings};

use crate::{Ticks, View};

/// Something a step does: run once when the step starts, or over several turns (true when done).
pub trait Task: Send {
    fn run(&mut self, v: &mut View) -> bool;
}

/// A task done in one go.
struct Once<F>(Option<F>);

impl<F: FnOnce(&mut View) + Send> Task for Once<F> {
    fn run(&mut self, v: &mut View) -> bool {
        if let Some(f) = self.0.take() {
            f(v);
        }
        true
    }
}

/// A task that runs every turn until it says it's done.
pub struct Every<F>(pub F);

impl<F: FnMut(&mut View) -> bool + Send> Task for Every<F> {
    fn run(&mut self, v: &mut View) -> bool {
        (self.0)(v)
    }
}

/// A condition on what a player knows.
pub type Check = Box<dyn Fn(&View) -> bool + Send>;

enum Trigger {
    At(Ticks),
    When(Check),
}

struct Step {
    label: String,
    trigger: Trigger,
    task: Box<dyn Task>,
    started: Option<Ticks>,
    finished: bool,
    must_succeed: bool,
    done: u32,
    refused: Vec<Refusal>,
}

struct Expect {
    label: String,
    by: Ticks,
    check: Check,
    met: Option<Ticks>,
    failed: bool,
}

/// One player's part in a scenario: steps and expectations.
#[derive(Default)]
pub struct Script {
    steps: Vec<Step>,
    expects: Vec<Expect>,
}

impl Script {
    /// At `t` (ticks since the start), do `f`.
    pub fn at(&mut self, t: Ticks, label: &str, f: impl FnOnce(&mut View) + Send + 'static) -> &mut Self {
        self.push(label, Trigger::At(t), Box::new(Once(Some(f))))
    }

    /// Once `cond` holds, do `f`.
    pub fn when(&mut self, label: &str, cond: impl Fn(&View) -> bool + Send + 'static, f: impl FnOnce(&mut View) + Send + 'static) -> &mut Self {
        self.push(label, Trigger::When(Box::new(cond)), Box::new(Once(Some(f))))
    }

    /// At `t`, start a task that may take several turns.
    pub fn task(&mut self, t: Ticks, label: &str, task: impl Task + 'static) -> &mut Self {
        self.push(label, Trigger::At(t), Box::new(task))
    }

    /// The last step's actions must all be done: a refusal fails the run.
    pub fn must_succeed(&mut self) -> &mut Self {
        if let Some(s) = self.steps.last_mut() {
            s.must_succeed = true;
        }
        self
    }

    /// `check` must hold within `within` ticks of the start.
    pub fn expect(&mut self, label: &str, within: Ticks, check: impl Fn(&View) -> bool + Send + 'static) -> &mut Self {
        self.expects.push(Expect { label: label.into(), by: within, check: Box::new(check), met: None, failed: false });
        self
    }

    fn push(&mut self, label: &str, trigger: Trigger, task: Box<dyn Task>) -> &mut Self {
        self.steps.push(Step { label: label.into(), trigger, task, started: None, finished: false, must_succeed: false, done: 0, refused: Vec::new() });
        self
    }

    /// A turn: tally the answers that came, run the steps that are due, check the expectations.
    pub(crate) fn update(&mut self, v: &mut View) {
        for (step, a) in v.answered.drain(..) {
            let Some(s) = step.and_then(|i| self.steps.get_mut(i)) else { continue };
            match a {
                Answer::Done { .. } => s.done += 1,
                Answer::Refused { reason, .. } => s.refused.push(reason),
            }
        }
        let now = v.now();
        for (i, s) in self.steps.iter_mut().enumerate() {
            if s.finished {
                continue;
            }
            if s.started.is_none() {
                let due = match &s.trigger {
                    Trigger::At(t) => now >= *t,
                    Trigger::When(c) => c(v),
                };
                if !due {
                    continue;
                }
                s.started = Some(now);
            }
            v.step = Some(i);
            s.finished = s.task.run(v);
            v.step = None;
        }
        for e in self.expects.iter_mut().filter(|e| e.met.is_none() && !e.failed) {
            if (e.check)(v) {
                e.met = Some(now);
            } else if now > e.by {
                e.failed = true;
            }
        }
    }

    /// Every expectation is met or failed (nothing left to wait for).
    pub(crate) fn settled(&self, until: Ticks) -> bool {
        // (Steps due in this run have started, and expectations due in it are decided.)
        self.steps.iter().all(|s| s.started.is_some() || matches!(s.trigger, Trigger::At(t) if t > until) || matches!(s.trigger, Trigger::When(_)))
            && self.expects.iter().all(|e| e.met.is_some() || e.failed || e.by > until)
    }

    pub(crate) fn report(&self, until: Ticks) -> (Vec<crate::report::StepReport>, Vec<crate::report::ExpectReport>) {
        use crate::report::{ExpectReport, Outcome, StepReport, secs};
        let steps = self
            .steps
            .iter()
            .map(|s| StepReport {
                label: s.label.clone(),
                started: s.started.map(secs),
                done: s.done,
                refused: s.refused.iter().map(|r| format!("{:?}: {}", r.code, r.text)).collect(),
                // (A step due after the end of this run isn't held against it.)
                must_succeed: s.must_succeed && !matches!(s.trigger, Trigger::At(t) if t > until),
            })
            .collect();
        let expects = self
            .expects
            .iter()
            .map(|e| ExpectReport {
                label: e.label.clone(),
                by: secs(e.by),
                outcome: match (e.met, e.failed) {
                    (Some(t), _) => Outcome::Met(secs(t)),
                    (None, true) => Outcome::Failed,
                    // (Its deadline is past the end of this run: a short run doesn't get there.)
                    (None, false) if e.by > until => Outcome::NotReached,
                    (None, false) => Outcome::Failed,
                },
            })
            .collect();
        (steps, expects)
    }
}

/// Writes a player's script, given their number.
type ScriptFn = dyn Fn(&mut Script, u8) + Send + Sync;

/// A match, set up as a lobby could set it up, and every player's script.
#[derive(Clone)]
pub struct Scenario {
    pub name: &'static str,
    pub about: &'static str,
    pub setup: MatchSetup,
    pub players: u8,
    /// How long it plays in full (`cargo bot`), and its short form (the tests).
    pub minutes: f64,
    pub short_minutes: f64,
    /// Where the keeps are dealt (as the server deals them from its own seed).
    pub seed: u32,
    /// Enemies of its own instead of the difficulty presets' (the server runner plays them on
    /// its own server, as that server's enemies).
    pub enemies: Option<vs_sim::maps::EnemySettings>,
    script: Arc<ScriptFn>,
}

impl Scenario {
    pub fn new(name: &'static str, about: &'static str) -> Self {
        // (The map and difficulty named, as a host's lobby names them: River Valley, normal.)
        let setup = MatchSetup { map: Some(0), difficulty: Some(1), ..Default::default() };
        Self { name, about, setup, players: 1, minutes: 3.0, short_minutes: 3.0, seed: 1, enemies: None, script: Arc::new(|_, _| {}) }
    }

    pub fn players(mut self, n: u8) -> Self {
        self.players = n.max(1);
        self
    }

    pub fn mode(mut self, mode: MatchMode) -> Self {
        self.setup.mode = mode;
        self
    }

    pub fn start(mut self, start: StartSettings) -> Self {
        self.setup.start = start;
        self
    }

    /// A map preset (`vs_sim::maps::presets`).
    pub fn map(mut self, preset: u8) -> Self {
        self.setup.map = Some(preset);
        self
    }

    /// Enemies of its own (wave sizes, health, …) instead of a difficulty preset.
    pub fn enemies(mut self, e: vs_sim::maps::EnemySettings) -> Self {
        self.enemies = Some(e);
        self
    }

    /// No enemy waves.
    pub fn creative(mut self) -> Self {
        self.setup.creative = true;
        self
    }

    /// Fog of war: players see only round their own things.
    pub fn fog(mut self) -> Self {
        self.setup.fog = true;
        self
    }

    /// How long it plays in full, and in its short form (the tests).
    pub fn minutes(mut self, full: f64, short: f64) -> Self {
        (self.minutes, self.short_minutes) = (full, short);
        self
    }

    /// Each player's script (given their number).
    pub fn each_player(mut self, f: impl Fn(&mut Script, u8) + Send + Sync + 'static) -> Self {
        self.script = Arc::new(f);
        self
    }

    pub fn script_for(&self, player: u8) -> Script {
        let mut s = Script::default();
        (self.script)(&mut s, player);
        s
    }
}
