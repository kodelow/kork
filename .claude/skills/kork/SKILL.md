---
name: kork
description: Use when the user wants to analyze a PyTorch / Kineto JSON trace file — e.g. compare eager vs torch.compile, find slow kernels, inspect launch overhead, correlate CPU dispatch with GPU kernels, or get tensor shapes for specific aten ops. `kork` converts traces to Parquet once, then runs SQL over the `events` table via DataFusion (default) or DuckDB.
---

# kork — PyTorch trace SQL

`kork` is a CLI in this repo (`./target/release/kork`, build with `cargo build --release`). It turns PyTorch Profiler / Kineto JSON traces into a single columnar table and lets you query them with SQL.

## When to invoke

Reach for `kork` whenever the user asks anything that would otherwise mean grepping or hand-parsing a `.json` trace from `torch.profiler`:

- "Why is iteration N slow?"
- "Compare eager and compile traces"
- "Which kernel dominates?"
- "What's the launch overhead?"
- "What shapes did aten::matmul see?"
- "How long did each `cudaLaunchKernel → kernel` round trip take?"

## Three subcommands

```sh
kork convert <inputs...> -o <output.parquet>   # JSON → Parquet
kork query   <parquet> "<sql>" [--engine ...]  # run SQL over the `events` table
kork schema                                    # print column list
```

You can pass multiple JSON files to `convert`; rows get tagged with `source_file` so you can compare traces in one query.

## Choosing an engine

`--engine datafusion` (default, pure Rust, no extra deps) vs `--engine duckdb` (shells out to the `duckdb` CLI, must be on `$PATH`).

Use **DuckDB** when:
- the query uses `FILTER (WHERE …)`, `QUALIFY`, `ASOF JOIN`, `PIVOT`, or list/struct ops
- you need `json_extract` on the `*_json` columns (e.g. peel apart `input_dims_json`)
- the user explicitly asks for it

Otherwise default to **DataFusion** — it's in-process and faster to start.

**Gotcha:** DataFusion 44's SQL parser rejects `agg() FILTER (WHERE …)` with `ParserError("Expected end of statement, found: (")`. Rewrite as `SUM(CASE WHEN cond THEN x END)` or switch to `--engine duckdb`.

## The `events` table

One row per trace event. Most-useful columns:

| Column | Meaning |
|---|---|
| `ph` | Chrome phase: `X` complete, `s`/`f` flow, `M` metadata, `i` instant |
| `cat` | `cpu_op` / `kernel` / `cuda_runtime` / `ac2g` / `user_annotation` / `gpu_user_annotation` / `Trace` |
| `name` | Op or kernel name (e.g. `aten::matmul`, `ampere_bf16_s16816gemm…`) |
| `ts`, `dur` | Microseconds. `dur` is null for non-`X` events |
| `correlation` | **Joins `cuda_runtime` launches to `kernel` rows** (same id) |
| `external_id` | PyTorch dispatcher correlation across CPU ops |
| `registers_per_thread`, `shared_memory`, `blocks_per_sm`, `warps_per_sm`, `est_occupancy_pct` | Kernel resource use |
| `grid_x/y/z`, `block_x/y/z` | Launch geometry |
| `cbid` | CUPTI callback id on `cuda_runtime` rows |
| `input_dims_json`, `input_strides_json`, `input_types_json`, `concrete_inputs_json` | Per-op tensor metadata as raw JSON strings — use `json_extract` (DuckDB) to peel apart |
| `args_json` | Full original `args` object as a catch-all |
| `source_file` | Which input file the row came from |

Run `kork schema` for the live list. `ts`/`dur` are in **microseconds** even though the file declares `displayTimeUnit: "ms"`.

## Recipe queries

Use these as starting points — adapt names and predicates to the actual question.

### Per-trace overview

```sql
SELECT
  source_file, cat, COUNT(*) AS n,
  ROUND(SUM(dur), 1) AS total_us
FROM events
GROUP BY source_file, cat
ORDER BY source_file, total_us DESC NULLS LAST;
```

### Top kernels by GPU time

```sql
SELECT name,
       COUNT(*)               AS launches,
       ROUND(SUM(dur), 1)     AS total_us,
       ROUND(AVG(dur), 1)     AS avg_us,
       registers_per_thread, shared_memory,
       grid_x, grid_y, grid_z, block_x, block_y, block_z
FROM events
WHERE cat = 'kernel'
GROUP BY name, registers_per_thread, shared_memory,
         grid_x, grid_y, grid_z, block_x, block_y, block_z
ORDER BY total_us DESC;
```

### CPU launch → GPU kernel correlation (launch overhead)

```sql
SELECT
  launch.source_file,
  k.name                          AS kernel,
  ROUND(launch.dur, 1)            AS launch_us,
  ROUND(k.dur, 1)                 AS kernel_us,
  ROUND(k.ts - launch.ts, 1)      AS launch_to_start_us
FROM events launch
JOIN events k
  ON launch.source_file = k.source_file
 AND launch.correlation = k.correlation
WHERE launch.cat = 'cuda_runtime'
  AND launch.name = 'cudaLaunchKernel'
  AND k.cat = 'kernel'
ORDER BY launch.source_file, launch.ts;
```

### Eager vs compile rollup (use only when ≥2 sources loaded)

```sql
-- DataFusion form (portable):
SELECT
  source_file,
  SUM(CASE WHEN cat='cpu_op' THEN 1 ELSE 0 END)      AS cpu_ops,
  ROUND(SUM(CASE WHEN cat='cpu_op' THEN dur END), 1) AS cpu_us,
  ROUND(SUM(CASE WHEN cat='kernel' THEN dur END), 1) AS gpu_us
FROM events
GROUP BY source_file
ORDER BY source_file;
```

### Tensor shapes for a specific op (DuckDB)

```sql
SELECT name,
       json_extract(input_dims_json,  '$[0]') AS in0_dims,
       json_extract(input_dims_json,  '$[1]') AS in1_dims,
       json_extract(input_types_json, '$[0]') AS in0_dtype,
       ROUND(dur, 1) AS dur_us
FROM events
WHERE name = 'aten::matmul'
ORDER BY ts;
```

### Per-iteration breakdown via `ProfilerStep#N` annotation

```sql
WITH steps AS (
  SELECT source_file, name AS step, ts AS step_start, ts + dur AS step_end
  FROM events
  WHERE cat = 'user_annotation' AND name LIKE 'ProfilerStep#%'
)
SELECT s.source_file, s.step,
       SUM(CASE WHEN e.cat='kernel' THEN e.dur END) AS gpu_us,
       SUM(CASE WHEN e.cat='cpu_op' THEN e.dur END) AS cpu_us
FROM steps s
JOIN events e
  ON e.source_file = s.source_file
 AND e.ts >= s.step_start AND e.ts < s.step_end
GROUP BY s.source_file, s.step
ORDER BY s.source_file, s.step;
```

## Workflow tips

- Convert once, query many times. Don't re-run `convert` between queries unless the JSON changed.
- Load multiple traces into the same Parquet so you can `GROUP BY source_file` to compare runs.
- If a query errors with `ParserError("Expected end of statement, found: (")`, you used `FILTER (WHERE …)` — rewrite with `CASE WHEN` or pass `--engine duckdb`.
- For one-off exploration without `kork query`, the Parquet file works directly with any tool: `duckdb -c "SELECT … FROM 'traces.parquet'"`, `pyarrow.parquet.read_table(...)`, etc.
