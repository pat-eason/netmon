use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::thread::{self, JoinHandle};

use crate::config::Config;
use crate::state::{lock_shared, SharedRef};

/// One thread per ping target. Reads the system `ping` output line by line:
/// `time=X ms` replies feed RTT stats; loss comes from explicit macOS timeout
/// lines and from icmp_seq gaps (Linux's silent loss), so both platforms agree.
pub fn spawn(shared: SharedRef, cfg: &Config) -> Vec<JoinHandle<()>> {
    cfg.ping_targets
        .iter()
        .enumerate()
        .map(|(idx, host)| spawn_one(shared.clone(), idx, host.clone(), cfg.ping_interval))
        .collect()
}

/// Spawn the collector thread for one target. `idx` must be the target's slot
/// in `Shared::pings` (created by `Shared::new` or `Shared::add_ping_target`).
pub fn spawn_one(shared: SharedRef, idx: usize, host: String, interval: f64) -> JoinHandle<()> {
    thread::spawn(move || run_target(shared, idx, host, interval))
}

fn run_target(shared: SharedRef, idx: usize, host: String, interval: f64) {
    let int_str = format!("{}", interval.round().max(1.0) as u64);
    let mut child = match Command::new("ping")
        .arg("-i")
        .arg(&int_str)
        .arg(&host)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let mut s = lock_shared(&shared);
            if let Some(p) = s.pings.get_mut(idx) {
                p.error = Some(format!("failed to spawn ping: {e}"));
            }
            return;
        }
    };
    let stdout = match child.stdout.take() {
        Some(o) => o,
        None => return,
    };
    // Drain the child's stderr so its own complaints (e.g. sendto failures
    // after an ARP flood) surface in the header instead of vanishing into a
    // mysterious 100% loss. Transient by design: last_error, not p.error.
    if let Some(stderr) = child.stderr.take() {
        let shared2 = shared.clone();
        let host2 = host.clone();
        thread::spawn(move || {
            let mut r = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match r.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let msg = line.trim().to_string();
                if msg.is_empty() {
                    continue;
                }
                lock_shared(&shared2).last_error = Some(format!("ping {host2}: {msg}"));
            }
        });
    }
    {
        let mut s = lock_shared(&shared);
        let t = s.now_t();
        s.register_child(child);
        if let Some(p) = s.pings.get_mut(idx) {
            p.spawned_at = t;
        }
    }

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        if !lock_shared(&shared).running.load(Ordering::Relaxed) {
            break;
        }
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if let Some(rtt) = parse_time_ms(&line) {
            let seq = parse_seq(&line);
            let mut s = lock_shared(&shared);
            let t = s.now_t();
            if let Some(p) = s.pings.get_mut(idx) {
                if let Some(sq) = seq {
                    // A reply that skipped seqs reveals earlier silent losses (Linux).
                    p.note_gap_before(t, sq);
                    p.observe_seq(sq);
                }
                p.recv += 1;
                p.sum += rtt;
                p.min = Some(p.min.map_or(rtt, |m| m.min(rtt)));
                p.max = Some(p.max.map_or(rtt, |m| m.max(rtt)));
                if let Some(prev) = p.last_rtt {
                    let d = (rtt - prev).abs();
                    p.jitter += (d - p.jitter) / 16.0;
                }
                p.last_rtt = Some(rtt);
                p.last_reply_t = Some(t);
                let ev_seq = seq.or(p.max_seq).unwrap_or(p.recv);
                p.events.push((t, ev_seq, Some(rtt)));
                if p.events.len() > 500_000 {
                    p.events.drain(0..250_000);
                }
            }
        } else if let Some(seq) = parse_seq(&line) {
            // An explicit timeout line (macOS) — a sent packet that was lost.
            let mut s = lock_shared(&shared);
            let t = s.now_t();
            if let Some(p) = s.pings.get_mut(idx) {
                p.note_lost(t, seq);
                p.observe_seq(seq);
                p.events.push((t, seq, None));
                if p.events.len() > 500_000 {
                    p.events.drain(0..250_000);
                }
            }
        }
    }
    // Child exited. If it never produced a reply or a timeout line, mark the
    // target: a silently dead probe must not masquerade as ordinary 100% loss.
    {
        let mut s = lock_shared(&shared);
        if let Some(p) = s.pings.get_mut(idx) {
            if p.recv == 0 && p.loss_events.is_empty() && p.error.is_none() {
                p.error = Some("ping child exited without any output".to_string());
            }
        }
    }
}

/// Extract the RTT from lines like `64 bytes from 1.1.1.1: icmp_seq=0 ttl=54 time=27.113 ms`.
fn parse_time_ms(line: &str) -> Option<f64> {
    let at = line.find("time=")? + "time=".len();
    let rest = &line[at..];
    let num: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    num.parse().ok()
}

/// Extract the icmp_seq from reply lines (`icmp_seq=0`) and macOS timeout lines
/// (`Request timeout for icmp_seq 3`).
fn parse_seq(line: &str) -> Option<u64> {
    let at = line.find("icmp_seq")? + "icmp_seq".len();
    let digits: String = line[at..]
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{parse_seq, parse_time_ms};

    #[test]
    fn parses_macos_reply() {
        assert_eq!(
            parse_time_ms("64 bytes from 1.1.1.1: icmp_seq=0 ttl=54 time=27.113 ms"),
            Some(27.113)
        );
    }

    #[test]
    fn ignores_timeout_lines() {
        assert_eq!(parse_time_ms("Request timeout for icmp_seq 3"), None);
    }

    #[test]
    fn parses_seq_from_reply_and_timeout() {
        assert_eq!(
            parse_seq("64 bytes from 1.1.1.1: icmp_seq=0 ttl=54 time=27.113 ms"),
            Some(0)
        );
        assert_eq!(parse_seq("Request timeout for icmp_seq 12"), Some(12));
        assert_eq!(
            parse_seq("64 bytes from 8.8.8.8: icmp_seq=7 ttl=112 time=1.2 ms"),
            Some(7)
        );
        assert_eq!(parse_seq("no sequence here"), None);
    }

    #[test]
    fn records_drops_from_timeouts_and_gaps_deduped() {
        use crate::state::PingTarget;
        let mut p = PingTarget::new("h".into(), 1.0);
        // Consecutive replies → no drops.
        p.note_gap_before(1.0, 0);
        p.observe_seq(0);
        p.note_gap_before(2.0, 1);
        p.observe_seq(1);
        assert!(p.loss_events.is_empty());
        // Reply seq 4 after max 1 → 2 and 3 recorded lost at detection time.
        p.note_gap_before(4.0, 4);
        p.observe_seq(4);
        assert_eq!(p.loss_events, vec![(4.0, 2), (4.0, 3)]);
        // macOS timeout for seq 5, then reply seq 7 reveals gap 5..6:
        // 5 is deduped, 6 is new.
        p.note_lost(5.0, 5);
        p.observe_seq(5);
        p.note_gap_before(7.0, 7);
        p.observe_seq(7);
        assert_eq!(p.loss_events, vec![(4.0, 2), (4.0, 3), (5.0, 5), (7.0, 6)]);
        assert_eq!(p.seq_sent(), 8); // seqs 0..=7
    }
}
