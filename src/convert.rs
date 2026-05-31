use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use datafusion::arrow::array::{
    ArrayRef, Float64Builder, Int64Builder, StringBuilder,
};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::parquet::arrow::ArrowWriter;
use datafusion::parquet::basic::Compression;
use datafusion::parquet::file::properties::WriterProperties;
use serde_json::{Map, Value};

use crate::schema::trace_schema;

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

fn json_as_string(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => Some(v.to_string()),
    }
}

fn json_as_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().map(|u| u as i64))
        .or_else(|| v.as_f64().map(|f| f as i64))
}

fn json_as_f64(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_i64().map(|i| i as f64))
        .or_else(|| v.as_u64().map(|u| u as f64))
}

fn arg_i64(args: Option<&Map<String, Value>>, key: &str) -> Option<i64> {
    args.and_then(|a| a.get(key)).and_then(json_as_i64)
}
fn arg_f64(args: Option<&Map<String, Value>>, key: &str) -> Option<f64> {
    args.and_then(|a| a.get(key)).and_then(json_as_f64)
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
fn append_opt_str(b: &mut StringBuilder, v: Option<String>) {
    match v {
        Some(s) => b.append_value(s),
        None => b.append_null(),
    }
}

impl Builders {
    fn append_event(&mut self, event: &Value, source: &str) -> Result<()> {
        let obj = event
            .as_object()
            .context("trace event is not a JSON object")?;

        self.ph.append_value(
            obj.get("ph")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
        );
        match obj.get("cat") {
            Some(Value::String(s)) => self.cat.append_value(s),
            _ => self.cat.append_null(),
        }
        self.name.append_value(
            obj.get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
        );
        append_opt_str(&mut self.pid, obj.get("pid").and_then(json_as_string));
        append_opt_str(&mut self.tid, obj.get("tid").and_then(json_as_string));

        self.ts.append_value(
            obj.get("ts").and_then(json_as_f64).unwrap_or(0.0),
        );
        append_opt_f64(&mut self.dur, obj.get("dur").and_then(json_as_f64));

        // Flow events (`ph: s`/`f`) carry a top-level `id` linking them.
        append_opt_i64(
            &mut self.flow_id,
            obj.get("id").and_then(json_as_i64),
        );

        let args = obj.get("args").and_then(|v| v.as_object());

        append_opt_i64(&mut self.external_id, arg_i64(args, "External id"));
        append_opt_i64(&mut self.correlation, arg_i64(args, "correlation"));
        append_opt_i64(&mut self.device, arg_i64(args, "device"));
        append_opt_i64(&mut self.stream, arg_i64(args, "stream"));
        append_opt_i64(
            &mut self.registers_per_thread,
            arg_i64(args, "registers per thread"),
        );
        append_opt_i64(&mut self.shared_memory, arg_i64(args, "shared memory"));
        append_opt_f64(&mut self.blocks_per_sm, arg_f64(args, "blocks per SM"));
        append_opt_f64(&mut self.warps_per_sm, arg_f64(args, "warps per SM"));
        append_opt_f64(
            &mut self.est_occupancy_pct,
            arg_f64(args, "est. achieved occupancy %"),
        );
        append_opt_i64(&mut self.cbid, arg_i64(args, "cbid"));

        // grid / block: [x, y, z]
        let grid = args.and_then(|a| a.get("grid")).and_then(|v| v.as_array());
        let block = args.and_then(|a| a.get("block")).and_then(|v| v.as_array());
        let dim = |arr: Option<&Vec<Value>>, i: usize| -> Option<i64> {
            arr.and_then(|a| a.get(i)).and_then(json_as_i64)
        };
        append_opt_i64(&mut self.grid_x, dim(grid, 0));
        append_opt_i64(&mut self.grid_y, dim(grid, 1));
        append_opt_i64(&mut self.grid_z, dim(grid, 2));
        append_opt_i64(&mut self.block_x, dim(block, 0));
        append_opt_i64(&mut self.block_y, dim(block, 1));
        append_opt_i64(&mut self.block_z, dim(block, 2));

        let nested_json = |key: &str| -> Option<String> {
            args.and_then(|a| a.get(key)).map(|v| v.to_string())
        };
        append_opt_str(&mut self.input_dims_json, nested_json("Input Dims"));
        append_opt_str(&mut self.input_strides_json, nested_json("Input Strides"));
        append_opt_str(&mut self.input_types_json, nested_json("Input type"));
        append_opt_str(
            &mut self.concrete_inputs_json,
            nested_json("Concrete Inputs"),
        );
        append_opt_str(
            &mut self.args_json,
            obj.get("args").map(|v| v.to_string()),
        );

        self.source_file.append_value(source);
        Ok(())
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

pub fn convert<P: AsRef<Path>, Q: AsRef<Path>>(
    inputs: &[P],
    output: Q,
) -> Result<ConvertReport> {
    let schema = trace_schema();
    let props = WriterProperties::builder()
        .set_compression(Compression::ZSTD(Default::default()))
        .build();
    let out_file = File::create(output.as_ref())
        .with_context(|| format!("create {}", output.as_ref().display()))?;
    let mut writer = ArrowWriter::try_new(out_file, schema, Some(props))?;

    let mut report = ConvertReport::default();

    for input in inputs {
        let path = input.as_ref();
        let source = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("<unknown>")
            .to_string();

        let bytes = std::fs::read(path)
            .with_context(|| format!("read {}", path.display()))?;
        let root: Value = serde_json::from_slice(&bytes)
            .with_context(|| format!("parse {} as JSON", path.display()))?;

        let events = root
            .get("traceEvents")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("{}: missing `traceEvents` array", path.display()))?;

        let mut builders = Builders::default();
        for ev in events {
            builders.append_event(ev, &source)?;
        }
        let batch = builders.finish()?;
        report.files += 1;
        report.rows += batch.num_rows();
        writer.write(&batch)?;
    }

    writer.close()?;
    Ok(report)
}

#[derive(Default, Debug)]
pub struct ConvertReport {
    pub files: usize,
    pub rows: usize,
}
