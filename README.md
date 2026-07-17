# kork

Convert PyTorch / Kineto JSON traces into Parquet and query them with SQL — plus a browser-based trace viewer with a vertical timeline.

PyTorch's profiler writes Chrome-trace JSON that's great for the timeline UI but awkward for ad-hoc analysis. `kork` flattens those traces into one columnar table you can query with either DataFusion (built-in, pure Rust) or DuckDB (richer SQL dialect, requires the `duckdb` CLI).

The repo is a Cargo workspace:

- `crates/kork-core` — wasm-safe core: Kineto JSON parsing, Parquet read/write, the in-memory viewer model (lanes, depth nesting, LOD queries, correlation flows)
- `crates/kork` — the CLI (`kork convert` / `query` / `schema`)
- `crates/kork-wasm` — wasm-bindgen bindings over the core for the browser
- `web/` — the trace viewer (Vite + TypeScript + WebGL2)

## Build

```sh
cargo build --release
# binary: ./target/release/kork
```

## Web viewer

A dense, log-like trace viewer — not a timeline. **Y is the execution sequence**: one compact row per step (leaf CPU ops, CUDA runtime calls, GPU kernels, in start order; container spans like `ProfilerStep#N` are folded away). **X is that step's duration** on a capped scale: bars are left-aligned at 0 so durations compare directly; the cap defaults to a nice-rounded p95 of step durations, and any bar longer than the cap is "cut" with a comic-strip break mark (⌇) plus its true total time printed after it. A thin grey segment trailing each bar shows the wait: for kernels the launch→start queue delay (via the CUPTI correlation id), for everything else the idle gap since the previous step — so a kernel that sat 2 ms in the queue reads as `▬▬ 131 µs (+2.0 ms wait)` at a glance.

The view is shaped by three toolbar controls:

- **sort** — `sequence` (execution order, with **section bands** from the trace's container annotations: `ProfilerStep#N`, NVTX/`record_function` ranges, vLLM engine steps — GPU kernels inherit their launch's section), `duration` (heaviest first), or `wait` (longest queue delay first)
- **group repeats** — collapses consecutive same-name runs into one row (`aten::as_strided ×7  Σ 4.4 µs`)
- **x-cap** — the duration cap (also shift+wheel)

**A/B comparison**: drop a second trace (or `?trace=a.json&b=b.json`) to get two panes side by side sharing the same cap, sort, grouping, and row height — bars are directly comparable across panes. Scroll is independent; search highlights hits in both panes and navigates within the focused one.

**⇄ align** turns A/B into a real diff: step sequences are aligned by name (patience diff in the wasm core), scrolling either pane keeps matched steps level, rows that exist only in A get a red edge, only in B a green edge, and hovering a matched row shows the other trace's duration with the % delta — eager-vs-compile reads like a code review.

Also in the toolbar: **Σ stats** (per-name aggregate — count, total, mean, p95, total wait — click a row to search it) and **⬇ parquet** (download the focused trace as kork Parquet straight from the browser: ~30× smaller than the JSON and the fastest thing to reload).

## Perfetto as an alternative frontend

kork can act as the backend for [Perfetto UI](https://ui.perfetto.dev): `kork-core` synthesizes a Perfetto protobuf trace directly from its model (a hand-rolled TrackEvent encoder — no protobuf dependency, wasm-safe), so Perfetto renders exactly what kork parsed. This works for kork Parquet files Perfetto can't read, and includes kork's derived analysis as extra tracks: each GPU stream gets a **`… · queue (kork)`** track whose slices span launch→start (the CUPTI-correlation queue delay), and launch↔kernel pairs are linked as Perfetto flows.

- **From the web viewer**: the `⧉ perfetto` button opens ui.perfetto.dev in a new tab and hands over the focused pane's trace via the postMessage deep link.
- **From the CLI**: `kork perfetto trace.json -o out.pftrace` (also accepts kork Parquet; multiple inputs merge into one trace), then open the file in ui.perfetto.dev.

**Consistency**: `scripts/check_perfetto_consistency.sh trace.json` loads the same trace through kork's synthesizer and through Perfetto's native Chrome-JSON importer (using Perfetto's own `trace_processor`, downloaded on first run) and diffs every slice — (name, ts, dur) must match at nanosecond resolution. On the bundled examples: 188/188 and 110/110 slices exact. Known intentional deltas, excluded from the check: kork's extra `queue: …` slices, and depth attribution of GPU kernels (kork keeps kernels and `gpu_user_annotation` spans on separate tracks; the native import nests them on one thread).

```sh
# one-time setup
rustup target add wasm32-unknown-unknown
cargo install wasm-pack        # or the installer script from rustwasm.github.io/wasm-pack
cd web && pnpm install

# dev loop
pnpm build:wasm                # compiles crates/kork-wasm into web/src/wasm-pkg
pnpm dev                       # then open http://localhost:5173/?trace=sdpa_eager.json

# production bundle (release wasm, ~1.1 MB gzipped)
pnpm build:wasm:release && pnpm build   # output in web/dist
```

Load traces by drag-and-drop: either a raw Kineto/Chrome-trace `.json` (converted in-browser by the same Rust code as the CLI) or a kork-produced `.parquet` (ZSTD supported). In dev, files in `examples/` are served at `/`, so `?trace=<name>` autoloads them.

Controls: wheel / drag = scroll through steps · ctrl+wheel = row density · shift+wheel or the **x-cap** field = change the duration cap · hover = tooltip (duration + wait) · click = details panel (shapes, dtypes, launch geometry, full args); selecting a kernel or launch draws a connector in the gutter to its correlation partner · search box = highlight + jump between hits, with a hit minimap along the right edge.

## Usage

```sh
# 1. Convert one or more trace JSONs into a single Parquet file
kork convert examples/sdpa_eager.json examples/sdpa_compile.json -o traces.parquet

# 2. Query it. Table name is `events`.
kork query traces.parquet "SELECT name, dur FROM events WHERE cat='kernel' ORDER BY dur DESC LIMIT 5"

# 3. Same query, DuckDB engine
kork query --engine duckdb traces.parquet "SELECT name, dur FROM events WHERE cat='kernel' ORDER BY dur DESC LIMIT 5"

# Print the table schema
kork schema
```

## Schema

One row per trace event. Common Chrome-trace fields are first-class columns; the most-queried `args` keys are flattened; the full `args` object is kept in `args_json` for everything else.

| Column | Type | Notes |
|---|---|---|
| `ph` | Utf8 | Chrome phase: `X` (complete), `s`/`f` (flow), `M` (metadata), `i` (instant) |
| `cat` | Utf8 | `cpu_op`, `kernel`, `cuda_runtime`, `ac2g`, `user_annotation`, `gpu_user_annotation`, `Trace` |
| `name` | Utf8 | Op / kernel / annotation name |
| `pid`, `tid` | Utf8 | Process / thread id (stringified — PyTorch uses both ints and strings like `"Spans"`) |
| `ts` | f64 | Microseconds since `baseTimeNanoseconds` |
| `dur` | f64 | Microseconds (X events only) |
| `flow_id` | i64 | Top-level `id` on `s`/`f` flow events |
| `external_id` | i64 | PyTorch dispatcher correlation across CPU ops |
| `correlation` | i64 | CUPTI correlation id — **joins `cuda_runtime` launches to `kernel` rows** |
| `device`, `stream` | i64 | GPU device / stream |
| `registers_per_thread`, `shared_memory` | i64 | Per-kernel resource use |
| `blocks_per_sm`, `warps_per_sm`, `est_occupancy_pct` | f64 | Occupancy stats |
| `grid_x/y/z`, `block_x/y/z` | i64 | Launch geometry |
| `cbid` | i64 | CUPTI callback id (on `cuda_runtime` rows) |
| `input_dims_json`, `input_strides_json`, `input_types_json`, `concrete_inputs_json` | Utf8 | Shape/dtype metadata as raw JSON strings (variable nesting) |
| `args_json` | Utf8 | Full original `args` object |
| `source_file` | Utf8 | Provenance — input filename |

Run `kork schema` for the live list.

## Engines

| | `--engine datafusion` (default) | `--engine duckdb` |
|---|---|---|
| Cold start | ~30 ms | ~50 ms (CLI spawn) |
| Dependency | None | Needs `duckdb` on `$PATH` (`brew install duckdb`) |
| `FILTER (WHERE …)` aggregates | ❌ parser rejects | ✅ |
| `QUALIFY`, `ASOF JOIN`, `PIVOT` | ❌ | ✅ |
| `json_extract` on the `*_json` columns | clunky | trivial |
| Tiny in-process | ✅ | spawns CLI |

Default to DataFusion. Reach for DuckDB when you need richer SQL or want to crack open the JSON-string columns.

## Example queries

**Eager-vs-compile rollup**

```sql
-- DataFusion (no FILTER clause):
SELECT
  source_file,
  SUM(CASE WHEN cat='cpu_op' THEN 1 ELSE 0 END)      AS cpu_ops,
  ROUND(SUM(CASE WHEN cat='cpu_op' THEN dur END), 1) AS cpu_us,
  ROUND(SUM(CASE WHEN cat='kernel' THEN dur END), 1) AS gpu_us
FROM events
GROUP BY source_file
ORDER BY source_file;
```

```sql
-- DuckDB (cleaner):
SELECT
  source_file,
  COUNT(*)         FILTER (WHERE cat='cpu_op') AS cpu_ops,
  ROUND(SUM(dur)   FILTER (WHERE cat='cpu_op'), 1) AS cpu_us,
  ROUND(SUM(dur)   FILTER (WHERE cat='kernel'), 1) AS gpu_us
FROM events
GROUP BY source_file
ORDER BY source_file;
```

**CPU launch → GPU kernel via correlation id**

```sql
SELECT
  launch.source_file,
  k.name                AS kernel,
  ROUND(k.dur, 1)       AS kernel_us,
  ROUND(k.ts - launch.ts, 1) AS launch_to_start_us
FROM events launch
JOIN events k
  ON launch.source_file = k.source_file
 AND launch.correlation = k.correlation
WHERE launch.cat = 'cuda_runtime'
  AND launch.name = 'cudaLaunchKernel'
  AND k.cat = 'kernel'
ORDER BY launch.source_file, launch.ts;
```

**Per-kernel launch geometry**

```sql
SELECT name, registers_per_thread, shared_memory,
       grid_x, grid_y, grid_z, block_x, block_y, block_z,
       ROUND(AVG(dur), 1) AS avg_us
FROM events
WHERE cat = 'kernel'
GROUP BY name, registers_per_thread, shared_memory,
         grid_x, grid_y, grid_z, block_x, block_y, block_z
ORDER BY avg_us DESC;
```

**Tensor shapes of SDPA calls (DuckDB only — uses `json_extract`)**

```sql
SELECT
  source_file,
  name,
  json_extract(input_dims_json,  '$[0]') AS first_input_dims,
  json_extract(input_types_json, '$[0]') AS first_input_dtype,
  ROUND(dur, 1) AS dur_us
FROM events
WHERE name IN ('aten::_scaled_dot_product_flash_attention',
               'aten::_flash_attention_forward')
ORDER BY source_file, ts;
```

## Notes & limitations

- Parsing streams `traceEvents` directly into Arrow builders (no JSON DOM); peak memory is roughly input size + the columnar output (~3× input), for both the CLI and the wasm viewer. On a 150 MB trace: ~1 s / ~430 MB natively.
- `ts` / `dur` are in **microseconds** even though the trace file declares `displayTimeUnit: "ms"` — that field controls the timeline UI, not the on-disk units.
- DataFusion 44 doesn't parse `agg() FILTER (WHERE …)` — use `CASE WHEN` or switch to `--engine duckdb`.
- Output uses ZSTD-compressed Parquet (~6× smaller than the source JSON in the examples).
- The web viewer holds the trace in wasm memory at ~3.5× the JSON size (streaming parse + columnar model). 150 MB traces load in ~1.4 s in-browser; for repeated sessions with big traces, convert to Parquet once — ~30× smaller files and ~2× faster loads.
- If the wasm build ever fails on the ZSTD C code, build `kork-core` with `--no-default-features` for wasm (Parquet falls back to SNAPPY for newly written files).
