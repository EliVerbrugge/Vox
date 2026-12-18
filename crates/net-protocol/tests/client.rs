//! A client's model of the match (`client::Records`, `client::Tiles`) kept from the feeds, with
//! a seat per player in a `LocalMatch`, as the headless client plays.

use vs_net_protocol::client::{Records, Tiles};
use vs_net_protocol::host::LocalMatch;
use vs_net_protocol::{ClientMsg, Feed, MatchSetup, ServerMsg};
use vs_sim::actions::{Action, Rect};
use vs_sim::maps::{GameConfig, MatchMode};

#[test]
fn every_seat_keeps_its_own_view_from_the_feeds() {
    let setup = MatchSetup { mode: MatchMode::LastKeepStanding, fog: true, ..Default::default() };
    let config: GameConfig = setup.config(&(&GameConfig::default()).into(), 2).to_config().unwrap();
    let mut m = LocalMatch::new(vs_sim::build_app_with(&config));
    assert_eq!(m.players(), 2);
    let mut views: Vec<(Records, Tiles)> = vec![Default::default(), Default::default()];
    for p in 0..2 {
        m.send_as(p, ClientMsg::Watch(Feed::State));
        m.send_as(p, ClientMsg::Watch(Feed::Tiles));
    }
    // (Only a client that builds the world itself watches the blocks: here the first player.)
    m.send_as(0, ClientMsg::Watch(Feed::Blocks));
    let mut blocks_set = 0;
    let mut take = |m: &mut LocalMatch, views: &mut Vec<(Records, Tiles)>| {
        for p in 0..2u8 {
            for msg in m.poll_as(p) {
                let (r, t) = &mut views[p as usize];
                match msg {
                    ServerMsg::State(s) => r.apply(&s),
                    ServerMsg::Map(map) => t.apply_map(&map),
                    ServerMsg::Tiles(c) => t.apply(&c),
                    ServerMsg::Blocks(b) => {
                        assert_eq!(p, 0, "no blocks for a seat that doesn't watch them");
                        blocks_set += b.set.len();
                    }
                    _ => {}
                }
            }
        }
    };
    take(&mut m, &mut views);
    // Each player fells the trees round their own keep (from their own records).
    for p in 0..2u8 {
        let keep = views[p as usize].0.player.as_ref().expect("their state").keep.area;
        let area = Rect { min: [keep.min[0] - 30, keep.min[1] - 30], max: [keep.max[0] + 30, keep.max[1] + 30] };
        m.send_as(p, ClientMsg::Actions(vec![(1, Action::Chop { area })]));
    }
    for _ in 0..300 {
        m.run(2);
        take(&mut m, &mut views);
    }
    assert!(blocks_set > 0, "the felled trees' blocks were told");
    for p in 0..2u8 {
        let (records, tiles) = &views[p as usize];
        let now = m.sim().full_state(p);
        assert_eq!(records.player, now.player, "player {p}'s own state");
        assert_eq!(records.player.as_ref().unwrap().player, p);
        assert!(now.spawned.iter().all(|t| records.things.get(&t.id()) == Some(t)), "player {p} knows every thing in sight as it is");
        assert!(records.jobs_left() < 200 && records.orders.iter().any(|o| o.done > 0), "player {p}'s trees are being felled");
        let mut fresh = Tiles::default();
        fresh.apply_map(&m.sim().map(p));
        let (w, d) = (fresh.width as i32, fresh.depth as i32);
        let mut seen = 0;
        for z in 0..d {
            for x in 0..w {
                let at = [fresh.origin[0] + x, fresh.origin[1] + z];
                assert_eq!(tiles.get(at), fresh.get(at), "player {p}'s tile {at:?}");
                seen += fresh.get(at).is_some() as u32;
            }
        }
        assert!(seen > 0 && seen < (w * d) as u32, "player {p} has seen part of the map ({seen} tiles)");
    }
}
