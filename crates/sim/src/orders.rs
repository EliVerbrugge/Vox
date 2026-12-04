//! Player orders: every command that creates work (a dig area, a wall, a building) becomes an
//! order. Orders are kept in priority order; idle workers take jobs from the highest-priority
//! order first and respect each order's optional worker cap. The job panel shows and edits
//! them.

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin, Time};

use crate::SimSet;
use crate::players::{Owner, PerPlayer, PlayerId};
use crate::workers::Jobs;

/// Harvesting is a standing order (farms post jobs into it as crops ripen).
pub const HARVEST_ORDER: u32 = 1;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Order {
    pub id: u32,
    pub label: String,
    /// Workers kept on it: idle workers go here before anything lower on the list, and
    /// workers come over from other orders (beyond their own reserved ones) to make it up.
    #[serde(default)]
    pub reserved: u32,
    /// At most this many workers at once (`None` = no limit), e.g. when other work is done.
    pub cap: Option<u32>,
    /// Jobs the order started with.
    pub total: u32,
    /// Standing orders stay even when they have no jobs, and can't be cancelled.
    pub permanent: bool,
    /// Dug without going down layer by layer across the whole order (a tunnel).
    #[serde(default)]
    pub free_layers: bool,
}

/// A player's job panel (in `PerPlayer<Orders>`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Orders {
    /// Highest priority first.
    pub list: Vec<Order>,
    next: u32,
    /// Workers there are (kept up to date each tick): assignments never add up to more.
    #[serde(default)]
    pub workforce: u32,
}

impl Default for Orders {
    fn default() -> Self {
        Self {
            list: vec![Order { id: HARVEST_ORDER, label: "Harvest crops".into(), reserved: 0, cap: None, total: 0, permanent: true, free_layers: false }],
            next: HARVEST_ORDER,
            workforce: 0,
        }
    }
}

impl Orders {
    /// A new order. The newest instruction is usually the most urgent, so it goes to the top,
    /// just below the standing orders (harvesting); the player can push it down in the panel.
    /// One like an order already there (another house, another worker to train) queues up right
    /// after it instead, with no workers of its own: workers finish them one by one, oldest
    /// first, moving on as each runs out of work, rather than spreading over all of them.
    pub fn create(&mut self, label: impl Into<String>, jobs: u32) -> u32 {
        self.next += 1;
        let id = self.next;
        let label = label.into();
        let (at, reserved) = self.place_for(&label);
        self.list.insert(at, Order { id, label, reserved, cap: None, total: jobs, permanent: false, free_layers: false });
        self.fit(Some(id));
        id
    }

    /// Where a new order with this label goes, and the workers it keeps: after the last like
    /// it (none of its own), else at the top (a share).
    fn place_for(&self, label: &str) -> (usize, u32) {
        match self.list.iter().rposition(|o| !o.permanent && o.label == label) {
            Some(i) => (i + 1, 0),
            None => (self.list.iter().take_while(|o| o.permanent).count(), self.new_share()),
        }
    }

    /// Workers a new order gets: 40% of them (rounded), taken from free workers first, then
    /// from the lowest-priority orders.
    fn new_share(&self) -> u32 {
        (self.workforce * 2 + 2) / 5
    }

    /// Assign `workers` to order `id` (the slider in the job panel). Extra workers come from
    /// free ones first, then from the lowest-priority orders; workers taken off go free (they
    /// help wherever there's work until assigned again).
    pub fn assign(&mut self, id: u32, workers: u32) {
        let workforce = self.workforce;
        if let Some(o) = self.list.iter_mut().find(|o| o.id == id) {
            o.reserved = workers.min(workforce);
            self.fit(Some(id));
        }
    }

    /// Workers not assigned to any order.
    pub fn free(&self) -> u32 {
        self.workforce.saturating_sub(self.list.iter().map(|o| o.reserved).sum())
    }

    /// The number of workers changed: if assignments add up to more, the lowest-priority orders
    /// give theirs up first.
    pub fn set_workforce(&mut self, workers: u32) {
        if self.workforce != workers {
            self.workforce = workers;
            self.fit(None);
        }
    }

    /// Bring assignments down to the workforce, taking from the lowest-priority orders first
    /// (`keep` last of all).
    fn fit(&mut self, keep: Option<u32>) {
        let mut over = self.list.iter().map(|o| o.reserved).sum::<u32>().saturating_sub(self.workforce);
        let order: Vec<usize> = (0..self.list.len()).rev().filter(|&i| Some(self.list[i].id) != keep).chain(self.list.iter().position(|o| Some(o.id) == keep)).collect();
        for i in order {
            if over == 0 {
                break;
            }
            let o = &mut self.list[i];
            let take = o.reserved.min(over);
            o.reserved -= take;
            over -= take;
        }
    }

    /// The last id handed out (for save games).
    pub fn last_id(&self) -> u32 {
        self.next
    }

    /// Restore a saved order list.
    pub fn restore(list: Vec<Order>, last_id: u32) -> Self {
        Self { list, next: last_id, workforce: 0 }
    }

    /// Add `jobs` more to order `id`, or (if it finished and was retired meanwhile) bring it back
    /// with that id, at the top like a new order.
    pub fn ensure(&mut self, id: u32, label: impl Into<String>, jobs: u32) {
        if let Some(o) = self.list.iter_mut().find(|o| o.id == id) {
            o.total += jobs;
            return;
        }
        let label = label.into();
        let (at, reserved) = self.place_for(&label);
        self.list.insert(at, Order { id, label, reserved, cap: None, total: jobs, permanent: false, free_layers: false });
        self.next = self.next.max(id);
        self.fit(Some(id));
    }

    /// The id the next [`Orders::create`] will return.
    pub fn peek_next(&self) -> u32 {
        self.next + 1
    }

    pub fn get(&self, id: u32) -> Option<&Order> {
        self.list.iter().find(|o| o.id == id)
    }

    pub fn contains(&self, id: u32) -> bool {
        self.get(id).is_some()
    }

    /// Move an order up (negative) or down (positive) in priority.
    pub fn shift(&mut self, id: u32, delta: i32) {
        if let Some(i) = self.list.iter().position(|o| o.id == id) {
            let j = (i as i32 + delta).clamp(0, self.list.len() as i32 - 1) as usize;
            let o = self.list.remove(i);
            self.list.insert(j, o);
        }
    }

    /// Move an order to place `rank` in the list (0: the top; past the end: the bottom).
    pub fn move_to(&mut self, id: u32, rank: u32) {
        if let Some(i) = self.list.iter().position(|o| o.id == id) {
            let o = self.list.remove(i);
            let j = (rank as usize).min(self.list.len());
            self.list.insert(j, o);
        }
    }

    /// Set an order's most workers (`None`: no max), leaving its assigned workers as they are.
    pub fn set_cap(&mut self, id: u32, cap: Option<u32>) {
        if let Some(o) = self.list.iter_mut().find(|o| o.id == id) {
            o.cap = cap.map(|c| c.min(10_000));
        }
    }

    /// Set the workers kept on an order and its max (`None`: no max). The max is never below
    /// the reserved count: whichever was changed wins.
    pub fn set_staff(&mut self, id: u32, reserved: u32, cap: Option<u32>) {
        if let Some(o) = self.list.iter_mut().find(|o| o.id == id) {
            let (reserved, cap) = (reserved.min(10_000), cap.map(|c| c.min(10_000)));
            match cap {
                Some(c) if c < reserved && o.reserved != reserved => o.cap = Some(reserved),
                Some(c) if c < reserved => {
                    o.cap = Some(c);
                    o.reserved = c;
                    return;
                }
                c => o.cap = c,
            }
            o.reserved = reserved;
        }
    }

    /// Change the worker cap by `delta`. Lowering from "no limit" starts from `workers`;
    /// raising past `workers` goes back to no limit.
    pub fn adjust_cap(&mut self, id: u32, delta: i32, workers: u32) {
        if let Some(o) = self.list.iter_mut().find(|o| o.id == id) {
            let current = o.cap.unwrap_or(workers.max(1)) as i32;
            let next = (current + delta).max(0) as u32;
            o.cap = if o.cap.is_none() && delta > 0 || next >= workers.max(1) && delta > 0 { None } else { Some(next) };
        }
    }
}

pub struct OrdersPlugin;

impl Plugin for OrdersPlugin {
    fn build(&self, app: &mut App) {
        let n = crate::players::count(&app.world);
        app.world.insert_resource(crate::players::PerPlayer::<Orders>::new(n));
        app.fixed.add_systems((count_workforce, retire_finished).chain().in_set(SimSet::Cleanup));
    }
}

/// Keep the order list's idea of how many workers there are current.
fn count_workforce(mut orders: ResMut<PerPlayer<Orders>>, workers: Query<&Owner, With<crate::workers::Worker>>) {
    for (p, orders) in orders.iter_mut() {
        let n = workers.iter().filter(|o| o.0 == p).count() as u32;
        if orders.workforce != n {
            orders.set_workforce(n);
        }
    }
}

/// Orders whose jobs are all done disappear (standing orders stay).
fn retire_finished(time: Res<Time>, jobs: Res<PerPlayer<Jobs>>, mut orders: ResMut<PerPlayer<Orders>>) {
    let _profile = vs_core::profile::scope("retire_finished");
    if !time.tick.is_multiple_of(15) {
        return;
    }
    for (p, orders) in orders.iter_mut() {
        let live: std::collections::BTreeSet<u32> = jobs[p].board.iter().map(|(_, j)| j.group).collect();
        orders.list.retain(|o| o.permanent || live.contains(&o.id));
    }
}

/// Command handler: drop an order and all of its remaining jobs.
pub fn cancel(world: &mut World, player: PlayerId, id: u32) -> crate::commands::Outcome {
    use crate::commands::{RefusalCode, refuse};
    match world.resource::<PerPlayer<Orders>>()[player].get(id) {
        None => return refuse(RefusalCode::NotFound, "That order is finished or cancelled"),
        Some(o) if o.permanent => return refuse(RefusalCode::Invalid, "That one can't be cancelled"),
        Some(_) => {}
    }
    crate::world_edits::cancel_group(world, player, id);
    crate::storage::cancel_group(world, player, id);
    world.resource_mut::<PerPlayer<Orders>>()[player].list.retain(|o| o.id != id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priorities_and_caps() {
        let mut o = Orders::default();
        let a = o.create("dig", 10);
        let b = o.create("wall", 5);
        assert_eq!(o.list[1].id, b, "newest goes on top, below the standing harvest order");
        o.shift(b, 5);
        assert_eq!(o.list.last().unwrap().id, b, "pushed to the bottom");
        o.adjust_cap(a, -1, 6);
        assert_eq!(o.get(a).unwrap().cap, Some(5));
        o.adjust_cap(a, 1, 6);
        assert_eq!(o.get(a).unwrap().cap, None, "back to no limit at the worker count");
        o.adjust_cap(a, -1, 1);
        o.adjust_cap(a, -1, 1);
        assert_eq!(o.get(a).unwrap().cap, Some(0), "can pause an order entirely");
    }

    #[test]
    fn sliders_share_out_the_workers_by_priority() {
        let mut o = Orders::default();
        o.set_workforce(10);
        let a = o.create("dig", 10);
        assert_eq!(o.get(a).unwrap().reserved, 4, "a new job gets 40% of the workers");
        let b = o.create("wall", 5);
        let c = o.create("chop", 5);
        // Newest on top: c, b, a. 4 + 4 + 2 (only 2 were left for the third).
        let got = |o: &Orders| [a, b, c].map(|id| o.get(id).unwrap().reserved);
        assert_eq!(got(&o), [2, 4, 4], "the newest takes from the lowest priority first");
        assert_eq!(o.free(), 0);
        // Raising one takes from the lowest priority (a, at the bottom) first.
        o.assign(b, 6);
        assert_eq!(got(&o), [0, 6, 4]);
        o.assign(b, 9);
        assert_eq!(got(&o), [0, 9, 1], "then from the next lowest");
        // Lowering frees workers rather than handing them to someone.
        o.assign(b, 3);
        assert_eq!(got(&o), [0, 3, 1]);
        assert_eq!(o.free(), 6);
        // Never more than there are workers.
        o.assign(a, 50);
        assert_eq!(got(&o), [10, 0, 0], "everyone, taken from the others");
        // Losing workers: the lowest priority gives up its own first.
        o.assign(c, 4);
        o.set_workforce(7);
        assert_eq!(got(&o), [3, 0, 4]);
    }
}
