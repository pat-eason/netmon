mod cli;
mod collector;
mod config;
mod devices;
mod format;
mod headless;
mod names;
mod report;
mod state;
mod tui;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::Context;
use clap::Parser;

use crate::cli::{Cli, Command, ReportsArgs, ReportsCommand, RunArgs};
use crate::config::{default_report_dir, Config};
use crate::report::ReportCursor;
use crate::state::{lock_shared, Shared};

fn main() -> ExitCode {
    install_panic_hook();
    match real_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            restore_terminal_quietly();
            eprintln!("netmon: error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn real_main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Reports { command }) => reports_cli(command),
        Some(Command::Run(args)) => monitor(args),
        Some(Command::Devices { sweep }) => {
            devices::run_devices(sweep);
            Ok(())
        }
        None => monitor(cli.run),
    }
}

fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal_quietly();
        default(info);
    }));
}

fn restore_terminal_quietly() {
    use crossterm::terminal::{disable_raw_mode, LeaveAlternateScreen};
    let _ = disable_raw_mode();
    let _ = crossterm::execute!(std::io::stdout(), LeaveAlternateScreen);
}

fn monitor(args: RunArgs) -> anyhow::Result<()> {
    let cfg = Config::resolve(args)?;

    let running = Arc::new(AtomicBool::new(true));
    {
        let r = running.clone();
        ctrlc::set_handler(move || r.store(false, Ordering::Relaxed))
            .context("installing ctrl-c handler")?;
    }

    let shared: state::SharedRef = Arc::new(Mutex::new(Shared::new(&cfg, running)));
    let mut handles = collector::spawn_all(&shared, &cfg);
    let deadline = cfg.duration.map(|d| Instant::now() + d);
    let mut cursor = ReportCursor::default();

    if cfg.headless {
        headless::run(&shared, &cfg, deadline, &mut cursor);
    } else {
        // Devices-tab pins spawn extra collectors; join them in the same shutdown.
        handles.extend(tui::run_tui(&shared, &cfg, deadline, &mut cursor)?);
    }

    collector::shutdown(&shared, handles);

    // Always save a final report covering the window since the last snapshot.
    let final_report = {
        let s = lock_shared(&shared);
        report::build_report(&s, &mut cursor, "final")
    };
    let path = report::save_report(&final_report, &cfg.report_dir)?;
    println!("{}", report::format_report_text(&final_report, Some(&path)));
    std::io::stdout().flush().ok();
    Ok(())
}

fn reports_cli(cmd: ReportsCommand) -> anyhow::Result<()> {
    match cmd {
        ReportsCommand::List(args) => {
            let dir = resolve_dir(&args);
            let all = report::load_all(&dir);
            println!("{}", report::format_report_list(&all, &dir));
        }
        ReportsCommand::Show { id, args } => {
            let dir = resolve_dir(&args);
            let r = report::find_report(&dir, &id)
                .with_context(|| format!("no report matching '{id}' in {}", dir.display()))?;
            let path = report::report_path(&dir, &r.id);
            println!("{}", report::format_report_text(&r, Some(&path)));
        }
        ReportsCommand::Delete { id, args } => {
            let dir = resolve_dir(&args);
            let r = report::find_report(&dir, &id)
                .with_context(|| format!("no report matching '{id}' in {}", dir.display()))?;
            let path = report::report_path(&dir, &r.id);
            std::fs::remove_file(&path).with_context(|| format!("deleting {}", path.display()))?;
            println!("deleted {}", path.display());
        }
        ReportsCommand::Clear { args, yes } => {
            let dir = resolve_dir(&args);
            let all = report::load_all(&dir);
            if all.is_empty() {
                println!("nothing to clear in {}", dir.display());
                return Ok(());
            }
            if !yes {
                print!(
                    "delete {} report(s) in {}? [y/N] ",
                    all.len(),
                    dir.display()
                );
                std::io::stdout().flush().ok();
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if !matches!(answer.trim(), "y" | "Y" | "yes") {
                    println!("aborted");
                    return Ok(());
                }
            }
            let mut n = 0;
            for r in &all {
                let path = report::report_path(&dir, &r.id);
                if std::fs::remove_file(&path).is_ok() {
                    n += 1;
                }
            }
            println!("deleted {n} report(s)");
        }
    }
    Ok(())
}

fn resolve_dir(args: &ReportsArgs) -> PathBuf {
    args.dir
        .clone()
        .unwrap_or_else(|| default_report_dir().unwrap_or_else(|| PathBuf::from(".netmon/reports")))
}
