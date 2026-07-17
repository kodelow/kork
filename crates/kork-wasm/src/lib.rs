use bytes::Bytes;
use js_sys::{Float64Array, Int32Array, Uint32Array};
use wasm_bindgen::prelude::*;

use kork_core::model::Trace;
use kork_core::query;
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
    view: RowView,
}

#[wasm_bindgen]
impl TraceHandle {
    #[wasm_bindgen(js_name = fromJson)]
    pub fn from_json(bytes: &[u8], source: &str) -> Result<TraceHandle, JsError> {
        let batch = parse_kineto(bytes, source).map_err(err)?;
        let trace = Trace::from_batches(vec![batch]).map_err(err)?;
        let view = build_rows(&trace, SortMode::Sequence, false);
        Ok(TraceHandle { trace, view })
    }

    #[wasm_bindgen(js_name = fromParquet)]
    pub fn from_parquet(bytes: Vec<u8>) -> Result<TraceHandle, JsError> {
        let batches = parquet_io::read_parquet(Bytes::from(bytes)).map_err(err)?;
        let trace = Trace::from_batches(batches).map_err(err)?;
        let view = build_rows(&trace, SortMode::Sequence, false);
        Ok(TraceHandle { trace, view })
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

    /// Interned name table; index by the name_id slot of rowSliceMeta.
    pub fn names(&self) -> Vec<String> {
        self.trace.names.iter().map(str::to_string).collect()
    }

    // ---- execution-step view ----

    #[wasm_bindgen(js_name = stepCount)]
    pub fn step_count(&self) -> u32 {
        self.trace.steps.len() as u32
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

    /// Align this trace's steps with another trace's by name (A/B diff).
    /// Returns b_of_a: for each of self's steps, the matched step index in
    /// `other`, or -1. Compute the reverse map on the JS side if needed.
    #[wasm_bindgen(js_name = alignWith)]
    pub fn align_with(&self, other: &TraceHandle) -> Int32Array {
        let al = kork_core::align::align_steps(&self.trace, &other.trace);
        let mapped: Vec<i32> = al
            .b_of_a
            .iter()
            .map(|&b| if b == u32::MAX { -1 } else { b as i32 })
            .collect();
        Int32Array::from(&mapped[..])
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

    /// All 29 columns of the event as a JSON object string.
    #[wasm_bindgen(js_name = eventDetailsJson)]
    pub fn event_details_json(&self, event: u32) -> String {
        query::event_details(&self.trace, event).to_string()
    }

    /// Per-name aggregate over steps as JSON:
    /// [{name, count, total, mean, p95, wait}] sorted by total desc.
    #[wasm_bindgen(js_name = aggregateJson)]
    pub fn aggregate_json(&self) -> String {
        query::aggregate_steps(&self.trace).to_string()
    }

    /// The trace re-encoded as a kork Parquet file (ZSTD) — for saving the
    /// converted form straight from the browser.
    #[wasm_bindgen(js_name = toParquet)]
    pub fn to_parquet(&self) -> Result<Vec<u8>, JsError> {
        let mut buf = Vec::new();
        parquet_io::write_parquet(
            &mut buf,
            std::slice::from_ref(&self.trace.batch),
            parquet_io::default_compression(),
        )
        .map_err(err)?;
        Ok(buf)
    }
}
