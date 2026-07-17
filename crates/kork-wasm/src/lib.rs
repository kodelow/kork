use bytes::Bytes;
use js_sys::{Float64Array, Uint32Array};
use wasm_bindgen::prelude::*;

use kork_core::model::{LaneKind, LayoutMode, Trace};
use kork_core::query::{self, QuadOut};
use kork_core::view::{build_rows, RowView, SortMode};
use kork_core::{parse_kineto, parquet_io};

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
}

fn err(e: anyhow::Error) -> JsError {
    JsError::new(&format!("{e:#}"))
}

#[wasm_bindgen]
pub struct TraceHandle {
    trace: Trace,
    out: QuadOut,
    view: RowView,
}

#[wasm_bindgen]
impl TraceHandle {
    #[wasm_bindgen(js_name = fromJson)]
    pub fn from_json(bytes: &[u8], source: &str) -> Result<TraceHandle, JsError> {
        let batch = parse_kineto(bytes, source).map_err(err)?;
        let trace = Trace::from_batches(vec![batch]).map_err(err)?;
        let view = build_rows(&trace, SortMode::Sequence, false);
        Ok(TraceHandle { trace, out: QuadOut::default(), view })
    }

    #[wasm_bindgen(js_name = fromParquet)]
    pub fn from_parquet(bytes: Vec<u8>) -> Result<TraceHandle, JsError> {
        let batches = parquet_io::read_parquet(Bytes::from(bytes)).map_err(err)?;
        let trace = Trace::from_batches(batches).map_err(err)?;
        let view = build_rows(&trace, SortMode::Sequence, false);
        Ok(TraceHandle { trace, out: QuadOut::default(), view })
    }

    /// Absolute epoch offset (µs). All other times are relative to this.
    pub fn t0(&self) -> f64 {
        self.trace.t0
    }

    #[wasm_bindgen(js_name = timeSpan)]
    pub fn time_span(&self) -> f64 {
        self.trace.t_max
    }

    #[wasm_bindgen(js_name = spanCount)]
    pub fn span_count(&self) -> u32 {
        self.trace.num_spans() as u32
    }

    /// Lane metadata: [{id, label, kind, maxDepth, eventCount, totalDur}].
    #[wasm_bindgen(js_name = lanesJson)]
    pub fn lanes_json(&self) -> String {
        let lanes: Vec<serde_json::Value> = self
            .trace
            .lanes
            .iter()
            .map(|l| {
                let kind = match l.kind {
                    LaneKind::CpuThread { .. } => "cpu",
                    LaneKind::GpuStream { .. } => "gpu",
                    LaneKind::Name { .. } => "name",
                };
                serde_json::json!({
                    "id": l.id,
                    "label": l.label,
                    "kind": kind,
                    "maxDepth": l.max_depth,
                    "eventCount": l.event_range.end - l.event_range.start,
                    "totalDur": l.total_dur,
                })
            })
            .collect();
        serde_json::Value::Array(lanes).to_string()
    }

    /// Interned name table; index by the name_id slot of quadMeta.
    pub fn names(&self) -> Vec<String> {
        self.trace.names.iter().map(str::to_string).collect()
    }

    /// 0 = ByTrack, 1 = ByName. Lane ids and event indices change; the UI
    /// must refetch lanesJson and drop cached selections after this.
    #[wasm_bindgen(js_name = setLayoutMode)]
    pub fn set_layout_mode(&mut self, mode: u32) -> Result<(), JsError> {
        let mode = if mode == 1 { LayoutMode::ByName } else { LayoutMode::ByTrack };
        self.trace.set_layout_mode(mode).map_err(err)
    }

    /// Fill the internal quad buffer for [t_min, t_max]; returns quad count.
    /// Read the result via quadTimes()/quadMeta().
    pub fn query(&mut self, t_min: f64, t_max: f64, min_dur: f64) -> u32 {
        query::query_visible(&self.trace, t_min, t_max, min_dur, &mut self.out);
        self.out.len() as u32
    }

    /// [ts, dur] per quad (relative µs). Copied out of wasm memory.
    #[wasm_bindgen(js_name = quadTimes)]
    pub fn quad_times(&self) -> Float64Array {
        Float64Array::from(&self.out.times[..])
    }

    /// [lane, depth, nameIdOrCount, eventIdx] per quad; eventIdx 0xFFFFFFFF
    /// marks a merged block whose third slot is the merged event count.
    #[wasm_bindgen(js_name = quadMeta)]
    pub fn quad_meta(&self) -> Uint32Array {
        Uint32Array::from(&self.out.meta[..])
    }

    // ---- execution-step view ----

    #[wasm_bindgen(js_name = stepCount)]
    pub fn step_count(&self) -> u32 {
        self.trace.steps.len() as u32
    }

    /// [ts, dur, wait] per step for steps [start, start+count).
    #[wasm_bindgen(js_name = stepSliceTimes)]
    pub fn step_slice_times(&self, start: u32, count: u32) -> Float64Array {
        let steps = &self.trace.steps;
        let end = (start + count).min(steps.len() as u32);
        let mut out = Vec::with_capacity(((end.saturating_sub(start)) * 3) as usize);
        for s in start..end {
            let e = steps.event[s as usize] as usize;
            out.push(self.trace.ts[e]);
            out.push(self.trace.dur[e]);
            out.push(steps.wait[s as usize]);
        }
        Float64Array::from(&out[..])
    }

    /// [name_id, kind, event_idx, partner_step] per step; partner 0xFFFFFFFF = none.
    #[wasm_bindgen(js_name = stepSliceMeta)]
    pub fn step_slice_meta(&self, start: u32, count: u32) -> Uint32Array {
        let steps = &self.trace.steps;
        let end = (start + count).min(steps.len() as u32);
        let mut out = Vec::with_capacity(((end.saturating_sub(start)) * 4) as usize);
        for s in start..end {
            let e = steps.event[s as usize];
            out.push(self.trace.name_id[e as usize]);
            out.push(steps.kind[s as usize] as u32);
            out.push(e);
            out.push(steps.partner[s as usize]);
        }
        Uint32Array::from(&out[..])
    }

    // ---- display rows (sorting / grouping / sections) ----

    /// Rebuild display rows. sort: 0 sequence, 1 duration desc, 2 wait desc.
    #[wasm_bindgen(js_name = setView)]
    pub fn set_view(&mut self, sort: u32, group: bool) {
        self.view = build_rows(&self.trace, SortMode::from_u32(sort), group);
    }

    #[wasm_bindgen(js_name = rowCount)]
    pub fn row_count(&self) -> u32 {
        self.view.rows.len() as u32
    }

    /// [dur, wait] per row for rows [start, start+count).
    #[wasm_bindgen(js_name = rowSliceTimes)]
    pub fn row_slice_times(&self, start: u32, count: u32) -> Float64Array {
        let end = (start + count).min(self.view.rows.len() as u32);
        let mut out = Vec::with_capacity((end.saturating_sub(start) * 2) as usize);
        for r in &self.view.rows[start as usize..end as usize] {
            out.push(r.dur);
            out.push(r.wait);
        }
        Float64Array::from(&out[..])
    }

    /// [kind, name_id, cat_kind, count, step] per row; kind: 0 step, 1 group,
    /// 2 section header. step is 0xFFFFFFFF for section headers.
    #[wasm_bindgen(js_name = rowSliceMeta)]
    pub fn row_slice_meta(&self, start: u32, count: u32) -> Uint32Array {
        let end = (start + count).min(self.view.rows.len() as u32);
        let mut out = Vec::with_capacity((end.saturating_sub(start) * 5) as usize);
        for r in &self.view.rows[start as usize..end as usize] {
            out.push(r.kind);
            out.push(r.name_id);
            out.push(r.cat_kind);
            out.push(r.count);
            out.push(r.step);
        }
        Uint32Array::from(&out[..])
    }

    /// Display row of a step under the current view, or -1.
    #[wasm_bindgen(js_name = rowOfStep)]
    pub fn row_of_step(&self, step: u32) -> i32 {
        self.view
            .row_of_step
            .get(step as usize)
            .map(|&r| if r == u32::MAX { -1 } else { r as i32 })
            .unwrap_or(-1)
    }

    /// Display rows matching the needle under the current view, deduplicated.
    #[wasm_bindgen(js_name = searchRows)]
    pub fn search_rows(&self, needle: &str) -> Uint32Array {
        let mut rows: Vec<u32> = query::search_steps(&self.trace, needle)
            .into_iter()
            .filter_map(|s| {
                let r = self.view.row_of_step[s as usize];
                (r != u32::MAX).then_some(r)
            })
            .collect();
        rows.dedup();
        rows.sort();
        rows.dedup();
        Uint32Array::from(&rows[..])
    }

    /// Span event index of a step (for the details panel).
    #[wasm_bindgen(js_name = stepEvent)]
    pub fn step_event(&self, step: u32) -> i32 {
        self.trace
            .steps
            .event
            .get(step as usize)
            .map(|&e| e as i32)
            .unwrap_or(-1)
    }

    /// Display row of a step's correlation partner (launch <-> kernel), or -1.
    #[wasm_bindgen(js_name = partnerRow)]
    pub fn partner_row(&self, step: u32) -> i32 {
        let Some(&p) = self.trace.steps.partner.get(step as usize) else {
            return -1;
        };
        if p == u32::MAX {
            return -1;
        }
        self.row_of_step(p)
    }

    /// Synthesized Perfetto protobuf trace (.pftrace bytes) built from the
    /// kork model — for handing to ui.perfetto.dev as an alternative UI.
    #[wasm_bindgen(js_name = toPerfetto)]
    pub fn to_perfetto(&self) -> Vec<u8> {
        kork_core::perfetto::to_perfetto(&self.trace)
    }

    /// [p50, p95, p99, max] of step durations (for the auto X-axis cap).
    #[wasm_bindgen(js_name = stepStats)]
    pub fn step_stats(&self) -> Float64Array {
        Float64Array::from(&query::step_duration_stats(&self.trace)[..])
    }

    /// Step indices whose name contains the needle, in execution order.
    #[wasm_bindgen(js_name = searchSteps)]
    pub fn search_steps(&self, needle: &str) -> Uint32Array {
        Uint32Array::from(&query::search_steps(&self.trace, needle)[..])
    }

    /// Event index at (lane, t, depth), or -1.
    #[wasm_bindgen(js_name = hitTest)]
    pub fn hit_test(&self, lane: u32, t: f64, depth: u32) -> i32 {
        if depth > u16::MAX as u32 {
            return -1;
        }
        query::hit_test(&self.trace, lane, t, depth as u16)
            .map(|i| i as i32)
            .unwrap_or(-1)
    }

    /// All 29 columns of the event as a JSON object string.
    #[wasm_bindgen(js_name = eventDetailsJson)]
    pub fn event_details_json(&self, event: u32) -> String {
        query::event_details(&self.trace, event).to_string()
    }

    /// Event indices whose name contains the needle, sorted by ts.
    pub fn search(&self, needle: &str) -> Uint32Array {
        Uint32Array::from(&query::search(&self.trace, needle)[..])
    }

    /// [ts, dur, lane, depth] for one event (jump-to / selection geometry).
    #[wasm_bindgen(js_name = eventSummary)]
    pub fn event_summary(&self, event: u32) -> Float64Array {
        let i = event as usize;
        Float64Array::from(
            &[
                self.trace.ts[i],
                self.trace.dur[i],
                self.trace.lane_id[i] as f64,
                self.trace.depth[i] as f64,
            ][..],
        )
    }

    /// Flows touching this event, packed 8 floats per flow:
    /// [src_ts, src_dur, src_lane, src_depth, dst_ts, dst_dur, dst_lane, dst_depth].
    #[wasm_bindgen(js_name = flowsForEvent)]
    pub fn flows_for_event(&self, event: u32) -> Float64Array {
        let mut out: Vec<f64> = Vec::new();
        if let Some(flow_ids) = self.trace.flows_by_event.get(&event) {
            for &fi in flow_ids {
                let (src, dst) = self.trace.flows[fi as usize];
                self.pack_flow(src, dst, &mut out);
            }
        }
        Float64Array::from(&out[..])
    }

    /// Flows with either endpoint inside [t_min, t_max], same packing as
    /// flowsForEvent, capped at `cap` flows.
    #[wasm_bindgen(js_name = visibleFlows)]
    pub fn visible_flows(&self, t_min: f64, t_max: f64, cap: u32) -> Float64Array {
        let mut out: Vec<f64> = Vec::new();
        let inside = |i: u32| {
            let (ts, dur) = (self.trace.ts[i as usize], self.trace.dur[i as usize]);
            ts <= t_max && ts + dur >= t_min
        };
        for &(src, dst) in &self.trace.flows {
            if out.len() as u32 >= cap * 8 {
                break;
            }
            if inside(src) || inside(dst) {
                self.pack_flow(src, dst, &mut out);
            }
        }
        Float64Array::from(&out[..])
    }
}

impl TraceHandle {
    fn pack_flow(&self, src: u32, dst: u32, out: &mut Vec<f64>) {
        for &e in &[src, dst] {
            let i = e as usize;
            out.push(self.trace.ts[i]);
            out.push(self.trace.dur[i]);
            out.push(self.trace.lane_id[i] as f64);
            out.push(self.trace.depth[i] as f64);
        }
    }
}
