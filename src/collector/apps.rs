use std::collections::HashMap;
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use crate::names::friendly_process;
use std::sync::atomic::Ordering;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::state::{lock_shared, AppStat, SharedRef};

fn has_bin(bin: &str) -> bool {
    Command::new("which")
        .arg(bin)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
pub fn spawn(shared: SharedRef, cfg: &Config) -> Option<JoinHandle<()>> {
    spawn_nettop(shared, cfg)
}

#[cfg(target_os = "linux")]
pub fn spawn(shared: SharedRef, cfg: &Config) -> Option<JoinHandle<()>> {
    spawn_nethogs(shared, cfg)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn spawn(shared: SharedRef, _cfg: &Config) -> Option<JoinHandle<()>> {
    lock_shared(&shared).apps_source = "unavailable on this platform".to_string();
    None
}

/// macOS: stream `nettop` CSV logging mode.
///
/// `nettop -P -x -d -L 0 -s N -J bytes_in,bytes_out -n -t external` emits, every N
/// seconds, a header line `,bytes_in,bytes_out,` followed by one row per process:
/// `Name.<pid>,<bytes_in>,<bytes_out>,` where the values are deltas for that sample
/// (the very first block is cumulative-since-boot and is discarded). Names are
/// truncated to 15 chars by nettop, so full names are resolved via `ps` and cached.
#[cfg(target_os = "macos")]
fn spawn_nettop(shared: SharedRef, cfg: &Config) -> Option<JoinHandle<()>> {
    if !has_bin("nettop") {
        lock_shared(&shared).apps_source = "unavailable (nettop not found)".to_string();
        return None;
    }
    lock_shared(&shared).apps_source = "nettop".to_string();
    let secs = (cfg.interval.round() as u64).max(1);
    let top = cfg.top;
    Some(thread::spawn(move || {
        // nettop block-buffers its stdout when piped (data arrives in ~4KB chunks,
        // far too late for a live dashboard). Running it under `script -q /dev/null`
        // gives it a pty, which restores per-sample flushing; killing `script` also
        // terminates nettop (verified: no orphans).
        let mut cmd = if has_bin("script") {
            let mut c = Command::new("script");
            c.args(["-q", "/dev/null", "nettop"]);
            c
        } else {
            Command::new("nettop")
        };
        let mut child = match cmd
            .args([
                "-P",
                "-x",
                "-d",
                "-L",
                "0",
                "-s",
                &secs.to_string(),
                "-J",
                "bytes_in,bytes_out",
                "-n",
                "-t",
                "external",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                lock_shared(&shared).apps_source = format!("nettop spawn failed: {e}");
                return;
            }
        };
        let stdout = match child.stdout.take() {
            Some(o) => o,
            None => return,
        };
        lock_shared(&shared).register_child(child);

        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        // Rows accumulated for the block currently being read: (pid, truncated name, in, out).
        let mut pending: Vec<(u32, String, u64, u64)> = Vec::new();
        // The rows after header #1 are cumulative-since-boot; only blocks 2+ are deltas.
        let mut headers_seen: u64 = 0;
        let mut names: HashMap<u32, String> = HashMap::new();
        let mut last_ps: Option<Instant> = None;

        loop {
            if !lock_shared(&shared).running.load(Ordering::Relaxed) {
                break;
            }
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            // The pty injects control characters (\r line ends, an initial ^D^H^H);
            // strip them all before parsing.
            let cleaned: String = line.chars().filter(|c| !c.is_control()).collect();
            let l = cleaned.trim();
            if l.is_empty() {
                continue;
            }
            if l.starts_with(',') && l.contains("bytes_in") {
                // Sample boundary: commit the block just completed (blocks 2+).
                headers_seen += 1;
                if headers_seen >= 3 && !pending.is_empty() {
                    if last_ps.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
                        names = ps_name_map();
                        last_ps = Some(Instant::now());
                    }
                    commit(&shared, &pending, secs as f64, &names, top);
                }
                pending.clear();
                continue;
            }
            if headers_seen < 2 {
                // Rows of the cumulative first block — discard.
                continue;
            }
            if let Some(row) = parse_row(l) {
                pending.push(row);
            }
        }
        if lock_shared(&shared).running.load(Ordering::Relaxed) {
            let mut s = lock_shared(&shared);
            s.apps_source = format!("{} (nettop exited)", s.apps_source);
        }
    }))
}

/// Parse one nettop CSV row. Fields are split from the right so process names
/// containing commas survive; the pid is the numeric suffix after the last dot.
#[cfg(target_os = "macos")]
fn parse_row(l: &str) -> Option<(u32, String, u64, u64)> {
    let l = l.trim_end_matches(',');
    let mut it = l.rsplitn(3, ',');
    let out_s = it.next()?.trim();
    let in_s = it.next()?.trim();
    let name_pid = it.next()?.trim();
    let bytes_out: u64 = out_s.parse().ok()?;
    let bytes_in: u64 = in_s.parse().ok()?;
    let (name, pid) = match name_pid.rsplit_once('.') {
        Some((n, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            (n.to_string(), p.parse::<u32>().unwrap_or(0))
        }
        _ => (name_pid.to_string(), 0),
    };
    Some((pid, name, bytes_in, bytes_out))
}

#[cfg(target_os = "macos")]
fn ps_name_map() -> HashMap<u32, String> {
    let mut map = HashMap::new();
    if let Ok(out) = Command::new("ps")
        .args(["-axo", "pid=,comm="])
        .stderr(Stdio::null())
        .output()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let line = line.trim_start();
            if let Some((pid_s, path)) = line.split_once(char::is_whitespace) {
                if let Ok(pid) = pid_s.trim().parse::<u32>() {
                    let path = path.trim();
                    if !path.is_empty() {
                        // Full path: friendly_process() extracts the .app bundle from it.
                        map.insert(pid, path.to_string());
                    }
                }
            }
        }
    }
    map
}

fn commit(
    shared: &SharedRef,
    pending: &[(u32, String, u64, u64)],
    interval: f64,
    names: &HashMap<u32, String>,
    top: usize,
) {
    let mut s = lock_shared(shared);
    // Aggregate by friendly name: six Chrome helpers become one "Google Chrome"
    // row. Per-pid totals stay keyed by pid (reports diff them against the
    // cursor) but carry the friendly name so grouping is consistent.
    let mut by_name: HashMap<String, AppStat> = HashMap::new();
    let mut multi: HashSet<String> = HashSet::new();
    for (pid, trunc, bin, bout) in pending {
        let raw = names.get(pid).cloned().unwrap_or_else(|| trunc.clone());
        let name = friendly_process(&raw);
        let entry = s
            .app_totals
            .entry(*pid)
            .or_insert_with(|| (name.clone(), 0, 0));
        entry.0 = name.clone();
        entry.1 = entry.1.saturating_add(*bin);
        entry.2 = entry.2.saturating_add(*bout);
        let agg = by_name.entry(name.clone()).or_insert_with(|| AppStat {
            pid: *pid,
            name: name.clone(),
            rx_bps: 0.0,
            tx_bps: 0.0,
            rx_bytes: 0,
            tx_bytes: 0,
        });
        if agg.pid != *pid {
            multi.insert(name);
        }
        agg.rx_bps += *bin as f64 / interval;
        agg.tx_bps += *bout as f64 / interval;
    }
    // Cumulative totals span every pid ever seen under the same friendly name,
    // not just this tick's contributors.
    for (nm, rx, tx) in s.app_totals.values() {
        if let Some(a) = by_name.get_mut(nm) {
            a.rx_bytes += *rx;
            a.tx_bytes += *tx;
        }
    }
    let mut apps: Vec<AppStat> = by_name.into_values().collect();
    for a in &mut apps {
        if multi.contains(&a.name) {
            a.pid = 0; // several processes behind this name — the UI shows "-"
        }
    }
    apps.sort_by(|a, b| {
        (b.rx_bps + b.tx_bps)
            .partial_cmp(&(a.rx_bps + a.tx_bps))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    apps.truncate(top.max(1));
    s.apps = apps;
}

/// Linux (experimental): parse `nethogs -t` trace output. Requires nethogs and root.
#[cfg(target_os = "linux")]
fn spawn_nethogs(shared: SharedRef, cfg: &Config) -> Option<JoinHandle<()>> {
    if !has_bin("nethogs") {
        lock_shared(&shared).apps_source =
            "unavailable (install nethogs; requires root)".to_string();
        return None;
    }
    lock_shared(&shared).apps_source = "nethogs (experimental)".to_string();
    let secs = (cfg.interval.round() as u64).max(1);
    let top = cfg.top;
    Some(thread::spawn(move || {
        let mut child = match Command::new("nethogs")
            .args(["-t", "-d", &secs.to_string()])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                lock_shared(&shared).apps_source =
                    format!("nethogs spawn failed: {e} (requires root)");
                return;
            }
        };
        let stdout = match child.stdout.take() {
            Some(o) => o,
            None => return,
        };
        lock_shared(&shared).register_child(child);
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            if !lock_shared(&shared).running.load(Ordering::Relaxed) {
                break;
            }
            let Ok(line) = line else { break };
            // Trace format: <program-path> <pid> <uid> <sent-KB/s> <recv-KB/s>
            let toks: Vec<&str> = line.split_whitespace().collect();
            if toks.len() < 5 {
                continue;
            }
            let (Ok(pid), Ok(sent), Ok(recv)) = (
                toks[1].parse::<u32>(),
                toks[3].parse::<f64>(),
                toks[4].parse::<f64>(),
            ) else {
                continue;
            };
            let base = toks[0].rsplit('/').next().unwrap_or(toks[0]).to_string();
            let rx = (recv * 1024.0 * secs as f64) as u64;
            let tx = (sent * 1024.0 * secs as f64) as u64;
            let mut s = lock_shared(&shared);
            let entry = s.app_totals.entry(pid).or_insert((base.clone(), 0, 0));
            entry.0 = base.clone();
            entry.1 = entry.1.saturating_add(rx);
            entry.2 = entry.2.saturating_add(tx);
            s.apps.retain(|a| a.pid != pid);
            s.apps.push(AppStat {
                pid,
                name: base,
                rx_bps: recv * 1024.0,
                tx_bps: sent * 1024.0,
                rx_bytes: entry.1,
                tx_bytes: entry.2,
            });
            s.apps.sort_by(|a, b| {
                (b.rx_bps + b.tx_bps)
                    .partial_cmp(&(a.rx_bps + a.tx_bps))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            s.apps.truncate(top.max(1));
        }
    }))
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "macos")]
    use super::parse_row;

    #[cfg(target_os = "macos")]
    #[test]
    fn parses_simple_row() {
        assert_eq!(
            parse_row("syslogd.359,0,10912,"),
            Some((359, "syslogd".to_string(), 0, 10912))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn parses_dotted_names() {
        assert_eq!(
            parse_row("com.docker.back.58168,277135356,38110284,"),
            Some((58168, "com.docker.back".to_string(), 277135356, 38110284))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn parses_names_with_commas() {
        assert_eq!(
            parse_row("Foo, Bar.123,10,20,"),
            Some((123, "Foo, Bar".to_string(), 10, 20))
        );
    }
}
