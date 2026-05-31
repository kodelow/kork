# kork

Convert PyTorch / Kineto JSON traces into Parquet and query them with SQL.

PyTorch's profiler writes Chrome-trace JSON that's great for the timeline UI but awkward for ad-hoc analysis. `kork` flattens those traces into one columnar table you can query with either DataFusion (built-in, pure Rust) or DuckDB (richer SQL dialect, requires the `duckdb` CLI).

## Build

```sh
cargo build --release
# binary: ./target/release/kork
```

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

- Whole file is loaded into memory. Fine for the ~MB traces seen here; would need streaming for GB-scale Kineto dumps.
- `ts` / `dur` are in **microseconds** even though the trace file declares `displayTimeUnit: "ms"` — that field controls the timeline UI, not the on-disk units.
- DataFusion 44 doesn't parse `agg() FILTER (WHERE …)` — use `CASE WHEN` or switch to `--engine duckdb`.
- Output uses ZSTD-compressed Parquet (~6× smaller than the source JSON in the examples).
