use std::collections::{BTreeMap, HashMap};

use anyhow::{anyhow, Result};
use arrow::array::{Array, Float64Array, Int64Array, StringArray};
use arrow::record_batch::RecordBatch;

use crate::model::{LaneKind, LaneMeta, LayoutMode, Steps, StringTable, Trace};

/// Two spans closer than this (µs) are treated as touching by the depth sweep.
const EPS: f64 = 0.001;

/// GPU-side categories that carry (device, stream) and belong in stream lanes.
const GPU_CATS: [&str; 3] = ["kernel", "gpu_memcpy", "gpu_memset"];

pub(crate) fn str_col<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a StringArray> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<StringArray>())
        .ok_or_else(|| anyhow!("column {name} missing or not Utf8"))
}

pub(crate) fn f64_col<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a Float64Array> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<Float64Array>())
        .ok_or_else(|| anyhow!("column {name} missing or not Float64"))
}

pub(crate) fn i64_col<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a Int64Array> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<Int64Array>())
        .ok_or_else(|| anyhow!("column {name} missing or not Int64"))
}

fn opt_str(col: &StringArray, row: usize) -> Option<&str> {
    if col.is_null(row) {
        None
    } else {
        Some(col.value(row))
    }
}

fn opt_i64(col: &Int64Array, row: usize) -> Option<i64> {
    if col.is_null(row) {
        None
    } else {
        Some(col.value(row))
    }
}

/// Lane grouping key. Variant order gives ByTrack lane order (CPU before GPU);
/// numeric pid/tid come first inside Cpu so threads sort numerically.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum LaneKey {
    Cpu(i64, i64, String, String),
    Gpu(i64, i64),
    Name(u32),
}

fn numeric(s: &str) -> i64 {
    s.parse::<i64>().unwrap_or(i64::MAX)
}

pub(crate) fn build_trace(batch: RecordBatch, mode: LayoutMode) -> Result<Trace> {
    let ph = str_col(&batch, "ph")?;
    let cat = str_col(&batch, "cat")?;
    let name = str_col(&batch, "name")?;
    let pid = str_col(&batch, "pid")?;
    let tid = str_col(&batch, "tid")?;
    let ts_col = f64_col(&batch, "ts")?;
    let dur_col = f64_col(&batch, "dur")?;
    let corr_col = i64_col(&batch, "correlation")?;
    let device_col = i64_col(&batch, "device")?;
    let stream_col = i64_col(&batch, "stream")?;

    let mut names = StringTable::default();

    // Collect spans (ph == "X") with their lane key.
    struct Span {
        row: u32,
        ts: f64,
        dur: f64,
        name_id: u32,
    }
    let mut spans: Vec<Span> = Vec::new();
    let mut span_keys: Vec<LaneKey> = Vec::new();
    let mut t0 = f64::INFINITY;

    for row in 0..batch.num_rows() {
        if ph.value(row) != "X" {
            continue;
        }
        let name_id = names.intern(name.value(row));
        let ts = ts_col.value(row);
        let dur = if dur_col.is_null(row) { 0.0 } else { dur_col.value(row) };
        t0 = t0.min(ts);

        let key = match mode {
            LayoutMode::ByName => LaneKey::Name(name_id),
            LayoutMode::ByTrack => {
                let c = opt_str(cat, row).unwrap_or("");
                let device = opt_i64(device_col, row);
                let stream = opt_i64(stream_col, row);
                if GPU_CATS.contains(&c) && device.is_some() && stream.is_some() {
                    LaneKey::Gpu(device.unwrap(), stream.unwrap())
                } else {
                    let p = opt_str(pid, row).unwrap_or("").to_string();
                    let t = opt_str(tid, row).unwrap_or("").to_string();
                    LaneKey::Cpu(numeric(&p), numeric(&t), p, t)
                }
            }
        };
        spans.push(Span { row: row as u32, ts, dur, name_id });
        span_keys.push(key);
    }

    if spans.is_empty() {
        return Err(anyhow!("trace contains no complete (ph == \"X\") events"));
    }

    // Group span indices per lane. BTreeMap gives ByTrack ordering for free.
    let mut groups: BTreeMap<LaneKey, Vec<u32>> = BTreeMap::new();
    for (i, key) in span_keys.iter().enumerate() {
        groups.entry(key.clone()).or_default().push(i as u32);
    }
    let mut ordered: Vec<(LaneKey, Vec<u32>)> = groups.into_iter().collect();
    if mode == LayoutMode::ByName {
        // Heaviest names first.
        let total = |idxs: &[u32]| idxs.iter().map(|&i| spans[i as usize].dur).sum::<f64>();
        ordered.sort_by(|a, b| total(&b.1).partial_cmp(&total(&a.1)).unwrap());
    }

    // Assemble the SoA lane by lane, running the depth sweep.
    let n = spans.len();
    let mut ts = Vec::with_capacity(n);
    let mut dur = Vec::with_capacity(n);
    let mut name_id = Vec::with_capacity(n);
    let mut lane_id = Vec::with_capacity(n);
    let mut depth = Vec::with_capacity(n);
    let mut row = Vec::with_capacity(n);
    let mut cummax_end = Vec::with_capacity(n);
    let mut lanes = Vec::with_capacity(ordered.len());
    let mut t_max = 0.0f64;
    let mut is_parent = vec![false; n];
    // Maps original batch row -> final SoA index, for the flow join below.
    let mut soa_of_row: HashMap<u32, u32> = HashMap::with_capacity(n);

    for (id, (key, mut idxs)) in ordered.into_iter().enumerate() {
        idxs.sort_by(|&a, &b| {
            let (sa, sb) = (&spans[a as usize], &spans[b as usize]);
            sa.ts
                .partial_cmp(&sb.ts)
                .unwrap()
                .then(sb.dur.partial_cmp(&sa.dur).unwrap())
        });

        let start = ts.len() as u32;
        let mut stack: Vec<(f64, u32)> = Vec::new(); // (end, soa idx)
        let mut max_depth = 0u16;
        let mut running_end = f64::NEG_INFINITY;
        let mut total_dur = 0.0f64;

        for &i in &idxs {
            let s = &spans[i as usize];
            let rel_ts = s.ts - t0;
            let end = rel_ts + s.dur;
            while let Some(&(top, _)) = stack.last() {
                if top <= rel_ts + EPS {
                    stack.pop();
                } else {
                    break;
                }
            }
            let d = stack.len() as u16;
            if let Some(&(_, parent)) = stack.last() {
                is_parent[parent as usize] = true;
            }
            stack.push((end, ts.len() as u32));
            max_depth = max_depth.max(d);
            running_end = running_end.max(end);
            t_max = t_max.max(end);
            total_dur += s.dur;

            soa_of_row.insert(s.row, ts.len() as u32);
            ts.push(rel_ts);
            dur.push(s.dur);
            name_id.push(s.name_id);
            lane_id.push(id as u32);
            depth.push(d);
            row.push(s.row);
            cummax_end.push(running_end);
        }

        let (kind, label) = match key {
            LaneKey::Cpu(_, _, p, t) => {
                let label = if p == t {
                    format!("thread {t}")
                } else {
                    format!("pid {p} · tid {t}")
                };
                (LaneKind::CpuThread { pid: p, tid: t }, label)
            }
            LaneKey::Gpu(device, stream) => (
                LaneKind::GpuStream { device, stream },
                format!("GPU {device} · stream {stream}"),
            ),
            LaneKey::Name(nid) => {
                (LaneKind::Name { name_id: nid }, names.get(nid).to_string())
            }
        };
        lanes.push(LaneMeta {
            id: id as u32,
            kind,
            label,
            max_depth,
            event_range: start..ts.len() as u32,
            total_dur,
        });
    }

    // Flow pairs: cuda_runtime launch -> kernel, joined on `correlation`.
    let mut launches: HashMap<i64, u32> = HashMap::new();
    let mut kernels: HashMap<i64, u32> = HashMap::new();
    for (&batch_row, &soa) in &soa_of_row {
        let r = batch_row as usize;
        let Some(c) = opt_i64(corr_col, r) else { continue };
        match opt_str(cat, r) {
            Some("cuda_runtime") => {
                launches.insert(c, soa);
            }
            Some(g) if GPU_CATS.contains(&g) => {
                kernels.insert(c, soa);
            }
            _ => {}
        }
    }
    let mut flows: Vec<(u32, u32)> = launches
        .iter()
        .filter_map(|(c, &src)| kernels.get(c).map(|&dst| (src, dst)))
        .collect();
    flows.sort();
    let mut flows_by_event: HashMap<u32, Vec<u32>> = HashMap::new();
    for (i, &(src, dst)) in flows.iter().enumerate() {
        flows_by_event.entry(src).or_default().push(i as u32);
        flows_by_event.entry(dst).or_default().push(i as u32);
    }

    // Execution-step list: leaf spans only, in start-time order. The
    // profiler's whole-trace annotation (cat "Trace") is not a step.
    let mut steps = Steps::default();
    if mode == LayoutMode::ByTrack {
        let mut order: Vec<u32> = (0..n as u32)
            .filter(|&i| !is_parent[i as usize])
            .filter(|&i| opt_str(cat, row[i as usize] as usize) != Some("Trace"))
            .collect();
        order.sort_by(|&a, &b| {
            let (a, b) = (a as usize, b as usize);
            ts[a]
                .partial_cmp(&ts[b])
                .unwrap()
                .then(dur[b].partial_cmp(&dur[a]).unwrap())
        });
        let step_of: HashMap<u32, u32> = order
            .iter()
            .enumerate()
            .map(|(s, &e)| (e, s as u32))
            .collect();

        // Per-lane list of top-level container spans (depth 0, has children),
        // in ts order: these are the section annotations steps fall under.
        let mut containers: HashMap<u32, Vec<u32>> = HashMap::new();
        for i in 0..n {
            if depth[i] == 0 && is_parent[i] {
                containers.entry(lane_id[i]).or_default().push(i as u32);
            }
        }
        let section_of = |e: usize| -> u32 {
            let Some(list) = containers.get(&lane_id[e]) else {
                return u32::MAX;
            };
            // Last container starting at or before the step; verify containment.
            let pos = list.partition_point(|&c| ts[c as usize] <= ts[e] + EPS);
            if pos == 0 {
                return u32::MAX;
            }
            let c = list[pos - 1] as usize;
            if ts[c] + dur[c] + EPS >= ts[e] + dur[e] {
                name_id[c]
            } else {
                u32::MAX
            }
        };

        let mut prev_end = f64::NEG_INFINITY;
        for &e in &order {
            let i = e as usize;
            let c = opt_str(cat, row[i] as usize).unwrap_or("");
            let kind: u8 = if GPU_CATS.contains(&c) {
                2
            } else if c == "cuda_runtime" {
                1
            } else {
                0
            };

            let mut partner = u32::MAX;
            let mut launch_end = None;
            if let Some(fids) = flows_by_event.get(&e) {
                if let Some(&fid) = fids.first() {
                    let (src, dst) = flows[fid as usize];
                    let other = if src == e { dst } else { src };
                    partner = step_of.get(&other).copied().unwrap_or(u32::MAX);
                    if dst == e {
                        launch_end = Some(ts[src as usize] + dur[src as usize]);
                    }
                }
            }
            // Queue delay for kernels; otherwise idle gap in the step sequence.
            let baseline = launch_end.unwrap_or(prev_end);
            let wait = (ts[i] - baseline).max(0.0);
            prev_end = prev_end.max(ts[i] + dur[i]);

            steps.event.push(e);
            steps.wait.push(if wait.is_finite() { wait } else { 0.0 });
            steps.partner.push(partner);
            steps.kind.push(kind);
            steps.section.push(section_of(i));
        }

        // GPU steps live in stream lanes with no annotations; inherit the
        // section of the launching runtime call.
        for s in 0..steps.len() {
            if steps.kind[s] == 2 && steps.section[s] == u32::MAX {
                let p = steps.partner[s];
                if p != u32::MAX {
                    steps.section[s] = steps.section[p as usize];
                }
            }
        }
    }

    Ok(Trace {
        t0,
        t_max,
        names,
        ts,
        dur,
        name_id,
        lane_id,
        depth,
        row,
        cummax_end,
        lanes,
        flows,
        flows_by_event,
        steps,
        batch,
        mode,
    })
}
