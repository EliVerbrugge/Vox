//! `vs-bot` (`cargo bot`): run a scenario.
//!
//!   cargo bot list
//!   cargo bot <scenario> [--short] [--players N] [--minutes M] [--profile] [--threads N]
//!                        [--fog] [--server [URL]] [--mirror] [--json report.json]
//!
//! Locally by default (the match in this process, as fast as it runs). `--server`: against our
//! own server in this process at the real turn clock, or the server at `URL`
//! (`ws://host:port/ws`); `--mirror` also keeps each client's world from the blocks feed, as our
//! 3D client does; `--turn-ms N` runs our own server's clock faster (66 is real time).
//!
//! `--fog`: under fog of war, whatever the scenario says.
//!
//! Exits 1 if an expectation failed or a step that had to succeed was refused.

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn flag(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

fn main() {
    let Some(name) = std::env::args().nth(1).filter(|a| !a.starts_with("--")) else {
        eprintln!("usage: cargo bot list | cargo bot <scenario> [--short] [--players N] [--minutes M] [--profile] [--threads N] [--fog] [--server [URL]] [--mirror] [--json FILE]");
        std::process::exit(2);
    };
    if name == "list" {
        for s in vs_bot::scenarios::all() {
            println!("{:<12} {} ({} players, {} min; short {} min)", s.name, s.about, s.players, s.minutes, s.short_minutes);
        }
        return;
    }
    let Some(mut scenario) = vs_bot::scenarios::find(&name) else {
        eprintln!("no scenario \"{name}\" (cargo bot list)");
        std::process::exit(2);
    };
    if flag("--fog") {
        scenario = scenario.fog();
    }
    // Path searches on as many threads as the server uses (1, see its main.rs).
    let threads = arg("--threads").and_then(|s| s.parse().ok()).unwrap_or(1);
    vs_sim::navigation::set_path_threads(threads);
    let options = vs_bot::Options {
        short: flag("--short"),
        minutes: arg("--minutes").and_then(|s| s.parse().ok()),
        players: arg("--players").and_then(|s| s.parse().ok()),
        profile: flag("--profile"),
        stop_when_settled: false,
        progress: true,
        server: flag("--server").then(|| arg("--server").filter(|u| !u.starts_with("--")).unwrap_or_default()),
        turn_ms: arg("--turn-ms").and_then(|s| s.parse().ok()),
        mirror: flag("--mirror"),
    };
    eprintln!("{}: {} (path searches on {threads} threads)", scenario.name, scenario.about);
    let report = match vs_bot::run(&scenario, &options) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    print!("{report}");
    if let Some(path) = arg("--json")
        && let Err(e) = std::fs::write(&path, report.json())
    {
        eprintln!("{path}: {e}");
    }
    if !report.passed() {
        std::process::exit(1);
    }
}
