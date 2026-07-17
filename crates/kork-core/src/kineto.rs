//! Streaming Kineto / Chrome-trace JSON parser.
//!
//! Events are deserialized one at a time by a serde visitor and appended
//! directly to Arrow builders — the file is never materialized as a
//! `serde_json::Value` DOM. `args` objects are captured as `RawValue`
//! slices borrowing the input buffer, so `args_json` and the `*_json`
//! shape columns carry the original JSON text zero-copy.
//!
//! Peak memory is roughly input bytes + builders, instead of the ~10x
//! input-size blowup of the previous DOM-based implementation.

use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use arrow::array::{ArrayRef, Float64Builder, Int64Builder, StringBuilder};
use arrow::record_batch::RecordBatch;
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use serde_json::Number;

use crate::schema::trace_schema;

/// A JSON scalar with lenient typing: any shape deserializes successfully,
/// and the accessors reproduce the old `json_as_*` coercion rules (numbers
/// cast across int/float, strings never coerce to numbers, containers are
/// ignored). Kineto files mix types freely (pid can be 2653372 or "Spans").
#[derive(Deserialize)]
#[serde(untagged)]
enum Scalar {
    Num(Number),
    Str(String),
    Bool(bool),
    Other(IgnoredAny),
}

impl Scalar {
    fn as_i64(&self) -> Option<i64> {
        match self {
            Scalar::Num(n) => n
                .as_i64()
                .or_else(|| n.as_u64().map(|u| u as i64))
                .or_else(|| n.as_f64().map(|f| f as i64)),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Scalar::Num(n) => n
                .as_f64()
                .or_else(|| n.as_i64().map(|i| i as f64))
                .or_else(|| n.as_u64().map(|u| u as f64)),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Scalar::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Stringify like the old `json_as_string`: strings verbatim, numbers
    /// and bools via to_string, anything else -> None.
    fn to_text(&self) -> Option<String> {
        match self {
            Scalar::Str(s) => Some(s.clone()),
            Scalar::Num(n) => Some(n.to_string()),
            Scalar::Bool(b) => Some(b.to_string()),
            Scalar::Other(_) => None,
        }
    }
}

fn opt_i64(v: &Option<Scalar>) -> Option<i64> {
    v.as_ref().and_then(Scalar::as_i64)
}

fn opt_f64(v: &Option<Scalar>) -> Option<f64> {
    v.as_ref().and_then(Scalar::as_f64)
}

/// One trace event; unknown fields are skipped by serde without buffering.
#[derive(Deserialize)]
struct Ev<'a> {
    #[serde(default)]
    ph: Option<Scalar>,
    #[serde(default)]
    cat: Option<Scalar>,
    #[serde(default)]
    name: Option<Scalar>,
    #[serde(default)]
    pid: Option<Scalar>,
    #[serde(default)]
    tid: Option<Scalar>,
    #[serde(default)]
    ts: Option<Scalar>,
    #[serde(default)]
    dur: Option<Scalar>,
    /// Flow events (`ph: s`/`f`) carry a top-level `id` linking them.
    #[serde(default)]
    id: Option<Scalar>,
    #[serde(default, borrow)]
    args: Option<&'a RawValue>,
}

/// The flattened `args` keys; everything else stays in args_json only.
#[derive(Deserialize, Default)]
struct EvArgs<'a> {
    #[serde(rename = "External id", default)]
    external_id: Option<Scalar>,
    #[serde(default)]
    correlation: Option<Scalar>,
    #[serde(default)]
    device: Option<Scalar>,
    #[serde(default)]
    stream: Option<Scalar>,
    #[serde(rename = "registers per thread", default)]
    registers_per_thread: Option<Scalar>,
    #[serde(rename = "shared memory", default)]
    shared_memory: Option<Scalar>,
    #[serde(rename = "blocks per SM", default)]
    blocks_per_sm: Option<Scalar>,
    #[serde(rename = "warps per SM", default)]
    warps_per_sm: Option<Scalar>,
    #[serde(rename = "est. achieved occupancy %", default)]
    est_occupancy_pct: Option<Scalar>,
    #[serde(default)]
    cbid: Option<Scalar>,
    #[serde(default)]
    grid: Option<Vec<Scalar>>,
    #[serde(default)]
    block: Option<Vec<Scalar>>,
    #[serde(rename = "Input Dims", default, borrow)]
    input_dims: Option<&'a RawValue>,
    #[serde(rename = "Input Strides", default, borrow)]
    input_strides: Option<&'a RawValue>,
    #[serde(rename = "Input type", default, borrow)]
    input_type: Option<&'a RawValue>,
    #[serde(rename = "Concrete Inputs", default, borrow)]
    concrete_inputs: Option<&'a RawValue>,
}

#[derive(Default)]
struct Builders {
    ph: StringBuilder,
    cat: StringBuilder,
    name: StringBuilder,
    pid: StringBuilder,
    tid: StringBuilder,
    ts: Float64Builder,
    dur: Float64Builder,
    flow_id: Int64Builder,
    external_id: Int64Builder,
    correlation: Int64Builder,
    device: Int64Builder,
    stream: Int64Builder,
    registers_per_thread: Int64Builder,
    shared_memory: Int64Builder,
    blocks_per_sm: Float64Builder,
    warps_per_sm: Float64Builder,
    est_occupancy_pct: Float64Builder,
    grid_x: Int64Builder,
    grid_y: Int64Builder,
    grid_z: Int64Builder,
    block_x: Int64Builder,
    block_y: Int64Builder,
    block_z: Int64Builder,
    cbid: Int64Builder,
    input_dims_json: StringBuilder,
    input_strides_json: StringBuilder,
    input_types_json: StringBuilder,
    concrete_inputs_json: StringBuilder,
    args_json: StringBuilder,
    source_file: StringBuilder,
}

fn append_opt_i64(b: &mut Int64Builder, v: Option<i64>) {
    match v {
        Some(x) => b.append_value(x),
        None => b.append_null(),
    }
}
fn append_opt_f64(b: &mut Float64Builder, v: Option<f64>) {
    match v {
        Some(x) => b.append_value(x),
        None => b.append_null(),
    }
}
fn append_opt_str(b: &mut StringBuilder, v: Option<&str>) {
    match v {
        Some(s) => b.append_value(s),
        None => b.append_null(),
    }
}

impl Builders {
    fn append(&mut self, ev: &Ev<'_>, source: &str) {
        self.ph
            .append_value(ev.ph.as_ref().and_then(Scalar::as_str).unwrap_or(""));
        append_opt_str(&mut self.cat, ev.cat.as_ref().and_then(Scalar::as_str));
        self.name
            .append_value(ev.name.as_ref().and_then(Scalar::as_str).unwrap_or(""));
        let pid = ev.pid.as_ref().and_then(Scalar::to_text);
        let tid = ev.tid.as_ref().and_then(Scalar::to_text);
        append_opt_str(&mut self.pid, pid.as_deref());
        append_opt_str(&mut self.tid, tid.as_deref());

        self.ts.append_value(opt_f64(&ev.ts).unwrap_or(0.0));
        append_opt_f64(&mut self.dur, opt_f64(&ev.dur));
        append_opt_i64(&mut self.flow_id, opt_i64(&ev.id));

        // args: full raw text always; flattened keys via a second, targeted
        // borrow-parse of the same slice (no DOM, no copies of the text).
        let args = ev
            .args
            .map(|raw| serde_json::from_str::<EvArgs>(raw.get()).unwrap_or_default())
            .unwrap_or_default();

        append_opt_i64(&mut self.external_id, opt_i64(&args.external_id));
        append_opt_i64(&mut self.correlation, opt_i64(&args.correlation));
        append_opt_i64(&mut self.device, opt_i64(&args.device));
        append_opt_i64(&mut self.stream, opt_i64(&args.stream));
        append_opt_i64(
            &mut self.registers_per_thread,
            opt_i64(&args.registers_per_thread),
        );
        append_opt_i64(&mut self.shared_memory, opt_i64(&args.shared_memory));
        append_opt_f64(&mut self.blocks_per_sm, opt_f64(&args.blocks_per_sm));
        append_opt_f64(&mut self.warps_per_sm, opt_f64(&args.warps_per_sm));
        append_opt_f64(&mut self.est_occupancy_pct, opt_f64(&args.est_occupancy_pct));
        append_opt_i64(&mut self.cbid, opt_i64(&args.cbid));

        let dim = |arr: &Option<Vec<Scalar>>, i: usize| -> Option<i64> {
            arr.as_ref().and_then(|a| a.get(i)).and_then(Scalar::as_i64)
        };
        append_opt_i64(&mut self.grid_x, dim(&args.grid, 0));
        append_opt_i64(&mut self.grid_y, dim(&args.grid, 1));
        append_opt_i64(&mut self.grid_z, dim(&args.grid, 2));
        append_opt_i64(&mut self.block_x, dim(&args.block, 0));
        append_opt_i64(&mut self.block_y, dim(&args.block, 1));
        append_opt_i64(&mut self.block_z, dim(&args.block, 2));

        fn raw<'a>(v: Option<&'a RawValue>) -> Option<&'a str> {
            v.map(RawValue::get)
        }
        append_opt_str(&mut self.input_dims_json, raw(args.input_dims));
        append_opt_str(&mut self.input_strides_json, raw(args.input_strides));
        append_opt_str(&mut self.input_types_json, raw(args.input_type));
        append_opt_str(&mut self.concrete_inputs_json, raw(args.concrete_inputs));
        append_opt_str(&mut self.args_json, ev.args.map(RawValue::get));

        self.source_file.append_value(source);
    }

    fn finish(mut self) -> Result<RecordBatch> {
        let arrays: Vec<ArrayRef> = vec![
            Arc::new(self.ph.finish()),
            Arc::new(self.cat.finish()),
            Arc::new(self.name.finish()),
            Arc::new(self.pid.finish()),
            Arc::new(self.tid.finish()),
            Arc::new(self.ts.finish()),
            Arc::new(self.dur.finish()),
            Arc::new(self.flow_id.finish()),
            Arc::new(self.external_id.finish()),
            Arc::new(self.correlation.finish()),
            Arc::new(self.device.finish()),
            Arc::new(self.stream.finish()),
            Arc::new(self.registers_per_thread.finish()),
            Arc::new(self.shared_memory.finish()),
            Arc::new(self.blocks_per_sm.finish()),
            Arc::new(self.warps_per_sm.finish()),
            Arc::new(self.est_occupancy_pct.finish()),
            Arc::new(self.grid_x.finish()),
            Arc::new(self.grid_y.finish()),
            Arc::new(self.grid_z.finish()),
            Arc::new(self.block_x.finish()),
            Arc::new(self.block_y.finish()),
            Arc::new(self.block_z.finish()),
            Arc::new(self.cbid.finish()),
            Arc::new(self.input_dims_json.finish()),
            Arc::new(self.input_strides_json.finish()),
            Arc::new(self.input_types_json.finish()),
            Arc::new(self.concrete_inputs_json.finish()),
            Arc::new(self.args_json.finish()),
            Arc::new(self.source_file.finish()),
        ];
        Ok(RecordBatch::try_new(trace_schema(), arrays)?)
    }
}

/// Streams the `traceEvents` array into the builders; other top-level keys
/// (deviceProperties, schemaVersion, ...) are skipped without buffering.
struct FileVisitor<'b, 's> {
    builders: &'b mut Builders,
    source: &'s str,
}

impl<'de> Visitor<'de> for FileVisitor<'_, '_> {
    type Value = bool;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a Kineto trace object with a `traceEvents` array")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
        let builders = self.builders;
        let mut found = false;
        while let Some(key) = map.next_key::<String>()? {
            if key == "traceEvents" {
                map.next_value_seed(EventsSeed {
                    builders: &mut *builders,
                    source: self.source,
                })?;
                found = true;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(found)
    }
}

struct EventsSeed<'b, 's> {
    builders: &'b mut Builders,
    source: &'s str,
}

impl<'de> DeserializeSeed<'de> for EventsSeed<'_, '_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for EventsSeed<'_, '_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an array of trace events")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(ev) = seq.next_element::<Ev>()? {
            self.builders.append(&ev, self.source);
        }
        Ok(())
    }
}

/// Parse a Kineto / Chrome-trace JSON file into one flattened `events`
/// RecordBatch. `source` is recorded in the `source_file` column.
///
/// Filesystem-free and streaming, so it runs in wasm with a flat memory
/// profile; callers hand in the raw bytes.
pub fn parse_kineto(bytes: &[u8], source: &str) -> Result<RecordBatch> {
    let mut builders = Builders::default();
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let found = de
        .deserialize_map(FileVisitor {
            builders: &mut builders,
            source,
        })
        .with_context(|| format!("parse {source} as JSON"))?;
    de.end().with_context(|| format!("parse {source} as JSON"))?;
    if !found {
        return Err(anyhow!("{source}: missing `traceEvents` array"));
    }
    builders.finish()
}
