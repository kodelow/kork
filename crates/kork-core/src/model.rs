use std::collections::HashMap;
use std::ops::Range;

use anyhow::Result;
use arrow::compute::concat_batches;
use arrow::record_batch::RecordBatch;

use crate::schema::trace_schema;
use crate::tracks::build_trace;

#[derive(Default)]
pub struct StringTable {
    strings: Vec<String>,
    index: HashMap<String, u32>,
}

impl StringTable {
    pub fn intern(&mut self, s: &str) -> u32 {
        if let Some(&id) = self.index.get(s) {
            return id;
        }
        let id = self.strings.len() as u32;
        self.strings.push(s.to_string());
        self.index.insert(s.to_string(), id);
        id
    }

    pub fn get(&self, id: u32) -> &str {
        &self.strings[id as usize]
    }

    pub fn len(&self) -> usize {
        self.strings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.strings.iter().map(String::as_str)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LayoutMode {
    /// Lanes are threads/streams: CPU (pid, tid) first, then GPU (device, stream).
    ByTrack,
    /// One lane per unique event name, ordered by total duration descending.
    ByName,
}

#[derive(Clone, Debug)]
pub enum LaneKind {
    CpuThread { pid: String, tid: String },
    GpuStream { device: i64, stream: i64 },
    Name { name_id: u32 },
}

pub struct LaneMeta {
    pub id: u32,
    pub kind: LaneKind,
    pub label: String,
    pub max_depth: u16,
    /// Contiguous index range of this lane's events in the span SoA.
    pub event_range: Range<u32>,
    pub total_dur: f64,
}

/// Execution-step view: one entry per *leaf* span (nothing nested inside it),
/// globally ordered by start time. Parallel arrays indexed by step.
#[derive(Default)]
pub struct Steps {
    /// Span SoA index of this step's event.
    pub event: Vec<u32>,
    /// Wait before this step (µs): for kernels with a known launch, the
    /// launch-end → kernel-start queue delay; otherwise the gap since the
    /// latest end among earlier steps. Clamped to >= 0.
    pub wait: Vec<f64>,
    /// Correlation partner step (launch <-> kernel), or u32::MAX.
    pub partner: Vec<u32>,
    /// 0 = cpu op / other, 1 = cuda_runtime, 2 = gpu (kernel/memcpy/memset).
    pub kind: Vec<u8>,
    /// Name id of the enclosing top-level annotation (ProfilerStep#N, an
    /// NVTX/record_function range, a vLLM scheduler step, ...) or u32::MAX.
    /// GPU steps inherit the section of their launching runtime call.
    pub section: Vec<u32>,
}

impl Steps {
    pub fn len(&self) -> usize {
        self.event.len()
    }

    pub fn is_empty(&self) -> bool {
        self.event.is_empty()
    }
}

/// In-memory viewer model. Span arrays hold only `ph == "X"` events, grouped
/// by lane and sorted by ts within each lane. All timestamps are relative to
/// `t0` (viewer code must never put absolute-epoch µs into f32).
pub struct Trace {
    pub t0: f64,
    pub t_max: f64,
    pub names: StringTable,
    pub ts: Vec<f64>,
    pub dur: Vec<f64>,
    pub name_id: Vec<u32>,
    pub lane_id: Vec<u32>,
    pub depth: Vec<u16>,
    /// Original row in `batch` for each span (details panel lookups).
    pub row: Vec<u32>,
    /// Per-lane running max of (ts + dur); nondecreasing within a lane, so a
    /// range query can binary-search its start without missing enclosing spans.
    pub cummax_end: Vec<f64>,
    pub lanes: Vec<LaneMeta>,
    /// (launch event idx, kernel event idx) pairs joined on `correlation`.
    pub flows: Vec<(u32, u32)>,
    pub flows_by_event: HashMap<u32, Vec<u32>>,
    /// Execution-step list (built for ByTrack layout; empty in ByName mode).
    pub steps: Steps,
    pub batch: RecordBatch,
    pub mode: LayoutMode,
}

impl Trace {
    pub fn from_batches(batches: Vec<RecordBatch>) -> Result<Trace> {
        let batch = concat_batches(&trace_schema(), &batches)?;
        build_trace(batch, LayoutMode::ByTrack)
    }

    /// Rebuild lanes/depths for a different layout. Millisecond-scale even for
    /// large traces; the underlying RecordBatch is shared, not copied.
    pub fn set_layout_mode(&mut self, mode: LayoutMode) -> Result<()> {
        if mode != self.mode {
            *self = build_trace(self.batch.clone(), mode)?;
        }
        Ok(())
    }

    pub fn num_spans(&self) -> usize {
        self.ts.len()
    }
}
