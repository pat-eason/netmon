/// Human-readable formatting helpers (SI units, networking convention).

pub fn human_bytes(b: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if !b.is_finite() {
        return "-".to_string();
    }
    let b = b.max(0.0);
    if b < 1000.0 {
        return format!("{:.0} B", b);
    }
    let mut v = b;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    format!("{:.1} {}", v, UNITS[i])
}

pub fn human_bytes_u(b: u64) -> String {
    human_bytes(b as f64)
}

pub fn human_rate(bps: f64) -> String {
    format!("{}/s", human_bytes(bps))
}

pub fn human_dur(secs: f64) -> String {
    let secs = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
    let s = secs.round() as u64;
    if s >= 3600 {
        format!("{}h{:02}m{:02}s", s / 3600, (s % 3600) / 60, s % 60)
    } else if s >= 60 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{}s", s)
    }
}

pub fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
