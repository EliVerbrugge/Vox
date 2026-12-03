//! Terrain generation: rolling grassland, a mountain region, a winding river, ore veins.
//! Deterministic for a given seed and dependency-free. Trees are placed separately
//! ([`crate::features`]) because they cross chunk borders.

use std::sync::Arc;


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
    /// Mesa rock bands (generation 4).
    pub red_rock: BlockId,
    pub ochre: BlockId,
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

/// How thickly trees grow at least in the woods round a starting keep.
pub const START_FOREST_CHANCE: f32 = 0.35;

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
    /// More flattened keep sites (one per player beyond the first in a multiplayer match).
    pub extra_flat: Vec<(f32, f32, f32)>,
    /// A painted biome map. When set it decides hills, mountains, water and forests (and the
    /// procedural river/mountain mask are not used).
    pub biomes: Option<Arc<BiomeMap>>,
    /// Rich iron and gold deposits that poke out of the ground. When set, ore scattered
    /// through the rock becomes much rarer.
    pub ore_nodes: Option<OreParams>,
    /// Extra deposits (cell x, cell z, kind) so every map has enough of each ore.
    pub ore_overrides: Vec<(i32, i32, OreKind)>,
    /// Woods round each starting keep (x, z, radius): trees grow there at least this thickly,
    /// so every start has wood (generation 5 matches).
    pub start_forests: Vec<(f32, f32, f32)>,
    /// Plateaus (procedural maps), caves and waterfalls, by generation: 0 none (worlds before
    /// 0.4.0), 1 the 0.4.0 style (ramped cave entrances, many waterfalls), 2 caves mostly as
    /// overhangs in mountainsides and fewer waterfalls, 3 as 2 plus varied ground (gravel and clay
    /// riverbeds, snowy peaks, layered rock), 4 as 3 with terraced mesas (layered rock, caprock
    /// overhangs), stone arches, lakes and more waterfalls, and without the slope cave mouths.
    /// 5 adds tree variety (the game's forests); 6 makes mesa cliffs sheer to the top (no
    /// caprock jutting out, no caves hollowing out under the rim), so ladders reach the top.
    pub features: u8,
    /// Every cell's arch, worked out once (see [`TerrainGen::cache_arches`]).
    pub arch_cache: Option<Arc<std::collections::BTreeMap<(i32, i32), Option<Arch>>>>,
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
    /// Rock floating above the ground here, `lo..=hi` (generation 4): a mesa's caprock jutting
    /// out over its cliff, or a rock bridge. There is air between it and `height`.
    pub band: Option<(i32, i32)>,
    /// Mesa rock: coloured in horizontal bands (generation 4).
    pub strata: bool,
    /// The band is a mesa's caprock: grass on top, like the mesa it juts out from.
    pub capped: bool,
    /// Mesa rock well inside the cliffs (caves may run here from generation 6; nearer the
    /// edge they would hollow out the cliff under its rim).
    pub mesa_inner: bool,
}

impl TerrainGen {
    /// Every flattened keep site: the first, then any more.
    pub fn flat_areas(&self) -> impl Iterator<Item = (f32, f32, f32)> + '_ {
        self.flat_area.into_iter().chain(self.extra_flat.iter().copied())
    }

    /// The nearest keep site to (fx, fz) and the distance to its centre (the first on ties).
    fn nearest_flat(&self, fx: f32, fz: f32) -> Option<((f32, f32, f32), f32)> {
        let mut best: Option<((f32, f32, f32), f32)> = None;
        for a in self.flat_areas() {
            let (cx, cz, _) = a;
            let d = ((fx - cx) * (fx - cx) + (fz - cz) * (fz - cz)).sqrt();
            if best.is_none_or(|(_, b)| d < b) {
                best = Some((a, d));
            }
        }
        best
    }

    /// Distance to the nearest keep site's centre (infinite if there are none).
    pub fn keep_distance(&self, fx: f32, fz: f32) -> f32 {
        self.nearest_flat(fx, fz).map_or(f32::INFINITY, |(_, d)| d)
    }

    pub fn column(&self, x: i32, z: i32) -> Column {
        self.column_with(x, z, None)
    }

    /// [`TerrainGen::column`], with river centre lines worked out beforehand (same result).
    fn column_with(&self, x: i32, z: i32, centres: Option<&RiverCentres>) -> Column {
        let mut col = self.base_column_with(x, z, centres);
        if let Some(node) = self.node_at(x, z) {
            let d = (((x - node.x).pow(2) + (z - node.z).pow(2)) as f32).sqrt();
            if d <= node.radius as f32 {
                // A mound, highest in the middle.
                col.height += ((node.radius as f32 - d) * 0.7).round().min(3.0) as i32;
                col.ore = Some(node.kind);
                col.beach = false;
            }
        }
        // Rock bridges (over a caprock ledge where they leave the cliff: they're the same rock).
        if self.features >= 4
            && !col.river
            && !col.strata
            && let Some((band, capped)) = self.arch_band(x, z)
        {
            col.band = Some(band);
            col.capped = capped;
        }
        // Floating rock only counts above the ground.
        col.band = col.band.filter(|&(lo, hi)| hi > col.height && lo <= hi);
        col.capped &= col.band.is_some();
        col
    }

    /// The deposit (if any) covering (x, z). A deposit sits at least `NODE_MARGIN` blocks inside
    /// its cell and is at most 3 across the middle, so only (x, z)'s own cell can hold it.
    fn node_at(&self, x: i32, z: i32) -> Option<OreNode> {
        let p = self.ore_nodes?;
        let n = self.node_in_cell(x.div_euclid(p.cell), z.div_euclid(p.cell))?;
        ((x - n.x).pow(2) + (z - n.z).pow(2) <= n.radius * n.radius).then_some(n)
    }

    /// Where a deposit in this cell would go, if the ground there allows one: its centre and
    /// how high that ground is (0 = plains, 1 = hills, 2 = mountains).
    fn node_spot(&self, cx: i32, cz: i32) -> Option<(i32, i32, u8)> {
        let p = self.ore_nodes?;
        let s = self.seed ^ 0x0ae5;
        let margin = NODE_MARGIN;
        let x = cx * p.cell + margin + (hash3(cx, 1, cz, s) * (p.cell - 2 * margin) as f32) as i32;
        let z = cz * p.cell + margin + (hash3(cx, 2, cz, s) * (p.cell - 2 * margin) as f32) as i32;
        if self.flat_areas().any(|(fx, fz, _)| ((x as f32 - fx) * (x as f32 - fx) + (z as f32 - fz) * (z as f32 - fz)) < p.keep_clear * p.keep_clear) {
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
        // (2 or 3: never past `NODE_MARGIN`, see `node_at`.)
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
        let keep_d = self.keep_distance(fx, fz);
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
        // Generation 6: no caves in mesa rock near its cliffs (they hollowed them out under the rim).
        if self.features >= 6 && col.strata && !col.mesa_inner {
            return None;
        }
        let widest = self.rivers.iter().map(|r| r.half_width).fold(0.0, f32::max);
        if !self.rivers.is_empty() && col.river_distance < widest + 8.0 {
            return None;
        }
        let (fx, fz) = (x as f32, z as f32);
        if self.flat_areas().any(|(cx, cz, _)| (fx - cx) * (fx - cx) + (fz - cz) * (fz - cz) < 45.0 * 45.0) {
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
        self.base_column_with(x, z, None)
    }

    fn base_column_with(&self, x: i32, z: i32, centres: Option<&RiverCentres>) -> Column {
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

        let (mut strata, mut ledge, mut lake, mut inner) = (false, None, false, false);
        if self.features >= 4 {
            (h, strata, ledge, inner) = self.mesa(fx, fz, h);
            if !strata {
                (h, lake) = self.lake(fx, fz, h, mask);
            }
        } else if self.features > 0 {
            h = self.plateau(fx, fz, h);
        }

        if let Some(((_, _, r), d)) = self.nearest_flat(fx, fz) {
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
            .enumerate()
            .map(|(i, rp)| {
                let (along, across) = if rp.along_x { (x, fz) } else { (z, fx) };
                let centre = centres.and_then(|c| c.get(i, along)).unwrap_or_else(|| self.river_centre(rp, along as f32));
                (rp, (across - centre).abs())
            })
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
            return Column { height: top, river: false, river_distance, beach: !rock, rock, ore: None, band: None, strata: false, capped: false, mesa_inner: false };
        }
        // A lake (where no river runs): water like a river's.
        if lake && !river && h < self.water_level as f32 {
            river = true;
            river_distance = river_distance.min(0.0);
        }
        let height = if river { h as i32 } else { (h.round() as i32).max(self.water_level) };
        let beach = river || nearest.is_some_and(|(rp, d)| d < rp.half_width + 2.0);
        // (Caprock doesn't hang over water.)
        let band = ledge.filter(|_| !river);
        Column { height, river, river_distance, beach, rock: false, ore: None, band, strata: strata && !river, capped: band.is_some(), mesa_inner: inner && strata && !river }
    }

    /// Where a river's centre line crosses at `along` (z for a river running north-south, x for
    /// one running east-west).
    fn river_centre(&self, rp: &RiverParams, along: f32) -> f32 {
        let wobble = fbm(along / 40.0, 0.5, self.seed ^ 0x1234 ^ rp.salt, 2) * rp.amplitude * 0.3;
        rp.x_offset + vs_core::dmath::sin(along / rp.wavelength * std::f32::consts::TAU) * rp.amplitude + wobble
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
        if let Some(((_, _, r), d)) = self.nearest_flat(fx, fz) {
            let t = smoothstep(r, r * 2.0, d);
            h = base + (h - base) * t;
        }
        let water = w[Biome::Water as usize];
        let river = water > 0.5 && h < wl;
        let beach = river || water > 0.15 || w[Biome::Sand as usize] > 0.5;
        let height = if river { (h as i32).min(self.water_level - 1) } else { (h.round() as i32).max(self.water_level) };
        Column { height, river, river_distance: if river { 0.0 } else { f32::INFINITY }, beach, rock: false, ore: None, band: None, strata: false, capped: false, mesa_inner: false }
    }

    /// Chance (0..1) that a tree grows at this spot.
    pub fn tree_chance(&self, x: i32, z: i32) -> f32 {
        let base = if let Some(map) = &self.biomes {
            let w = map.weights(x as f32, z as f32);
            w[Biome::Forest as usize] * 0.85 + w[Biome::Plains as usize] * 0.03 + w[Biome::Hills as usize] * 0.1 + w[Biome::Mountains as usize] * 0.04
        } else {
            let forest = fbm(x as f32 / 90.0, z as f32 / 90.0, self.seed ^ 0x7ee5, 3);
            if forest > 0.15 { 0.75 } else if forest > 0.0 { 0.12 } else { 0.015 }
        };
        // A ring of woods round a starting keep (clear of its own yard).
        let near_start = self.start_forests.iter().any(|&(fx, fz, r)| {
            let (dx, dz) = (x as f32 - fx, z as f32 - fz);
            let d2 = dx * dx + dz * dz;
            d2 > 18.0 * 18.0 && d2 < r * r
        });
        if near_start { base.max(START_FOREST_CHANCE) } else { base }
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
        // River centre lines depend on one coordinate only: once per row, not per column.
        let centres = RiverCentres::new(self, origin.x, origin.z, CHUNK_SIZE);
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let (x, z) = (origin.x + lx, origin.z + lz);
                let col = self.column_with(x, z, Some(&centres));
                out.push((col, self.cave_band(x, z, &col)));
            }
        }
        out
    }

    pub fn generate_chunk_with(&self, cp: ChunkPos, pal: &TerrainPalette, columns: &[(Column, Option<(i32, i32)>)]) -> Chunk {
        let origin = chunk_origin(cp);
        // Blocks go into a flat buffer of palette indices, packed once at the end. The palette
        // lists blocks in the order they first turn up here, exactly as `Chunk::set` one by one
        // would (saves and hashes see the same chunk).
        let mut palette = vec![BlockId::AIR];
        let mut indices = vec![0u16; (CHUNK_SIZE * CHUNK_SIZE * CHUNK_SIZE) as usize];
        let mut put = |lx: i32, ly: i32, lz: i32, id: BlockId| {
            let p = match palette.iter().position(|&p| p == id) {
                Some(p) => p,
                None => {
                    palette.push(id);
                    palette.len() - 1
                }
            };
            indices[(lx + CHUNK_SIZE * (lz + CHUNK_SIZE * ly)) as usize] = p as u16;
        };
        let rocky = self.base_height as i32 + (self.mountain_amplitude * 0.45) as i32;
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let (x, z) = (origin.x + lx, origin.z + lz);
                let (col, caves) = columns[(lx + lz * CHUNK_SIZE) as usize];
                let h = col.height;
                let top_y = if col.river { self.water_level } else { h };
                let top_y = col.band.map_or(top_y, |(_, hi)| top_y.max(hi));
                if top_y < origin.y {
                    continue;
                }
                // Noise that depends only on x and z, worked out once per column.
                let noise = ColumnNoise::new(self, x, z, &col, rocky);
                for ly in 0..CHUNK_SIZE {
                    let y = origin.y + ly;
                    if y > top_y {
                        break;
                    }
                    if y > h {
                        // Above the ground: floating rock (caprock, arch), water, or air.
                        if col.band.is_some_and(|(lo, hi)| (lo..=hi).contains(&y)) {
                            let top = col.band.is_some_and(|(_, hi)| hi == y);
                            let rock = if top && col.capped { pal.grass } else { pal.variety.as_ref().map_or(pal.stone, |v| strata(y, noise.tilt, pal, v)) };
                            put(lx, ly, lz, rock);
                        } else if col.river && y <= self.water_level {
                            put(lx, ly, lz, pal.water);
                        }
                        continue;
                    }
                    if caves.is_some_and(|(lo, hi)| (lo..hi).contains(&y)) && self.cave_at(x, y, z) {
                        continue; // hollowed out (chunks start as air)
                    }
                    let mut block = if let Some(kind) = col.ore.filter(|_| y >= h - 4) {
                        // The deposit: solid ore on top, mostly ore just below.
                        let ore = if kind == OreKind::Gold { pal.gold_ore } else { pal.iron_ore };
                        if y >= h - 1 || hash3(x, y, z, self.seed ^ 0x0e) < 0.85 { ore } else { pal.stone }
                    } else if col.rock {
                        pal.stone
                    } else if y == h {
                        if col.beach {
                            pal.sand
                        } else if h >= rocky && !col.strata {
                            pal.stone
                        } else {
                            // (Mesas keep a grassy top, however high.)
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
                        // Mesa sides: layered rock (only the grass on top stays).
                        if col.strata && y > self.base_height as i32 - 4 && (block == pal.stone || block == pal.dirt) {
                            block = strata(y, noise.tilt, pal, v);
                        } else {
                            block = self.vary(block, x, y, z, &col, pal, v, &noise);
                        }
                    }
                    put(lx, ly, lz, block);
                }
            }
        }
        Chunk::from_indices(palette, &indices)
    }
}

/// Every river's centre line across a square of `n` columns from (x0, z0).
struct RiverCentres {
    n: i32,
    /// Per river, the first `along` in the square and the centre at each `along` from there.
    centres: Vec<(i32, Vec<f32>)>,
}

impl RiverCentres {
    fn new(t: &TerrainGen, x0: i32, z0: i32, n: i32) -> Self {
        let centres = t
            .rivers
            .iter()
            .map(|rp| {
                let start = if rp.along_x { x0 } else { z0 };
                (start, (start..start + n).map(|a| t.river_centre(rp, a as f32)).collect())
            })
            .collect();
        Self { n, centres }
    }

    /// River `i`'s centre at `along`, if in the square.
    fn get(&self, i: usize, along: i32) -> Option<f32> {
        let (start, row) = self.centres.get(i)?;
        (along >= *start && along < start + self.n).then(|| row[(along - start) as usize])
    }
}

/// The parts of a column's generation noise that depend only on x and z.
struct ColumnNoise {
    snow_line: i32,
    slate_wave: f32,
    clay_patch: f32,
    tilt: f32,
    /// The granite noise's lattice corners for the cell last used (y varies down a column).
    granite: LatticeCache,
}

impl ColumnNoise {
    fn new(t: &TerrainGen, x: i32, z: i32, col: &Column, rocky: i32) -> Self {
        if t.features < 3 {
            return Self { snow_line: 0, slate_wave: 0.0, clay_patch: 0.0, tilt: 0.0, granite: std::cell::Cell::new(None) };
        }
        let (fx, fz) = (x as f32, z as f32);
        Self {
            snow_line: rocky + (t.mountain_amplitude * 0.3) as i32 + (value_noise3(fx / 30.0, 1.0, fz / 30.0, t.seed ^ 0x5e0) * 3.0) as i32,
            slate_wave: value_noise3(fx / 48.0, 2.0, fz / 48.0, t.seed ^ 0x51a7) * 5.0,
            clay_patch: if col.height < t.water_level { value_noise3(fx / 9.0, 0.0, fz / 9.0, t.seed ^ 0xc1a7) } else { 0.0 },
            tilt: if col.strata || col.band.is_some() { value_noise3(fx / 70.0, 3.0, fz / 70.0, t.seed ^ 0x57A7) * 3.0 } else { 0.0 },
            granite: std::cell::Cell::new(None),
        }
    }
}

/// Mesa rock colour for height `y`: bands of red, ochre and sandstone a few blocks thick,
/// tilting gently across the land (`tilt` from [`ColumnNoise`]).
fn strata(y: i32, tilt: f32, pal: &TerrainPalette, v: &VarietyPalette) -> BlockId {
    match ((y as f32 + tilt).floor() as i32).rem_euclid(9) {
        0..=2 => v.red_rock,
        3 | 4 => v.ochre,
        5 => v.sandstone,
        6 | 7 => v.red_rock,
        _ => pal.stone,
    }
}

impl TerrainGen {
    /// Generation 3's ground variety, on top of the block generation 2 would put at (x, y, z).
    #[allow(clippy::too_many_arguments)]
    fn vary(&self, block: BlockId, x: i32, y: i32, z: i32, col: &Column, pal: &TerrainPalette, v: &VarietyPalette, noise: &ColumnNoise) -> BlockId {
        let h = col.height;
        let r = hash3(x, y, z, self.seed ^ 0x7a71);
        let soil = block == pal.grass || block == pal.dirt || block == pal.sand;
        // Riverbeds and lake floors: gravel with patches of clay.
        if soil && y == h && h < self.water_level {
            return if noise.clay_patch > 0.25 { v.clay } else if r < 0.15 { pal.sand } else { v.gravel };
        }
        // Under beaches: sandstone instead of dirt.
        if block == pal.dirt && col.beach {
            return v.sandstone;
        }
        if block != pal.stone {
            return block;
        }
        // Peaks: snow on top, the line wandering a little.
        if y == h && h >= noise.snow_line {
            return v.snow;
        }
        // Bare rock faces lower down: moss here and there.
        if y == h && r < 0.35 {
            return v.mossy_stone;
        }
        // Inside the rock: granite blobs and bands of slate that rise and fall gently.
        if value_noise3_cached(x as f32 / 13.0, y as f32 / 13.0, z as f32 / 13.0, self.seed ^ 0x6a2, &noise.granite) > 0.5 {
            return v.granite;
        }
        if (y as f32 + noise.slate_wave).rem_euclid(9.0) < 2.0 {
            return v.slate;
        }
        block
    }
}


/// A natural rock bridge (generation 4): it leaves a mesa's cliff at the mesa's top, arches
/// over the ground below and lands on a pillar standing on its own. Walkable under and over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Arch {
    /// The first column off the mesa, and the way the bridge runs from there.
    pub x: i32,
    pub z: i32,
    pub dx: i32,
    pub dz: i32,
    /// Blocks from the cliff to the pillar's centre.
    pub length: i32,
    /// The lowest ground under it, and the top of the deck (the mesa's top).
    pub ground: i32,
    pub top: i32,
    /// Deck thickness at mid-span, half its width, and the pillar's radius.
    pub thickness: i32,
    pub half_width: i32,
    pub pillar: i32,
}

impl Arch {
    /// The rock this bridge puts in column (x, z) (lo..=hi), and whether its top is grassy.
    pub fn band(&self, x: i32, z: i32, seed: u32) -> Option<((i32, i32), bool)> {
        let (rx, rz) = (x - self.x, z - self.z);
        // Along the bridge (u) and across it (v).
        let (u, v) = (rx * self.dx + rz * self.dz, rx * -self.dz + rz * self.dx);
        let pu = self.length;
        // The pillar, flaring into a skirt of fallen rock at its foot.
        let d = (((u - pu) * (u - pu) + v * v) as f32).sqrt();
        if d <= self.pillar as f32 + 0.5 {
            return Some(((self.ground, self.top), true));
        }
        if u < 0 || u >= pu || v.abs() > self.half_width {
            if d <= self.pillar as f32 + 2.0 {
                let rubble = 1 + (hash3(x, 7, z, seed ^ 0xB12D) * 3.0) as i32;
                return Some(((self.ground, self.ground + rubble), false));
            }
            return None;
        }
        // Under the deck: a half-ellipse opening from the cliff to the pillar.
        let span = (pu - self.pillar) as f32;
        let t = (u as f32 + 0.5) / span;
        let rise = (self.top - self.thickness - self.ground) as f32;
        let open = if t < 1.0 { rise * (1.0 - (2.0 * t - 1.0) * (2.0 * t - 1.0)).max(0.0).sqrt() } else { 0.0 };
        // Worn edges: the deck's sides dip a block here and there.
        let worn = v.abs() == self.half_width && hash3(x, 3, z, seed ^ 0xB12D) < 0.5;
        let hi = self.top - worn as i32;
        let lo = self.ground + 1 + open.round() as i32;
        (hi >= lo).then_some(((lo, hi), true))
    }
}

/// How far inside its cell an ore deposit's centre stays (more than its radius).
const NODE_MARGIN: i32 = 6;

/// Cells for rock bridges (generation 4), the margin a bridge's start keeps from its cell's
/// edge, and how far past its cell a bridge can reach.
const ARCH_CELL: i32 = 110;
const ARCH_MARGIN: i32 = 8;
const ARCH_REACH: i32 = 40;

impl TerrainGen {
    /// Generation 4 mesas: flat tops in one or two tiers, sheer sides. Returns the new height,
    /// whether the column is mesa rock, and a caprock ledge (lo..=hi) hanging out past the cliff
    /// if this column is just outside one, and whether it's well inside the cliffs.
    fn mesa(&self, fx: f32, fz: f32, h: f32) -> (f32, bool, Option<(i32, i32)>, bool) {
        let s = self.seed;
        let keep_d = self.keep_distance(fx, fz);
        let away = smoothstep(60.0, 95.0, keep_d);
        if away <= 0.0 {
            return (h, false, None, false);
        }
        let p = fbm(fx / 95.0, fz / 95.0, s ^ 0x3E5A, 3) - (1.0 - away) * 0.3;
        const EDGE: f32 = 0.36;
        // How far past the edge counts as well inside (some 6 blocks, where the noise is steep).
        const INNER: f32 = 0.08;
        let top = self.base_height + 13.0 + (fbm(fx / 500.0, fz / 500.0, s ^ 0x1717, 1) * 3.0).round();
        // An upper tier on the biggest mesas.
        let top = if p > EDGE + 0.12 { top + 6.0 } else { top };
        if p >= EDGE {
            return (h.max(top), true, None, p >= EDGE + INNER);
        }
        // Just outside the cliff: the caprock juts out 1-3 blocks (varying round the rim). Measured
        // in blocks to the nearest mesa column (the noise alone spreads it far on gentle slopes).
        // (Not from generation 6: sheer cliffs.)
        if self.features < 6 && p >= EDGE - 0.1 && h < top - 4.0 {
            let reach = 1 + (2.0 * (fbm(fx / 18.0, fz / 18.0, s ^ 0xCA90, 2) * 0.5 + 0.5)).round() as i32;
            let mesa_at = |x: f32, z: f32| fbm(x / 95.0, z / 95.0, s ^ 0x3E5A, 3) - (1.0 - away) * 0.3 >= EDGE;
            let near = (1..=reach).any(|d| {
                let d = d as f32;
                mesa_at(fx + d, fz) || mesa_at(fx - d, fz) || mesa_at(fx, fz + d) || mesa_at(fx, fz - d)
            });
            if near {
                let cap = (self.base_height + 13.0 + (fbm(fx / 500.0, fz / 500.0, s ^ 0x1717, 1) * 3.0).round()) as i32;
                return (h, false, Some((cap - 1, cap)), false);
            }
        }
        (h, false, None, false)
    }

    /// Generation 4 lakes: basins in the open plains, away from the start and the mountains.
    /// Returns the new height and whether the column is lake water.
    fn lake(&self, fx: f32, fz: f32, h: f32, mountain: f32) -> (f32, bool) {
        let keep_d = self.keep_distance(fx, fz);
        if keep_d < 70.0 || mountain > 0.15 {
            return (h, false);
        }
        let l = fbm(fx / 170.0, fz / 170.0, self.seed ^ 0x1A4E, 2);
        const SHORE: f32 = 0.36;
        const WATER: f32 = 0.42;
        let wl = self.water_level as f32;
        if l >= WATER {
            let depth = 1.0 + ((l - WATER) * 30.0).min(4.0);
            return (wl - depth, true);
        }
        if l >= SHORE {
            // Banks slope down to the water.
            let t = smoothstep(WATER, SHORE, l);
            let shore = wl + 1.0;
            return (shore + (h.max(shore) - shore) * t, false);
        }
        (h, false)
    }

    /// The rock bridge starting in this cell, if any (cached by [`TerrainGen::cache_arches`]).
    /// It leaves a mesa's cliff at the mesa's top and runs out over lower, dry ground to a
    /// pillar: what erosion leaves of a mesa's spur.
    fn arch_in_cell(&self, cx: i32, cz: i32) -> Option<Arch> {
        if let Some(cached) = self.arch_cache.as_ref().and_then(|c| c.get(&(cx, cz))) {
            return *cached;
        }
        let s = self.seed ^ 0xA2C4;
        if hash3(cx, 1, cz, s) > 0.5 {
            return None;
        }
        const STEP: i32 = 7;
        let n = (ARCH_CELL - 2 * ARCH_MARGIN) / STEP;
        let length = 15 + (hash3(cx, 5, cz, s) * 9.0) as i32;
        let pillar = 2 + (hash3(cx, 6, cz, s) < 0.4) as i32;
        let half_width = 2;
        let thickness = 3 + (hash3(cx, 7, cz, s) * 2.0) as i32;
        // Candidate spots on a grid, starting somewhere different in every cell.
        let start = (hash3(cx, 2, cz, s) * (n * n) as f32) as i32;
        let turn = (hash3(cx, 3, cz, s) * 4.0) as usize;
        for i in 0..n * n {
            let k = (start + i * 37).rem_euclid(n * n);
            let (px, pz) = (cx * ARCH_CELL + ARCH_MARGIN + (k % n) * STEP, cz * ARCH_CELL + ARCH_MARGIN + (k / n) * STEP);
            let c = self.base_column(px, pz);
            if !c.strata {
                continue;
            }
            let top = c.height;
            for d in 0..4 {
                let (dx, dz) = [(1, 0), (0, 1), (-1, 0), (0, -1)][(d + turn) % 4];
                // The cliff: the first column off the mesa within a few blocks.
                let Some(edge) = (1..=5).find(|&e| !self.base_column(px + dx * e, pz + dz * e).strata) else { continue };
                let (ex, ez) = (px + dx * edge, pz + dz * edge);
                // Dry, open ground all the way out and round the pillar, well below the deck.
                let mut ground = i32::MAX;
                let ok = (0..=length + pillar + 1).all(|u| {
                    (-half_width - 1..=half_width + 1).all(|v| {
                        let (x, z) = (ex + dx * u - dz * v, ez + dz * u + dx * v);
                        let g = self.base_column(x, z);
                        ground = ground.min(g.height);
                        !g.strata && !g.river && !g.beach && g.height > self.water_level && g.height + 5 + thickness <= top
                    })
                });
                if ok {
                    return Some(Arch { x: ex, z: ez, dx, dz, length, ground, top, thickness, half_width, pillar });
                }
            }
        }
        None
    }

    /// The rock a bridge puts in this column (lo..=hi), and whether its top is grassy.
    fn arch_band(&self, x: i32, z: i32) -> Option<((i32, i32), bool)> {
        let (cx, cz) = (x.div_euclid(ARCH_CELL), z.div_euclid(ARCH_CELL));
        let (lx, lz) = (x.rem_euclid(ARCH_CELL), z.rem_euclid(ARCH_CELL));
        // A bridge can reach out of its own cell into the neighbouring ones.
        let near = |l: i32, d: i32| d == 0 || (d < 0 && l < ARCH_REACH) || (d > 0 && l >= ARCH_CELL - ARCH_REACH);
        for dz in -1..=1 {
            for dx in -1..=1 {
                if near(lx, dx)
                    && near(lz, dz)
                    && let Some(a) = self.arch_in_cell(cx + dx, cz + dz)
                    && let Some(b) = a.band(x, z, self.seed)
                {
                    return Some(b);
                }
            }
        }
        None
    }

    /// Work out every cell's arch in `min..=max` once, so generation doesn't redo it for every
    /// column. Doesn't change results.
    pub fn cache_arches(&mut self, min: (i32, i32), max: (i32, i32)) {
        if self.features < 4 {
            return;
        }
        self.arch_cache = None;
        let mut cache = std::collections::BTreeMap::new();
        // (One cell more all round: bridges reach in from neighbouring cells.)
        for cz in min.1.div_euclid(ARCH_CELL) - 1..=max.1.div_euclid(ARCH_CELL) + 1 {
            for cx in min.0.div_euclid(ARCH_CELL) - 1..=max.0.div_euclid(ARCH_CELL) + 1 {
                cache.insert((cx, cz), self.arch_in_cell(cx, cz));
            }
        }
        self.arch_cache = Some(Arc::new(cache));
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

/// The lattice cell a 3D noise was last read in, and its corner values.
type LatticeCache = std::cell::Cell<Option<((i32, i32, i32), [f32; 8])>>;

/// [`value_noise3`], reusing the lattice corners of the cell `cache` holds (same result, much
/// cheaper for runs of points in one cell).
fn value_noise3_cached(x: f32, y: f32, z: f32, seed: u32, cache: &LatticeCache) -> f32 {
    let (xi, yi, zi) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let corners = match cache.get() {
        Some((k, c)) if k == (xi, yi, zi) => c,
        _ => {
            let c = |dx: i32, dy: i32, dz: i32| hash3(xi + dx, yi + dy, zi + dz, seed) * 2.0 - 1.0;
            let v = [c(0, 0, 0), c(1, 0, 0), c(0, 0, 1), c(1, 0, 1), c(0, 1, 0), c(1, 1, 0), c(0, 1, 1), c(1, 1, 1)];
            cache.set(Some(((xi, yi, zi), v)));
            v
        }
    };
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let (sx, sy, sz) = (s(x - xi as f32), s(y - yi as f32), s(z - zi as f32));
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let plane = |o: usize| lerp(lerp(corners[o], corners[o + 1], sx), lerp(corners[o + 2], corners[o + 3], sx), sz);
    lerp(plane(0), plane(4), sy)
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
