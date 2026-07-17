use std::io::Write;

use anyhow::Result;
use arrow::record_batch::RecordBatch;
use bytes::Bytes;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::arrow::ArrowWriter;
use parquet::file::properties::WriterProperties;

pub use parquet::basic::Compression;

use crate::schema::trace_schema;

/// The best compression this build supports: ZSTD when the `zstd` feature is
/// on (default), SNAPPY otherwise (e.g. wasm builds without a C toolchain).
#[cfg(feature = "zstd")]
pub fn default_compression() -> Compression {
    Compression::ZSTD(Default::default())
}
#[cfg(not(feature = "zstd"))]
pub fn default_compression() -> Compression {
    Compression::SNAPPY
}

/// Write batches to any `Write` sink (a `File` in the CLI, a `Vec<u8>` in wasm).
pub fn write_parquet<W: Write + Send>(
    sink: W,
    batches: &[RecordBatch],
    compression: Compression,
) -> Result<()> {
    let props = WriterProperties::builder()
        .set_compression(compression)
        .build();
    let mut writer = ArrowWriter::try_new(sink, trace_schema(), Some(props))?;
    for batch in batches {
        writer.write(batch)?;
    }
    writer.close()?;
    Ok(())
}

/// Read a kork-produced Parquet file from an in-memory buffer.
pub fn read_parquet(data: Bytes) -> Result<Vec<RecordBatch>> {
    let reader = ParquetRecordBatchReaderBuilder::try_new(data)?.build()?;
    let mut batches = Vec::new();
    for batch in reader {
        batches.push(batch?);
    }
    Ok(batches)
}
