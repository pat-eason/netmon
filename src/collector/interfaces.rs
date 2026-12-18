use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sysinfo::Networks;

use crate::config::Config;
use crate::state::{lock_shared, IfStat, SharedRef};

/// Samples interface counters via `sysinfo`, computes per-tick throughput for the
/// target (default-route) interface, and appends the full-run chart series.
pub fn spawn(shared: SharedRef, cfg: &Config) -> JoinHandle<()> {
    let interval = cfg.interval;
    thread::spawn(move || {
        let mut networks = Networks::new_with_refreshed_list();
        let mut prev: HashMap<String, (u64, u64)> = networks
            .iter()
            .map(|(n, d)| (n.to_string(), (d.total_received(), d.total_transmitted())))
            .collect();
        let mut tgt_prev: Option<(u64, u64)> = None;
        let mut last = Instant::now();
        let mut tick: u64 = 0;

        while lock_shared(&shared).running.load(Ordering::Relaxed) {
            let nap = interval - last.elapsed().as_secs_f64();
            if nap > 0.0 {
                thread::sleep(Duration::from_secs_f64(nap));
            }
            tick += 1;
            if tick.is_multiple_of(30) {
                // Full list refresh (also drops interfaces that disappeared).
                networks.refresh(true);
            } else {
                networks.refresh(false);
            }
            let dt = last.elapsed().as_secs_f64().max(1e-6);
            last = Instant::now();

            let mut stats: Vec<IfStat> = Vec::new();
            let mut best: Option<(String, u64)> = None;
            for (name, data) in networks.iter() {
                let cur = (data.total_received(), data.total_transmitted());
                let (pr, pt) = prev.get(name).copied().unwrap_or(cur);
                prev.insert(name.to_string(), cur);
                let dr = cur.0.saturating_sub(pr);
                let dtx = cur.1.saturating_sub(pt);
                stats.push(IfStat {
                    name: name.to_string(),
                    rx_bps: dr as f64 / dt,
                    tx_bps: dtx as f64 / dt,
                    rx_bytes: cur.0,
                    tx_bytes: cur.1,
                });
                if !name.starts_with("lo") {
                    let tot = cur.0.saturating_add(cur.1);
                    if best.as_ref().is_none_or(|(_, b)| tot > *b) {
                        best = Some((name.to_string(), tot));
                    }
                }
            }
            stats.sort_by(|a, b| {
                (b.rx_bps + b.tx_bps)
                    .partial_cmp(&(a.rx_bps + a.tx_bps))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            let mut s = lock_shared(&shared);
            // Resolve the target interface: explicit --interface wins; otherwise the
            // non-loopback interface with the most cumulative traffic.
            let explicit_missing = s.iface_explicit
                && s.target_iface
                    .as_deref()
                    .is_none_or(|t| !prev.contains_key(t));
            if s.target_iface.is_none() || explicit_missing {
                let picked = best.as_ref().map(|(n, _)| n.clone());
                if explicit_missing {
                    if let (Some(want), Some(got)) = (&s.target_iface, &picked) {
                        s.last_error = Some(format!("interface '{want}' not found; using '{got}'"));
                    }
                }
                s.target_iface = picked;
                tgt_prev = s.target_iface.as_ref().and_then(|t| prev.get(t).copied());
            }

            let t = s.now_t();
            if let Some(tgt) = s.target_iface.clone() {
                if let Some(&cur) = prev.get(&tgt) {
                    let base = tgt_prev.unwrap_or(cur);
                    tgt_prev = Some(cur);
                    let dr = cur.0.saturating_sub(base.0);
                    let dtx = cur.1.saturating_sub(base.1);
                    let rx_bps = dr as f64 / dt;
                    let tx_bps = dtx as f64 / dt;
                    s.iface_rx_bytes = s.iface_rx_bytes.saturating_add(dr);
                    s.iface_tx_bytes = s.iface_tx_bytes.saturating_add(dtx);
                    s.cur_rx_bps = rx_bps;
                    s.cur_tx_bps = tx_bps;
                    s.peak_rx = s.peak_rx.max(rx_bps);
                    s.peak_tx = s.peak_tx.max(tx_bps);
                    s.series_t.push(t);
                    s.series_rx.push(rx_bps);
                    s.series_tx.push(tx_bps);
                    // Align a latency point per ping target with this tick.
                    let lats: Vec<Option<f64>> = s
                        .pings
                        .iter()
                        .map(|p| match p.last_reply_t {
                            Some(rt) if t - rt <= 10.0 => p.last_rtt,
                            _ => None,
                        })
                        .collect();
                    for (arr, point) in s.series_lat.iter_mut().zip(lats) {
                        arr.push(point);
                    }
                }
            }
            s.interfaces = stats;
        }
    })
}
