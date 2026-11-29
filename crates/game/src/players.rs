//! Players: who owns what. Every unit, building and store has an [`Owner`]; state a player has
//! one of (their keep, stockpile, job board, waves, …) lives in a [`PerPlayer`] list indexed by
//! [`PlayerId`]. A single-player game is player 0 alone.

use bevy_ecs::prelude::*;

/// A player in the match, counting from 0 (the server's join order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, serde::Serialize, serde::Deserialize)]
pub struct PlayerId(pub u8);

impl PlayerId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Which player a unit, building or store belongs to.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Owner(pub PlayerId);

/// The player this client controls (presentation and input only; the simulation never reads it).
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalPlayer(pub PlayerId);

/// One `T` per player, in [`PlayerId`] order.
#[derive(Resource, Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PerPlayer<T>(pub Vec<T>);

impl<T> PerPlayer<T> {
    pub fn get(&self, p: PlayerId) -> Option<&T> {
        self.0.get(p.index())
    }

    pub fn get_mut(&mut self, p: PlayerId) -> Option<&mut T> {
        self.0.get_mut(p.index())
    }

    /// Every player's `T`, with their id.
    pub fn iter(&self) -> impl Iterator<Item = (PlayerId, &T)> {
        self.0.iter().enumerate().map(|(i, t)| (PlayerId(i as u8), t))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (PlayerId, &mut T)> {
        self.0.iter_mut().enumerate().map(|(i, t)| (PlayerId(i as u8), t))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<T: Default> PerPlayer<T> {
    /// `n` players, each starting from `T::default()`.
    pub fn new(n: usize) -> Self {
        Self((0..n).map(|_| T::default()).collect())
    }
}

impl<T> std::ops::Index<PlayerId> for PerPlayer<T> {
    type Output = T;
    fn index(&self, p: PlayerId) -> &T {
        &self.0[p.index()]
    }
}

impl<T> std::ops::IndexMut<PlayerId> for PerPlayer<T> {
    fn index_mut(&mut self, p: PlayerId) -> &mut T {
        &mut self.0[p.index()]
    }
}

/// The local player's `T`, for presentation and input systems (the simulation must name the
/// player instead). Dereferences to `T`.
#[derive(bevy_ecs::system::SystemParam)]
pub struct Mine<'w, T: Send + Sync + 'static> {
    all: Res<'w, PerPlayer<T>>,
    local: Res<'w, LocalPlayer>,
}

impl<T: Send + Sync + 'static> std::ops::Deref for Mine<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.all[self.local.0]
    }
}

impl<T: Send + Sync + 'static> Mine<'_, T> {
    pub fn player(&self) -> PlayerId {
        self.local.0
    }
}

/// How many players the game has (from its config).
pub fn count(world: &World) -> usize {
    world.resource::<crate::maps::GameConfig>().players.max(1) as usize
}
