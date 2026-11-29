//! Player orders: every command that creates work (a dig area, a wall, a building) becomes an
//! order. Orders are kept in priority order; idle workers take jobs from the highest-priority
//! order first and respect each order's optional worker cap. The job panel shows and edits
//! them.

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin, Time};

use crate::SimSet;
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
}

#[derive(Resource, Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Orders {
    /// Highest priority first.
    pub list: Vec<Order>,
    next: u32,
}

impl Default for Orders {
    fn default() -> Self {
        Self {
            list: vec![Order { id: HARVEST_ORDER, label: "Harvest crops".into(), reserved: 0, cap: None, total: 0, permanent: true }],
            next: HARVEST_ORDER,
        }
    }
}

impl Orders {
    /// A new order. The newest instruction is usually the most urgent, so it goes to the top,
    /// just below the standing orders (harvesting); the player can push it down in the panel.
    pub fn create(&mut self, label: impl Into<String>, jobs: u32) -> u32 {
        self.next += 1;
        let at = self.list.iter().take_while(|o| o.permanent).count();
        self.list.insert(at, Order { id: self.next, label: label.into(), reserved: 0, cap: None, total: jobs, permanent: false });
        self.next
    }

    /// The last id handed out (for save games).
    pub fn last_id(&self) -> u32 {
        self.next
    }

    /// Restore a saved order list.
    pub fn restore(list: Vec<Order>, last_id: u32) -> Self {
        Self { list, next: last_id }
    }

    /// Add `jobs` more to order `id`, or (if it finished and was retired meanwhile) bring it back
    /// with that id, at the top like a new order.
    pub fn ensure(&mut self, id: u32, label: impl Into<String>, jobs: u32) {
        if let Some(o) = self.list.iter_mut().find(|o| o.id == id) {
            o.total += jobs;
            return;
        }
        let at = self.list.iter().take_while(|o| o.permanent).count();
        self.list.insert(at, Order { id, label: label.into(), reserved: 0, cap: None, total: jobs, permanent: false });
        self.next = self.next.max(id);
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
        app.world.init_resource::<Orders>();
        app.fixed.add_systems(retire_finished.in_set(SimSet::Cleanup));
    }
}

/// Orders whose jobs are all done disappear (standing orders stay).
fn retire_finished(time: Res<Time>, jobs: Res<Jobs>, mut orders: ResMut<Orders>) {
    if !time.tick.is_multiple_of(15) {
        return;
    }
    let live: std::collections::BTreeSet<u32> = jobs.board.iter().map(|(_, j)| j.group).collect();
    orders.list.retain(|o| o.permanent || live.contains(&o.id));
}

/// Command handler: drop an order and all of its remaining jobs.
pub fn cancel(world: &mut World, id: u32) {
    if world.resource::<Orders>().get(id).is_none_or(|o| o.permanent) {
        return;
    }
    crate::workers::cancel_group(world, id);
    crate::storage::cancel_group(world, id);
    world.resource_mut::<Orders>().list.retain(|o| o.id != id);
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
}
