#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use busfactory_rigyard_journal::schema::Toolchain;
use busfactory_rigyard_journal::{Error as JournalError, Journal};
use busfactory_rigyard_verify::bind::bind;
use busfactory_rigyard_verify::bundle::Bundle;
use busfactory_rigyard_verify::facts::{self, toolchain_here};
use busfactory_rigyard_verify::recheck::{recheck, Rejection, Verdict};
use busfactory_rigyard_verify::{run, Error, Result};
use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "rigyard-verify")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Common {
    #[arg(long)]
    journal: PathBuf,
    #[arg(long)]
    root: PathBuf,
    #[arg(long, value_name = "NAME=CHANNEL")]
    toolchain: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    Bind {
        #[command(flatten)]
        common: Common,
        #[arg(long)]
        run: PathBuf,
    },
    Recheck {
        #[command(flatten)]
        common: Common,
        #[arg(long)]
        bundle: PathBuf,
    },
}

fn toolchain(common: &Common) -> Toolchain {
    match common.toolchain.as_deref().map(|text| text.split_once('=')) {
        Some(Some((name, channel))) => Toolchain {
            name: name.into(),
            channel: Some(channel.into()),
            image_alias: None,
        },
        _ => toolchain_here(),
    }
}

fn main() -> ExitCode {
    let outcome = (|| -> Result<bool> {
        match Cli::parse().command {
            Command::Bind {
                common,
                run: folder,
            } => {
                let record = run::read(&folder)?;
                let name = folder
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .ok_or_else(|| Error::Refused("the run folder has no name".into()))?;
                let facts = facts::read(&common.root, &record.part, toolchain(&common))?;
                let mut journal = Journal::open(&common.journal)?;
                let principal = std::env::var("USER").unwrap_or_else(|_| "unknown".into());
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0));
                let bundle = bind(&mut journal, &record, &name, &facts, &principal, now)?;
                let file = folder.join("rigyard-evidence.json");
                fs::write(&file, bundle.to_text()?)?;
                println!("bound {} steps: {}", bundle.steps.len(), file.display());
                Ok(true)
            }
            Command::Recheck {
                common,
                bundle: file,
            } => {
                let text = fs::read_to_string(&file)?;
                let verdict = match Bundle::read(&text) {
                    Err(Error::Journal(JournalError::UnsupportedSchema { found, .. })) => {
                        Verdict::Rejected(vec![Rejection::UnsupportedSchema { found }])
                    }
                    Err(other) => return Err(other),
                    Ok(bundle) => {
                        let facts = facts::read(&common.root, &bundle.part, toolchain(&common))?;
                        let journal = Journal::open(&common.journal)?;
                        let wave_results = file
                            .parent()
                            .and_then(|folder| folder.parent())
                            .ok_or_else(|| {
                                Error::Refused("the bundle is not inside a run folder".into())
                            })?;
                        let latest = run::latest(wave_results, &bundle.part)?;
                        recheck(&journal, &bundle, &facts, latest.as_deref())
                    }
                };
                match verdict {
                    Verdict::Holds => {
                        println!(
                        "holds: the receipts match what is checked out, Wave Factory still decides"
                    );
                        Ok(true)
                    }
                    Verdict::Rejected(reasons) => {
                        for reason in &reasons {
                            println!("reject {}: {}", reason.code(), reason.text());
                        }
                        println!("rejected: {} reasons", reasons.len());
                        Ok(false)
                    }
                }
            }
        }
    })();
    match outcome {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("rigyard-verify: {e}");
            ExitCode::from(2)
        }
    }
}
