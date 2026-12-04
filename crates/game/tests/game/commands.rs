//! Every command gets an answer: done, or refused with a reason the player can read.

use crate::support::*;
use vs_core::App;
use vs_core::glam::IVec2;
use vs_game::buildings::BuildingKind;
use vs_game::commands::{Answer, CommandAnswers, CommandQueue, PlayerCommand, RefusalCode};

/// Issue `c` as the local player, run the tick it's applied in, and return its answer.
fn ask(app: &mut App, c: PlayerCommand) -> Answer {
    let seq = {
        let mut q = app.world.resource_mut::<CommandQueue>();
        q.push(c);
        q.last_seq()
    };
    app.run_tick();
    let answers = app.world.resource_mut::<CommandAnswers>().take();
    answers.into_iter().map(|(_, a)| a).find(|a| a.seq() == seq).expect("every numbered command is answered")
}

/// The refusal's code and text (panics on a command that was done).
fn refused(a: Answer) -> (RefusalCode, String) {
    match a {
        Answer::Refused { reason, .. } => (reason.code, reason.text),
        Answer::Done { .. } => panic!("expected a refusal"),
    }
}

#[test]
fn commands_are_answered_done_or_refused_with_a_reason() {
    let mut app = vs_game::build_app();
    let keep = p0::<vs_game::keep::Keep>(&app.world).center();
    let at_keep = IVec2::new(keep.x as i32, keep.z as i32);

    assert!(matches!(ask(&mut app, PlayerCommand::TrainWorker), Answer::Done { .. }));

    let (code, text) = refused(ask(&mut app, PlayerCommand::UpgradeKeep));
    assert_eq!(code, RefusalCode::NotEnough, "{text}");
    assert!(text.starts_with("Not enough"), "{text}");

    let (code, text) = refused(ask(&mut app, PlayerCommand::PlaceBuilding { kind: BuildingKind::House, column: at_keep + IVec2::new(2, 0) }));
    assert_eq!(code, RefusalCode::Blocked, "{text}");
    assert!(text.contains("keep"), "the placement's own reason: {text}");

    let (code, _) = refused(ask(&mut app, PlayerCommand::DestroyBuilding { id: vs_core::NetId(999_999) }));
    assert_eq!(code, RefusalCode::NotFound);
    let (code, _) = refused(ask(&mut app, PlayerCommand::CancelOrder { order: 9_999 }));
    assert_eq!(code, RefusalCode::NotFound);
    let (code, _) = refused(ask(&mut app, PlayerCommand::Gift { to: vs_game::players::PlayerId(0), resource: vs_game::resources::WOOD, amount: 5 }));
    assert_eq!(code, RefusalCode::Invalid, "a gift to yourself");

    // Commands without a number (scripts, replays) leave no answers behind.
    send(&mut app, PlayerCommand::UpgradeKeep);
    app.world.resource_mut::<CommandQueue>().push_as(vs_game::players::PlayerId(0), PlayerCommand::UpgradeKeep);
    let seq = app.world.resource::<CommandQueue>().last_seq();
    app.run_tick();
    let left = app.world.resource_mut::<CommandAnswers>().take();
    assert_eq!(left.len(), 1, "only the numbered one: {left:?}");
    assert_eq!(left[0].1.seq(), seq);
}

#[test]
fn a_full_house_refuses_another_worker_and_says_to_build_houses() {
    let mut app = vs_game::build_app();
    vs_game::storage::add_to_keep(&mut app.world, vs_game::resources::FOOD, 1000);
    let mut refusal = None;
    // The keep houses ten; each training (queued or done) takes a place.
    for _ in 0..12 {
        if let Answer::Refused { reason, .. } = ask(&mut app, PlayerCommand::TrainWorker) {
            refusal = Some(reason);
            break;
        }
    }
    let reason = refusal.expect("refused once the keep is full");
    assert_eq!(reason.code, RefusalCode::NoRoom);
    assert!(reason.text.contains("build houses"), "{}", reason.text);
}
