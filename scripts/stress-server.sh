#!/usr/bin/env bash
# Size a server: run the real game server on a few cores only (as a small VPS would have) and
# play several big matches on it at once, in real time, each by the headless client (crates/bot)
# on the other cores. Reports whether the matches kept up with the turn clock (game seconds
# against wall seconds), the server's CPU use against the cores it had, and each match's load
# reports from the server log (turn times, slow turns, what took the time).
#
#   scripts/stress-server.sh                         # 8 `stress` matches on 4 cores
#   scripts/stress-server.sh --games 4 --cores 2
#   scripts/stress-server.sh --scenario horde --minutes 2
#
# Needs a machine with more cores than --cores (the clients run on the rest) and `taskset`.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
games=8
cores=4
scenario=stress
minutes=""
port=9101
while [[ $# -gt 0 ]]; do
    case "$1" in
        --games) games="$2"; shift ;;
        --cores) cores="$2"; shift ;;
        --scenario) scenario="$2"; shift ;;
        --minutes) minutes="$2"; shift ;;
        --port) port="$2"; shift ;;
        *) echo "unknown argument $1" >&2; exit 2 ;;
    esac
    shift
done
all=$(nproc)
if (( all <= cores )); then
    echo "this machine has $all cores: need more than --cores $cores (the clients run on the rest)" >&2
    exit 2
fi
nice -n 10 cargo build --release -p vs-server -p vs-bot
out=target/stress-server
rm -rf "$out" && mkdir -p "$out"
taskset -c "0-$((cores - 1))" target/release/vs-server --port "$port" --max-lobbies $((games + 4)) > "$out/server.log" 2>&1 &
server=$!
trap 'kill $server 2>/dev/null || true' EXIT
until grep -q "game server on port" "$out/server.log" 2>/dev/null; do sleep 0.2; done
head -1 "$out/server.log"

# The server's CPU time so far (user + system), in clock ticks.
cpu() { awk '{print $14 + $15}' "/proc/$server/stat"; }
hz=$(getconf CLK_TCK)

extra=()
[[ -n "$minutes" ]] && extra+=(--minutes "$minutes")
bots=()
for g in $(seq 1 "$games"); do
    taskset -c "$cores-$((all - 1))" target/release/vs-bot "$scenario" --server "ws://127.0.0.1:$port/ws" "${extra[@]}" > "$out/game$g.log" 2>&1 &
    bots+=($!)
done
start=$(date +%s.%N)
c0=$(cpu)
samples=()
last=$c0
lastt=$start
# Every 10 s: the server's share of its cores over those 10 s.
while kill -0 "${bots[@]}" 2>/dev/null; do
    for _ in $(seq 50); do kill -0 "${bots[@]}" 2>/dev/null || break; sleep 0.2; done
    now=$(date +%s.%N); c=$(cpu)
    pct=$(awk -v c="$c" -v l="$last" -v t="$now" -v lt="$lastt" -v hz="$hz" -v n="$cores" 'BEGIN { printf "%.0f", (c - l) / hz / ((t - lt) * n) * 100 }')
    samples+=("$pct")
    printf '  %4.0f s: server %s%% of %s cores\n' "$(awk -v t="$now" -v s="$start" 'BEGIN{print t - s}')" "$pct" "$cores"
    last=$c; lastt=$now
done
wait "${bots[@]}" || true
end=$(date +%s.%N)
c1=$(cpu)
echo
echo "== $games x $scenario on $cores cores =="
awk -v c="$c1" -v l="$c0" -v t="$end" -v s="$start" -v hz="$hz" -v n="$cores" 'BEGIN { printf "server CPU: %.0f%% of %d cores on average over %.0f s\n", (c - l) / hz / ((t - s) * n) * 100, n, t - s }'
for g in $(seq 1 "$games"); do
    printf 'game %d: %s\n' "$g" "$(grep -m1 -E '\(server' "$out/game$g.log" || echo '(no summary: see the log)')"
done
echo
echo "server load reports (one a minute per match):"
grep -E "minute:" "$out/server.log" | sed -E 's/; top: .*//' | sed 's/^/  /'
echo "slow turns logged: $(grep -c 'slow turn' "$out/server.log" || true)"
echo "logs in $out/"
