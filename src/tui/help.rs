use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Frame;

use crate::config::Config;

pub fn draw(f: &mut Frame, area: Rect, cfg: &Config) {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let dim = Style::default().fg(Color::DarkGray);

    let text = vec![
        Line::from(Span::styled("What netmon measures", bold)),
        Line::from("• Per-app bandwidth — deltas from macOS `nettop` (external interfaces only, loopback excluded)."),
        Line::from("  On Linux it uses `nethogs -t` when installed (requires root). Names are resolved via `ps`."),
        Line::from("• Interface throughput — sysinfo counter deltas on the ISP-link interface (default route, or --interface)."),
        Line::from("• Packet loss & ISP stability — ICMP probes (`ping`) to each target. `sent` comes from the"),
        Line::from("  observed icmp_seq range (replies + macOS timeout lines), so an in-flight packet never"),
        Line::from("  counts as lost."),
        Line::from("• Every individual drop is a timestamped EVENT: macOS timeout lines record it immediately;"),
        Line::from("  on Linux (silent loss) a later reply reveals the missing seqs. Red blocks on the latency"),
        Line::from("  chart baseline mark each drop in the window, the 'Last drop' column shows recency, the"),
        Line::from("  header counts run drops, and reports save drop timestamps so past charts redraw markers."),
        Line::from("• TCP retransmits — cumulative counter from `netstat -s -p tcp` (macOS) or /proc/net/snmp (Linux):"),
        Line::from("  retransmitted data packets are real-world evidence of loss on actual app traffic."),
        Line::from("• Stability grade — score = 100 − 6·loss% − 0.8·min(jitter,30) − 0.05·min(avgRTT,200),"),
        Line::from("  graded A ≥90 Excellent, B ≥78 Good, C ≥62 Fair, D ≥45 Poor, F <45 Unstable."),
        Line::from(""),
        Line::from(Span::styled("Keys", bold)),
        Line::from("  q / Esc / Ctrl-C   quit (a final report is always saved)"),
        Line::from("  Tab · 1·2·3·4      switch tabs (Live / Reports / Devices / Help)"),
        Line::from("  p                  pause/resume the live display (Live) · pin the selected device"),
        Line::from("                     as a live ping target (Devices)"),
        Line::from("  s                  save a snapshot report now (Live) · sweep the subnet (Devices)"),
        Line::from("  r                  reload the reports list (Reports) · refresh devices (Devices)"),
        Line::from("  ↑↓ / j k / PgUp PgDn  scroll the apps table, reports list, or devices table"),
        Line::from(""),
        Line::from(Span::styled("Reports", bold)),
        Line::from(format!("• Saved as JSON in: {}", cfg.report_dir.display())),
        Line::from("• One final report per run, plus a snapshot every --snapshot-interval seconds (default 300)."),
        Line::from("• Each report covers the window since the previous one: windowed bytes, ICMP loss/latency/jitter,"),
        Line::from("  per-target stability grades, top apps, TCP retransmits, and a downsampled series so the"),
        Line::from("  Reports tab can redraw the throughput and latency charts for any past window."),
        Line::from(""),
        Line::from(Span::styled("CLI examples", bold)),
        Line::from("  netmon                          # run indefinitely (default)"),
        Line::from("  netmon -d 5m                    # monitor for 5 minutes, save report, exit"),
        Line::from("  netmon -d 90                    # bare numbers are seconds"),
        Line::from("  netmon --headless -d 1h         # one status line per interval, no TUI"),
        Line::from("  netmon --ping-target 9.9.9.9 --ping-target 1.1.1.1 --ping-interval 2"),
        Line::from("  netmon --interface en1 -i 2     # specific ISP-link interface, 2s sampling"),
        Line::from("  netmon reports list             # browse saved reports from the shell"),
        Line::from("  netmon reports show netmon-2026 # id or unique prefix"),
        Line::from("  netmon reports delete <id> · netmon reports clear --yes"),
        Line::from("  netmon --with-gateway           # also ping the router (segment device vs router vs ISP)"),
        Line::from("  netmon devices                  # LAN devices from the ARP cache"),
        Line::from("  netmon devices --sweep          # probe every subnet address first (finds quiet devices)"),
        Line::from(""),
        Line::from(Span::styled("Friendly names", bold)),
        Line::from("• Apps are grouped by friendly name: every Chrome helper collapses into one \"Google Chrome\""),
        Line::from("  row (outermost .app bundle in the executable path); reverse-DNS daemons fold to a"),
        Line::from("  title-cased segment (io.tailscale.… → \"Tailscale\"). PID shows \"-\" for grouped rows."),
        Line::from("• Devices get NAME (your alias → ARP hostname → Bonjour/mDNS) and VENDOR (IEEE OUI"),
        Line::from("  registry bundled in the binary — no downloads)."),
        Line::from(format!(
            "• Alias your own devices in {}",
            crate::names::aliases_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<app-data>/aliases.json".to_string())
        )),
        Line::from("  e.g. {\"ac:84:c6:3d:5a:27\": \"PS5\"} — MAC or IP keys, case-insensitive."),
        Line::from(""),
        Line::from(Span::styled("Notes", dim)),
        Line::from(Span::styled("• No root needed on macOS. `sent` comes from the observed icmp_seq range; a packet still", dim)),
        Line::from(Span::styled("  in flight at a window boundary may briefly look lost in a snapshot report.", dim)),
        Line::from(Span::styled("• Peaks in reports are run-to-date, not window-scoped.", dim)),
    ];

    f.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title(" Help ")),
        area,
    );
}
