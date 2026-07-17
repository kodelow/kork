//! Synthesize a Perfetto protobuf trace from the kork model, so Perfetto UI
//! can act as an alternative frontend on top of kork's parsing layer.
//!
//! Only the tiny TrackEvent subset of the Perfetto schema is needed, so the
//! wire format is written by hand (varint + length-delimited fields) instead
//! of pulling in a protobuf dependency — this must stay wasm-friendly.
//!
//! Emitted per lane: a named track with nested BEGIN/END slices. Kernel/launch
//! pairs share a `flow_id` (the CUPTI correlation id) so Perfetto draws the
//! arrows. kork's derived queue delay is materialized as explicit slices on a
//! per-stream "queue" track — data Perfetto cannot compute from raw Kineto.

use arrow::array::Array;

use crate::model::{LaneKind, Trace};
use crate::tracks::{i64_col, str_col};

// -- protobuf wire helpers ---------------------------------------------------

struct Pb {
    buf: Vec<u8>,
}

impl Pb {
    fn new() -> Pb {
        Pb { buf: Vec::new() }
    }

    fn varint(&mut self, mut v: u64) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.buf.push(b);
                break;
            }
            self.buf.push(b | 0x80);
        }
    }

    fn tag(&mut self, field: u32, wire: u32) {
        self.varint(((field << 3) | wire) as u64);
    }

    fn uint(&mut self, field: u32, v: u64) {
        self.tag(field, 0);
        self.varint(v);
    }

    fn fixed64(&mut self, field: u32, v: u64) {
        self.tag(field, 1);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn string(&mut self, field: u32, s: &str) {
        self.tag(field, 2);
        self.varint(s.len() as u64);
        self.buf.extend_from_slice(s.as_bytes());
    }

    fn nested(&mut self, field: u32, inner: Pb) {
        self.tag(field, 2);
        self.varint(inner.buf.len() as u64);
        self.buf.extend_from_slice(&inner.buf);
    }
}

// Field numbers from perfetto.protos (trace_packet.proto, track_event.proto,
// track_descriptor.proto, debug_annotation.proto).
mod field {
    // TracePacket
    pub const PKT_TIMESTAMP: u32 = 8;
    pub const PKT_SEQUENCE_ID: u32 = 10;
    pub const PKT_TRACK_EVENT: u32 = 11;
    pub const PKT_TRACK_DESCRIPTOR: u32 = 60;
    // TrackDescriptor
    pub const TRACK_UUID: u32 = 1;
    pub const TRACK_NAME: u32 = 2;
    pub const TRACK_PARENT_UUID: u32 = 5;
    // TrackEvent
    pub const EV_DEBUG_ANNOTATIONS: u32 = 4;
    pub const EV_TYPE: u32 = 9;
    pub const EV_TRACK_UUID: u32 = 11;
    pub const EV_NAME: u32 = 23;
    pub const EV_FLOW_IDS: u32 = 47; // fixed64
    // DebugAnnotation
    pub const ANN_INT: u32 = 4;
    pub const ANN_STRING: u32 = 6;
    pub const ANN_NAME: u32 = 10;
    // TrackEvent.Type
    pub const TYPE_SLICE_BEGIN: u64 = 1;
    pub const TYPE_SLICE_END: u64 = 2;
    pub const TYPE_INSTANT: u64 = 3;
}

const SEQUENCE_ID: u64 = 0x2a;

fn packet(inner_field: u32, inner: Pb, ts_ns: Option<u64>) -> Vec<u8> {
    let mut p = Pb::new();
    if let Some(ts) = ts_ns {
        p.uint(field::PKT_TIMESTAMP, ts);
    }
    p.nested(inner_field, inner);
    p.uint(field::PKT_SEQUENCE_ID, SEQUENCE_ID);
    let mut top = Pb::new();
    top.nested(1, p); // Trace.packet
    top.buf
}

fn track_descriptor(uuid: u64, name: &str, parent: Option<u64>) -> Vec<u8> {
    let mut d = Pb::new();
    d.uint(field::TRACK_UUID, uuid);
    d.string(field::TRACK_NAME, name);
    if let Some(p) = parent {
        d.uint(field::TRACK_PARENT_UUID, p);
    }
    packet(field::PKT_TRACK_DESCRIPTOR, d, None)
}

struct Annotation<'a> {
    name: &'a str,
    int: Option<i64>,
    string: Option<&'a str>,
}

fn slice_event(
    kind: u64,
    track: u64,
    name: Option<&str>,
    flow: Option<u64>,
    annotations: &[Annotation<'_>],
) -> Pb {
    let mut ev = Pb::new();
    ev.uint(field::EV_TYPE, kind);
    ev.uint(field::EV_TRACK_UUID, track);
    if let Some(n) = name {
        ev.string(field::EV_NAME, n);
    }
    if let Some(f) = flow {
        ev.fixed64(field::EV_FLOW_IDS, f);
    }
    for a in annotations {
        let mut ann = Pb::new();
        ann.string(field::ANN_NAME, a.name);
        if let Some(v) = a.int {
            ann.uint(field::ANN_INT, v as u64);
        }
        if let Some(s) = a.string {
            ann.string(field::ANN_STRING, s);
        }
        ev.nested(field::EV_DEBUG_ANNOTATIONS, ann);
    }
    ev
}

// -- synthesis ---------------------------------------------------------------

const QUEUE_TRACK_BASE: u64 = 1_000_000;
const GROUP_CPU: u64 = 2_000_001;
const GROUP_GPU: u64 = 2_000_002;
const MARKER_TRACK: u64 = 3_000_000;

// Match Perfetto's own JSON importer arithmetic (round, not truncate) so both
// ingestion paths produce bit-identical timestamps.
fn ns(trace: &Trace, rel_us: f64) -> u64 {
    ((trace.t0 + rel_us) * 1000.0).round() as u64
}

fn dur_ns(us: f64) -> u64 {
    (us * 1000.0).round() as u64
}

/// Serialize the trace as a Perfetto protobuf (.pftrace) byte stream.
pub fn to_perfetto(trace: &Trace) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    // Timestamped packets, collected then sorted: trace_processor's sorting
    // window is not guaranteed to absorb our per-lane emission order.
    let mut events: Vec<(u64, u8, Vec<u8>)> = Vec::new(); // (ts, order, packet)

    let cat = str_col(&trace.batch, "cat").ok();
    let corr = i64_col(&trace.batch, "correlation").ok();
    let dims = str_col(&trace.batch, "input_dims_json").ok();

    out.extend(track_descriptor(GROUP_CPU, "CPU (kork)", None));
    out.extend(track_descriptor(GROUP_GPU, "GPU (kork)", None));

    for lane in &trace.lanes {
        let uuid = lane.id as u64 + 1;
        let parent = match lane.kind {
            LaneKind::GpuStream { .. } => GROUP_GPU,
            _ => GROUP_CPU,
        };
        out.extend(track_descriptor(uuid, &lane.label, Some(parent)));
        if let LaneKind::GpuStream { .. } = lane.kind {
            out.extend(track_descriptor(
                QUEUE_TRACK_BASE + uuid,
                &format!("{} · queue (kork)", lane.label),
                Some(parent),
            ));
        }

        let (lo, hi) = (lane.event_range.start as usize, lane.event_range.end as usize);
        for i in lo..hi {
            let row = trace.row[i] as usize;
            let name = trace.names.get(trace.name_id[i]);
            let correlation = corr
                .and_then(|c| (!c.is_null(row)).then(|| c.value(row) as u64));

            let mut annotations: Vec<Annotation<'_>> = Vec::new();
            if let Some(c) = correlation {
                annotations.push(Annotation { name: "correlation", int: Some(c as i64), string: None });
            }
            if let Some(cats) = cat {
                if !cats.is_null(row) {
                    annotations.push(Annotation { name: "cat", int: None, string: Some(cats.value(row)) });
                }
            }
            if let Some(d) = dims {
                if !d.is_null(row) {
                    annotations.push(Annotation { name: "input_dims", int: None, string: Some(d.value(row)) });
                }
            }

            let begin = slice_event(
                field::TYPE_SLICE_BEGIN,
                uuid,
                Some(name),
                correlation,
                &annotations,
            );
            let begin_ts = ns(trace, trace.ts[i]);
            events.push((begin_ts, 1, packet(field::PKT_TRACK_EVENT, begin, Some(begin_ts))));
            let end = slice_event(field::TYPE_SLICE_END, uuid, None, None, &[]);
            let end_ts = begin_ts + dur_ns(trace.dur[i]);
            events.push((end_ts, 0, packet(field::PKT_TRACK_EVENT, end, Some(end_ts))));
        }
    }

    // Derived queue-delay slices: launch end -> kernel start, on the stream's
    // queue track, linked into the same correlation flow.
    let steps = &trace.steps;
    for s in 0..steps.len() {
        if steps.kind[s] != 2 || steps.wait[s] <= 0.0 || steps.partner[s] == u32::MAX {
            continue;
        }
        let e = steps.event[s] as usize;
        let lane_uuid = trace.lane_id[e] as u64 + 1;
        let name = format!("queue: {}", trace.names.get(trace.name_id[e]));
        let row = trace.row[e] as usize;
        let correlation = corr.and_then(|c| (!c.is_null(row)).then(|| c.value(row) as u64));
        let start = ns(trace, trace.ts[e] - steps.wait[s]);
        let stop = ns(trace, trace.ts[e]);
        let begin = slice_event(
            field::TYPE_SLICE_BEGIN,
            QUEUE_TRACK_BASE + lane_uuid,
            Some(&name),
            correlation,
            &[],
        );
        events.push((start, 1, packet(field::PKT_TRACK_EVENT, begin, Some(start))));
        let end = slice_event(field::TYPE_SLICE_END, QUEUE_TRACK_BASE + lane_uuid, None, None, &[]);
        events.push((stop, 0, packet(field::PKT_TRACK_EVENT, end, Some(stop))));
    }

    // Instant markers (ph == "i": profiler iteration/window markers). These
    // never enter the span model, but Perfetto should still show them.
    if let (Ok(ph), Ok(names), Ok(ts_col)) = (
        str_col(&trace.batch, "ph"),
        str_col(&trace.batch, "name"),
        crate::tracks::f64_col(&trace.batch, "ts"),
    ) {
        let mut have_track = false;
        for row in 0..trace.batch.num_rows() {
            if ph.value(row) != "i" {
                continue;
            }
            if !have_track {
                out.extend(track_descriptor(MARKER_TRACK, "markers (kork)", None));
                have_track = true;
            }
            let ev = slice_event(
                field::TYPE_INSTANT,
                MARKER_TRACK,
                Some(names.value(row)),
                None,
                &[],
            );
            let ts = (ts_col.value(row) * 1000.0).round() as u64;
            events.push((ts, 1, packet(field::PKT_TRACK_EVENT, ev, Some(ts))));
        }
    }

    // Time order; END (order 0) before BEGIN at equal timestamps so sibling
    // slices close before the next one opens.
    events.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    for (_, _, packet) in events {
        out.extend(packet);
    }
    out
}
