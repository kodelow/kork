#!/usr/bin/env bash
# Verify that kork's synthesized Perfetto trace matches Perfetto's own native
# import of the same Kineto JSON, slice by slice.
#
# For every slice we compare (name, ts, dur) at NANOSECOND resolution — the
# result must be exact. Two differences are intentional and excluded/reported:
#   * kork's derived "queue: …" slices (extra data Perfetto can't compute)
#   * depth attribution of GPU kernels (kork puts kernels and
#     gpu_user_annotation spans on separate tracks; native import nests them)
#
# Usage: scripts/check_perfetto_consistency.sh trace.json [more.json ...]
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

tp="${TRACE_PROCESSOR:-$repo/target/trace_processor}"
if [ ! -x "$tp" ]; then
  echo "downloading trace_processor to $tp ..."
  curl -sL https://get.perfetto.dev/trace_processor -o "$tp"
  chmod +x "$tp"
fi

cat > "$work/dump.sql" <<'EOF'
select s.name,
       s.ts - (select min(ts) from slice where name not like 'queue: %') as ts_ns,
       s.dur as dur_ns
from slice s
where s.name not like 'queue: %'
order by ts_ns, s.name, dur_ns;
EOF

fail=0
for json in "$@"; do
  base=$(basename "$json")
  cargo run -q -p kork -- perfetto "$json" -o "$work/kork.pftrace"
  "$tp" -q "$work/dump.sql" "$json" > "$work/native.csv" 2>/dev/null
  "$tp" -q "$work/dump.sql" "$work/kork.pftrace" > "$work/kork.csv" 2>/dev/null
  total=$(($(wc -l < "$work/native.csv") - 1))
  if diff <(sort "$work/native.csv") <(sort "$work/kork.csv") > "$work/diff.txt"; then
    echo "OK   $base: $total slices ns-exact (name, ts, dur)"
  else
    mm=$(grep -c '^<' "$work/diff.txt" || true)
    echo "FAIL $base: $mm of $total slices differ:"
    head -10 "$work/diff.txt"
    fail=1
  fi
done
exit $fail
