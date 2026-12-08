//! What a simulated player knows of the match, from the protocol alone, and what it can do: the
//! [`View`] its script reads and acts through.

use std::collections::BTreeMap;

use vs_net_protocol::client::{Records, Tiles};
use vs_net_protocol::{ClientMsg, ServerMsg};
use vs_sim::actions::{Action, LineKind, Plan, Rect, Resource};
use vs_sim::buildings::BuildingKind;
use vs_sim::commands::Answer;
use vs_sim::maps::GameConfig;
use vs_sim::materials::Material;
use vs_sim::rules::{Role, RuleBook};
use vs_sim::view::{Player, Stage};

use crate::Ticks;

/// A tile, `[x, z]`.
pub type At = [i32; 2];

/// One simulated player's knowledge of the match: its start (config, players, its number), the
/// records and the tile map the feeds keep, and the answers to its actions and plans. Everything
/// here is what the protocol tells this player.
pub struct View {
    /// The player this is.
    pub me: u8,
    pub players: u8,
    /// The match's config, as `Start` gives it.
    pub config: GameConfig,
    /// The match's rules, looked up (unit kinds and roles, costs).
    pub book: RuleBook,
    pub records: Records,
    pub tiles: Tiles,
    /// The match's tick now, and when this player first heard of it.
    tick: u64,
    start: Option<u64>,
    next_seq: u32,
    /// Actions and other messages to send next.
    actions: Vec<(u32, Action)>,
    outbox: Vec<ClientMsg>,
    plans: BTreeMap<u32, Plan>,
    /// The script's step that sent each action (by sequence number).
    sent_by: BTreeMap<u32, usize>,
    /// The step running now (its actions are counted as its own).
    pub(crate) step: Option<usize>,
    /// Answers not yet tallied by the script: the step that sent the action, the answer.
    pub(crate) answered: Vec<(Option<usize>, Answer)>,
    /// What the script noted for later (a rectangle and a level: a pit, a wall, a crossing).
    marks: BTreeMap<String, (Rect, i32)>,
    /// What the script wants the report to say (why it did or didn't do something).
    pub notes: Vec<String>,
}

impl View {
    pub fn new(me: u8, players: u8, config: GameConfig) -> Self {
        let book = RuleBook::new(&config.rules);
        Self {
            me,
            players,
            config,
            book,
            records: Records::default(),
            tiles: Tiles::default(),
            tick: 0,
            start: None,
            next_seq: 1,
            actions: Vec::new(),
            outbox: Vec::new(),
            plans: BTreeMap::new(),
            sent_by: BTreeMap::new(),
            step: None,
            answered: Vec::new(),
            marks: BTreeMap::new(),
            notes: Vec::new(),
        }
    }

    /// Take in what the match said.
    pub fn take(&mut self, msg: ServerMsg) {
        match msg {
            ServerMsg::State(s) => {
                self.saw_tick(s.tick);
                self.records.apply(&s);
            }
            ServerMsg::Map(m) => {
                self.saw_tick(m.tick);
                self.tiles.apply_map(&m);
            }
            ServerMsg::Tiles(t) => {
                self.saw_tick(t.tick);
                self.tiles.apply(&t);
            }
            ServerMsg::Answers(list) => {
                for a in list {
                    let step = self.sent_by.remove(&a.seq());
                    self.answered.push((step, a));
                }
            }
            ServerMsg::Planned { seq, plan } => {
                self.plans.insert(seq, plan);
            }
            _ => {}
        }
    }

    /// The match is at `tick` (the runner's clock, or a feed's).
    pub fn saw_tick(&mut self, tick: u64) {
        self.tick = self.tick.max(tick);
        self.start.get_or_insert(tick);
    }

    /// Ticks since this player first heard of the match.
    pub fn now(&self) -> Ticks {
        self.tick - self.start.unwrap_or(self.tick)
    }

    /// The messages to send now.
    pub fn flush(&mut self) -> Vec<ClientMsg> {
        let mut out = std::mem::take(&mut self.outbox);
        if !self.actions.is_empty() {
            out.push(ClientMsg::Actions(std::mem::take(&mut self.actions)));
        }
        out
    }

    // --- Doing things

    /// Send an action; its sequence number (its answer comes back under it).
    pub fn act(&mut self, action: Action) -> u32 {
        let seq = self.seq();
        if let Some(step) = self.step {
            self.sent_by.insert(seq, step);
        }
        self.actions.push((seq, action));
        seq
    }

    /// Ask what an action would do now; its number (see [`View::planned`]).
    pub fn plan(&mut self, action: Action) -> u32 {
        let seq = self.seq();
        self.outbox.push(ClientMsg::Plan { seq, action });
        seq
    }

    /// The answer to plan number `seq`, once it has come.
    pub fn planned(&self, seq: u32) -> Option<&Plan> {
        self.plans.get(&seq)
    }

    fn seq(&mut self) -> u32 {
        let s = self.next_seq;
        self.next_seq += 1;
        s
    }

    pub fn chop(&mut self, area: Rect) -> u32 {
        self.act(Action::Chop { area })
    }

    /// Dig `area` down to standing height `floor` (with steps down into a deep pit).
    pub fn dig(&mut self, area: Rect, floor: i32) -> u32 {
        self.act(Action::Dig { area, floor, steps: true })
    }

    /// Dig `area` down to standing height `floor`, sheer: no steps.
    pub fn dig_sheer(&mut self, area: Rect, floor: i32) -> u32 {
        self.act(Action::Dig { area, floor, steps: false })
    }

    /// Fighters trained at the keep go to `at` and stand guard (`None`: by the keep).
    pub fn set_muster(&mut self, at: Option<At>) -> u32 {
        self.act(Action::SetMuster { at })
    }

    /// A wall `height` blocks tall from `from` to `to`.
    pub fn wall(&mut self, from: At, to: At, height: i32, material: Material) -> u32 {
        self.act(Action::BuildLine { kind: LineKind::Wall, from, to, height: Some(height), material: Some(material) })
    }

    /// A line of anything else (stairs, a bridge, a tunnel, a doorway).
    pub fn line(&mut self, kind: LineKind, from: At, to: At) -> u32 {
        self.act(Action::BuildLine { kind, from, to, height: None, material: None })
    }

    pub fn place(&mut self, kind: BuildingKind, at: At) -> u32 {
        self.act(Action::Place { kind, tiles: vec![at] })
    }

    /// Train a unit of a kind of the rules (`"worker"`, `"soldier"`, …).
    pub fn train(&mut self, unit: &str) -> u32 {
        self.act(Action::Train { unit: unit.into(), at: None })
    }

    pub fn march(&mut self, units: Vec<u32>, to: At) -> u32 {
        self.act(Action::Move { units, to })
    }

    pub fn call_wave(&mut self) -> u32 {
        self.act(Action::CallWave)
    }

    // --- Knowing things

    /// This player's own state, once the records have come.
    pub fn player(&self) -> Option<&Player> {
        self.records.player.as_ref()
    }

    /// The keep's footprint (empty before the records come).
    pub fn keep_area(&self) -> Rect {
        self.player().map_or(Rect { min: [0, 0], max: [0, 0] }, |p| p.keep.area)
    }

    /// The keep's middle tile.
    pub fn keep_centre(&self) -> At {
        let a = self.keep_area();
        [(a.min[0] + a.max[0]).div_euclid(2), (a.min[1] + a.max[1]).div_euclid(2)]
    }

    /// The tile `[dx, dz]` from the keep's middle.
    pub fn from_keep(&self, dx: i32, dz: i32) -> At {
        let c = self.keep_centre();
        [c[0] + dx, c[1] + dz]
    }

    /// The keep's footprint and `r` tiles round it.
    pub fn around_keep(&self, r: i32) -> Rect {
        let a = self.keep_area();
        Rect { min: [a.min[0] - r, a.min[1] - r], max: [a.max[0] + r, a.max[1] + r] }
    }

    /// The rectangle between two tiles given from the keep's middle.
    pub fn near_keep(&self, from: [i32; 2], to: [i32; 2]) -> Rect {
        Rect { min: self.from_keep(from[0], from[1]), max: self.from_keep(to[0], to[1]) }
    }

    /// Where a unit stands on tile `at`, as last seen (the keep's floor where unseen).
    pub fn ground(&self, at: At) -> i32 {
        self.tiles.get(at).map_or_else(|| self.player().map_or(0, |p| p.keep.floor), |t| t.height as i32)
    }

    /// The point mirrored through the map's middle from the keep: across the map, where
    /// someone else's keep likely is (a player knows another's keep only once they've seen it).
    pub fn across_map(&self) -> At {
        let (o, w, d) = (self.tiles.origin, self.tiles.width as i32, self.tiles.depth as i32);
        let c = self.keep_centre();
        [2 * o[0] + w - 1 - c[0], 2 * o[1] + d - 1 - c[1]]
    }

    /// This player's units of a role (by the rules), in id order.
    pub fn mine(&self, role: Role) -> Vec<u32> {
        self.records.units().filter(|u| u.owner == Some(self.me) && self.book.find(&u.kind).map(|k| self.book.kind(k).role) == Some(role)).map(|u| u.id).collect()
    }

    /// Of a resource, how much this player has.
    pub fn stock(&self, r: Resource) -> u32 {
        self.player().and_then(|p| p.stock.iter().find(|(x, _)| *x == r)).map_or(0, |(_, n)| *n)
    }

    /// This player's buildings that are finished.
    pub fn finished(&self, kind: BuildingKind) -> usize {
        self.records.buildings().filter(|(b, _)| b.owner == self.me && b.kind == kind && b.stage == Stage::Done).count()
    }

    /// Jobs left on this player's orders.
    pub fn jobs_left(&self) -> u32 {
        self.records.jobs_left()
    }

    /// Is `area` dug down to `floor`, as this player last saw it? (A pit keeps its steps down,
    /// above the floor: nine tiles in ten at the floor or lower count.)
    pub fn dug(&self, area: Rect, floor: i32) -> bool {
        let (mut all, mut down) = (0, 0);
        for at in tiles_of(area) {
            all += 1;
            down += self.tiles.get(at).is_some_and(|t| (t.height as i32) <= floor) as u32;
        }
        down * 10 >= all * 9
    }

    /// Is every tile of `area` down to `floor` (a sheer pit: no steps left in it)?
    pub fn dug_everywhere(&self, area: Rect, floor: i32) -> bool {
        tiles_of(area).all(|at| self.tiles.get(at).is_some_and(|t| (t.height as i32) <= floor))
    }

    /// Do the tiles from `from` to `to` (a straight line) show a built wall?
    pub fn walled(&self, from: At, to: At) -> bool {
        line(from, to).all(|at| self.tiles.get(at).is_some_and(|t| matches!(t.ground, vs_sim::tiles::Ground::Built(_))))
    }

    /// Can a worker walk from `from` to within a tile of `to` in at most `steps` steps, by the
    /// tiles as last seen? (On the top of each tile or the passage beneath it, dry, a block up
    /// or down at a time, round trees; the map's lattice steps. An approximation of the game's
    /// walking, from what the protocol shows.)
    pub fn reach(&self, from: At, to: At, steps: u32) -> bool {
        use std::collections::VecDeque;
        let steps_of: Vec<[i32; 2]> = if self.tiles.steps.is_empty() { vec![[1, 0], [0, 1], [-1, 0], [0, -1], [1, 1], [-1, 1], [1, -1], [-1, -1]] } else { self.tiles.steps.clone() };
        // Only where such a walk can go: round the line from one end to the other, as far
        // aside as its slack allows.
        let direct = (to[0] - from[0]).abs().max((to[1] - from[1]).abs());
        let aside = ((steps as i32 - direct).max(0) / 2 + 2).min(80);
        let (x0, z0) = (from[0].min(to[0]) - aside, from[1].min(to[1]) - aside);
        let (w, d) = ((from[0] - to[0]).abs() + 2 * aside + 1, (from[1] - to[1]).abs() + 2 * aside + 1);
        let slot = |at: At, level: u8| -> Option<usize> {
            let (lx, lz) = (at[0] - x0, at[1] - z0);
            ((0..w).contains(&lx) && (0..d).contains(&lz)).then(|| ((lz * w + lx) * 2) as usize + level as usize)
        };
        // A tile's places to stand: (level, height); level 0 the top, 1 the passage beneath.
        let places = |at: At| -> [Option<(u8, i32)>; 2] {
            let Some(t) = self.tiles.get(at) else { return [None, None] };
            let top = (t.water == 0 && !t.tree).then_some((0, t.height as i32));
            let under = t.under.filter(|u| u.water == 0 && u.headroom >= 2).map(|u| (1, u.height as i32));
            [top, under]
        };
        let near_goal = |at: At| (at[0] - to[0]).abs() <= 1 && (at[1] - to[1]).abs() <= 1;
        let mut seen = vec![false; (w * d * 2) as usize];
        let mut queue: VecDeque<(At, i32, u32)> = VecDeque::new();
        for (level, h) in places(from).into_iter().flatten() {
            if let Some(i) = slot(from, level) {
                seen[i] = true;
                queue.push_back((from, h, 0));
            }
        }
        while let Some((at, h, n)) = queue.pop_front() {
            if near_goal(at) {
                return true;
            }
            if n >= steps {
                continue;
            }
            for dd in &steps_of {
                let next = [at[0] + dd[0], at[1] + dd[1]];
                for (level, nh) in places(next).into_iter().flatten() {
                    if (nh - h).abs() <= 1
                        && let Some(i) = slot(next, level)
                        && !seen[i]
                    {
                        seen[i] = true;
                        queue.push_back((next, nh, n + 1));
                    }
                }
            }
        }
        false
    }

    /// Is the tile seen and dry (no water over it)?
    pub fn dry(&self, at: At) -> bool {
        self.tiles.get(at).is_some_and(|t| t.water == 0)
    }

    /// Is the tile seen and under water?
    pub fn wet(&self, at: At) -> bool {
        self.tiles.get(at).is_some_and(|t| t.water > 0)
    }

    /// Say something in the report (seconds in, then `text`).
    pub fn note(&mut self, text: impl Into<String>) {
        let at = crate::report::secs(self.now());
        self.notes.push(format!("{at:.0} s: {}", text.into()));
    }

    /// Note a rectangle and a level under a name, for a later step or expectation.
    pub fn mark(&mut self, name: &str, area: Rect, level: i32) {
        self.marks.insert(name.into(), (area, level));
    }

    pub fn marked(&self, name: &str) -> Option<(Rect, i32)> {
        self.marks.get(name).copied()
    }
}

/// The tiles of a rectangle (corners in any order).
pub fn tiles_of(r: Rect) -> impl Iterator<Item = At> {
    let (x0, x1) = (r.min[0].min(r.max[0]), r.min[0].max(r.max[0]));
    let (z0, z1) = (r.min[1].min(r.max[1]), r.min[1].max(r.max[1]));
    (z0..=z1).flat_map(move |z| (x0..=x1).map(move |x| [x, z]))
}

/// The tiles of a straight line, both ends included (a step at a time along the longer axis).
pub fn line(from: At, to: At) -> impl Iterator<Item = At> {
    let (dx, dz) = (to[0] - from[0], to[1] - from[1]);
    let n = dx.abs().max(dz.abs());
    (0..=n).map(move |i| if n == 0 { from } else { [from[0] + dx * i / n, from[1] + dz * i / n] })
}
