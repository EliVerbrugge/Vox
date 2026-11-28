//! Map choices: the procedural default plus painted presets, and player-drawn maps.

use vs_voxel::biomes::{Biome, BiomeMap};

/// Painted maps are this many cells across.
pub const MAP_CELLS: u32 = 64;
/// World area a map covers (matches the generated world: chunks -4..4 × 32 blocks).
pub const MAP_ORIGIN: (f32, f32) = (-128.0, -128.0);
pub const MAP_EXTENT: f32 = 256.0;

#[derive(Debug, Clone, Default)]
pub enum MapChoice {
    /// Rolling hills, a mountain range and a winding river, from noise.
    #[default]
    RiverValley,
    Painted(BiomeMap),
}

/// Everything that varies between games. Kept as a resource so save games can record it.
#[derive(Debug, Clone, Default, bevy_ecs::prelude::Resource)]
pub struct GameConfig {
    pub map: MapChoice,
}

pub struct Preset {
    pub name: &'static str,
    pub description: &'static str,
    pub map: MapChoice,
}

pub fn blank_map() -> BiomeMap {
    BiomeMap::filled(MAP_CELLS, MAP_CELLS, Biome::Plains, MAP_ORIGIN, MAP_EXTENT)
}

/// Parse a map saved as digits (see [`BiomeMap::to_digits`]).
pub fn painted_from_digits(digits: &str) -> Option<BiomeMap> {
    BiomeMap::from_digits(MAP_CELLS, MAP_CELLS, digits, MAP_ORIGIN, MAP_EXTENT)
}

pub fn presets() -> Vec<Preset> {
    vec![
        Preset { name: "River Valley", description: "Rolling hills, forests and a winding river", map: MapChoice::RiverValley },
        Preset { name: "Highlands", description: "A grassy hollow ringed by hills and mountains", map: MapChoice::Painted(highlands()) },
        Preset { name: "Lake Basin", description: "Open plains between two great lakes", map: MapChoice::Painted(lake_basin()) },
        Preset { name: "Deep Woods", description: "A clearing in thick forest, split by a stream", map: MapChoice::Painted(deep_woods()) },
    ]
}

fn ring(m: &mut BiomeMap, inner: f32, outer: f32, b: Biome) {
    let c = MAP_CELLS as f32 / 2.0;
    for z in 0..MAP_CELLS as i32 {
        for x in 0..MAP_CELLS as i32 {
            let (dx, dz) = (x as f32 + 0.5 - c, z as f32 + 0.5 - c);
            let d = (dx * dx + dz * dz).sqrt();
            if d >= inner && d < outer {
                m.set(x, z, b);
            }
        }
    }
}

fn highlands() -> BiomeMap {
    let mut m = blank_map();
    ring(&mut m, 13.0, 21.0, Biome::Hills);
    ring(&mut m, 21.0, 99.0, Biome::Mountains);
    for (x, z) in [(20, 44), (44, 22), (24, 18)] {
        m.paint(x, z, 3, Biome::Forest);
    }
    m.paint(42, 42, 2, Biome::Water);
    m
}

fn lake_basin() -> BiomeMap {
    let mut m = blank_map();
    for (x, z, r) in [(48, 14, 9), (14, 50, 9)] {
        m.paint(x, z, r + 2, Biome::Sand);
        m.paint(x, z, r, Biome::Water);
    }
    for (x, z) in [(12, 12), (52, 52), (8, 30)] {
        m.paint(x, z, 5, Biome::Forest);
    }
    m.paint(56, 34, 4, Biome::Hills);
    m
}

fn deep_woods() -> BiomeMap {
    let mut m = BiomeMap::filled(MAP_CELLS, MAP_CELLS, Biome::Forest, MAP_ORIGIN, MAP_EXTENT);
    // A stream running diagonally, off the centre.
    for i in 0..MAP_CELLS as i32 {
        m.paint(i, (i as f32 * 0.8 + 18.0) as i32, 1, Biome::Water);
    }
    m.paint(32, 32, 8, Biome::Plains);
    m.paint(10, 54, 4, Biome::Hills);
    m
}
