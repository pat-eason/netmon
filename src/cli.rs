use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "netmon",
    version,
    about = "Interactive network monitor: per-app bandwidth, packet loss, and ISP stability"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    #[command(flatten)]
    pub run: RunArgs,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Start monitoring (default when no subcommand is given)
    Run(RunArgs),
    /// Manage saved reports
    Reports {
        #[command(subcommand)]
        command: ReportsCommand,
    },
    /// List devices seen on the local network (ARP cache; optional subnet sweep)
    Devices {
        /// Probe every address in the local subnet first, so quiet devices
        /// (a console mid-game) appear even if this machine never talked to them
        #[arg(long)]
        sweep: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ReportsCommand {
    /// List saved reports (newest first)
    List(ReportsArgs),
    /// Show one saved report (accepts the full id or a unique prefix)
    Show {
        id: String,
        #[command(flatten)]
        args: ReportsArgs,
    },
    /// Delete one saved report
    Delete {
        id: String,
        #[command(flatten)]
        args: ReportsArgs,
    },
    /// Delete all saved reports
    Clear {
        #[command(flatten)]
        args: ReportsArgs,
        /// Do not ask for confirmation
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args, Debug, Clone)]
pub struct ReportsArgs {
    /// Report directory (default: the same directory `run` saves to)
    #[arg(long, value_name = "PATH")]
    pub dir: Option<PathBuf>,
}

#[derive(Args, Debug, Clone)]
pub struct RunArgs {
    /// How long to monitor: e.g. 60, 90s, 5m, 1h30m. Omit (or pass 0/inf) to run indefinitely
    #[arg(short = 'd', long, value_name = "DURATION")]
    pub duration: Option<String>,

    /// Sampling interval in seconds for throughput and per-app stats
    #[arg(short = 'i', long, default_value = "1", value_name = "SECS")]
    pub interval: f64,

    /// Interface to treat as the ISP link (default: auto-detect the default route)
    #[arg(long, value_name = "NAME")]
    pub interface: Option<String>,

    /// Ping target for loss/latency probing; repeatable (default: 1.1.1.1 and 8.8.8.8)
    #[arg(long, value_name = "HOST")]
    pub ping_target: Vec<String>,

    /// Seconds between pings per target (minimum 1)
    #[arg(long, default_value = "1", value_name = "SECS")]
    pub ping_interval: f64,

    /// Disable ICMP ping probing entirely
    #[arg(long)]
    pub no_ping: bool,

    /// Also ping the detected LAN gateway, so you can segment loss:
    /// device link vs router vs ISP
    #[arg(long)]
    pub with_gateway: bool,

    /// Auto-save a snapshot report every N seconds (0 disables; default 300)
    #[arg(long, default_value = "300", value_name = "SECS")]
    pub snapshot_interval: u64,

    /// Directory for saved reports
    #[arg(long, value_name = "PATH")]
    pub report_dir: Option<PathBuf>,

    /// No TUI; print one-line stats periodically (useful for pipes and CI)
    #[arg(long)]
    pub headless: bool,

    /// Number of apps kept in the live table
    #[arg(long, default_value = "40")]
    pub top: usize,
}

/// Parse a monitor duration. Bare numbers are seconds; `0`/`inf`/`indefinite` mean
/// "run forever" (returns `None`). Otherwise delegate to humantime (`5m`, `1h30m`, ...).
pub fn parse_monitor_duration(s: &str) -> anyhow::Result<Option<std::time::Duration>> {
    let s = s.trim();
    match s.to_ascii_lowercase().as_str() {
        "0" | "inf" | "infinite" | "indefinite" | "forever" | "none" => return Ok(None),
        _ => {}
    }
    if let Ok(secs) = s.parse::<f64>() {
        if secs <= 0.0 {
            return Ok(None);
        }
        return Ok(Some(std::time::Duration::from_secs_f64(secs)));
    }
    let d = humantime::parse_duration(s)
        .map_err(|e| anyhow::anyhow!("invalid duration '{s}': {e} (try 90, 90s, 5m, 1h30m)"))?;
    if d.is_zero() {
        return Ok(None);
    }
    Ok(Some(d))
}
