use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::state::{lock_shared, SharedRef};

const POLL_SECS: u64 = 5;

/// Tracks cumulative TCP data-packet retransmits (a real-world packet-loss signal
/// for actual app traffic, complementing the ICMP probes).
pub fn spawn(shared: SharedRef) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut prev: Option<u64> = None;
        while lock_shared(&shared).running.load(Ordering::Relaxed) {
            // Sleep in short slices so shutdown is prompt.
            for _ in 0..POLL_SECS * 5 {
                if !lock_shared(&shared).running.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_millis(200));
            }
            let Some(cum) = read_cumulative_retransmits() else {
                continue;
            };
            let mut s = lock_shared(&shared);
            let rate = match prev {
                Some(p) => cum.saturating_sub(p) as f64 / POLL_SECS as f64,
                None => 0.0,
            };
            prev = Some(cum);
            s.tcp_retrans = Some(cum);
            s.tcp_rate = rate;
        }
    })
}

#[cfg(target_os = "macos")]
fn read_cumulative_retransmits() -> Option<u64> {
    let out = Command::new("netstat")
        .args(["-s", "-p", "tcp"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        // Current macOS: "0 data packet (0 byte) retransmitted"
        // Older macOS:   "123 data packets retransmitted"
        if line.contains("retransmitted") && line.contains("data packet") {
            if let Some(n) = line
                .split_whitespace()
                .find_map(|tok| tok.parse::<u64>().ok())
            {
                return Some(n);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_cumulative_retransmits() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/net/snmp").ok()?;
    let mut tcp_lines = text.lines().filter(|l| l.starts_with("Tcp:"));
    let header = tcp_lines.next()?;
    let values = tcp_lines.next()?;
    let cols: Vec<&str> = header.split_whitespace().collect();
    let vals: Vec<&str> = values.split_whitespace().collect();
    let idx = cols.iter().position(|c| *c == "RetransSegs")?;
    vals.get(idx)?.parse().ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_cumulative_retransmits() -> Option<u64> {
    None
}
