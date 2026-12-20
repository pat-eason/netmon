use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::format::{human_bytes, human_bytes_u, human_dur, truncate};
use crate::state::Shared;

pub const SERIES_CAP: usize = 3000;

/// Where the next windowed report starts. Updated in place by `build_report`.
#[derive(Debug, Clone, Default)]
pub struct ReportCursor {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub tcp_retrans: u64,
    pub series_idx: usize,
    pub app_totals: HashMap<u32, (u64, u64)>,
    pub last_t: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PingReport {
    pub host: String,
    pub sent: u64,
    pub received: u64,
    pub lost: u64,
    pub loss_pct: f64,
    pub min_ms: Option<f64>,
    pub avg_ms: Option<f64>,
    pub max_ms: Option<f64>,
    pub jitter_ms: Option<f64>,
    /// Individual drop events in this window: seconds since run start (capped at 500).
    pub drops: Vec<f64>,
    /// Collector-side error (spawn failure, silently dead child) when present.
    pub error: Option<String>,
    pub score: f64,
    pub grade: String,
    pub grade_label: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AppReport {
    pub pid: u32,
    pub name: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SeriesReport {
    pub hosts: Vec<String>,
    /// Seconds since run start; parallel arrays, downsampled to at most SERIES_CAP points.
    pub t: Vec<f64>,
    pub rx_bps: Vec<f64>,
    pub tx_bps: Vec<f64>,
    pub lat_ms: Vec<Vec<Option<f64>>>,
    /// Per target: drop-event times (seconds since run start) for chart markers.
    pub drops: Vec<Vec<f64>>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Report {
    pub id: String,
    pub version: u32,
    /// "snapshot" (periodic window) or "final" (window since the last snapshot).
    pub kind: String,
    pub hostname: String,
    pub interface: String,
    pub apps_source: String,
    pub started_at: String,
    pub ended_at: String,
    pub run_secs: f64,
    pub window_start_secs: f64,
    pub window_secs: f64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
    pub avg_rx_bps: f64,
    pub avg_tx_bps: f64,
    /// Peaks are run-to-date, not windowed.
    pub peak_rx_bps: f64,
    pub peak_tx_bps: f64,
    pub tcp_retransmits: Option<u64>,
    pub ping: Vec<PingReport>,
    pub top_apps: Vec<AppReport>,
    pub series: SeriesReport,
}

/// ISP stability grade from loss, jitter and average latency.
/// Returns (score 0-100, letter, label).
pub fn stability_grade(
    loss_pct: f64,
    jitter_ms: f64,
    avg_ms: f64,
) -> (f64, &'static str, &'static str) {
    let mut score = 100.0;
    score -= (loss_pct * 6.0).min(60.0);
    score -= jitter_ms.min(30.0) * 0.8;
    score -= avg_ms.clamp(0.0, 200.0) * 0.05;
    score = score.clamp(0.0, 100.0).round();
    if score >= 90.0 {
        (score, "A", "Excellent")
    } else if score >= 78.0 {
        (score, "B", "Good")
    } else if score >= 62.0 {
        (score, "C", "Fair")
    } else if score >= 45.0 {
        (score, "D", "Poor")
    } else {
        (score, "F", "Unstable")
    }
}

/// Build a report covering the window `cursor.last_t .. now` and advance the cursor.
pub fn build_report(shared: &Shared, cursor: &mut ReportCursor, kind: &str) -> Report {
    let t2 = shared.now_t();
    let t1 = cursor.last_t.min(t2);
    let win = (t2 - t1).max(1e-9);
    let rx = shared.iface_rx_bytes.saturating_sub(cursor.rx_bytes);
    let tx = shared.iface_tx_bytes.saturating_sub(cursor.tx_bytes);

    let mut ping_reports = Vec::new();
    for p in &shared.pings {
        let win_evs: Vec<(u64, Option<f64>)> = p
            .events
            .iter()
            .filter(|(t, _, _)| *t > t1 && *t <= t2)
            .map(|(_, sq, r)| (*sq, *r))
            .collect();
        let evs: Vec<f64> = win_evs.iter().filter_map(|(_, r)| *r).collect();
        let recv = evs.len() as u64;
        // sent from the observed icmp_seq range; fall back to a time estimate only
        // when the window holds no observations at all (e.g. target fully down).
        let seq_sent = match (
            win_evs.iter().map(|(s, _)| *s).min(),
            win_evs.iter().map(|(s, _)| *s).max(),
        ) {
            (Some(mn), Some(mx)) if mx >= mn => mx - mn + 1,
            _ => 0,
        };
        let mut sent = if p.error.is_some() {
            0
        } else if win_evs.is_empty() {
            (win / p.interval).floor() as u64
        } else {
            seq_sent
        };
        if recv > sent {
            sent = recv;
        }
        let lost = sent.saturating_sub(recv);
        let loss_pct = if sent > 0 {
            lost as f64 * 100.0 / sent as f64
        } else {
            0.0
        };
        let (min, max, sum) = evs
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY, 0.0), |(mn, mx, s), r| {
                (mn.min(*r), mx.max(*r), s + *r)
            });
        let (min_ms, max_ms, avg_ms) = if evs.is_empty() {
            (None, None, None)
        } else {
            (Some(min), Some(max), Some(sum / evs.len() as f64))
        };
        // RFC3550-style jitter across the window.
        let mut jitter = 0.0;
        for w in evs.windows(2) {
            let d = (w[1] - w[0]).abs();
            jitter += (d - jitter) / 16.0;
        }
        let jitter_ms = if evs.len() >= 2 { Some(jitter) } else { None };
        // A broken probe gets no grade — an honest "?" beats a misleading A.
        let (score, grade, label) = if p.error.is_some() {
            (0.0, "?", "probe error")
        } else {
            stability_grade(
                loss_pct,
                jitter_ms.unwrap_or(p.jitter),
                avg_ms.unwrap_or(0.0),
            )
        };
        // Individual drop events in this window (t = seconds since run start).
        let drops: Vec<f64> = p
            .loss_events
            .iter()
            .filter(|(t, _)| *t > t1 && *t <= t2)
            .map(|(t, _)| *t)
            .take(500)
            .collect();
        ping_reports.push(PingReport {
            host: p.host.clone(),
            sent,
            received: recv,
            lost,
            loss_pct,
            min_ms,
            avg_ms,
            max_ms,
            jitter_ms,
            drops,
            error: p.error.clone(),
            score,
            grade: grade.to_string(),
            grade_label: label.to_string(),
        });
    }

    let tcp = shared
        .tcp_retrans
        .map(|c| c.saturating_sub(cursor.tcp_retrans));

    // Group window deltas by friendly name (all Chrome helpers → one row).
    let mut grouped: HashMap<String, (u64, u64, u32)> = HashMap::new();
    for (pid, (name, crx, ctx)) in &shared.app_totals {
        let (prx, ptx) = cursor.app_totals.get(pid).copied().unwrap_or((0, 0));
        let drx = crx.saturating_sub(prx);
        let dtx = ctx.saturating_sub(ptx);
        if drx + dtx > 0 {
            let e = grouped.entry(name.clone()).or_insert((0, 0, *pid));
            e.0 = e.0.saturating_add(drx);
            e.1 = e.1.saturating_add(dtx);
        }
    }
    let mut apps: Vec<AppReport> = grouped
        .into_iter()
        .map(|(name, (rx_bytes, tx_bytes, pid))| AppReport {
            pid,
            name,
            rx_bytes,
            tx_bytes,
        })
        .collect();
    apps.sort_by_key(|a| std::cmp::Reverse(a.rx_bytes.saturating_add(a.tx_bytes)));
    apps.truncate(40);

    let from = cursor.series_idx.min(shared.series_t.len());
    let (t_d, rx_d, tx_d) = downsample3(
        &shared.series_t[from..],
        &shared.series_rx[from.min(shared.series_rx.len())..],
        &shared.series_tx[from.min(shared.series_tx.len())..],
        SERIES_CAP,
    );
    let lat_d: Vec<Vec<Option<f64>>> = shared
        .series_lat
        .iter()
        .map(|arr| downsample_opt(&arr[from.min(arr.len())..], SERIES_CAP))
        .collect();

    let ended = Local::now();
    let id = format!(
        "netmon-{}-{kind}-{}s",
        ended.format("%Y%m%d-%H%M%S"),
        win.round() as u64
    );

    cursor.rx_bytes = shared.iface_rx_bytes;
    cursor.tx_bytes = shared.iface_tx_bytes;
    cursor.tcp_retrans = shared.tcp_retrans.unwrap_or(cursor.tcp_retrans);
    cursor.series_idx = shared.series_t.len();
    cursor.app_totals = shared
        .app_totals
        .iter()
        .map(|(p, (_, rx, tx))| (*p, (*rx, *tx)))
        .collect();
    cursor.last_t = t2;

    Report {
        id,
        version: 1,
        kind: kind.to_string(),
        hostname: sysinfo::System::host_name().unwrap_or_else(|| "unknown".to_string()),
        interface: shared
            .target_iface
            .clone()
            .unwrap_or_else(|| "?".to_string()),
        apps_source: shared.apps_source.clone(),
        started_at: shared.started_at.to_rfc3339(),
        ended_at: ended.to_rfc3339(),
        run_secs: t2,
        window_start_secs: t1,
        window_secs: win,
        total_rx_bytes: rx,
        total_tx_bytes: tx,
        avg_rx_bps: rx as f64 / win,
        avg_tx_bps: tx as f64 / win,
        peak_rx_bps: shared.peak_rx,
        peak_tx_bps: shared.peak_tx,
        tcp_retransmits: tcp,
        ping: ping_reports,
        top_apps: apps,
        series: SeriesReport {
            hosts: shared.pings.iter().map(|p| p.host.clone()).collect(),
            t: t_d,
            rx_bps: rx_d,
            tx_bps: tx_d,
            lat_ms: lat_d,
            drops: shared
                .pings
                .iter()
                .map(|p| {
                    p.loss_events
                        .iter()
                        .filter(|(t, _)| *t > t1 && *t <= t2)
                        .map(|(t, _)| *t)
                        .take(500)
                        .collect()
                })
                .collect(),
        },
    }
}

fn downsample3(t: &[f64], rx: &[f64], tx: &[f64], cap: usize) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let n = t.len();
    if n <= cap {
        return (t.to_vec(), rx.to_vec(), tx.to_vec());
    }
    let bucket = (n as f64 / cap as f64).ceil() as usize;
    let (mut out_t, mut out_rx, mut out_tx) = (Vec::new(), Vec::new(), Vec::new());
    let mut i = 0;
    while i < n {
        let end = (i + bucket).min(n);
        let cnt = (end - i) as f64;
        out_t.push(t[i..end].iter().sum::<f64>() / cnt);
        out_rx.push(rx[i..end].iter().sum::<f64>() / cnt);
        out_tx.push(tx[i..end].iter().sum::<f64>() / cnt);
        i = end;
    }
    (out_t, out_rx, out_tx)
}

fn downsample_opt(v: &[Option<f64>], cap: usize) -> Vec<Option<f64>> {
    let n = v.len();
    if n <= cap {
        return v.to_vec();
    }
    let bucket = (n as f64 / cap as f64).ceil() as usize;
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let end = (i + bucket).min(n);
        let vals: Vec<f64> = v[i..end].iter().filter_map(|x| *x).collect();
        out.push(if vals.is_empty() {
            None
        } else {
            Some(vals.iter().sum::<f64>() / vals.len() as f64)
        });
        i = end;
    }
    out
}

pub fn report_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

pub fn save_report(report: &Report, dir: &Path) -> anyhow::Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("creating report dir {}", dir.display()))?;
    let path = report_path(dir, &report.id);
    let json = serde_json::to_string_pretty(report)?;
    fs::write(&path, json).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

pub fn load_all(dir: &Path) -> Vec<Report> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "json") {
                if let Ok(text) = fs::read_to_string(&p) {
                    if let Ok(r) = serde_json::from_str::<Report>(&text) {
                        out.push(r);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.ended_at.cmp(&a.ended_at));
    out
}

pub fn find_report(dir: &Path, id: &str) -> Option<Report> {
    let all = load_all(dir);
    if let Some(r) = all.iter().find(|r| r.id == id) {
        return Some(r.clone());
    }
    let mut matches = all.into_iter().filter(|r| r.id.starts_with(id));
    let first = matches.next()?;
    if matches.next().is_some() {
        return None; // ambiguous prefix
    }
    Some(first)
}

/// Worst (highest) loss percentage across ping targets, or None when probing is off.
pub fn worst_loss(r: &Report) -> Option<f64> {
    r.ping.iter().map(|p| p.loss_pct).reduce(f64::max)
}

/// Worst (lowest score) stability grade across ping targets.
pub fn worst_grade(r: &Report) -> Option<&PingReport> {
    r.ping.iter().min_by(|a, b| {
        a.score
            .partial_cmp(&b.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

fn fmt_opt_ms(v: Option<f64>) -> String {
    v.map(|x| format!("{:.1}", x))
        .unwrap_or_else(|| "-".to_string())
}

pub fn format_report_text(r: &Report, path: Option<&Path>) -> String {
    let mut out = String::new();
    out.push_str(&format!("REPORT {} ({})\n", r.id, r.kind));
    out.push_str(&format!(
        "  host {} · iface {} · apps source: {}\n",
        r.hostname, r.interface, r.apps_source
    ));
    out.push_str(&format!(
        "  window {} → {} · {} (run uptime {})\n",
        r.started_at,
        r.ended_at,
        human_dur(r.window_secs),
        human_dur(r.run_secs)
    ));
    out.push_str(&format!(
        "  totals  ↓ {}  ↑ {}\n",
        human_bytes_u(r.total_rx_bytes),
        human_bytes_u(r.total_tx_bytes)
    ));
    out.push_str(&format!(
        "  avg     ↓ {}/s  ↑ {}/s    peak (run) ↓ {}/s  ↑ {}/s\n",
        human_bytes(r.avg_rx_bps),
        human_bytes(r.avg_tx_bps),
        human_bytes(r.peak_rx_bps),
        human_bytes(r.peak_tx_bps)
    ));
    if let Some(n) = r.tcp_retransmits {
        out.push_str(&format!("  TCP retransmits in window: {n}\n"));
    }
    if r.ping.is_empty() {
        out.push_str("  ICMP probing disabled\n");
    } else {
        out.push_str("  ISP stability (ICMP):\n");
        for p in &r.ping {
            let err_note = p
                .error
                .as_ref()
                .map(|e| format!("  ERROR: {e}"))
                .unwrap_or_default();
            let drop_note = if p.drops.is_empty() {
                String::new()
            } else if p.drops.len() <= 4 {
                format!(
                    "  drops {} @ {}",
                    p.drops.len(),
                    p.drops
                        .iter()
                        .map(|t| human_dur(*t))
                        .collect::<Vec<_>>()
                        .join("/")
                )
            } else {
                format!(
                    "  drops {} (last @ {})",
                    p.drops.len(),
                    human_dur(*p.drops.last().unwrap_or(&0.0))
                )
            };
            out.push_str(&format!(
                "    {:<15} sent {:>5} recv {:>5} lost {:>4} ({:>5.1}%)  rtt {}/{}/{} ms  jitter {} ms  → {} {} ({:.0}){}{}\n",
                p.host,
                p.sent,
                p.received,
                p.lost,
                p.loss_pct,
                fmt_opt_ms(p.min_ms),
                fmt_opt_ms(p.avg_ms),
                fmt_opt_ms(p.max_ms),
                fmt_opt_ms(p.jitter_ms),
                p.grade,
                p.grade_label,
                p.score,
                drop_note,
                err_note
            ));
        }
    }
    if !r.top_apps.is_empty() {
        out.push_str("  Top apps (window bytes):\n");
        for (i, a) in r.top_apps.iter().take(10).enumerate() {
            out.push_str(&format!(
                "    {:>2}. {:<30} pid {:<7} ↓ {:>10}  ↑ {:>10}\n",
                i + 1,
                truncate(&a.name, 30),
                a.pid,
                human_bytes_u(a.rx_bytes),
                human_bytes_u(a.tx_bytes)
            ));
        }
    }
    if let Some(p) = path {
        out.push_str(&format!("  saved: {}\n", p.display()));
    }
    out
}

pub fn format_report_list(all: &[Report], dir: &Path) -> String {
    if all.is_empty() {
        return format!("no reports saved yet in {}", dir.display());
    }
    let mut out = format!("{} report(s) in {}\n\n", all.len(), dir.display());
    out.push_str(&format!(
        "{:<40} {:<9} {:<17} {:>9} {:>10} {:>10} {:>7}  {}\n",
        "ID", "KIND", "ENDED", "WINDOW", "AVG ↓", "AVG ↑", "LOSS", "GRADE"
    ));
    for r in all {
        let ended = DateTime::parse_from_rfc3339(&r.ended_at)
            .map(|d| d.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|_| r.ended_at.clone());
        let loss = worst_loss(r)
            .map(|l| format!("{:.1}%", l))
            .unwrap_or_else(|| "-".to_string());
        let grade = worst_grade(r)
            .map(|p| format!("{} ({:.0})", p.grade, p.score))
            .unwrap_or_else(|| "-".to_string());
        out.push_str(&format!(
            "{:<40} {:<9} {:<17} {:>9} {:>10} {:>10} {:>7}  {}\n",
            truncate(&r.id, 40),
            r.kind,
            ended,
            human_dur(r.window_secs),
            format!("{}/s", human_bytes(r.avg_rx_bps)),
            format!("{}/s", human_bytes(r.avg_tx_bps)),
            loss,
            grade
        ));
    }
    out
}
