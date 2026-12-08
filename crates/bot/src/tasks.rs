//! Tasks that take several turns, for scenarios: what a player does that needs looking, asking
//! and waiting, from the protocol alone.

use vs_sim::actions::{Action, LineKind, Rect};

use crate::{At, Task, Ticks, View};

/// Find water near the keep that a short walk doesn't get round, and build a crossing over it
/// (a bridge or a tunnel) that the planner accepts: across the water along either axis, its
/// ends tried further and further inland until one is (a tunnel needs room for its steps down).
/// Looks again as more of the map is seen. Once it has built one, `mark`s `"crossing"` (its
/// ends, and the water's width as the level).
pub struct CrossWater {
    kind: LineKind,
    /// Out to how far from the keep it looks.
    radius: i32,
    /// Candidate lines (near bank, axis, water columns), and the one being planned.
    lines: Vec<(At, [i32; 2], i32)>,
    /// Plans asked for the current line: (plan number, from, to).
    asked: Vec<(u32, At, At)>,
    /// When it last looked, and the lines it has given up on (by near bank).
    looked: Option<Ticks>,
    tried: Vec<At>,
    /// The current line was refused only for its cost: plan it again from then (the pits and
    /// felling bring goods in).
    retry_at: Option<Ticks>,
    said_none: bool,
}

impl CrossWater {
    pub fn new(kind: LineKind) -> Self {
        Self { kind, radius: 250, lines: Vec::new(), asked: Vec::new(), looked: None, tried: Vec::new(), retry_at: None, said_none: false }
    }

    /// The straight walk from one bank to the other, allowing for some winding.
    fn short(from: At, to: At) -> u32 {
        ((to[0] - from[0]).abs().max((to[1] - from[1]).abs()) * 2 + 20) as u32
    }

    /// Look for water in widening rings round the keep (what's been seen).
    fn look(&mut self, v: &View) {
        let c = v.keep_centre();
        let mut near_water: Vec<At> = Vec::new();
        'rings: for r in (8..self.radius).step_by(4) {
            for i in -r..=r {
                for w in [[c[0] + i, c[1] - r], [c[0] + i, c[1] + r], [c[0] - r, c[1] + i], [c[0] + r, c[1] + i]] {
                    if !v.wet(w) || near_water.iter().any(|t| (t[0] - w[0]).abs().max((t[1] - w[1]).abs()) < 24) {
                        continue;
                    }
                    near_water.push(w);
                    for a in [[1, 0], [0, 1]] {
                        let at = |p: At, j: i32| [p[0] + a[0] * j, p[1] + a[1] * j];
                        // Back to the near bank, then over to three dry tiles on the far one.
                        let Some(back) = (1..60).find(|&j| v.dry(at(w, -j))) else { continue };
                        let near = at(w, -back);
                        if self.tried.contains(&near) {
                            continue;
                        }
                        let Some(span) = (1..60).find(|&j| v.dry(at(near, j)) && v.dry(at(near, j + 1)) && v.dry(at(near, j + 2))) else { continue };
                        let far = at(near, span);
                        // (Water a short walk gets round needs no crossing.)
                        if v.reach(near, far, Self::short(near, far)) {
                            self.tried.push(near);
                            continue;
                        }
                        self.lines.push((near, a, span - 1));
                    }
                    if self.lines.len() >= 24 {
                        break 'rings;
                    }
                }
            }
        }
    }
}

impl Task for CrossWater {
    fn run(&mut self, v: &mut View) -> bool {
        // Plans asked: build the first accepted (the ends nearest the water), else the next line.
        if !self.asked.is_empty() {
            if self.asked.iter().any(|(seq, ..)| v.planned(*seq).is_none()) {
                return false;
            }
            let (near, _, water) = self.lines[0];
            let ok = self.asked.iter().find(|(seq, ..)| v.planned(*seq).is_some_and(|p| p.problem.is_none())).map(|(_, f, t)| (*f, *t));
            if ok.is_none() {
                // (Why not, for the report: the planner's reasons, most common first.)
                let mut why: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
                for (seq, ..) in &self.asked {
                    if let Some(p) = v.planned(*seq).and_then(|p| p.problem.as_ref()) {
                        *why.entry(p.text.clone()).or_default() += 1;
                    }
                }
                let mut why: Vec<_> = why.into_iter().collect();
                why.sort_by_key(|w| std::cmp::Reverse(w.1));
                let why: Vec<String> = why.into_iter().take(2).map(|(t, n)| format!("{t} ({n})")).collect();
                // Refused only for its cost: wait for the goods (said once), else the next line.
                let poor = self.asked.iter().all(|(seq, ..)| v.planned(*seq).and_then(|p| p.problem.as_ref()).is_some_and(|p| p.code == vs_sim::commands::RefusalCode::NotEnough));
                if poor {
                    if self.retry_at.is_none() {
                        v.note(format!("{:?} from {near:?} over {water} tiles of water: waiting for the goods, {}", self.kind, why.join("; ")));
                    }
                    self.retry_at = Some(v.now() + crate::secs(10.0));
                } else {
                    v.note(format!("{:?} from {near:?} over {water} tiles of water: refused, {}", self.kind, why.join("; ")));
                    self.lines.remove(0);
                    self.tried.push(near);
                    self.retry_at = None;
                }
            }
            self.asked.clear();
            if let Some((from, to)) = ok {
                v.line(self.kind, from, to);
                v.mark("crossing", Rect { min: from, max: to }, water);
                v.note(format!("{:?} from {from:?} to {to:?}, over {water} tiles of water", self.kind));
                return true;
            }
        }
        if self.retry_at.is_some_and(|t| v.now() < t) {
            return false;
        }
        if self.lines.is_empty() {
            // (Again every five seconds: scouts see more of the map.)
            if self.looked.is_some_and(|t| v.now() < t + crate::secs(5.0)) {
                return false;
            }
            self.looked = Some(v.now());
            self.look(v);
            // (Said when it finds some, and the first time it finds none.)
            let n = self.lines.len();
            if n > 0 || !self.said_none {
                self.said_none |= n == 0;
                v.note(format!("looked out to {} tiles: {n} lines over water to try", self.radius));
            }
        }
        if let Some(&(near, a, water)) = self.lines.first() {
            let at = |p: At, j: i32| [p[0] + a[0] * j, p[1] + a[1] * j];
            for margin in (2..=40).step_by(2) {
                let (from, to) = (at(near, -(margin - 1)), at(near, water + margin));
                let seq = v.plan(Action::BuildLine { kind: self.kind, from, to, height: None, material: None });
                self.asked.push((seq, from, to));
            }
        }
        false
    }
}

/// Can the crossing `mark`ed by [`CrossWater`] be walked, a short way from end to end?
pub fn crossed(v: &View) -> bool {
    v.marked("crossing").is_some_and(|(r, _)| v.reach(r.min, r.max, CrossWater::short(r.min, r.max)))
}

/// Send each of these units on its own to a point `r` tiles from the keep, round the compass
/// (to see what's there).
pub fn scout(v: &mut View, units: &[u32], r: i32) {
    const DIRS: [[i32; 2]; 8] = [[1, 0], [1, 1], [0, 1], [-1, 1], [-1, 0], [-1, -1], [0, -1], [1, -1]];
    for (i, id) in units.iter().enumerate() {
        let d = DIRS[i % DIRS.len()];
        // (Diagonals as far as the straight ways: 0.7 of r each way.)
        let k = if d[0] != 0 && d[1] != 0 { r * 7 / 10 } else { r };
        let to = v.from_keep(d[0] * k, d[1] * k);
        v.march(vec![*id], to);
    }
}
