use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Axis, Block, Borders, Cell, Chart, Dataset, GraphType, List, ListItem, ListState, Paragraph,
    Row, Table, Wrap,
};
use ratatui::Frame;

use crate::format::{human_bytes, human_bytes_u, human_dur, truncate};
use crate::report::{worst_grade, worst_loss, Report};

const LAT_COLORS: [Color; 4] = [Color::Yellow, Color::Cyan, Color::Magenta, Color::White];

pub fn draw(f: &mut Frame, area: Rect, reports: &[Report], list_state: &mut ListState) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
        .split(area);

    // Left: report list.
    let items: Vec<ListItem> = reports
        .iter()
        .map(|r| {
            let loss = worst_loss(r)
                .map(|l| format!("{:.1}%", l))
                .unwrap_or_else(|| "-".to_string());
            let grade = worst_grade(r)
                .map(|p| format!("{} ({:.0})", p.grade, p.score))
                .unwrap_or_else(|| "-".to_string());
            let summary = format!(
                "{} · ↓{}/s ↑{}/s avg · loss {} · {}",
                human_dur(r.window_secs),
                human_bytes(r.avg_rx_bps),
                human_bytes(r.avg_tx_bps),
                loss,
                grade
            );
            ListItem::new(vec![
                Line::from(Span::styled(
                    r.id.clone(),
                    Style::default().fg(Color::White),
                )),
                Line::from(Span::styled(summary, Style::default().fg(Color::DarkGray))),
            ])
        })
        .collect();
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(format!(
            " Saved reports ({}) · ↑↓ select · r reload ",
            reports.len()
        )))
        .highlight_style(Style::default().bg(Color::DarkGray).fg(Color::White))
        .highlight_symbol("▶ ");
    f.render_stateful_widget(list, cols[0], list_state);

    // Right: selected report detail.
    let Some(idx) = list_state.selected().filter(|i| *i < reports.len()) else {
        f.render_widget(
            Paragraph::new(
                "No reports yet.\n\n\
                 Reports are saved automatically when a run ends, every --snapshot-interval \
                 seconds during long runs, and on demand with the 's' key.\n\n\
                 They can also be managed from the shell:\n  \
                 netmon reports list\n  netmon reports show <id>\n  \
                 netmon reports delete <id>",
            )
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Report detail "),
            ),
            cols[1],
        );
        return;
    };
    detail(f, cols[1], &reports[idx]);
}

fn detail(f: &mut Frame, area: Rect, r: &Report) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(10),
            Constraint::Percentage(42),
            Constraint::Min(4),
        ])
        .split(area);

    // Summary block.
    let mut lines: Vec<Line> = vec![
        Line::from(Span::styled(
            format!(
                "{} · {} · host {} · iface {}",
                r.id, r.kind, r.hostname, r.interface
            ),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(format!(
            "started {} · ended {} · window {} (run uptime {})",
            r.started_at,
            r.ended_at,
            human_dur(r.window_secs),
            human_dur(r.run_secs)
        )),
        Line::from(format!(
            "totals ↓ {} ↑ {} · avg ↓{}/s ↑{}/s · peak(run) ↓{}/s ↑{}/s · tcp retransmits {}",
            human_bytes_u(r.total_rx_bytes),
            human_bytes_u(r.total_tx_bytes),
            human_bytes(r.avg_rx_bps),
            human_bytes(r.avg_tx_bps),
            human_bytes(r.peak_rx_bps),
            human_bytes(r.peak_tx_bps),
            r.tcp_retransmits
                .map(|n| n.to_string())
                .unwrap_or_else(|| "n/a".to_string()),
        )),
    ];
    if r.ping.is_empty() {
        lines.push(Line::from("ICMP probing disabled"));
    }
    for p in &r.ping {
        let drop_note = if p.drops.is_empty() {
            String::new()
        } else if p.drops.len() <= 3 {
            format!(
                " · drops @ {}",
                p.drops
                    .iter()
                    .map(|t| human_dur(*t))
                    .collect::<Vec<_>>()
                    .join("/")
            )
        } else {
            format!(
                " · {} drops (last @ {})",
                p.drops.len(),
                human_dur(*p.drops.last().unwrap_or(&0.0))
            )
        };
        lines.push(Line::from(vec![
            Span::raw(format!(
                "{}: sent {} recv {} lost {} ({:.1}%) · rtt {}/{}/{} ms · jitter {} ms{} → ",
                p.host,
                p.sent,
                p.received,
                p.lost,
                p.loss_pct,
                opt_ms(p.min_ms),
                opt_ms(p.avg_ms),
                opt_ms(p.max_ms),
                opt_ms(p.jitter_ms),
                drop_note,
            )),
            Span::styled(
                format!("{} {} ({:.0})", p.grade, p.grade_label, p.score),
                Style::default().fg(grade_color(&p.grade)),
            ),
        ]));
    }
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title(" Summary ")),
        rows[0],
    );

    // Charts from the saved series.
    charts(f, rows[1], r);

    // Top apps.
    let app_rows: Vec<Row> = r
        .top_apps
        .iter()
        .take(12)
        .map(|a| {
            Row::new(vec![
                Cell::from(truncate(&a.name, 34)),
                Cell::from(a.pid.to_string()),
                Cell::from(human_bytes_u(a.rx_bytes)),
                Cell::from(human_bytes_u(a.tx_bytes)),
            ])
        })
        .collect();
    let table = Table::new(
        app_rows,
        [
            Constraint::Min(14),
            Constraint::Length(8),
            Constraint::Length(11),
            Constraint::Length(11),
        ],
    )
    .header(
        Row::new(vec!["App (window bytes)", "PID", "↓", "↑"]).style(
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(Block::default().borders(Borders::ALL).title(" Top apps "));
    f.render_widget(table, rows[2]);
}

fn charts(f: &mut Frame, area: Rect, r: &Report) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    // Throughput chart.
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Throughput (window) ");
    if r.series.t.is_empty() {
        f.render_widget(Paragraph::new(" no series data ").block(block), cols[0]);
    } else {
        let rx: Vec<(f64, f64)> = r
            .series
            .t
            .iter()
            .zip(r.series.rx_bps.iter())
            .map(|(t, v)| (*t, *v))
            .collect();
        let tx: Vec<(f64, f64)> = r
            .series
            .t
            .iter()
            .zip(r.series.tx_bps.iter())
            .map(|(t, v)| (*t, *v))
            .collect();
        let xmin = *r.series.t.first().unwrap_or(&0.0);
        let xmax = r
            .series
            .t
            .last()
            .copied()
            .unwrap_or(xmin + 1.0)
            .max(xmin + 1.0);
        let ymax = rx
            .iter()
            .chain(tx.iter())
            .map(|(_, y)| *y)
            .fold(0.0f64, f64::max)
            .max(1024.0)
            * 1.15;
        let chart = Chart::new(vec![
            Dataset::default()
                .name("download")
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(Color::Green))
                .data(&rx),
            Dataset::default()
                .name("upload")
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(Color::Blue))
                .data(&tx),
        ])
        .block(block)
        .x_axis(
            Axis::default()
                .style(Style::default().fg(Color::DarkGray))
                .bounds([xmin, xmax])
                .labels(vec![
                    Line::from(human_dur(xmin)),
                    Line::from(human_dur(xmax)),
                ]),
        )
        .y_axis(
            Axis::default()
                .style(Style::default().fg(Color::DarkGray))
                .bounds([0.0, ymax])
                .labels(vec![
                    Line::from("0"),
                    Line::from(format!("{}/s", human_bytes(ymax))),
                ]),
        );
        f.render_widget(chart, cols[0]);
    }

    // Latency chart.
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" ICMP latency · ms (window) ");
    let any_lat = r.series.lat_ms.iter().any(|a| !a.is_empty());
    let drop_pts: Vec<(f64, f64)> = {
        let mut pts: Vec<(f64, f64)> = r.series.drops.iter().flatten().map(|t| (*t, 0.0)).collect();
        pts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        pts
    };
    if !any_lat && drop_pts.is_empty() {
        f.render_widget(Paragraph::new(" no latency data ").block(block), cols[1]);
    } else {
        let datasets_pts: Vec<Vec<(f64, f64)>> = r
            .series
            .lat_ms
            .iter()
            .map(|arr| {
                r.series
                    .t
                    .iter()
                    .zip(arr.iter())
                    .filter_map(|(t, v)| v.map(|v| (*t, v)))
                    .collect()
            })
            .collect();
        let xmin = *r.series.t.first().unwrap_or(&0.0);
        let xmax = r
            .series
            .t
            .last()
            .copied()
            .unwrap_or(xmin + 1.0)
            .max(xmin + 1.0);
        let ymax = datasets_pts
            .iter()
            .flatten()
            .map(|(_, y)| *y)
            .fold(0.0f64, f64::max)
            .max(5.0)
            * 1.2;
        let mut datasets: Vec<Dataset> = datasets_pts
            .iter()
            .zip(r.series.hosts.iter())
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
        // Redraw every recorded drop as a red baseline marker.
        if !drop_pts.is_empty() {
            datasets.push(
                Dataset::default()
                    .name("drops")
                    .marker(Marker::Block)
                    .graph_type(GraphType::Scatter)
                    .style(Style::default().fg(Color::Red))
                    .data(&drop_pts),
            );
        }
        let chart = Chart::new(datasets)
            .block(block)
            .x_axis(
                Axis::default()
                    .style(Style::default().fg(Color::DarkGray))
                    .bounds([xmin, xmax])
                    .labels(vec![
                        Line::from(human_dur(xmin)),
                        Line::from(human_dur(xmax)),
                    ]),
            )
            .y_axis(
                Axis::default()
                    .style(Style::default().fg(Color::DarkGray))
                    .bounds([0.0, ymax])
                    .labels(vec![Line::from("0"), Line::from(format!("{:.0}", ymax))]),
            );
        f.render_widget(chart, cols[1]);
    }
}

fn opt_ms(v: Option<f64>) -> String {
    v.map(|x| format!("{:.1}", x))
        .unwrap_or_else(|| "-".to_string())
}

fn grade_color(grade: &str) -> Color {
    match grade {
        "A" => Color::Green,
        "B" => Color::Cyan,
        "C" => Color::Yellow,
        "D" => Color::LightRed,
        _ => Color::Red,
    }
}
