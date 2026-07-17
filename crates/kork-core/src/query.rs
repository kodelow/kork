use arrow::array::{Array, Float64Array, Int64Array, StringArray};
use arrow::datatypes::DataType;
use serde_json::Value;

use crate::model::Trace;

/// `meta` event-index sentinel for merged (sub-pixel aggregate) quads.
pub const MERGED: u32 = u32::MAX;

/// Quad output buffer, reused across queries to avoid reallocation.
/// `times`: [ts, dur] per quad. `meta`: [lane, depth, name_id_or_count, event_idx].
/// For merged quads event_idx is MERGED and the third slot is the merged count.
#[derive(Default)]
pub struct QuadOut {
    pub times: Vec<f64>,
    pub meta: Vec<u32>,
}

impl QuadOut {
    pub fn clear(&mut self) {
        self.times.clear();
        self.meta.clear();
    }

    pub fn len(&self) -> usize {
        self.meta.len() / 4
    }

    pub fn is_empty(&self) -> bool {
        self.meta.is_empty()
    }

    fn push(&mut self, ts: f64, dur: f64, lane: u32, depth: u16, third: u32, event: u32) {
        self.times.push(ts);
        self.times.push(dur);
        self.meta.push(lane);
        self.meta.push(depth as u32);
        self.meta.push(third);
        self.meta.push(event);
    }
}

/// Find the first index in a lane's range that can intersect [t_min, ..):
/// smallest i with cummax_end[i] >= t_min. cummax_end is nondecreasing within
/// a lane, so this also catches enclosing spans that start before the viewport.
fn lane_scan_start(trace: &Trace, lo: usize, hi: usize, t_min: f64) -> usize {
    let slice = &trace.cummax_end[lo..hi];
    lo + slice.partition_point(|&end| end < t_min)
}

/// Collect visible quads for [t_min, t_max]. Events shorter than `min_dur`
/// (typically one pixel of time) are merged per (lane, depth) into grey blocks;
/// a pending block flushes when the gap to the next small event exceeds min_dur.
pub fn query_visible(trace: &Trace, t_min: f64, t_max: f64, min_dur: f64, out: &mut QuadOut) {
    out.clear();
    // Pending merged block per depth: (start, end, count). Depths are small.
    let mut pending: Vec<Option<(f64, f64, u32)>> = Vec::new();

    for lane in &trace.lanes {
        let (lo, hi) = (lane.event_range.start as usize, lane.event_range.end as usize);
        pending.clear();
        pending.resize(lane.max_depth as usize + 1, None);

        let start = lane_scan_start(trace, lo, hi, t_min);
        for i in start..hi {
            let ts = trace.ts[i];
            if ts > t_max {
                break;
            }
            let dur = trace.dur[i];
            if ts + dur < t_min {
                continue;
            }
            let d = trace.depth[i] as usize;
            if dur >= min_dur {
                out.push(ts, dur, lane.id, trace.depth[i], trace.name_id[i], i as u32);
            } else {
                match &mut pending[d] {
                    Some((_, end, count)) if ts - *end <= min_dur => {
                        *end = (ts + dur).max(*end);
                        *count += 1;
                    }
                    slot => {
                        if let Some((s, e, c)) = slot.take() {
                            out.push(s, e - s, lane.id, d as u16, c, MERGED);
                        }
                        *slot = Some((ts, ts + dur, 1));
                    }
                }
            }
        }
        for (d, slot) in pending.iter_mut().enumerate() {
            if let Some((s, e, c)) = slot.take() {
                out.push(s, e - s, lane.id, d as u16, c, MERGED);
            }
        }
    }
}

/// Innermost real event in `lane` at depth `depth` containing time `t`.
pub fn hit_test(trace: &Trace, lane: u32, t: f64, depth: u16) -> Option<u32> {
    let meta = trace.lanes.get(lane as usize)?;
    let (lo, hi) = (meta.event_range.start as usize, meta.event_range.end as usize);
    let start = lane_scan_start(trace, lo, hi, t);
    for i in start..hi {
        if trace.ts[i] > t {
            break;
        }
        if trace.depth[i] == depth && t < trace.ts[i] + trace.dur[i] {
            return Some(i as u32);
        }
    }
    None
}

/// Case-insensitive substring search over step names; returns step indices
/// (already in execution order).
pub fn search_steps(trace: &Trace, needle: &str) -> Vec<u32> {
    if needle.is_empty() {
        return Vec::new();
    }
    let needle = needle.to_lowercase();
    let matching: Vec<bool> = trace
        .names
        .iter()
        .map(|n| n.to_lowercase().contains(&needle))
        .collect();
    (0..trace.steps.len() as u32)
        .filter(|&s| matching[trace.name_id[trace.steps.event[s as usize] as usize] as usize])
        .collect()
}

/// [p50, p95, p99, max] of step durations — used to pick the X-axis cap.
pub fn step_duration_stats(trace: &Trace) -> [f64; 4] {
    let mut durs: Vec<f64> = trace
        .steps
        .event
        .iter()
        .map(|&e| trace.dur[e as usize])
        .collect();
    if durs.is_empty() {
        return [0.0; 4];
    }
    durs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pick = |p: f64| durs[((durs.len() - 1) as f64 * p) as usize];
    [pick(0.50), pick(0.95), pick(0.99), durs[durs.len() - 1]]
}

/// Per-name aggregate over steps: [{name, count, total, mean, p95, wait}],
/// sorted by total duration descending. Powers the stats panel.
pub fn aggregate_steps(trace: &Trace) -> Value {
    use std::collections::HashMap;
    let mut groups: HashMap<u32, (Vec<f64>, f64)> = HashMap::new();
    for s in 0..trace.steps.len() {
        let e = trace.steps.event[s] as usize;
        let g = groups.entry(trace.name_id[e]).or_default();
        g.0.push(trace.dur[e]);
        g.1 += trace.steps.wait[s];
    }
    let mut rows: Vec<Value> = groups
        .into_iter()
        .map(|(name_id, (mut durs, wait))| {
            durs.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let total: f64 = durs.iter().sum();
            let p95 = durs[((durs.len() - 1) as f64 * 0.95) as usize];
            serde_json::json!({
                "name": trace.names.get(name_id),
                "count": durs.len(),
                "total": total,
                "mean": total / durs.len() as f64,
                "p95": p95,
                "wait": wait,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        b["total"]
            .as_f64()
            .partial_cmp(&a["total"].as_f64())
            .unwrap()
    });
    Value::Array(rows)
}

/// Case-insensitive substring search over event names; results sorted by ts.
pub fn search(trace: &Trace, needle: &str) -> Vec<u32> {
    if needle.is_empty() {
        return Vec::new();
    }
    let needle = needle.to_lowercase();
    let matching: Vec<bool> = trace
        .names
        .iter()
        .map(|n| n.to_lowercase().contains(&needle))
        .collect();
    let mut hits: Vec<u32> = (0..trace.num_spans() as u32)
        .filter(|&i| matching[trace.name_id[i as usize] as usize])
        .collect();
    hits.sort_by(|&a, &b| trace.ts[a as usize].partial_cmp(&trace.ts[b as usize]).unwrap());
    hits
}

/// All 29 columns of the event's original row as JSON; `*_json` columns are
/// re-parsed so the details panel gets structured values, not strings.
pub fn event_details(trace: &Trace, event: u32) -> Value {
    let row = trace.row[event as usize] as usize;
    let schema = trace.batch.schema();
    let mut map = serde_json::Map::new();

    for (field, col) in schema.fields().iter().zip(trace.batch.columns()) {
        let value = if col.is_null(row) {
            Value::Null
        } else {
            match field.data_type() {
                DataType::Utf8 => {
                    let s = col
                        .as_any()
                        .downcast_ref::<StringArray>()
                        .map(|a| a.value(row))
                        .unwrap_or("");
                    if field.name().ends_with("_json") {
                        serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.to_string()))
                    } else {
                        Value::String(s.to_string())
                    }
                }
                DataType::Float64 => col
                    .as_any()
                    .downcast_ref::<Float64Array>()
                    .map(|a| serde_json::json!(a.value(row)))
                    .unwrap_or(Value::Null),
                DataType::Int64 => col
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .map(|a| serde_json::json!(a.value(row)))
                    .unwrap_or(Value::Null),
                _ => Value::Null,
            }
        };
        map.insert(field.name().clone(), value);
    }
    Value::Object(map)
}
