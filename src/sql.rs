use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};
use datafusion::execution::context::SessionContext;
use datafusion::prelude::ParquetReadOptions;

#[derive(Copy, Clone, Debug, clap::ValueEnum)]
pub enum Engine {
    Datafusion,
    Duckdb,
}

pub async fn run_query(engine: Engine, parquet: &Path, sql: &str) -> Result<()> {
    match engine {
        Engine::Datafusion => run_datafusion(parquet, sql).await,
        Engine::Duckdb => run_duckdb(parquet, sql),
    }
}

async fn run_datafusion(parquet: &Path, sql: &str) -> Result<()> {
    let ctx = SessionContext::new();
    let path_str = parquet
        .to_str()
        .context("parquet path is not valid UTF-8")?;
    ctx.register_parquet("events", path_str, ParquetReadOptions::default())
        .await?;
    let df = ctx.sql(sql).await?;
    df.show().await?;
    Ok(())
}

fn run_duckdb(parquet: &Path, sql: &str) -> Result<()> {
    let path_str = parquet
        .to_str()
        .ok_or_else(|| anyhow!("parquet path is not valid UTF-8"))?;

    // Single quotes inside paths would break the embedded literal.
    if path_str.contains('\'') {
        bail!("duckdb engine: parquet path contains a single quote, which is not supported");
    }

    // Set up an `events` view over the Parquet file, then run the user's query.
    let script = format!(
        "CREATE VIEW events AS SELECT * FROM read_parquet('{}');\n{}",
        path_str, sql
    );

    let status = Command::new("duckdb")
        .arg("-c")
        .arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow!(
                    "duckdb CLI not found on $PATH. Install it with `brew install duckdb` \
                     (or see https://duckdb.org/docs/installation/)."
                )
            } else {
                anyhow!("failed to spawn duckdb: {e}")
            }
        })?;

    if !status.success() {
        bail!("duckdb exited with status {status}");
    }
    Ok(())
}
