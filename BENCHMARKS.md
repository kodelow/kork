# Ingestion benchmarks: kork vs Perfetto

Reproduce with `scripts/bench_ingestion.sh [target_mb]` (native paths) —
it generates the synthetic trace, builds kork in release mode, downloads
Perfetto's `trace_processor`, and measures each path 3× (wall time + peak
RSS via child `getrusage`, one process per measurement).

**Test input** (from `scripts/make_bench_trace.py`): the bundled
`sdpa_eager.json` tiled to size with realistic variety — 4 CPU threads ×
4 GPU streams overlapping in time, ~30 unique kernel-name templates
(varied tile sizes / stages), varied tensor shapes, globally increasing
`ProfilerStep#N`, jittered gaps, correlation/flow ids remapped per copy.

Numbers below: 151.9 MB / 425,378 events / 364,560 spans, medians, on a
single workstation (linux x86-64). Absolute values will differ on other
machines; the ratios are the point.

## Native

| path | wall | peak RSS |
|---|---|---|
| kork `convert` (JSON → model → Parquet) | **0.98 s** | **427 MB** |
| kork `perfetto` (JSON → model → .pftrace) | ~1.2 s | ~430 MB |
| trace_processor ← Kineto JSON | 1.38 s | 444 MB |
| trace_processor ← kork .pftrace | 0.50 s | 129 MB |

## Browser (same headless Chromium, file → interactive)

| | wall | renderer RSS |
|---|---|---|
| kork web viewer ← JSON | **1.42 s** | **637 MB** |
| Perfetto UI ← JSON | 3.61 s | 886 MB |

kork wasm in Node: `fromJson` 1.20 s (+532 MB); `fromParquet` **0.69 s**.

## Artifact sizes (same data)

| format | size | vs JSON |
|---|---|---|
| Kineto JSON | 151.9 MB | 1× |
| kork Parquet (ZSTD) | 5.3 MB | ~29× smaller |
| kork .pftrace | 44.9 MB | ~3.4× smaller |

## Takeaways

- **kork native beats trace_processor's JSON import** on speed (1.4×) at
  equal memory, since the streaming-parser rewrite (serde visitor straight
  into Arrow builders; before that rewrite kork was 2× slower and 3.4×
  heavier — the DOM was the entire cost).
- **In the browser, kork is ~2.5× faster to interactive and ~28% lighter**
  than Perfetto UI on the same JSON.
- **Preprocessing through kork is also Perfetto's own best path**: their
  trace_processor ingests kork's synthesized .pftrace ~3× faster and
  lighter than raw Kineto JSON, byte-faithful (see
  `scripts/check_perfetto_consistency.sh` — nanosecond-exact).
- **Convert once, load Parquet forever**: ~30× smaller files, fastest
  loads everywhere.

Historical data point (pre-streaming parser, same 150 MB input): kork
native 1.93 s / 1507 MB; kork web 2.26 s / 1455 MB — kept here as the
before/after record for the parser rewrite.

Caveats: synthetic input (real traces have more unique strings, which
affects both tools' interning similarly); renderer RSS is a whole-process
number measured identically for both UIs; browser timings were driven by
Playwright with 100 ms readiness polling.
