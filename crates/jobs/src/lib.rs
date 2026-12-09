//! A deterministic job board.
//!
//! Gameplay posts jobs (`T` is whatever describes the work) at a world-space site. Agents ask for
//! the nearest available job, claim it, and later complete or release it. Iteration order is
//! by [`JobId`], so results are identical across machines (required for replays).

use std::collections::BTreeMap;

use vs_core::glam::Vec3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct JobId(pub u32);

/// Opaque id of the agent holding a job (e.g. an entity's bits).
pub type AgentId = u64;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Job<T> {
    pub data: T,
    pub site: Vec3,
    pub claimed_by: Option<AgentId>,
    /// Not offered again before this tick (set when a job is released as unreachable).
    pub retry_at: u64,
    /// Which batch of work it belongs to (e.g. one player order); used for priorities.
    pub group: u32,
    /// Times in a row an agent couldn't get to it (see [`JobBoard::missed`]).
    #[serde(default)]
    pub misses: u8,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct JobBoard<T> {
    jobs: BTreeMap<JobId, Job<T>>,
    next: u32,
    /// Goes up whenever jobs are added or removed (not on claims), for caches over the jobs.
    #[serde(skip)]
    revision: u64,
}

impl<T> Default for JobBoard<T> {
    fn default() -> Self {
        Self { jobs: BTreeMap::new(), next: 0, revision: 0 }
    }
}

impl<T> JobBoard<T> {
    pub fn post(&mut self, data: T, site: Vec3) -> JobId {
        self.post_in(0, data, site)
    }

    /// Post a job belonging to `group`.
    pub fn post_in(&mut self, group: u32, data: T, site: Vec3) -> JobId {
        self.next += 1;
        let id = JobId(self.next);
        self.jobs.insert(id, Job { data, site, claimed_by: None, retry_at: 0, group, misses: 0 });
        self.revision += 1;
        id
    }

    pub fn get(&self, id: JobId) -> Option<&Job<T>> {
        self.jobs.get(&id)
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (JobId, &Job<T>)> {
        self.jobs.iter().map(|(&id, j)| (id, j))
    }

    /// Nearest unclaimed job whose retry time has passed and which `accept` allows (asked only
    /// of jobs nearer than the best so far: it should only look).
    pub fn find_nearest(&self, from: Vec3, now: u64, mut accept: impl FnMut(&T) -> bool) -> Option<JobId> {
        self.find_nearest_where(from, now, |j| accept(&j.data))
    }

    /// Like [`JobBoard::find_nearest`], filtering on the whole job (e.g. its group).
    pub fn find_nearest_where(&self, from: Vec3, now: u64, mut accept: impl FnMut(&Job<T>) -> bool) -> Option<JobId> {
        let mut best: Option<(f32, JobId)> = None;
        for (&id, job) in &self.jobs {
            if job.claimed_by.is_some() || job.retry_at > now {
                continue;
            }
            // (Distance first: `accept` may be costly, and a job no nearer than the best so far
            // can't win whatever it says. The first of equally near ones wins either way.)
            let d = job.site.distance_squared(from);
            if best.is_some_and(|(bd, _)| d >= bd) || !accept(job) {
                continue;
            }
            best = Some((d, id));
        }
        best.map(|(_, id)| id)
    }

    /// Like [`JobBoard::find_nearest_where`], with the job's id passed to `accept` too (to skip
    /// jobs already looked at and turned down).
    pub fn find_nearest_with_id(&self, from: Vec3, now: u64, mut accept: impl FnMut(JobId, &Job<T>) -> bool) -> Option<JobId> {
        let mut best: Option<(f32, JobId)> = None;
        for (&id, job) in &self.jobs {
            if job.claimed_by.is_some() || job.retry_at > now {
                continue;
            }
            // (Distance first, as in `find_nearest_where`.)
            let d = job.site.distance_squared(from);
            if best.is_some_and(|(bd, _)| d >= bd) || !accept(id, job) {
                continue;
            }
            best = Some((d, id));
        }
        best.map(|(_, id)| id)
    }

    /// The free job with the lowest rank (`rank` returns `None` to skip a job), nearest first
    /// among equal ranks: one pass where a search per rank would scan the board again each time.
    pub fn find_nearest_ranked<K: Ord + Copy>(&self, from: Vec3, now: u64, mut rank: impl FnMut(&Job<T>) -> Option<K>) -> Option<JobId> {
        let mut best: Option<(K, f32, JobId)> = None;
        for (&id, job) in &self.jobs {
            if job.claimed_by.is_some() || job.retry_at > now {
                continue;
            }
            let Some(k) = rank(job) else { continue };
            let d = job.site.distance_squared(from);
            if best.is_none_or(|(bk, bd, _)| k < bk || k == bk && d < bd) {
                best = Some((k, d, id));
            }
        }
        best.map(|(.., id)| id)
    }

    /// Returns false if the job is gone or already held by someone else.
    pub fn claim(&mut self, id: JobId, agent: AgentId) -> bool {
        match self.jobs.get_mut(&id) {
            Some(j) if j.claimed_by.is_none() || j.claimed_by == Some(agent) => {
                j.claimed_by = Some(agent);
                true
            }
            _ => false,
        }
    }

    /// Give a job back. `retry_at` delays re-offering it (e.g. it was unreachable).
    pub fn release(&mut self, id: JobId, retry_at: u64) {
        if let Some(j) = self.jobs.get_mut(&id) {
            j.claimed_by = None;
            j.retry_at = retry_at;
        }
    }

    /// Give back a job its agent found no way to: not offered again for `wait` ticks after
    /// `now`, twice that the next time it's missed, and so on (up to 32 times as long), so one
    /// nobody can get to yet (across a river, until a tunnel is through) stops costing searches.
    pub fn missed(&mut self, id: JobId, now: u64, wait: u64) {
        if let Some(j) = self.jobs.get_mut(&id) {
            j.claimed_by = None;
            j.retry_at = now + (wait << j.misses.min(5));
            j.misses = j.misses.saturating_add(1);
        }
    }

    /// Change what a job is for and which group it's in (whoever holds it keeps it).
    pub fn reassign(&mut self, id: JobId, data: T, group: u32) {
        if let Some(j) = self.jobs.get_mut(&id) {
            j.data = data;
            j.group = group;
            self.revision += 1;
        }
    }

    /// Offer again now the jobs waiting out a back-off (see [`JobBoard::missed`]) that `pred`
    /// picks: e.g. a way to them may have opened.
    pub fn retry_now_where(&mut self, now: u64, mut pred: impl FnMut(&Job<T>) -> bool) {
        for j in self.jobs.values_mut() {
            if j.claimed_by.is_none() && j.retry_at > now && pred(j) {
                j.retry_at = now;
                j.misses = 0;
            }
        }
    }

    /// Release every job held by `agent` (e.g. it died).
    pub fn release_all(&mut self, agent: AgentId) {
        for j in self.jobs.values_mut() {
            if j.claimed_by == Some(agent) {
                j.claimed_by = None;
            }
        }
    }

    pub fn complete(&mut self, id: JobId) -> Option<Job<T>> {
        let job = self.jobs.remove(&id);
        self.revision += u64::from(job.is_some());
        job
    }

    /// Changes whenever jobs are added or removed (claims and releases don't count).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Remove jobs that no longer make sense (e.g. their block was destroyed by other means).
    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        let before = self.jobs.len();
        self.jobs.retain(|_, j| keep(&j.data));
        self.revision += u64::from(self.jobs.len() != before);
    }

    /// Like [`JobBoard::retain`], deciding on the whole job (e.g. its group).
    pub fn retain_jobs(&mut self, mut keep: impl FnMut(&Job<T>) -> bool) {
        let before = self.jobs.len();
        self.jobs.retain(|_, j| keep(j));
        self.revision += u64::from(self.jobs.len() != before);
    }

    pub fn contains_where(&self, mut pred: impl FnMut(&T) -> bool) -> bool {
        self.jobs.values().any(|j| pred(&j.data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_claim_release() {
        let mut b = JobBoard::default();
        let far = b.post("far", Vec3::new(10.0, 0.0, 0.0));
        let near = b.post("near", Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(b.find_nearest(Vec3::ZERO, 0, |_| true), Some(near));
        assert!(b.claim(near, 1));
        assert!(!b.claim(near, 2));
        assert_eq!(b.find_nearest(Vec3::ZERO, 0, |_| true), Some(far));
        b.release(near, 100);
        assert_eq!(b.find_nearest(Vec3::ZERO, 50, |_| true), Some(far), "not offered before retry_at");
        assert_eq!(b.find_nearest(Vec3::ZERO, 100, |_| true), Some(near));
        assert_eq!(b.complete(near).map(|j| j.data), Some("near"));
    }

    #[test]
    fn nearest_search_can_skip_ids() {
        let mut b = JobBoard::default();
        let near = b.post("near", Vec3::new(1.0, 0.0, 0.0));
        let far = b.post("far", Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(b.find_nearest_with_id(Vec3::ZERO, 0, |_, _| true), Some(near));
        assert_eq!(b.find_nearest_with_id(Vec3::ZERO, 0, |id, _| id != near), Some(far));
        assert_eq!(b.find_nearest_with_id(Vec3::ZERO, 0, |_, _| false), None);
    }
}
