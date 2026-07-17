use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result};
use kork_core::model::Trace;
use kork_core::parquet_io::{default_compression, write_parquet};
use kork_core::parse_kineto;

#[derive(Default, Debug)]
pub struct ConvertReport {
    pub files: usize,
    pub rows: usize,
}

pub fn convert<P: AsRef<Path>, Q: AsRef<Path>>(
    inputs: &[P],
    output: Q,
) -> Result<ConvertReport> {
    let mut report = ConvertReport::default();
    let mut batches = Vec::new();

    for input in inputs {
        let path = input.as_ref();
        let source = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("<unknown>")
            .to_string();

        let bytes = std::fs::read(path)
            .with_context(|| format!("read {}", path.display()))?;
        let batch = parse_kineto(&bytes, &source)?;
        report.files += 1;
        report.rows += batch.num_rows();
        batches.push(batch);
    }

    let out_file = File::create(output.as_ref())
        .with_context(|| format!("create {}", output.as_ref().display()))?;
    write_parquet(out_file, &batches, default_compression())?;
    Ok(report)
}

/// Read inputs (Kineto JSON or kork Parquet, sniffed by magic) and synthesize
/// one Perfetto protobuf trace via the kork model.
pub fn to_perfetto<P: AsRef<Path>>(inputs: &[P]) -> Result<Vec<u8>> {
    let mut batches = Vec::new();
    for input in inputs {
        let path = input.as_ref();
        let bytes = std::fs::read(path)
            .with_context(|| format!("read {}", path.display()))?;
        if bytes.starts_with(b"PAR1") {
            batches.extend(kork_core::parquet_io::read_parquet(bytes.into())?);
        } else {
            let source = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("<unknown>");
            batches.push(parse_kineto(&bytes, source)?);
        }
    }
    let trace = Trace::from_batches(batches)?;
    Ok(kork_core::perfetto::to_perfetto(&trace))
}
