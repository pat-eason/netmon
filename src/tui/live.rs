use std::time::Instant;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Axis, Block, Borders, Cell, Chart, Dataset, GraphType, Paragraph, Row, Table, TableState,
};
use ratatui::Frame;

use crate::format::{human_bytes, human_bytes_u, human_dur, human_rate};
use crate::report::stability_grade;
use crate::state::ViewData;
use crate::tui::Ui;

const LAT_COLORS: [Color; 4] = [Color::Yellow, Color::Cyan, Color::Magenta, Color::White];

pub fn draw(
    f: &mut Frame,
    area: Rect,
    view: Option<&ViewData>,
    ui: &mut Ui,
    deadline: Option<Instant>,
) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Percentage(28),
            Constraint::Min(5),
            Constraint::Length(7),
        ])
        .split(area);

    let Some(v) = view else {
        f.render_widget(
            Paragraph::new("collecting first samples…")
                .block(Block::default().borders(Borders::ALL).title(" NETMON ")),
            chunks[0],
        );
        return;
    };

    header(f, chunks[0], v, ui, deadline);
    charts(f, chunks[1], v);
    apps_table(f, chunks[2], v, &mut ui.app_state);
    bottom_row(f, chunks[3], v);
}

fn header(f: &mut Frame, area: Rect, v: &ViewData, ui: &Ui, deadline: Option<Instant>) {
    let mut title = vec![
        Span::styled(
            " NETMON ",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "· iface {} · apps: {} · sample {}s ",
            v.target_iface.as_deref().unwrap_or("?"),
            v.apps_source,
            v.interval
        )),
    ];
    if ui.paused {
        title.push(Span::styled(
            "⏸ PAUSED ",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ));
    }
    let remaining = deadline.map(|d| d.saturating_duration_since(Instant::now()).as_secs_f64());
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Line::from(title))
        .title_bottom(Line::from(format!(
            " up {} · {} ",
            human_dur(v.uptime),
            match remaining {
                Some(r) => format!("{} left", human_dur(r)),
                None => "indefinite".to_string(),
            }
        )));

    // Worst grade across targets for the headline.
    let grade_note = worst_grade_note(v);
    // Drop summary for the headline: total drop events + recency of the last one.
    let total_drops: u64 = v.pings.iter().map(|p| p.drops).sum();
    let drop_note = if total_drops > 0 {
        let last = v
            .pings
            .iter()
            .filter_map(|p| p.last_drop_t)
            .fold(f64::MIN, f64::max);
        if last > f64::MIN {
            format!(
                "   ⚠ {total_drops} drops (last {} ago)",
                human_dur((v.uptime - last).max(0.0))
            )
        } else {
            format!("   ⚠ {total_drops} drops")
        }
    } else {
        String::new()
    };
    let ping_note = v
        .pings
        .iter()
        .map(|p| {
            if p.down {
                format!("{} DOWN", p.host)
            } else {
                format!(
                    "{} {:.0}ms {:.1}%loss",
                    p.host,
                    p.last_rtt_ms.or(p.avg_ms).unwrap_or(0.0),
                    p.loss_pct
                )
            }
        })
        .collect::<Vec<_>>()
        .join("  ");
    let body = Line::from(vec![
        Span::styled(
            format!(" ↓ {}/s", human_bytes(v.rx_bps)),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  ↑ {}/s", human_bytes(v.tx_bps)),
            Style::default()
                .fg(Color::Blue)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "   Σ ↓ {} ↑ {}   peak ↓ {}/s ↑ {}/s   {}   {}",
            human_bytes_u(v.rx_bytes),
            human_bytes_u(v.tx_bytes),
            human_bytes(v.peak_rx),
            human_bytes(v.peak_tx),
            if ping_note.is_empty() {
                "ping off".to_string()
            } else {
                ping_note
            },
            grade_note,
        )),
        Span::styled(
            drop_note,
            if total_drops > 0 {
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            },
        ),
        Span::raw(match &v.last_error {
            Some(e) => format!("   ⚠ {e}"),
            None => String::new(),
        }),
    ]);
    f.render_widget(Paragraph::new(body).block(block), area);
}

fn worst_grade_note(v: &ViewData) -> String {
    let mut worst: Option<(f64, String)> = None;
    for p in &v.pings {
        if p.down {
            return " · stability F (down)".to_string();
        }
        let (score, letter, _) = stability_grade(p.loss_pct, p.jitter_ms, p.avg_ms.unwrap_or(0.0));
        if worst.as_ref().is_none_or(|(s, _)| score < *s) {
            worst = Some((score, letter.to_string()));
        }
    }
    match worst {
        Some((score, letter)) => format!(" · stability {letter} ({score:.0})"),
        None => String::new(),
    }
}

fn charts(f: &mut Frame, area: Rect, v: &ViewData) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);
    throughput_chart(f, cols[0], v);
    latency_chart(f, cols[1], v);
}

fn throughput_chart(f: &mut Frame, area: Rect, v: &ViewData) {
    let block = Block::default().borders(Borders::ALL).title(format!(
        " Throughput · {} (5 min window) ",
        v.target_iface.as_deref().unwrap_or("?")
    ));
    if v.chart_rx.is_empty() {
        f.render_widget(Paragraph::new(" waiting for samples… ").block(block), area);
        return;
    }
    let xmin = v.chart_t0;
    let xmax = v.chart_t1.max(xmin + 1.0);
    let ymax = v
        .chart_rx
        .iter()
        .chain(v.chart_tx.iter())
        .map(|(_, y)| *y)
        .fold(0.0f64, f64::max)
        .max(1024.0)
        * 1.15;
    let ds_rx = Dataset::default()
        .name("download")
        .marker(Marker::Braille)
        .graph_type(GraphType::Line)
        .style(Style::default().fg(Color::Green))
        .data(&v.chart_rx);
    let ds_tx = Dataset::default()
        .name("upload")
        .marker(Marker::Braille)
        .graph_type(GraphType::Line)
        .style(Style::default().fg(Color::Blue))
        .data(&v.chart_tx);
    let x_axis = Axis::default()
        .style(Style::default().fg(Color::DarkGray))
        .bounds([xmin, xmax])
        .labels(vec![
            Line::from(human_dur(xmin)),
            Line::from(human_dur((xmin + xmax) / 2.0)),
            Line::from(human_dur(xmax)),
        ]);
    let y_axis = Axis::default()
        .style(Style::default().fg(Color::DarkGray))
        .bounds([0.0, ymax])
        .labels(vec![
            Line::from("0"),
            Line::from(format!("{}/s", human_bytes(ymax / 2.0))),
            Line::from(format!("{}/s", human_bytes(ymax))),
        ]);
    let chart = Chart::new(vec![ds_rx, ds_tx])
        .block(block)
        .x_axis(x_axis)
        .y_axis(y_axis);
    f.render_widget(chart, area);
}

fn latency_chart(f: &mut Frame, area: Rect, v: &ViewData) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" ICMP latency · ms (5 min window) ");
    let hosts: Vec<String> = v.pings.iter().map(|p| p.host.clone()).collect();
    if hosts.is_empty() {
        f.render_widget(
            Paragraph::new(" ping disabled (--no-ping) ").block(block),
            area,
        );
        return;
    }
    if v.chart_lat.iter().all(|a| a.is_empty()) && v.chart_loss.is_empty() {
        f.render_widget(
            Paragraph::new(" waiting for ping replies… ").block(block),
            area,
        );
        return;
    }
    let xmin = v.chart_t0;
    let xmax = v.chart_t1.max(xmin + 1.0);
    let ymax = v
        .chart_lat
        .iter()
        .flatten()
        .map(|(_, y)| *y)
        .fold(0.0f64, f64::max)
        .max(5.0)
        * 1.2;
    let mut datasets: Vec<Dataset> = v
        .chart_lat
        .iter()
        .zip(hosts.iter())
        .enumerate()
        .map(|(i, (data, host))| {
            Dataset::default()
                .name(host.clone())
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(LAT_COLORS[i % LAT_COLORS.len()]))
                .data(data)
        })
        .collect();
    // Red markers along the baseline: every individual packet drop in the window.
    if !v.chart_loss.is_empty() {
        datasets.push(
            Dataset::default()
                .name("drops")
                .marker(Marker::Block)
                .graph_type(GraphType::Scatter)
                .style(Style::default().fg(Color::Red))
                .data(&v.chart_loss),
        );
    }
    let x_axis = Axis::default()
        .style(Style::default().fg(Color::DarkGray))
        .bounds([xmin, xmax])
        .labels(vec![
            Line::from(human_dur(xmin)),
            Line::from(human_dur((xmin + xmax) / 2.0)),
            Line::from(human_dur(xmax)),
        ]);
    let y_axis = Axis::default()
        .style(Style::default().fg(Color::DarkGray))
        .bounds([0.0, ymax])
        .labels(vec![
            Line::from("0"),
            Line::from(format!("{:.0}", ymax / 2.0)),
            Line::from(format!("{:.0}", ymax)),
        ]);
    let chart = Chart::new(datasets)
        .block(block)
        .x_axis(x_axis)
        .y_axis(y_axis);
    f.render_widget(chart, area);
}

/// Bottom row: ISP stability (left, wider so all columns fit) and interfaces (right).
fn bottom_row(f: &mut Frame, area: Rect, v: &ViewData) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(60), Constraint::Percentage(40)])
        .split(area);
    stability_table(f, cols[0], v);
    ifaces_table(f, cols[1], v);
}

fn apps_table(f: &mut Frame, area: Rect, v: &ViewData, state: &mut TableState) {
    let header_style = Style::default()
        .fg(Color::DarkGray)
        .add_modifier(Modifier::BOLD);
    let rows: Vec<Row> = v
        .apps
        .iter()
        .map(|a| {
            let hot = a.rx_bps + a.tx_bps > 1024.0;
            Row::new(vec![
                Cell::from(a.name.clone()),
                Cell::from(if a.pid == 0 {
                    "-".to_string()
                } else {
                    a.pid.to_string()
                }),
                Cell::from(human_rate(a.rx_bps)),
                Cell::from(human_rate(a.tx_bps)),
                Cell::from(human_bytes_u(a.rx_bytes)),
                Cell::from(human_bytes_u(a.tx_bytes)),
            ])
            .style(if hot {
                Style::default().fg(Color::White)
            } else {
                Style::default().fg(Color::DarkGray)
            })
        })
        .collect();
    let len = rows.len();
    if len == 0 {
        state.select(None);
    } else {
        let sel = state.selected().unwrap_or(0).min(len - 1);
        state.select(Some(sel));
    }
    let table = Table::new(
        rows,
        [
            Constraint::Min(12),
            Constraint::Length(7),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Length(10),
            Constraint::Length(10),
        ],
    )
    .header(Row::new(vec!["App", "PID", "↓/s", "↑/s", "Σ↓", "Σ↑"]).style(header_style))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!(" Apps by bandwidth · {} ", v.apps_source)),
    )
    .row_highlight_style(Style::default().bg(Color::DarkGray).fg(Color::White))
    .highlight_symbol("▶ ");
    f.render_stateful_widget(table, area, state);
}

fn stability_table(f: &mut Frame, area: Rect, v: &ViewData) {
    let header_style = Style::default()
        .fg(Color::DarkGray)
        .add_modifier(Modifier::BOLD);
    let rows: Vec<Row> = v
        .pings
        .iter()
        .map(|p| {
            let (_score, letter, label) =
                stability_grade(p.loss_pct, p.jitter_ms, p.avg_ms.unwrap_or(0.0));
            let grade_style = match letter {
                "A" => Style::default().fg(Color::Green),
                "B" => Style::default().fg(Color::Cyan),
                "C" => Style::default().fg(Color::Yellow),
                "D" => Style::default().fg(Color::LightRed),
                _ => Style::default().fg(Color::Red),
            };
            let grade_cell = if p.down {
                Cell::from("DOWN")
                    .style(Style::default().fg(Color::Red).add_modifier(Modifier::BOLD))
            } else {
                Cell::from(format!("{letter} {label}")).style(grade_style)
            };
            // Any nonzero loss lights up the Lost/Loss cells; recency gets its own column.
            let loss_style = if p.loss_pct >= 5.0 {
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
            } else if p.lost > 0 {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default()
            };
            let last_drop_cell = match p.last_drop_t {
                Some(t) => Cell::from(format!("{} ago", human_dur((v.uptime - t).max(0.0))))
                    .style(Style::default().fg(Color::Red)),
                None => Cell::from("—"),
            };
            let base = Row::new(vec![
                Cell::from(p.host.clone()),
                Cell::from(p.sent.to_string()),
                Cell::from(p.lost.to_string()).style(loss_style),
                Cell::from(format!("{:.1}%", p.loss_pct)).style(loss_style),
                Cell::from(
                    p.avg_ms
                        .map(|m| format!("{:.1}", m))
                        .unwrap_or_else(|| "-".to_string()),
                ),
                Cell::from(format!(
                    "{}/{}",
                    p.min_ms
                        .map(|m| format!("{:.0}", m))
                        .unwrap_or_else(|| "-".to_string()),
                    p.max_ms
                        .map(|m| format!("{:.0}", m))
                        .unwrap_or_else(|| "-".to_string()),
                )),
                Cell::from(format!("{:.1}", p.jitter_ms)),
                last_drop_cell,
                grade_cell,
            ]);
            if p.error.is_some() || p.down {
                base.style(Style::default().fg(Color::Red))
            } else {
                base
            }
        })
        .collect();
    let tcp_note = match v.tcp_retrans {
        Some(n) => format!(" TCP retransmits: {n} ({:.1}/s) ", v.tcp_rate),
        None => " TCP retransmits: n/a ".to_string(),
    };
    let table = Table::new(
        rows,
        [
            Constraint::Min(10),
            Constraint::Length(6),
            Constraint::Length(5),
            Constraint::Length(7),
            Constraint::Length(7),
            Constraint::Length(9),
            Constraint::Length(6),
            Constraint::Length(10),
            Constraint::Length(12),
        ],
    )
    .header(
        Row::new(vec![
            "Target",
            "Sent",
            "Lost",
            "Loss",
            "Avg ms",
            "Min/Max",
            "Jitter",
            "Last drop",
            "Grade",
        ])
        .style(header_style),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" ISP stability · ICMP loss & latency ")
            .title_bottom(Line::from(tcp_note.clone())),
    );
    if v.pings.is_empty() {
        f.render_widget(
            Paragraph::new("ping disabled (--no-ping)").block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" ISP stability · ICMP loss & latency ")
                    .title_bottom(Line::from(tcp_note)),
            ),
            area,
        );
    } else {
        f.render_widget(table, area);
    }
}

fn ifaces_table(f: &mut Frame, area: Rect, v: &ViewData) {
    let header_style = Style::default()
        .fg(Color::DarkGray)
        .add_modifier(Modifier::BOLD);
    let mut rows: Vec<Row> = v
        .interfaces
        .iter()
        .map(|i| {
            let marker = if Some(i.name.as_str()) == v.target_iface.as_deref() {
                "*"
            } else {
                " "
            };
            Row::new(vec![
                Cell::from(format!("{marker}{}", i.name)),
                Cell::from(human_rate(i.rx_bps)),
                Cell::from(human_rate(i.tx_bps)),
                Cell::from(human_bytes_u(i.rx_bytes)),
                Cell::from(human_bytes_u(i.tx_bytes)),
            ])
            .style(if marker == "*" {
                Style::default().fg(Color::White)
            } else {
                Style::default().fg(Color::DarkGray)
            })
        })
        .collect();
    // Keep the table within the visible height.
    let usable = area.height.saturating_sub(2) as usize;
    if rows.len() > usable {
        rows.truncate(usable);
    }
    let table = Table::new(
        rows,
        [
            Constraint::Min(8),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Length(10),
            Constraint::Length(10),
        ],
    )
    .header(Row::new(vec!["Iface", "↓/s", "↑/s", "Σ↓ (boot)", "Σ↑ (boot)"]).style(header_style))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Interfaces (* = ISP link) "),
    );
    f.render_widget(table, area);
}
