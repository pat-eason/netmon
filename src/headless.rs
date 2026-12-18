use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::format::{human_dur, human_rate};
use crate::report::{self, ReportCursor};
use crate::state::{lock_shared, SharedRef};

/// Non-TUI mode: one status line per sample interval, snapshot reports on schedule.
pub fn run(shared: &SharedRef, cfg: &Config, deadline: Option<Instant>, cursor: &mut ReportCursor) {
    println!(
        "netmon headless · iface {} · interval {}s · {}",
        cfg.interface.clone().unwrap_or_else(|| "auto".to_string()),
        cfg.interval,
        match cfg.duration {
            Some(d) => format!("duration {}", human_dur(d.as_secs_f64())),
            None => "indefinite (ctrl-c to stop)".to_string(),
        }
    );
    let mut last_snap = 0.0f64;
    loop {
        std::thread::sleep(Duration::from_secs_f64(cfg.interval));
        let uptime;
        {
            let s = lock_shared(shared);
            if !s.running.load(Ordering::Relaxed) {
                break;
            }
            uptime = s.now_t();
            let v = s.view(0.0);
            let top3: Vec<String> = v
                .apps
                .iter()
                .take(3)
                .filter(|a| a.rx_bps + a.tx_bps > 0.0)
                .map(|a| {
                    format!(
                        "{} {}↓ {}↑",
                        a.name,
                        human_rate(a.rx_bps),
                        human_rate(a.tx_bps)
                    )
                })
                .collect();
            let pings: Vec<String> = v
                .pings
                .iter()
                .map(|p| {
                    if p.down {
                        format!("{} DOWN", p.host)
                    } else {
                        format!(
                            "{} {} loss {:.1}%{}",
                            p.host,
                            p.avg_ms
                                .map(|m| format!("{:.0}ms", m))
                                .unwrap_or_else(|| "-".to_string()),
                            p.loss_pct,
                            if p.drops > 0 {
                                format!(
                                    " {}drp(last {})",
                                    p.drops,
                                    human_dur(
                                        (v.uptime - p.last_drop_t.unwrap_or(v.uptime)).max(0.0)
                                    )
                                )
                            } else {
                                String::new()
                            }
                        )
                    }
                })
                .collect();
            println!(
                "[{:>9}] ↓ {:<11} ↑ {:<11} | {} | {} | tcp retrans {:.1}/s",
                human_dur(v.uptime),
                human_rate(v.rx_bps),
                human_rate(v.tx_bps),
                if top3.is_empty() {
                    "no app traffic".to_string()
                } else {
                    top3.join(", ")
                },
                if pings.is_empty() {
                    "ping off".to_string()
                } else {
                    pings.join(", ")
                },
                v.tcp_rate
            );
        }
        if let Some(dl) = deadline {
            if Instant::now() >= dl {
                break;
            }
        }
        if cfg.snapshot_interval > 0 && uptime - last_snap >= cfg.snapshot_interval as f64 {
            let r = {
                let s = lock_shared(shared);
                report::build_report(&s, cursor, "snapshot")
            };
            last_snap = cursor.last_t;
            match report::save_report(&r, &cfg.report_dir) {
                Ok(p) => println!("  [snapshot] {} → {}", r.id, p.display()),
                Err(e) => eprintln!("  [snapshot] failed: {e}"),
            }
        }
    }
}
