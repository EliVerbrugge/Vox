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

/// The scenarios' names are unique (they're how `cargo bot` finds them).
#[test]
fn scenario_names_are_unique() {
    let mut names: Vec<_> = vs_bot::scenarios::all().iter().map(|s| s.name).collect();
    let n = names.len();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), n);
}
