use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use twintree::Store;

#[derive(Parser)]
#[command(
    version,
    about = "Filesystem change tracker with a narrow recoverable executor"
)]
struct Cli {
    #[arg(long, default_value = ".twintree/state.sqlite")]
    database: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Init {
        #[arg(long)]
        local: PathBuf,
        #[arg(long)]
        remote_dir: PathBuf,
    },
    Scan,
    Status,
    Plan {
        #[arg(long)]
        json: bool,
    },
    /// Persist a preview from the last completed scan.
    SavePlan,
    /// Inspect a previously saved preview without rescanning.
    ShowPlan {
        id: i64,
    },
    /// Compare a saved plan with live roots and the current baseline.
    ValidatePlan {
        id: i64,
    },
    /// Execute or resume one new top-level file in either direction (Unix only).
    ExecuteNewFile {
        id: i64,
    },
    /// Inspect the durable executor state.
    ShowExecution {
        id: i64,
    },
    /// Remove a completed execution's staging link, or resume cleanup (Unix only).
    CleanupExecution {
        id: i64,
    },
    /// Inspect the durable staging cleanup state.
    ShowCleanup {
        id: i64,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Init { local, remote_dir } => {
            Store::initialize(&cli.database, &local, &remote_dir)?;
            println!("Initialized. Run scan to capture the first snapshots.");
        }
        Command::Scan => {
            let mut store = Store::open(&cli.database)?;
            let (local, remote) = store.record_scan()?;
            println!("Published complete snapshots: local={local}, remote={remote}");
            print_changes(&store)?;
        }
        Command::Status => print_changes(&Store::open(&cli.database)?)?,
        Command::SavePlan => {
            let saved = Store::open(&cli.database)?.save_plan()?;
            println!(
                "Saved plan {} from scan {}. Review before explicit execution.",
                saved.id, saved.generation
            );
        }
        Command::ShowPlan { id } => {
            let saved = Store::open(&cli.database)?.load_plan(id)?;
            let mut value = saved.graph.to_json()?;
            value["plan_id"] = saved.id.into();
            value["generation"] = saved.generation.into();
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        Command::ValidatePlan { id } => {
            Store::open(&cli.database)?.validate_plan(id)?;
            println!("Plan {id} matches current observations. Recheck before any future mutation.");
        }
        Command::ExecuteNewFile { id } => {
            Store::open(&cli.database)?.execute_new_file(id)?;
            println!("Plan {id} completed. Run scan to refresh observations.");
        }
        Command::ShowExecution { id } => {
            println!("{}", Store::open(&cli.database)?.execution_state(id)?);
        }
        Command::CleanupExecution { id } => {
            Store::open(&cli.database)?.cleanup_execution(id)?;
            println!("Staging cleanup for plan {id} completed.");
        }
        Command::ShowCleanup { id } => {
            println!("{}", Store::open(&cli.database)?.cleanup_state(id)?);
        }
        Command::Plan { json } => {
            let graph = Store::open(&cli.database)?.operation_graph()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&graph.to_json()?)?);
                return Ok(());
            }
            for node in graph.ordered()? {
                println!(
                    "{} {:?} {} after={:?}",
                    node.id,
                    node.operation,
                    node.path.display(),
                    node.dependencies
                );
            }
        }
    }
    Ok(())
}

fn print_changes(store: &Store) -> Result<()> {
    let count = store.for_each_change(|change| {
        println!("{} {} {}", change.side, change.kind, change.path.display());
        Ok(())
    })?;
    if count == 0 {
        println!("No recorded changes. Status describes the last completed scan.");
    }
    Ok(())
}
