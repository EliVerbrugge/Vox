#!/usr/bin/env bash
# Profile a server-run match: the headless client's `siege` scenario (crates/bot) played locally,
# the server's own match code under a heavy load, reporting tick and turn times against the 66 ms
# turn clock, frame and record sizes, and where the time goes (per system).
#
#   scripts/profile-server.sh                      # siege: 4 players, 30 workers each, 4 minutes
#   scripts/profile-server.sh --players 8 --minutes 6
#   scripts/profile-server.sh --threads 1          # path searches one after another, to compare
#   scripts/profile-server.sh --scenario smoke     # another scenario (cargo bot list)
#   VS_PROFILE_FINE=1 scripts/profile-server.sh    # also time each unit's parts (slows the run: off on servers)
#   scripts/profile-server.sh --perf               # also record with `perf` (a flame graph's input)
#
# With --perf it runs under `perf record -g` and prints the hottest functions (needs `perf`;
# `perf report -i target/profile-server.perf` to browse them afterwards). If perf refuses
# ("perf_event_paranoid"), allow it for this boot: `sudo sysctl kernel.perf_event_paranoid=1`.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
perf=0
scenario=siege
args=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --perf) perf=1 ;;
        --scenario) scenario="$2"; shift ;;
        *) args+=("$1") ;;
    esac
    shift
done
# (Debug symbols for perf; full optimisation as the server is built.)
CARGO_PROFILE_RELEASE_DEBUG=true nice -n 10 cargo build --release -p vs-bot
bin=target/release/vs-bot
args=("$scenario" --profile "${args[@]}")
if [[ $perf == 1 ]]; then
    # (A software clock: works without root, whatever kernel.perf_event_paranoid says.)
    perf record -e cpu-clock -F 999 -g -o target/profile-server.perf -- "$bin" "${args[@]}"
    perf report -i target/profile-server.perf --no-children --percent-limit 1.5 --stdio 2>/dev/null | grep -v "^$" | head -60
else
    "$bin" "${args[@]}"
fi
