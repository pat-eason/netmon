use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::cli::{parse_monitor_duration, RunArgs};

pub struct Config {
    pub duration: Option<Duration>,
    pub interval: f64,
    pub interface: Option<String>,
    pub ping_targets: Vec<String>,
    pub ping_interval: f64,
    pub snapshot_interval: u64,
    pub report_dir: PathBuf,
    pub headless: bool,
    pub top: usize,
}

impl Config {
    pub fn resolve(args: RunArgs) -> anyhow::Result<Self> {
        let duration = match args.duration.as_deref() {
            Some(d) => parse_monitor_duration(d)?.map(|d| d.max(Duration::from_secs(1))),
            None => None,
        };
        let interval = args.interval.clamp(0.25, 60.0);
        let ping_interval = args.ping_interval.max(1.0).round();
        let mut ping_targets = if args.no_ping {
            Vec::new()
        } else if args.ping_target.is_empty() {
            vec!["1.1.1.1".to_string(), "8.8.8.8".to_string()]
        } else {
            args.ping_target.clone()
        };
        // --with-gateway: add the router as a target so loss can be segmented
        // (device link vs router vs ISP).
        if args.with_gateway && !args.no_ping {
            if let Some(gw) = detect_default_gateway() {
                if !gw.is_empty() && !ping_targets.contains(&gw) {
                    ping_targets.insert(0, gw);
                }
            }
        }
        let report_dir = args.report_dir.clone().unwrap_or_else(|| {
            default_report_dir().unwrap_or_else(|| PathBuf::from(".netmon/reports"))
        });
        Ok(Self {
            duration,
            interval,
            interface: args.interface.clone(),
            ping_targets,
            ping_interval,
            snapshot_interval: args.snapshot_interval,
            report_dir,
            headless: args.headless,
            top: args.top.max(1),
        })
    }
}

pub fn default_report_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "netmon").map(|d| d.data_dir().join("reports"))
}

/// Interface carrying the default route (macOS: `route -n get default`, Linux: `ip route`).
pub fn detect_default_interface() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("route")
            .args(["-n", "get", "default"])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("interface:") {
                let name = rest.trim().to_string();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let out = Command::new("ip")
            .args(["route", "show", "default"])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let toks: Vec<&str> = text.split_whitespace().collect();
        if let Some(i) = toks.iter().position(|t| *t == "dev") {
            if let Some(name) = toks.get(i + 1) {
                return Some((*name).to_string());
            }
        }
    }
    None
}

/// IP of the default-route gateway (macOS: `route -n get default`, Linux: `ip route`).
pub fn detect_default_gateway() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("route")
            .args(["-n", "get", "default"])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("gateway:") {
                let gw = rest.trim().to_string();
                if !gw.is_empty() {
                    return Some(gw);
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let out = Command::new("ip")
            .args(["route", "show", "default"])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let toks: Vec<&str> = text.split_whitespace().collect();
        if let Some(i) = toks.iter().position(|t| *t == "via") {
            if let Some(gw) = toks.get(i + 1) {
                return Some((*gw).to_string());
            }
        }
    }
    None
}
