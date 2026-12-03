//! Old save games regenerate their world from settings, so older terrain generations must never
//! change. These fingerprints (a hash of every block) were recorded with the build that
//! introduced each generation; if one changes, existing saves would break.

/// Hash of every generated block.
fn fingerprint(cfg: &vs_game::maps::GameConfig) -> u64 {
    let mut app = vs_core::App::new(30.0);
    app.world.insert_resource(cfg.clone());
    app.add_plugin(vs_game::world::WorldPlugin::for_config(cfg));
    let world = app.world.resource::<vs_voxel::VoxelWorld>();
    let mut cps: Vec<_> = world.chunk_positions().collect();
    cps.sort_by_key(|c| (c.x, c.y, c.z));
    let mut h: u64 = 0xcbf29ce484222325;
    let mut idx = vec![0u16; 32 * 32 * 32];
    for cp in cps {
        let c = world.chunk(cp).unwrap();
        c.decode_indices(&mut idx);
        let pal = c.palette();
        for &i in &idx {
            h ^= pal[i as usize].0 as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
}
#[test]
fn old_world_generations_never_change() {
    use vs_game::maps::{GameConfig, WorldSettings};
    assert_eq!(fingerprint(&GameConfig { world: WorldSettings::LEGACY, ..Default::default() }), 0x75df05caf215059f, "worlds from before 0.2.0");
    // 0.4.0's defaults, as a 0.4.0 save migrates to.
    let v040 = WorldSettings { half_chunks: 8, river_x: 58.0, river_amplitude: 26.0, river_wavelength: 320.0, terrain_features: 1, extra_rivers: 0, ..Default::default() };
    assert_eq!(fingerprint(&GameConfig { world: v040, ..Default::default() }), 0x0b4232715715b1e6, "0.4.0 worlds");
    // 0.4.0 Highlands (saves keep their painted map; rebuilt here as 0.4.0 drew it).
    use vs_voxel::biomes::Biome;
    let mut m = vs_game::maps::blank_map();
    let ring = |m: &mut vs_voxel::biomes::BiomeMap, inner: f32, outer: f32, b: Biome| {
        for z in 0..64 {
            for x in 0..64 {
                let (dx, dz) = (x as f32 + 0.5 - 32.0, z as f32 + 0.5 - 32.0);
                let d = (dx * dx + dz * dz).sqrt();
                if d >= inner && d < outer {
                    m.set(x, z, b);
                }
            }
        }
    };
    ring(&mut m, 13.0, 21.0, Biome::Hills);
    ring(&mut m, 21.0, 99.0, Biome::Mountains);
    for (x, z) in [(20, 44), (44, 22), (24, 18)] {
        m.paint(x, z, 3, Biome::Forest);
    }
    m.paint(42, 42, 2, Biome::Water);
    assert_eq!(fingerprint(&GameConfig { map: vs_game::maps::MapChoice::Painted(m), world: v040, ..Default::default() }), 0x918d43d865353f96, "0.4.0 painted worlds");
}

/// 0.5.0's default map (768 blocks across, three rivers), which generations 2 and 3 were recorded on.
fn v050() -> vs_game::maps::WorldSettings {
    vs_game::maps::WorldSettings { half_chunks: 12, river_x: 87.0, river_amplitude: 39.0, river_wavelength: 480.0, spawn_radius: 160.0, extra_rivers: 2, ..Default::default() }
}

#[test]
fn generation_2_worlds_never_change() {
    use vs_game::maps::{GameConfig, WorldSettings};
    let world = WorldSettings { terrain_features: 2, ..v050() };
    assert_eq!(fingerprint(&GameConfig { world, ..Default::default() }), 0x955b2262879ae601, "terrain generation 2 (0.5.0 overhangs) changed: existing saves would break");
}

#[test]
fn generation_3_worlds_never_change() {
    use vs_game::maps::{GameConfig, WorldSettings};
    let world = WorldSettings { terrain_features: 3, ..v050() };
    assert_eq!(fingerprint(&GameConfig { world, ..Default::default() }), 0x9ee6ee58c52198e6, "terrain generation 3 (varied ground) changed: existing saves would break");
}

#[test]
fn current_world_generation_is_pinned() {
    use vs_game::maps::GameConfig;
    use vs_game::maps::WorldSettings;
    let fp = fingerprint(&GameConfig { world: WorldSettings { terrain_features: 4, ..Default::default() }, ..Default::default() });
    assert_eq!(fp, CURRENT, "terrain generation 4 changed: once released, existing saves would break (fingerprint {fp:#x})");
    // Generation 5 (0.10.0: pines, birches and autumn trees).
    let fp5 = fingerprint(&GameConfig { world: WorldSettings { terrain_features: 5, ..Default::default() }, ..Default::default() });
    assert_eq!(fp5, CURRENT_5, "terrain generation 5 changed: once released, existing saves would break (fingerprint {fp5:#x})");
    // Generation 6 is the current one (0.12.0: sheer mesa cliffs).
    assert_eq!(GameConfig::default().world.terrain_features, 6);
    let fp6 = fingerprint(&GameConfig::default());
    assert_eq!(fp6, CURRENT_6, "terrain generation 6 changed: once released, existing saves would break (fingerprint {fp6:#x})");
}

/// Recorded for generation 6 (generation 5 with sheer mesa cliffs). Never change it once released.
const CURRENT_6: u64 = 0x991b28bafb04134d;

/// Recorded for generation 5 (generation 4 plus tree variety). Never change it once released.
const CURRENT_5: u64 = 0x98f989c1523c8e85;

/// Recorded for generation 4 (mesas, rock bridges, lakes, neutral markets). Never change it once released.
const CURRENT: u64 = 0x8fedfc9b4cf52541;

#[test]
fn generation_4_has_mesas_caprock_rock_bridges_rivers_and_lakes() {
    use vs_game::maps::{GameConfig, WorldSettings};
    // (Generation 5 has the same terrain; 6 drops the caprock.)
    let config = GameConfig { world: WorldSettings { terrain_features: 5, ..Default::default() }, ..Default::default() };
    let t = vs_game::world::WorldPlugin::for_config(&config).terrain;
    let half = config.world.half_chunks * 32;
    // Every other column of the whole map.
    let n = half as usize; // samples per side
    let at = |i: usize| -half + 2 * i as i32;
    let (mut ledge, mut bridge, mut river, mut mesa) = (0, 0, 0, 0);
    let mut lake = vec![false; n * n];
    for zi in 0..n {
        for xi in 0..n {
            let (x, z) = (at(xi), at(zi));
            let c = t.column(x, z);
            if let Some((lo, hi)) = c.band {
                if hi - lo == 1 && c.capped {
                    // Caprock hangs well clear of the ground below it.
                    assert!(lo > c.height + 2, "air under the caprock at ({x}, {z})");
                    ledge += 1;
                } else {
                    bridge += 1;
                }
            }
            if c.river {
                if c.river_distance == 0.0 { lake[zi * n + xi] = true } else { river += 1 }
            }
            if c.strata { mesa += 1 }
        }
    }
    // Separate lakes, and how big each is.
    let mut seen = vec![false; n * n];
    let mut lakes = Vec::new();
    for start in 0..n * n {
        if !lake[start] || seen[start] {
            continue;
        }
        let (mut size, mut todo) = (0, vec![start]);
        seen[start] = true;
        while let Some(i) = todo.pop() {
            size += 1;
            let (x, z) = (i % n, i / n);
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (nx, nz) = (x as i64 + dx, z as i64 + dz);
                if nx >= 0 && nz >= 0 && (nx as usize) < n && (nz as usize) < n {
                    let j = nz as usize * n + nx as usize;
                    if lake[j] && !seen[j] {
                        seen[j] = true;
                        todo.push(j);
                    }
                }
            }
        }
        lakes.push(size);
    }
    let big_lakes = lakes.iter().filter(|&&s| s >= 150).count();
    // Rock bridges: walkable underneath at mid-span.
    let arches: Vec<_> = t.arch_cache.as_ref().unwrap().values().flatten().copied().collect();
    for a in &arches {
        let mid = a.length / 2;
        let (x, z) = (a.x + a.dx * mid, a.z + a.dz * mid);
        let c = t.column(x, z);
        let (lo, hi) = c.band.unwrap_or_else(|| panic!("bridge at ({x}, {z}) has a deck"));
        assert!(lo >= c.height + 4 && hi == a.top, "room to walk under the bridge at ({x}, {z}): ground {}, deck {lo}..={hi}", c.height);
    }
    println!("mesa {mesa}, caprock {ledge}, bridge columns {bridge} ({} bridges), river {river}, {} lakes ({big_lakes} big)", arches.len(), lakes.len());
    assert!(mesa > 10_000 && ledge > 1_000 && bridge > 300 && arches.len() >= 12, "mesa {mesa}, caprock {ledge}, bridge columns {bridge} ({} bridges)", arches.len());
    assert!(river > 10_000 && big_lakes >= 5, "river {river}, lakes {lakes:?}");
}

/// Recorded for a four-player world as 0.10.0 made one (a keep each round a ring, 1280 blocks
/// across). Never change it
/// once released.
const FOUR_PLAYERS: u64 = 0xfca00ba1d4d66d6e;

#[test]
fn multiplayer_worlds_are_pinned() {
    use vs_game::maps::{GameConfig, WorldSettings};
    let config = GameConfig { players: 4, world: WorldSettings { terrain_features: 4, ..WorldSettings::scaled_to(20) }, ..Default::default() };
    let fp = fingerprint(&config);
    assert_eq!(fp, FOUR_PLAYERS, "four-player world generation changed (fingerprint {fp:#x})");
}

#[test]
fn generation_5_grows_every_kind_of_tree_and_older_worlds_only_oaks() {
    use vs_game::maps::{GameConfig, WorldSettings};
    use vs_voxel::features::TreeKind;
    let kinds = |cfg: &GameConfig| {
        let mut app = vs_core::App::new(30.0);
        app.world.insert_resource(cfg.clone());
        app.add_plugin(vs_game::world::WorldPlugin::for_config(cfg));
        let mut count = std::collections::BTreeMap::new();
        for t in &app.world.resource::<vs_game::world::Forest>().trees {
            *count.entry(format!("{:?}", t.kind)).or_insert(0usize) += 1;
        }
        count
    };
    let now = kinds(&GameConfig::default());
    for k in [TreeKind::Oak, TreeKind::Pine, TreeKind::Birch, TreeKind::Autumn] {
        assert!(now.get(&format!("{k:?}")).copied().unwrap_or(0) > 100, "plenty of {k:?}: {now:?}");
    }
    let old = kinds(&GameConfig { world: WorldSettings { terrain_features: 4, ..Default::default() }, ..Default::default() });
    assert_eq!(old.keys().collect::<Vec<_>>(), ["Oak"], "generation 4 worlds only have oaks: {old:?}");
}

/// Generation 6: mesa cliffs go sheer to the top: no caprock jutting out over them, and no
/// caves hollowing them out under the rim (a ladder up the face reaches the top).
#[test]
fn generation_6_mesa_cliffs_are_sheer() {
    use vs_game::maps::GameConfig;
    let config = GameConfig::default();
    let mut app = vs_core::App::new(30.0);
    app.world.insert_resource(config.clone());
    app.add_plugin(vs_game::world::WorldPlugin::for_config(&config));
    let t = vs_game::world::WorldPlugin::for_config(&config).terrain;
    let (world, reg) = (app.world.resource::<vs_voxel::VoxelWorld>(), app.world.resource::<vs_voxel::BlockRegistry>());
    let half = config.world.half_chunks * 32;
    let (mut mesa, mut ledges) = (0, 0);
    for z in (-half..half).step_by(3) {
        for x in (-half..half).step_by(3) {
            let c = t.column(x, z);
            if c.band.is_some_and(|(lo, hi)| hi - lo == 1) && c.capped {
                ledges += 1;
            }
            if c.strata {
                mesa += 1;
            }
            // Near the cliffs (caves may run further in).
            if c.strata && !c.mesa_inner {
                // Solid from the top down past where the plains are.
                for y in (c.height - 14).max(1)..c.height {
                    // (Waterfalls cut notches down some faces: water, not air.)
                    let b = world.get(vs_core::glam::IVec3::new(x, y, z));
                    assert!(reg.is_solid(b) || reg.is_liquid(b), "mesa rock hollowed at ({x}, {y}, {z}): top {}", c.height);
                }
            }
        }
    }
    assert!(mesa > 500, "still plenty of mesas: {mesa}");
    // Thin grass-topped rock in the air: what's left are rock bridges' decks.
    let old = vs_game::world::WorldPlugin::for_config(&GameConfig { world: vs_game::maps::WorldSettings { terrain_features: 5, ..Default::default() }, ..Default::default() }).terrain;
    let mut old_ledges = 0;
    for z in (-half..half).step_by(3) {
        for x in (-half..half).step_by(3) {
            let c = old.column(x, z);
            if c.band.is_some_and(|(lo, hi)| hi - lo == 1) && c.capped {
                old_ledges += 1;
            }
        }
    }
    assert!(ledges * 4 < old_ledges, "no caprock: {ledges} thin ledges, generation 5 had {old_ledges}");
}
