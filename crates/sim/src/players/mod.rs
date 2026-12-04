//! Players: who owns what. Every unit, building and store has an [`Owner`]; state a player has
//! one of (their keep, stockpile, job board, waves, …) lives in a [`PerPlayer`] list indexed by
//! [`PlayerId`]. A single-player game is player 0 alone.

pub mod population;

use bevy_ecs::prelude::*;
use vs_core::{App, Plugin};

/// Installs the player roster resources (who is local, names, who is connected). Whatever the
/// host already put in (a client's own player) stays.
pub struct PlayersPlugin;

impl Plugin for PlayersPlugin {
    fn build(&self, app: &mut App) {
        app.world.init_resource::<LocalPlayer>();
        app.world.init_resource::<PlayerNames>();
        app.world.init_resource::<PlayerPresence>();
    }
}

/// Most players in a match.
pub const MAX_PLAYERS: usize = 8;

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

/// The players' display names, in [`PlayerId`] order (multiplayer: what they typed in the lobby).
/// Presentation only: the simulation never reads it. Empty in a single-player game.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlayerNames(pub Vec<String>);

/// Who is connected to the match right now, by player number (multiplayer; empty otherwise).
/// Presentation only, set from what the server says.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlayerPresence(pub Vec<bool>);

impl PlayerPresence {
    /// Connected (or not known to have left).
    pub fn here(&self, p: PlayerId) -> bool {
        self.0.get(p.index()).copied().unwrap_or(true)
    }
}

/// A player's colour (hats, the players panel): blue, green, orange, purple, teal, pink, white
/// and lime, picked to look different from each other and from the enemies' red.
pub fn color(p: PlayerId) -> [f32; 3] {
    const COLORS: [[f32; 3]; MAX_PLAYERS] = [
        [0.20, 0.45, 0.95],
        [0.25, 0.78, 0.30],
        [0.98, 0.55, 0.12],
        [0.68, 0.38, 0.92],
        [0.15, 0.80, 0.80],
        [0.98, 0.48, 0.74],
        [0.95, 0.95, 0.95],
        [0.72, 0.90, 0.20],
    ];
    COLORS[p.index() % MAX_PLAYERS]
}

/// A player's colour as 0-255 RGB, for the page.
pub fn color_rgb(p: PlayerId) -> [u8; 3] {
    color(p).map(|c| (c * 255.0).round() as u8)
}

/// What the colour is called ("Blue").
pub fn color_name(p: PlayerId) -> &'static str {
    ["Blue", "Green", "Orange", "Purple", "Teal", "Pink", "White", "Lime"][p.index() % MAX_PLAYERS]
}

impl PlayerNames {
    /// The name shown for `p`: what they chose, or their colour ("Blue player").
    pub fn display(&self, p: PlayerId) -> String {
        match self.0.get(p.index()).map(|n| n.trim()).filter(|n| !n.is_empty()) {
            Some(n) => n.to_string(),
            None => format!("{} player", color_name(p)),
        }
    }
}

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

/// The local player's `T` (presentation code outside systems).
pub fn mine<T: Send + Sync + 'static>(world: &World) -> &T {
    &world.resource::<PerPlayer<T>>()[world.resource::<LocalPlayer>().0]
}

/// Who owns the entity with this id (`None`: nobody, or no such entity).
pub fn owner_of(world: &mut World, id: vs_core::NetId) -> Option<PlayerId> {
    let mut q = world.query::<(&vs_core::NetId, &Owner)>();
    q.iter(world).find(|(n, _)| **n == id).map(|(_, o)| o.0)
}

/// The ids in `ids` that `player` owns, in the same order.
pub fn owned(world: &mut World, player: PlayerId, ids: &[vs_core::NetId]) -> Vec<vs_core::NetId> {
    let mut q = world.query::<(&vs_core::NetId, &Owner)>();
    let mine: std::collections::BTreeSet<vs_core::NetId> = q.iter(world).filter(|(_, o)| o.0 == player).map(|(n, _)| *n).collect();
    ids.iter().copied().filter(|id| mine.contains(id)).collect()
}

/// How many entities with component `C` the player owns.
pub fn count_owned<C: Component>(world: &mut World, player: PlayerId) -> u32 {
    let mut q = world.query_filtered::<&Owner, With<C>>();
    q.iter(world).filter(|o| o.0 == player).count() as u32
}

/// Make `player` the one this client controls (input, HUD, camera).
pub fn set_local(world: &mut World, player: PlayerId) {
    world.insert_resource(LocalPlayer(player));
    world.resource_mut::<crate::commands::CommandQueue>().local = player;
}

/// How many players the game has (from its config).
pub fn count(world: &World) -> usize {
    count_in(world.resource::<crate::maps::GameConfig>())
}

/// Players a game with this config has (at least one).
pub fn count_in(config: &crate::maps::GameConfig) -> usize {
    config.players.max(1) as usize
}
