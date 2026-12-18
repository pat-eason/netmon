use std::collections::HashMap;
use std::process::Child;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use chrono::{DateTime, Local};

use crate::config::Config;

pub type SharedRef = Arc<Mutex<Shared>>;

/// Poison-tolerant lock: a panicked collector must not take the whole tool down.
pub fn lock_shared(s: &SharedRef) -> MutexGuard<'_, Shared> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Debug)]
pub struct AppStat {
    pub pid: u32,
    pub name: String,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct IfStat {
    pub name: String,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct PingTarget {
    pub host: String,
    pub interval: f64,
    pub spawned_at: f64,
    pub recv: u64,
    pub sum: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// RFC3550-style interarrival jitter (EWMA of |rtt delta| / 16).
    pub jitter: f64,
    pub last_rtt: Option<f64>,
    pub last_reply_t: Option<f64>,
    /// Lowest/highest icmp_seq observed so far (replies AND macOS timeout lines).
    /// sent = max_seq - min_seq + 1, which never counts the in-flight packet.
    pub min_seq: Option<u64>,
    pub max_seq: Option<u64>,
    /// (t seconds since start, icmp_seq, rtt ms or None for an observed timeout)
    /// for every accounted packet — used for windowed reports.
    pub events: Vec<(f64, u64, Option<f64>)>,
    pub error: Option<String>,
}

impl PingTarget {
    pub fn new(host: String, interval: f64) -> Self {
        Self {
            host,
            interval,
            spawned_at: 0.0,
            recv: 0,
            sum: 0.0,
            min: None,
            max: None,
            jitter: 0.0,
            last_rtt: None,
            last_reply_t: None,
            min_seq: None,
            max_seq: None,
            events: Vec::new(),
            error: None,
        }
    }

    pub fn observe_seq(&mut self, seq: u64) {
        self.min_seq = Some(self.min_seq.map_or(seq, |m| m.min(seq)));
        self.max_seq = Some(self.max_seq.map_or(seq, |m| m.max(seq)));
    }

    pub fn seq_sent(&self) -> u64 {
        match (self.min_seq, self.max_seq) {
            (Some(mn), Some(mx)) if mx >= mn => mx - mn + 1,
            _ => 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PingStat {
    pub host: String,
    pub sent: u64,
    pub lost: u64,
    pub loss_pct: f64,
    pub min_ms: Option<f64>,
    pub avg_ms: Option<f64>,
    pub max_ms: Option<f64>,
    pub jitter_ms: f64,
    pub last_rtt_ms: Option<f64>,
    pub down: bool,
    pub error: Option<String>,
}

/// Cheap projection of `Shared` for one UI frame.
#[derive(Clone, Debug)]
pub struct ViewData {
    pub uptime: f64,
    pub interval: f64,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub peak_rx: f64,
    pub peak_tx: f64,
    pub apps: Vec<AppStat>,
    pub apps_source: String,
    pub interfaces: Vec<IfStat>,
    pub target_iface: Option<String>,
    pub pings: Vec<PingStat>,
    pub tcp_retrans: Option<u64>,
    pub tcp_rate: f64,
    pub chart_t0: f64,
    pub chart_t1: f64,
    pub chart_rx: Vec<(f64, f64)>,
    pub chart_tx: Vec<(f64, f64)>,
    /// One point series per ping target (loss ticks are simply absent).
    pub chart_lat: Vec<Vec<(f64, f64)>>,
    pub last_error: Option<String>,
}

pub struct Shared {
    pub running: Arc<AtomicBool>,
    /// Child processes (nettop/ping) registered so shutdown can kill them.
    pub children: Vec<Arc<Mutex<Child>>>,
    pub start: Instant,
    pub started_at: DateTime<Local>,
    pub interval: f64,
    pub target_iface: Option<String>,
    pub iface_explicit: bool,
    pub apps_source: String,
    pub apps: Vec<AppStat>,
    /// pid -> (display name, cumulative rx bytes, cumulative tx bytes)
    pub app_totals: HashMap<u32, (String, u64, u64)>,
    pub interfaces: Vec<IfStat>,
    /// Cumulative bytes on the target (ISP-link) interface since start.
    pub iface_rx_bytes: u64,
    pub iface_tx_bytes: u64,
    pub cur_rx_bps: f64,
    pub cur_tx_bps: f64,
    pub peak_rx: f64,
    pub peak_tx: f64,
    pub pings: Vec<PingTarget>,
    /// Cumulative TCP retransmitted data packets (from netstat -s / /proc/net/snmp).
    pub tcp_retrans: Option<u64>,
    pub tcp_rate: f64,
    /// Full-run series, aligned by index: time, rx B/s, tx B/s on the target interface.
    pub series_t: Vec<f64>,
    pub series_rx: Vec<f64>,
    pub series_tx: Vec<f64>,
    /// Per ping target: rtt at each series tick (None = no fresh reply that tick).
    pub series_lat: Vec<Vec<Option<f64>>>,
    pub last_error: Option<String>,
}

impl Shared {
    pub fn new(cfg: &Config, running: Arc<AtomicBool>) -> Self {
        let pings: Vec<PingTarget> = cfg
            .ping_targets
            .iter()
            .map(|h| PingTarget::new(h.clone(), cfg.ping_interval))
            .collect();
        let series_lat = vec![Vec::new(); pings.len()];
        Self {
            running,
            children: Vec::new(),
            start: Instant::now(),
            started_at: Local::now(),
            interval: cfg.interval,
            target_iface: cfg
                .interface
                .clone()
                .or_else(crate::config::detect_default_interface),
            iface_explicit: cfg.interface.is_some(),
            apps_source: "detecting…".to_string(),
            apps: Vec::new(),
            app_totals: HashMap::new(),
            interfaces: Vec::new(),
            iface_rx_bytes: 0,
            iface_tx_bytes: 0,
            cur_rx_bps: 0.0,
            cur_tx_bps: 0.0,
            peak_rx: 0.0,
            peak_tx: 0.0,
            pings,
            tcp_retrans: None,
            tcp_rate: 0.0,
            series_t: Vec::new(),
            series_rx: Vec::new(),
            series_tx: Vec::new(),
            series_lat,
            last_error: None,
        }
    }

    pub fn now_t(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    pub fn register_child(&mut self, child: Child) {
        self.children.push(Arc::new(Mutex::new(child)));
    }

    pub fn kill_children(&mut self) {
        for c in self.children.iter() {
            if let Ok(mut c) = c.lock() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    /// Snapshot ping metrics. `sent` is derived from the observed icmp_seq range
    /// (macOS prints explicit timeout lines carrying the seq; Linux stays silent on
    /// loss but later replies reveal the gap), so the in-flight packet is never
    /// counted as lost.
    pub fn ping_stats(&self) -> Vec<PingStat> {
        let now = self.now_t();
        self.pings
            .iter()
            .map(|p| {
                let mut sent = if p.error.is_some() { 0 } else { p.seq_sent() };
                if sent < p.recv {
                    sent = p.recv;
                }
                let lost = sent.saturating_sub(p.recv);
                let loss_pct = if sent > 0 {
                    lost as f64 * 100.0 / sent as f64
                } else {
                    0.0
                };
                let avg_ms = if p.recv > 0 {
                    Some(p.sum / p.recv as f64)
                } else {
                    None
                };
                let stale = match p.last_reply_t {
                    Some(t) => now - t > 15.0,
                    None => now - p.spawned_at > 15.0,
                };
                let down = p.error.is_some() || (stale && now - p.spawned_at > 15.0);
                PingStat {
                    host: p.host.clone(),
                    sent,
                    lost,
                    loss_pct,
                    min_ms: p.min,
                    avg_ms,
                    max_ms: p.max,
                    jitter_ms: p.jitter,
                    last_rtt_ms: p.last_rtt,
                    down,
                    error: p.error.clone(),
                }
            })
            .collect()
    }

    /// Build one UI frame. `window_secs <= 0` skips chart data (headless mode).
    pub fn view(&self, window_secs: f64) -> ViewData {
        let now = self.now_t();
        let mut chart_rx = Vec::new();
        let mut chart_tx = Vec::new();
        let mut chart_lat: Vec<Vec<(f64, f64)>> = Vec::new();
        let mut t0 = 0.0;
        if window_secs > 0.0 {
            t0 = (now - window_secs).max(0.0);
            let idx = self.series_t.partition_point(|t| *t < t0);
            chart_rx = self.series_t[idx..]
                .iter()
                .zip(self.series_rx[idx..].iter())
                .map(|(t, v)| (*t, *v))
                .collect();
            chart_tx = self.series_t[idx..]
                .iter()
                .zip(self.series_tx[idx..].iter())
                .map(|(t, v)| (*t, *v))
                .collect();
            chart_lat = self
                .series_lat
                .iter()
                .map(|arr| {
                    let from = idx.min(arr.len());
                    self.series_t[from..]
                        .iter()
                        .zip(arr[from..].iter())
                        .filter_map(|(t, v)| v.map(|v| (*t, v)))
                        .collect()
                })
                .collect();
        }
        ViewData {
            uptime: now,
            interval: self.interval,
            rx_bps: self.cur_rx_bps,
            tx_bps: self.cur_tx_bps,
            rx_bytes: self.iface_rx_bytes,
            tx_bytes: self.iface_tx_bytes,
            peak_rx: self.peak_rx,
            peak_tx: self.peak_tx,
            apps: self.apps.clone(),
            apps_source: self.apps_source.clone(),
            interfaces: self.interfaces.clone(),
            target_iface: self.target_iface.clone(),
            pings: self.ping_stats(),
            tcp_retrans: self.tcp_retrans,
            tcp_rate: self.tcp_rate,
            chart_t0: t0,
            chart_t1: now.max(t0 + 1.0),
            chart_rx,
            chart_tx,
            chart_lat,
            last_error: self.last_error.clone(),
        }
    }
}
