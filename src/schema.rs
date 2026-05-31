use std::sync::Arc;

use datafusion::arrow::datatypes::{DataType, Field, Schema};

/// Schema for the flattened `events` table.
///
/// Common Chrome-trace fields are first-class columns. The most frequently
/// queried `args` keys (correlation, external_id, grid/block dims, occupancy,
/// register/shared-memory pressure, etc.) are flattened. `args_json` carries
/// the full original `args` object for anything else.
pub fn trace_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        // Chrome trace common fields
        Field::new("ph", DataType::Utf8, false),
        Field::new("cat", DataType::Utf8, true),
        Field::new("name", DataType::Utf8, false),
        Field::new("pid", DataType::Utf8, true),
        Field::new("tid", DataType::Utf8, true),
        Field::new("ts", DataType::Float64, false),
        Field::new("dur", DataType::Float64, true),
        Field::new("flow_id", DataType::Int64, true),
        // PyTorch / Kineto args (flattened)
        Field::new("external_id", DataType::Int64, true),
        Field::new("correlation", DataType::Int64, true),
        Field::new("device", DataType::Int64, true),
        Field::new("stream", DataType::Int64, true),
        Field::new("registers_per_thread", DataType::Int64, true),
        Field::new("shared_memory", DataType::Int64, true),
        Field::new("blocks_per_sm", DataType::Float64, true),
        Field::new("warps_per_sm", DataType::Float64, true),
        Field::new("est_occupancy_pct", DataType::Float64, true),
        Field::new("grid_x", DataType::Int64, true),
        Field::new("grid_y", DataType::Int64, true),
        Field::new("grid_z", DataType::Int64, true),
        Field::new("block_x", DataType::Int64, true),
        Field::new("block_y", DataType::Int64, true),
        Field::new("block_z", DataType::Int64, true),
        Field::new("cbid", DataType::Int64, true),
        // Shape/dtype metadata kept as raw JSON strings (variable nesting)
        Field::new("input_dims_json", DataType::Utf8, true),
        Field::new("input_strides_json", DataType::Utf8, true),
        Field::new("input_types_json", DataType::Utf8, true),
        Field::new("concrete_inputs_json", DataType::Utf8, true),
        // Catch-all: full original args object
        Field::new("args_json", DataType::Utf8, true),
        // Provenance: which input file this row came from
        Field::new("source_file", DataType::Utf8, false),
    ]))
}
