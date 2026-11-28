//! Terrain generation: rolling grassland, a mountain region, a winding river, ore veins.
//! Deterministic for a given seed and dependency-free. Trees are placed separately
//! ([`crate::features`]) because they cross chunk borders.

use std::sync::Arc;

use vs_core::glam::IVec3;

use crate::biomes::{Biome, BiomeMap};

use crate::BlockId;
use crate::chunk::{CHUNK_SIZE, Chunk, ChunkPos, chunk_origin};

#[derive(Debug, Clone, Copy)]
pub struct TerrainPalette {
    pub stone: BlockId,
    pub dirt: BlockId,
    pub grass: BlockId,
    pub sand: BlockId,
    pub water: BlockId,
    pub iron_ore: BlockId,
    pub gold_ore: BlockId,
    /// Rock and ground variety (terrain generation 3 on).
    pub variety: Option<VarietyPalette>,
}

/// Extra blocks for varied ground: riverbeds, snowy peaks, layered rock.
#[derive(Debug, Clone, Copy)]
pub struct VarietyPalette {
    pub gravel: BlockId,
    pub clay: BlockId,
    pub snow: BlockId,
    pub slate: BlockId,
    pub granite: BlockId,
    pub mossy_stone: BlockId,
    pub sandstone: BlockId,
}

#[derive(Debug, Clone, Copy)]
pub struct RiverParams {
    /// X of the river centre line at z = 0.
    pub x_offset: f32,
    /// Sideways meander amplitude and wavelength (blocks).
    pub amplitude: f32,
    pub wavelength: f32,
    pub half_width: f32,
    /// Scatter small sand islands and rocks along the middle of the channel.
    pub islands: bool,
    /// Runs east-west (its centre line is a z for each x) instead of north-south.
    pub along_x: bool,
    /// Varies the meander noise between rivers (0 for the original river).
    pub salt: u32,
}

#[derive(Debug, Clone)]
pub struct TerrainGen {
    pub seed: u32,
    pub water_level: i32,
    pub base_height: f32,
    pub hill_amplitude: f32,
    pub mountain_amplitude: f32,
    /// Rivers (none on painted maps, which paint their own water).
    pub rivers: Vec<RiverParams>,
    /// Area flattened to `base_height` (e.g. the starting keep site): centre x, z and radius.
    pub flat_area: Option<(f32, f32, f32)>,
    /// A painted biome map. When set it decides hills, mountains, water and forests (and the
    /// procedural river/mountain mask are not used).
    pub biomes: Option<Arc<BiomeMap>>,
    /// Rich iron and gold deposits that poke out of the ground. When set, ore scattered
    /// through the rock becomes much rarer.
    pub ore_nodes: Option<OreParams>,
    /// Extra deposits (cell x, cell z, kind) so every map has enough of each ore.
    pub ore_overrides: Vec<(i32, i32, OreKind)>,
    /// Plateaus (procedural maps), caves and waterfalls, by generation: 0 none (worlds before
    /// 0.4.0), 1 the 0.4.0 style (ramped cave entrances, many waterfalls), 2 caves mostly as
    /// overhangs in mountainsides and fewer waterfalls, 3 as 2 plus varied ground (gravel and clay
    /// riverbeds, snowy peaks, layered rock).
    pub features: u8,
    /// Every cell's deposit, worked out once (see [`TerrainGen::cache_ore_nodes`]).
    pub ore_cache: Option<Arc<std::collections::BTreeMap<(i32, i32), Option<OreNode>>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OreKind {
    Iron,
    Gold,
}

/// Where deposits may appear: one candidate per `cell`×`cell` square.
#[derive(Debug, Clone, Copy)]
pub struct OreParams {
    pub cell: i32,
    /// Chance of a deposit in a cell on flat ground (hills and mountains get more).
    pub chance: f32,
    /// Share of deposits that are gold (more in the mountains).
    pub gold_share: f32,
    /// No deposits within this distance of the flat start area's centre.
    pub keep_clear: f32,
}

/// One deposit: a mound of ore around (x, z), with more ore just below it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OreNode {
    pub x: i32,
    pub z: i32,
    pub radius: i32,
    pub kind: OreKind,
}

/// What occupies one (x, z) column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Column {
    /// Topmost solid block's y.
    pub height: i32,
    /// True if the column is part of the river channel (filled with water up to the water level).
    pub river: bool,
    /// Distance to the river centre line, in blocks.
    pub river_distance: f32,
    /// Sandy shore (or sand biome): the top block is sand.
    pub beach: bool,
    /// Bare rock poking out of the water: stone all the way up.
    pub rock: bool,
    /// Part of an ore deposit: the top few blocks are this ore.
    pub ore: Option<OreKind>,
}

impl TerrainGen {
    pub fn column(&self, x: i32, z: i32) -> Column {
        let mut col = self.base_column(x, z);
        if let Some(node) = self.node_at(x, z) {
            let d = (((x - node.x).pow(2) + (z - node.z).pow(2)) as f32).sqrt();
            if d <= node.radius as f32 {
                // A mound, highest in the middle.
                col.height += ((node.radius as f32 - d) * 0.7).round().min(3.0) as i32;
                col.ore = Some(node.kind);
                col.beach = false;
            }
        }
        col
    }

    /// The deposit (if any) whose cell or a neighbouring cell could cover (x, z).
    fn node_at(&self, x: i32, z: i32) -> Option<OreNode> {
        let p = self.ore_nodes?;
        let (cx, cz) = (x.div_euclid(p.cell), z.div_euclid(p.cell));
        for dz in -1..=1 {
            for dx in -1..=1 {
                if let Some(n) = self.node_in_cell(cx + dx, cz + dz)
                    && (x - n.x).pow(2) + (z - n.z).pow(2) <= n.radius * n.radius
                {
                    return Some(n);
                }
            }
        }
        None
    }

    /// Where a deposit in this cell would go, if the ground there allows one: its centre and
    /// how high that ground is (0 = plains, 1 = hills, 2 = mountains).
    fn node_spot(&self, cx: i32, cz: i32) -> Option<(i32, i32, u8)> {
        let p = self.ore_nodes?;
        let s = self.seed ^ 0x0ae5;
        let margin = 6;
        let x = cx * p.cell + margin + (hash3(cx, 1, cz, s) * (p.cell - 2 * margin) as f32) as i32;
        let z = cz * p.cell + margin + (hash3(cx, 2, cz, s) * (p.cell - 2 * margin) as f32) as i32;
        if let Some((fx, fz, _)) = self.flat_area
            && ((x as f32 - fx) * (x as f32 - fx) + (z as f32 - fz) * (z as f32 - fz)) < p.keep_clear * p.keep_clear
        {
            return None;
        }
        let base = self.base_column(x, z);
        if base.river || base.rock || base.height <= self.water_level {
            return None;
        }
        let rocky = self.base_height as i32 + (self.mountain_amplitude * 0.45) as i32;
        let level = if base.height >= rocky - 4 {
            2
        } else if base.height >= self.base_height as i32 + 4 {
            1
        } else {
            0
        };
        Some((x, z, level))
    }

    fn node_in_cell(&self, cx: i32, cz: i32) -> Option<OreNode> {
        if let Some(cached) = self.ore_cache.as_ref().and_then(|c| c.get(&(cx, cz))) {
            return *cached;
        }
        let p = self.ore_nodes?;
        let s = self.seed ^ 0x0ae5;
        let (x, z, level) = self.node_spot(cx, cz)?;
        let radius = 2 + (hash3(cx, 5, cz, s) * 2.0) as i32;
        // Deposits added so every map has enough iron and gold (see `guarantee_ores`).
        if let Some(&(_, _, kind)) = self.ore_overrides.iter().find(|(ox, oz, _)| (*ox, *oz) == (cx, cz)) {
            return Some(OreNode { x, z, radius, kind });
        }
        let (chance, gold) = match level {
            2 => (p.chance * 2.5, p.gold_share * 1.3),
            1 => (p.chance * 1.8, p.gold_share),
            _ => (p.chance, p.gold_share * 0.6),
        };
        if hash3(cx, 3, cz, s) >= chance {
            return None;
        }
        let kind = if hash3(cx, 4, cz, s) < gold { OreKind::Gold } else { OreKind::Iron };
        Some(OreNode { x, z, radius, kind })
    }

    /// Make sure the area `min..=max` has at least `iron` iron and `gold` gold deposits, adding
    /// deposits at spots the dice passed over (highest ground first for gold). Call before
    /// generating chunks; the same inputs always add the same deposits.
    pub fn guarantee_ores(&mut self, min: (i32, i32), max: (i32, i32), iron: usize, gold: usize) {
        let Some(p) = self.ore_nodes else { return };
        let nodes = self.ore_nodes_in(min, max);
        let have = |k: OreKind| nodes.iter().filter(|n| n.kind == k).count();
        let (mut need_iron, mut need_gold) = (iron.saturating_sub(have(OreKind::Iron)), gold.saturating_sub(have(OreKind::Gold)));
        if need_iron + need_gold == 0 {
            return;
        }
        // Free spots inside the area, spread out by a hash so they don't bunch up in a corner.
        let s = self.seed ^ 0x0ae5;
        let mut free: Vec<(u8, u32, i32, i32)> = Vec::new();
        for cz in min.1.div_euclid(p.cell)..=max.1.div_euclid(p.cell) {
            for cx in min.0.div_euclid(p.cell)..=max.0.div_euclid(p.cell) {
                if let Some((x, z, level)) = self.node_spot(cx, cz)
                    && self.node_in_cell(cx, cz).is_none()
                    && (min.0..=max.0).contains(&x)
                    && (min.1..=max.1).contains(&z)
                {
                    free.push((level, (hash3(cx, 6, cz, s) * 1e6) as u32, cx, cz));
                }
            }
        }
        // Gold on the highest ground, iron wherever is left.
        free.sort_by_key(|&(level, h, cx, cz)| (std::cmp::Reverse(level), h, cx, cz));
        let mut added = Vec::new();
        for &(_, _, cx, cz) in &free {
            let kind = if need_gold > 0 {
                need_gold -= 1;
                OreKind::Gold
            } else if need_iron > 0 {
                need_iron -= 1;
                OreKind::Iron
            } else {
                break;
            };
            added.push((cx, cz, kind));
        }
        self.ore_overrides.extend(added);
    }

    /// Work out every cell's deposit in `min..=max` once (after [`TerrainGen::guarantee_ores`]),
    /// so terrain generation doesn't recompute them for every column. Doesn't change results.
    pub fn cache_ore_nodes(&mut self, min: (i32, i32), max: (i32, i32)) {
        let Some(p) = self.ore_nodes else { return };
        self.ore_cache = None;
        let mut cache = std::collections::BTreeMap::new();
        for cz in min.1.div_euclid(p.cell) - 1..=max.1.div_euclid(p.cell) + 1 {
            for cx in min.0.div_euclid(p.cell) - 1..=max.0.div_euclid(p.cell) + 1 {
                cache.insert((cx, cz), self.node_in_cell(cx, cz));
            }
        }
        self.ore_cache = Some(Arc::new(cache));
    }

    /// Every deposit whose centre lies in `min..=max` (x, z), in a fixed order.
    pub fn ore_nodes_in(&self, min: (i32, i32), max: (i32, i32)) -> Vec<OreNode> {
        let Some(p) = self.ore_nodes else { return Vec::new() };
        let mut out = Vec::new();
        for cz in min.1.div_euclid(p.cell)..=max.1.div_euclid(p.cell) {
            for cx in min.0.div_euclid(p.cell)..=max.0.div_euclid(p.cell) {
                if let Some(n) = self.node_in_cell(cx, cz)
                    && (min.0..=max.0).contains(&n.x)
                    && (min.1..=max.1).contains(&n.z)
                {
                    out.push(n);
                }
            }
        }
        out
    }

    /// Flat-topped mesas, mostly with sheer cliffs (some sides ramp up gently). Kept away from
    /// the start area.
    fn plateau(&self, fx: f32, fz: f32, h: f32) -> f32 {
        let s = self.seed;
        let keep_d = self.flat_area.map_or(f32::INFINITY, |(cx, cz, _)| ((fx - cx) * (fx - cx) + (fz - cz) * (fz - cz)).sqrt());
        let away = smoothstep(55.0, 80.0, keep_d);
        if away <= 0.0 {
            return h;
        }
        let p = fbm(fx / 120.0, fz / 120.0, s ^ 0x9A7E, 2);
        let ramp = fbm(fx / 45.0, fz / 45.0, s ^ 0x7A39, 2) > 0.3;
        let edge = if ramp { smoothstep(0.24, 0.40, p) } else if p > 0.32 { 1.0 } else { 0.0 };
        let t = edge * away;
        if t <= 0.0 {
            return h;
        }
        let top = self.base_height + 10.0 + (fbm(fx / 400.0, fz / 400.0, s ^ 0x1111, 1) * 3.0).round();
        h + (h.max(top) - h) * t
    }

    /// The band of heights caves may hollow out in this column (none near the keep or water).
    fn cave_band(&self, x: i32, z: i32, col: &Column) -> Option<(i32, i32)> {
        if self.features == 0 || col.river || col.rock || col.beach {
            return None;
        }
        let widest = self.rivers.iter().map(|r| r.half_width).fold(0.0, f32::max);
        if !self.rivers.is_empty() && col.river_distance < widest + 8.0 {
            return None;
        }
        let (fx, fz) = (x as f32, z as f32);
        if let Some((cx, cz, _)) = self.flat_area
            && (fx - cx) * (fx - cx) + (fz - cz) * (fz - cz) < 45.0 * 45.0
        {
            return None;
        }
        if fbm(fx / 90.0, fz / 90.0, self.seed ^ 0xC0C0, 2) < -0.1 {
            return None;
        }
        if self.features >= 2 {
            // Caves live in the hills and mountains, where they break out of the slopes.
            if col.height < self.base_height as i32 + 6 {
                return None;
            }
            let (lo, hi) = (self.water_level + 1, col.height - 2);
            return (hi > lo).then_some((lo, hi));
        }
        let (lo, hi) = ((self.water_level - 14).max(2), col.height - 3);
        (hi > lo).then_some((lo, hi))
    }

    /// Is this (underground) block part of a cave tunnel? Two crossing noise fields: tunnels
    /// wind where both are near zero.
    pub fn cave_at(&self, x: i32, y: i32, z: i32) -> bool {
        let (fx, fy, fz) = (x as f32 / 22.0, y as f32 / 9.0, z as f32 / 22.0);
        // (The second field only matters where the first is near zero: most blocks stop here.)
        value_noise3(fx, fy, fz, self.seed ^ 0xCA7E).abs() < 0.12 && value_noise3(fx, fy, fz, self.seed ^ 0x7EAC).abs() < 0.12
    }

    fn base_column(&self, x: i32, z: i32) -> Column {
        if let Some(map) = &self.biomes {
            return self.painted_column(map, x, z);
        }
        let (fx, fz) = (x as f32, z as f32);
        let s = self.seed;
        let mut h = self.base_height + fbm(fx / 70.0, fz / 70.0, s, 4) * self.hill_amplitude;

        // Mountains: a low-frequency mask selects where ridged peaks rise.
        let mask = smoothstep(0.25, 0.65, fbm(fx / 260.0, fz / 260.0, s ^ 0xA5A5, 2));
        let ridge = 1.0 - fbm(fx / 55.0, fz / 55.0, s ^ 0x5A5A, 4).abs();
        h += mask * ridge * ridge * self.mountain_amplitude;

        if self.features > 0 {
            h = self.plateau(fx, fz, h);
        }

        if let Some((cx, cz, r)) = self.flat_area {
            let d = ((fx - cx) * (fx - cx) + (fz - cz) * (fz - cz)).sqrt();
            let t = smoothstep(r, r * 2.0, d);
            h = self.base_height + (h - self.base_height) * t;
        }

        let mut river = false;
        let mut river_distance = f32::INFINITY;
        let mut island: Option<(i32, bool)> = None;
        // The river whose channel is nearest (with one river: just that one, as always).
        let nearest = self
            .rivers
            .iter()
            .map(|rp| (rp, self.river_distance(rp, fx, fz)))
            .min_by(|a, b| (a.1 - a.0.half_width).total_cmp(&(b.1 - b.0.half_width)));
        if let Some((&rp, distance)) = nearest {
            river_distance = distance;
            let bank = rp.half_width + 7.0;
            if river_distance < rp.half_width {
                river = true;
                let deep = river_distance < rp.half_width * 0.5;
                h = (self.water_level - if deep { 2 } else { 1 }) as f32;
                // Islands keep a channel of water on both sides.
                if rp.islands && river_distance < rp.half_width - 3.0 {
                    let n = fbm(fx / 9.0, fz / 9.0, s ^ 0x1515, 2) + fbm(fx / 31.0, fz / 31.0, s ^ 0x5151, 1) * 0.5;
                    if n > 0.62 {
                        let rock = hash3(x >> 3, 0, z >> 3, s ^ 0xB00) < 0.4;
                        let top = self.water_level + 1 + if rock { ((n - 0.62) * 8.0) as i32 + 1 } else { 0 };
                        island = Some((top.min(self.water_level + 4), rock));
                    }
                }
            } else if river_distance < bank {
                // Banks slope down toward the water.
                let t = smoothstep(rp.half_width, bank, river_distance);
                let shore = (self.water_level + 1) as f32;
                h = shore + (h.max(shore) - shore) * t;
            }
        }

        if let Some((top, rock)) = island {
            return Column { height: top, river: false, river_distance, beach: !rock, rock, ore: None };
        }
        let height = if river { h as i32 } else { (h.round() as i32).max(self.water_level) };
        let beach = river || nearest.is_some_and(|(rp, d)| d < rp.half_width + 2.0);
        Column { height, river, river_distance, beach, rock: false, ore: None }
    }

    /// Distance from (x, z) to a river's centre line. Rivers meander along z (or along x).
    fn river_distance(&self, rp: &RiverParams, fx: f32, fz: f32) -> f32 {
        let (along, across) = if rp.along_x { (fx, fz) } else { (fz, fx) };
        let wobble = fbm(along / 40.0, 0.5, self.seed ^ 0x1234 ^ rp.salt, 2) * rp.amplitude * 0.3;
        let center = rp.x_offset + vs_core::dmath::sin(along / rp.wavelength * std::f32::consts::TAU) * rp.amplitude + wobble;
        (across - center).abs()
    }

    fn painted_column(&self, map: &BiomeMap, x: i32, z: i32) -> Column {
        let (fx, fz) = (x as f32, z as f32);
        let s = self.seed;
        let w = map.weights(fx, fz);
        let n = fbm(fx / 50.0, fz / 50.0, s, 4);
        let ridge = 1.0 - fbm(fx / 40.0, fz / 40.0, s ^ 0x5A5A, 4).abs();
        let base = self.base_height;
        let wl = self.water_level as f32;
        let heights = [
            base + n * self.hill_amplitude * 0.35,                       // plains
            base + n * self.hill_amplitude * 0.35,                       // forest
            base + 4.0 + (n * 0.5 + 0.5) * self.hill_amplitude * 1.8,    // hills
            base + 8.0 + ridge * ridge * self.mountain_amplitude,        // mountains
            wl - 2.5,                                                    // water
            wl + 1.0,                                                    // sand
        ];
        let mut h: f32 = heights.iter().zip(w.iter()).map(|(h, w)| h * w).sum();
        if let Some((cx, cz, r)) = self.flat_area {
            let d = ((fx - cx) * (fx - cx) + (fz - cz) * (fz - cz)).sqrt();
            let t = smoothstep(r, r * 2.0, d);
            h = base + (h - base) * t;
        }
        let water = w[Biome::Water as usize];
        let river = water > 0.5 && h < wl;
        let beach = river || water > 0.15 || w[Biome::Sand as usize] > 0.5;
        let height = if river { (h as i32).min(self.water_level - 1) } else { (h.round() as i32).max(self.water_level) };
        Column { height, river, river_distance: if river { 0.0 } else { f32::INFINITY }, beach, rock: false, ore: None }
    }

    /// Chance (0..1) that a tree grows at this spot.
    pub fn tree_chance(&self, x: i32, z: i32) -> f32 {
        if let Some(map) = &self.biomes {
            let w = map.weights(x as f32, z as f32);
            return w[Biome::Forest as usize] * 0.85 + w[Biome::Plains as usize] * 0.03 + w[Biome::Hills as usize] * 0.1 + w[Biome::Mountains as usize] * 0.04;
        }
        let forest = fbm(x as f32 / 90.0, z as f32 / 90.0, self.seed ^ 0x7ee5, 3);
        if forest > 0.15 { 0.75 } else if forest > 0.0 { 0.12 } else { 0.015 }
    }

    pub fn generate_chunk(&self, cp: ChunkPos, pal: &TerrainPalette) -> Chunk {
        self.generate_chunk_with(cp, pal, &self.columns_for(cp))
    }

    /// The columns (and cave bands) of a chunk's x/z footprint, row-major. Shared by every chunk
    /// stacked in that footprint: compute once, generate the whole stack with
    /// [`TerrainGen::generate_chunk_with`].
    pub fn columns_for(&self, cp: ChunkPos) -> Vec<(Column, Option<(i32, i32)>)> {
        let origin = chunk_origin(cp);
        let mut out = Vec::with_capacity((CHUNK_SIZE * CHUNK_SIZE) as usize);
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let (x, z) = (origin.x + lx, origin.z + lz);
                let col = self.column(x, z);
                out.push((col, self.cave_band(x, z, &col)));
            }
        }
        out
    }

    pub fn generate_chunk_with(&self, cp: ChunkPos, pal: &TerrainPalette, columns: &[(Column, Option<(i32, i32)>)]) -> Chunk {
        let origin = chunk_origin(cp);
        let mut chunk = Chunk::new(BlockId::AIR);
        let rocky = self.base_height as i32 + (self.mountain_amplitude * 0.45) as i32;
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let (x, z) = (origin.x + lx, origin.z + lz);
                let (col, caves) = columns[(lx + lz * CHUNK_SIZE) as usize];
                let h = col.height;
                let top_y = if col.river { self.water_level } else { h };
                for ly in 0..CHUNK_SIZE {
                    let y = origin.y + ly;
                    if y > top_y {
                        break;
                    }
                    if caves.is_some_and(|(lo, hi)| (lo..hi).contains(&y)) && self.cave_at(x, y, z) {
                        continue; // hollowed out (chunks start as air)
                    }
                    let mut block = if y > h {
                        pal.water
                    } else if let Some(kind) = col.ore.filter(|_| y >= h - 4) {
                        // The deposit: solid ore on top, mostly ore just below.
                        let ore = if kind == OreKind::Gold { pal.gold_ore } else { pal.iron_ore };
                        if y >= h - 1 || hash3(x, y, z, self.seed ^ 0x0e) < 0.85 { ore } else { pal.stone }
                    } else if col.rock {
                        pal.stone
                    } else if y == h {
                        if col.beach {
                            pal.sand
                        } else if h >= rocky {
                            pal.stone
                        } else {
                            pal.grass
                        }
                    } else if y >= h - 3 && h < rocky {
                        pal.dirt
                    } else {
                        let r = hash3(x, y, z, self.seed);
                        let mountain = h >= rocky - 6;
                        // With deposits, loose ore in the rock is much rarer. (Without them the
                        // numbers stay exactly as they were: old worlds must not change.)
                        let (iron, gold) = match self.ore_nodes {
                            None => (if mountain { 0.035 } else { 0.012 }, 0.996),
                            Some(_) => (if mountain { 0.008 } else { 0.003 }, 0.9992),
                        };
                        if r < iron {
                            pal.iron_ore
                        } else if r > gold && y < h - 6 {
                            pal.gold_ore
                        } else {
                            pal.stone
                        }
                    };
                    if self.features >= 3
                        && let Some(v) = &pal.variety
                    {
                        block = self.vary(block, x, y, z, &col, pal, v, rocky);
                    }
                    chunk.set(IVec3::new(lx, ly, lz), block);
                }
            }
        }
        chunk
    }
}

impl TerrainGen {
    /// Generation 3's ground variety, on top of the block generation 2 would put at (x, y, z).
    #[allow(clippy::too_many_arguments)]
    fn vary(&self, block: BlockId, x: i32, y: i32, z: i32, col: &Column, pal: &TerrainPalette, v: &VarietyPalette, rocky: i32) -> BlockId {
        let h = col.height;
        let r = hash3(x, y, z, self.seed ^ 0x7a71);
        let soil = block == pal.grass || block == pal.dirt || block == pal.sand;
        // Riverbeds and lake floors: gravel with patches of clay.
        if soil && y == h && h < self.water_level {
            let patch = value_noise3(x as f32 / 9.0, 0.0, z as f32 / 9.0, self.seed ^ 0xc1a7);
            return if patch > 0.25 { v.clay } else if r < 0.15 { pal.sand } else { v.gravel };
        }
        // Under beaches: sandstone instead of dirt.
        if block == pal.dirt && col.beach {
            return v.sandstone;
        }
        if block != pal.stone {
            return block;
        }
        // Peaks: snow on top, the line wandering a little.
        let snow_line = rocky + (self.mountain_amplitude * 0.3) as i32 + (value_noise3(x as f32 / 30.0, 1.0, z as f32 / 30.0, self.seed ^ 0x5e0) * 3.0) as i32;
        if y == h && h >= snow_line {
            return v.snow;
        }
        // Bare rock faces lower down: moss here and there.
        if y == h && r < 0.35 {
            return v.mossy_stone;
        }
        // Inside the rock: granite blobs and bands of slate that rise and fall gently.
        if value_noise3(x as f32 / 13.0, y as f32 / 13.0, z as f32 / 13.0, self.seed ^ 0x6a2) > 0.5 {
            return v.granite;
        }
        let wave = value_noise3(x as f32 / 48.0, 2.0, z as f32 / 48.0, self.seed ^ 0x51a7) * 5.0;
        if (y as f32 + wave).rem_euclid(9.0) < 2.0 {
            return v.slate;
        }
        block
    }
}

pub(crate) fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fractal value noise in roughly [-1, 1].
/// 3D value noise in roughly [-1, 1] (for caves).
fn value_noise3(x: f32, y: f32, z: f32, seed: u32) -> f32 {
    let (xi, yi, zi) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let (sx, sy, sz) = (s(x - xi as f32), s(y - yi as f32), s(z - zi as f32));
    let c = |dx: i32, dy: i32, dz: i32| hash3(xi + dx, yi + dy, zi + dz, seed) * 2.0 - 1.0;
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let plane = |dy: i32| lerp(lerp(c(0, dy, 0), c(1, dy, 0), sx), lerp(c(0, dy, 1), c(1, dy, 1), sx), sz);
    lerp(plane(0), plane(1), sy)
}

pub(crate) fn fbm(x: f32, z: f32, seed: u32, octaves: u32) -> f32 {
    let (mut sum, mut amp, mut freq, mut norm) = (0.0, 1.0, 1.0, 0.0);
    for o in 0..octaves {
        sum += value_noise(x * freq, z * freq, seed.wrapping_add(o * 1013)) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    sum / norm
}

fn value_noise(x: f32, z: f32, seed: u32) -> f32 {
    let (xi, zi) = (x.floor() as i32, z.floor() as i32);
    let (fx, fz) = (x - xi as f32, z - zi as f32);
    let (sx, sz) = (fx * fx * (3.0 - 2.0 * fx), fz * fz * (3.0 - 2.0 * fz));
    let c = |dx: i32, dz: i32| hash2(xi + dx, zi + dz, seed) * 2.0 - 1.0;
    let a = c(0, 0) + (c(1, 0) - c(0, 0)) * sx;
    let b = c(0, 1) + (c(1, 1) - c(0, 1)) * sx;
    a + (b - a) * sz
}

/// Uniform hash in [0, 1).
pub(crate) fn hash2(x: i32, z: i32, seed: u32) -> f32 {
    hash3(x, 0x2c1b, z, seed)
}

pub(crate) fn hash3(x: i32, y: i32, z: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x27d4_eb2d)
        ^ (y as u32).wrapping_mul(0x3c6e_f372)
        ^ (z as u32).wrapping_mul(0x1656_67b1)
        ^ seed.wrapping_mul(0x9e37_79b9);
    h ^= h >> 15;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    (h >> 8) as f32 / (1u32 << 24) as f32
}
