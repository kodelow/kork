mod convert;
mod schema;
mod sql;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "kork",
    about = "Convert PyTorch / Kineto JSON traces to Parquet and query them with SQL"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Convert one or more PyTorch trace JSON files into a single Parquet file.
    Convert {
        /// Input JSON files (Chrome trace / Kineto format)
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// Output Parquet path
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Run a single SQL query against a Parquet file. Table name is `events`.
    Query {
        /// Parquet file produced by `convert`
        parquet: PathBuf,
        /// SQL query, e.g. "SELECT name, dur FROM events WHERE cat='kernel'"
        sql: String,
        /// SQL engine to use. `duckdb` shells out to the `duckdb` CLI.
        #[arg(long, value_enum, default_value_t = sql::Engine::Datafusion)]
        engine: sql::Engine,
    },
    /// Print the events table schema.
    Schema,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Convert { inputs, output } => {
            let report = convert::convert(&inputs, &output)?;
            println!(
                "Wrote {} ({} files, {} rows)",
                output.display(),
                report.files,
                report.rows
            );
        }
        Command::Query { parquet, sql, engine } => {
            sql::run_query(engine, &parquet, &sql).await?;
        }
        Command::Schema => {
            let schema = schema::trace_schema();
            for (i, field) in schema.fields().iter().enumerate() {
                let nullable = if field.is_nullable() { "?" } else { " " };
                println!(
                    "{:>3}  {}  {:<22}  {}",
                    i,
                    nullable,
                    field.name(),
                    field.data_type()
                );
            }
        }
    }
    Ok(())
}
