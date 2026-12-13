use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use twintree::Store;

#[derive(Parser)]
#[command(version, about = "Read-only filesystem change tracker")]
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
