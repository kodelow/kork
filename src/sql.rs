use std::path::Path;

use anyhow::{Context, Result};
use datafusion::execution::context::SessionContext;
use datafusion::prelude::ParquetReadOptions;

pub async fn run_query(parquet: &Path, sql: &str) -> Result<()> {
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
