//! Every scenario's short form, played locally, its expectations asserted (`vs_bot::scenarios`).
//! A failure prints the whole report: what each step did, what was refused and why.

fn play(name: &str) {
    let s = vs_bot::scenarios::find(name).expect("a scenario");
    let report = vs_bot::run(&s, &vs_bot::Options { short: true, stop_when_settled: true, ..Default::default() }).expect("it runs");
    assert!(report.passed(), "{report}");
}

#[test]
fn smoke() {
    play("smoke");
}

#[test]
fn siege() {
    play("siege");
}

#[test]
fn crossings() {
    play("crossings");
}

/// The same scenario against the real server (our own, in this process, on a fast turn clock):
/// the lobby set up as the scenario says, and the match played over WebSockets.
#[test]
fn smoke_against_the_server() {
    let s = vs_bot::scenarios::find("smoke").expect("a scenario");
    let options = vs_bot::Options { short: true, stop_when_settled: true, server: Some(String::new()), turn_ms: Some(5), ..Default::default() };
    let report = vs_bot::run(&s, &options).expect("it runs");
    assert!(report.runner.starts_with("server"));
    assert!(report.passed(), "{report}");
}

/// The scenarios' names are unique (they're how `cargo bot` finds them).
#[test]
fn scenario_names_are_unique() {
    let mut names: Vec<_> = vs_bot::scenarios::all().iter().map(|s| s.name).collect();
    let n = names.len();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), n);
}
