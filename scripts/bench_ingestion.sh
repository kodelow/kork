#!/usr/bin/env bash
# Ingestion benchmark: kork vs Perfetto's trace_processor on a synthetic
# Kineto trace. Measures wall time and peak RSS (child getrusage), 3 runs
# per path, plus artifact sizes. Results discussion: BENCHMARKS.md.
#
# Usage: scripts/bench_ingestion.sh [target_mb]   (default 150)
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
mb="${1:-150}"
work="${BENCH_DIR:-$(mktemp -d)}"
mkdir -p "$work"
trace="$work/bench.json"

tp="${TRACE_PROCESSOR:-$repo/target/trace_processor}"
if [ ! -x "$tp" ]; then
  echo "downloading trace_processor to $tp ..."
  curl -sL https://get.perfetto.dev/trace_processor -o "$tp"
  chmod +x "$tp"
fi

echo "== building kork (release) =="
cargo build --release -p kork --manifest-path "$repo/Cargo.toml"
kork="$repo/target/release/kork"

if [ ! -f "$trace" ]; then
  echo "== generating ${mb} MB trace =="
  python3 "$repo/scripts/make_bench_trace.py" "$trace" "$mb"
fi
echo 'select count(*) from slice;' > "$work/count.sql"

measure() {
  # $1 = label, rest = command
  local label="$1"; shift
  for _ in 1 2 3; do
    python3 - "$label" "$@" <<'EOF'
import json, resource, subprocess, sys, time
label, cmd = sys.argv[1], sys.argv[2:]
t0 = time.monotonic()
p = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
wall = time.monotonic() - t0
ru = resource.getrusage(resource.RUSAGE_CHILDREN)
print(f"{label:<40} wall={wall:6.2f}s  peak_rss={ru.ru_maxrss/1024:7.1f}MB  rc={p.returncode}")
EOF
  done
}

measure "kork convert (JSON -> Parquet)" "$kork" convert "$trace" -o "$work/bench.parquet"
measure "kork perfetto (JSON -> .pftrace)" "$kork" perfetto "$trace" -o "$work/bench.pftrace"
measure "trace_processor <- JSON" "$tp" -q "$work/count.sql" "$trace"
measure "trace_processor <- kork .pftrace" "$tp" -q "$work/count.sql" "$work/bench.pftrace"

echo "== artifact sizes =="
ls -la "$trace" "$work/bench.parquet" "$work/bench.pftrace" | awk '{printf "%-60s %10.1f MB\n", $NF, $5/1e6}'
echo "work dir: $work (set BENCH_DIR to reuse the generated trace)"
