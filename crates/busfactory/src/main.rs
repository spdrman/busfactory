//! The busfactory binary: wiring for the TUI and headless modes.
#![forbid(unsafe_code)]

mod account;
mod author;
mod cli;
mod commands;
mod completions;
mod continuity;
mod continuity_cmd;
mod control;
mod depot_screen;
mod doctor;
mod driver_cmd;
mod driver_track;
mod driver_watch;
mod env;
mod events;
mod extensions_cmd;
mod gcloud;
mod headless;
mod journey_cmd;
mod keychain;
mod launch;
#[cfg(unix)]
mod live_host;
mod logfile;
mod logging;
mod mcp_cmd;
mod mcp_http;
mod net;
mod oauth;
mod plain;
mod providers;
mod route_host;
mod route_plan;
mod run_plan;
mod runs_cmd;
mod session_cmd;
#[cfg(unix)]
mod sessions_cmd;
mod signals;
mod skill_cmd;
mod start;
mod startup;
mod term;
mod timetable_cmd;
mod trace;
mod tui;

use std::io::IsTerminal;

use busfactory_core::{BusfactoryError, Redactor};
use clap::{CommandFactory, FromArgMatches};

use cli::{Cli, Command, RouteCmd, RunArgs};

fn main() -> std::process::ExitCode {
    // The supervisor's subreaper helper (D-352): this binary started again by the host with the
    // internal marker first. Before clap, so it is no subcommand, no completion, no help line, and
    // not reachable through a flag of any CLI.
    #[cfg(target_os = "linux")]
    {
        let mut args = std::env::args_os().skip(1);
        if args
            .next()
            .is_some_and(|a| a == busfactory_supervisor::reaper::MARKER)
        {
            return std::process::ExitCode::from(busfactory_supervisor::reaper::run(
                args.collect(),
            ));
        }
    }
    #[cfg(unix)]
    {
        let mut args = std::env::args_os().skip(1);
        match args.next() {
            Some(a) if a == busfactory_supervisor::pty::HELPER_MARKER => {
                return std::process::ExitCode::from(busfactory_supervisor::pty::run_helper(
                    args.collect(),
                ));
            }
            Some(a) if a == busfactory_supervisor::pty::HOOK_MARKER => {
                return std::process::ExitCode::from(busfactory_supervisor::pty::run_hook(
                    args.collect(),
                ));
            }
            _ => {}
        }
    }
    // depot (#409) has a parser of its own: `depot` first hands it the rest of the line, so its
    // words never meet the prompt argument.
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().is_some_and(|a| a == "depot") {
            return std::process::ExitCode::from(depot_main(args));
        }
    }
    let redactor = Redactor::new();
    // A panic is an unexpected error: exit 1 (06 section 3), not Rust's 101.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| real_main(&redactor)));
    match outcome {
        Ok(Ok(code)) => std::process::ExitCode::from(code),
        Ok(Err(e)) => {
            eprintln!(
                "busfactory: {}",
                busfactory_core::text::strip_ansi(&redactor.redact(&e.to_string()))
            );
            std::process::ExitCode::from(e.exit_code())
        }
        Err(_) => std::process::ExitCode::from(1),
    }
}

fn depot_main(args: impl Iterator<Item = std::ffi::OsString>) -> u8 {
    let depot = busfactory_depot::cli::parse(args);
    match depot.action {
        None => depot_screen::open(depot.config.as_deref(), depot.coordinator.as_deref()),
        Some(_) => busfactory_depot::cli::run(depot),
    }
}

fn real_main(redactor: &Redactor) -> Result<u8, BusfactoryError> {
    // clap prints its own help and usage errors and exits 0 or 2.
    let argv: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let Some(why) = cli::stray_command(&argv) {
        Cli::command()
            .error(clap::error::ErrorKind::InvalidSubcommand, why)
            .exit();
    }
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let freezes = matches!(
        cli.command,
        Some(Command::Run(_))
            | Some(Command::Route(
                RouteCmd::Run { .. } | RouteCmd::Resume { .. }
            ))
            | Some(Command::Driver(cli::DriverCmd::Eval { .. }))
    );
    if (cli.global.plan || cli.global.expect.is_some()) && !freezes {
        return Err(BusfactoryError::Usage(
            "--plan and --expect belong to run, route run, route resume and driver eval; this command does not take them, so nothing was done".into(),
        ));
    }
    match cli.command {
        None => bare(cli.global, cli.prompt, redactor),
        Some(Command::Run(args)) => headless::run(cli.global, args, redactor.clone()),
        Some(Command::Depot(depot)) => Ok(depot_main(depot.args.into_iter())),
        Some(Command::Version) => {
            if cli.global.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "version": env!("CARGO_PKG_VERSION"),
                        "tag": Some(env!("BUSFACTORY_BUILD_TAG")).filter(|t| !t.is_empty()),
                        "commit": env!("BUSFACTORY_BUILD_COMMIT"),
                    })
                );
            } else {
                println!("busfactory {}", doctor::build_id());
            }
            Ok(0)
        }
        Some(Command::Config(c)) => commands::config(&c, &cli.global),
        Some(Command::Driver(c)) => driver_cmd::driver(&c, &cli.global),
        Some(Command::Skill(c)) => skill_cmd::skill(&c, &cli.global),
        Some(Command::Account(c)) => commands::account(&c, &cli.global, redactor),
        Some(Command::Session(cli::SessionCmd::Resume {
            id,
            run: Some(run),
            message,
            script,
        })) => {
            let mut args = session_cmd::resume_args(&cli.global, &id, &run, message)?;
            args.script = script;
            headless::run(cli.global, args, redactor.clone())
        }
        Some(Command::Session(c)) => session_cmd::session(&c, &cli.global, redactor),
        Some(Command::Logbook(c)) => continuity_cmd::logbook(&c, &cli.global),
        Some(Command::Transfer(c)) => continuity_cmd::transfer(&c, &cli.global),
        Some(Command::Memory(c)) => continuity_cmd::memory(&c, &cli.global, redactor),
        Some(Command::Runs(c)) => runs_cmd::runs(&c, &cli.global),
        Some(Command::Timetable(c)) => timetable_cmd::timetable(&c, &cli.global),
        #[cfg(unix)]
        Some(Command::Sessions(c)) => sessions_cmd::sessions(&c, &cli.global, redactor),
        #[cfg(not(unix))]
        Some(Command::Sessions(_)) => Err(BusfactoryError::Usage(
            "`busfactory sessions` needs Unix file ownership and sockets, which this platform does not have"
                .into(),
        )),
        Some(Command::Extensions(c)) => extensions_cmd::extensions(&c, &cli.global),
        Some(Command::Route(RouteCmd::List { names })) => {
            commands::route_list(&cli.global, names)
        }
        Some(Command::Route(RouteCmd::Validate { target })) => {
            commands::route_validate(&cli.global, target.as_deref())
        }
        Some(Command::Route(RouteCmd::Show { name })) => {
            commands::route_show(&cli.global, &name)
        }
        Some(Command::Route(RouteCmd::Pack {
            names,
            output,
            description,
            with_drivers,
            force,
        })) => commands::route_pack(
            &cli.global,
            &names,
            &output,
            &description,
            with_drivers,
            force,
            redactor,
        ),
        Some(Command::Route(RouteCmd::Install {
            file,
            user,
            force,
            allow,
        })) => commands::route_install(
            &cli.global,
            &file,
            user,
            force,
            allow.iter().any(|a| a == "gates"),
            redactor,
        ),
        Some(Command::Route(RouteCmd::Plan {
            target,
            dry_run,
            locked,
            attached_now,
            session,
        })) => route_plan::plan(
            &cli.global,
            &target,
            dry_run,
            locked.as_deref(),
            attached_now,
            session.as_deref(),
            redactor,
        ),
        Some(Command::Route(RouteCmd::Diff { a, b })) => {
            route_plan::diff_cmd(&cli.global, &a, &b, redactor)
        }
        Some(Command::Route(RouteCmd::Manifest {
            target,
            input,
            rerun_of,
        })) => route_plan::manifest(&cli.global, &target, input.as_deref(), rerun_of, redactor),
        Some(Command::Route(RouteCmd::Export { target, dir, apply })) => {
            route_plan::export(
                &cli.global,
                &target,
                dir.as_deref(),
                apply.as_deref(),
                redactor,
            )
        }
        Some(Command::Route(RouteCmd::Run {
            name,
            input,
            approve,
            max_parallel,
            headless,
            script,
        })) => {
            let args = RunArgs {
                prompt: Some(input),
                route: Some(name),
                approve,
                max_parallel,
                headless,
                script,
                ask_approval: true,
                ..RunArgs::default()
            };
            headless::run(cli.global, args, redactor.clone())
        }
        Some(Command::Route(RouteCmd::Approve { name })) => {
            journey_cmd::approve(&cli.global, &name, redactor)
        }
        Some(Command::Route(RouteCmd::Ps)) => journey_cmd::ps(&cli.global),
        Some(Command::Route(RouteCmd::Stop { journey })) => journey_cmd::stop(journey),
        Some(Command::Route(RouteCmd::Resume {
            journey_id,
            approve,
            applied,
            not_applied,
            max_parallel,
            headless,
            script,
        })) => {
            let reconcile = applied
                .into_iter()
                .map(|s| (s, true))
                .chain(not_applied.into_iter().map(|s| (s, false)))
                .collect();
            let args = RunArgs {
                approve,
                reconcile,
                carry_on: Some(journey_id),
                ask_approval: true,
                max_parallel,
                headless,
                script,
                ..RunArgs::default()
            };
            headless::run(cli.global, args, redactor.clone())
        }
        Some(Command::Mcp(args)) => mcp_cmd::mcp(&cli.global, &args, redactor),
        Some(Command::Init) => commands::init(&cli.global),
        Some(Command::Doctor {
            depot: true,
            coordinator,
            fix,
            ..
        }) => Ok(busfactory_depot::cli::doctor(
            cli.global.config.as_deref(),
            coordinator.as_deref(),
            cli.global.json,
            fix.as_deref(),
        )),
        Some(Command::Doctor {
            session,
            depot: false,
            ..
        }) => doctor::doctor(
            &cli.global,
            session.as_deref(),
            redactor,
            &keychain::OsKeychain,
        ),
        Some(Command::Demo { text }) => busfactory_tui::demo::print(text, std::io::stdout().lock())
            .map(|()| 0)
            .map_err(|e| BusfactoryError::Io(std::io::Error::other(e))),
        Some(Command::Completions { shell }) => {
            print!("{}", completions::script(shell));
            Ok(0)
        }
    }
}

/// No subcommand (06 section 5). With stdout piped this is `busfactory run`, with a note on stderr;
/// on a terminal it is the dashboard, which a `TERM=dumb` terminal cannot draw.
fn bare(
    global: cli::Global,
    prompt: Option<String>,
    redactor: &Redactor,
) -> Result<u8, BusfactoryError> {
    if !std::io::stdout().is_terminal() {
        eprintln!("busfactory: stdout is not a terminal, running as `busfactory run`");
        let args = RunArgs {
            prompt,
            ..RunArgs::default()
        };
        return headless::run(global, args, redactor.clone());
    }
    term::check_tui(std::env::var("TERM").ok().as_deref())?;
    tui::run(
        global,
        prompt,
        redactor.clone(),
        depot_screen::setup(None, None, false),
    )
}
