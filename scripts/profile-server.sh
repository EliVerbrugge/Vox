#!/usr/bin/env bash
# Profile a server-run match: the server's own match simulation under a heavy scripted load
# (crates/server/examples/profile_match.rs), reporting tick and turn times against the 66 ms
# turn clock and where the time goes (per system, path searches, flow-field work).
#
#   scripts/profile-server.sh                      # 4 players, 50 more workers each, 4 minutes
#   scripts/profile-server.sh --players 8 --workers 80 --minutes 6
#   scripts/profile-server.sh --threads 1          # path searches one after another, to compare
#   scripts/profile-server.sh --perf               # also record with `perf` (a flame graph's input)
#
# With --perf it runs under `perf record -g` and prints the hottest functions (needs `perf`;
# `perf report -i target/profile-server.perf` to browse them afterwards). If perf refuses
# ("perf_event_paranoid"), allow it for this boot: `sudo sysctl kernel.perf_event_paranoid=1`.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
perf=0
args=()
for a in "$@"; do
    if [[ "$a" == "--perf" ]]; then perf=1; else args+=("$a"); fi
done
# (Debug symbols for perf; full optimisation as the server is built.)
CARGO_PROFILE_RELEASE_DEBUG=true nice -n 10 cargo build --release -p vs-server --example profile_match
bin=target/release/examples/profile_match
if [[ $perf == 1 ]]; then
    # (A software clock: works without root, whatever kernel.perf_event_paranoid says.)
    perf record -e cpu-clock -F 999 -g -o target/profile-server.perf -- "$bin" "${args[@]}"
    perf report -i target/profile-server.perf --no-children --percent-limit 1.5 --stdio 2>/dev/null | grep -v "^$" | head -60
else
    "$bin" "${args[@]}"
fi
