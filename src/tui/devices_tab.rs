//! Devices tab: the LAN's ARP-cache inventory, with the ability to pin any
//! device as a live ping target (mid-run collector spawn).

use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState};
use ratatui::Frame;

use crate::devices::Device;
use crate::format::truncate;

pub fn draw(
    f: &mut Frame,
    area: Rect,
    devices: &[Device],
    state: &mut TableState,
    busy: Option<&str>,
    pinned: &[String],
) {
    let title = match busy {
        Some(msg) => format!(" LAN devices · {msg} "),
        None => " LAN devices · ARP cache · name = alias → hostname → Bonjour ".to_string(),
    };
    let block = Block::default().borders(Borders::ALL).title(title);
    if devices.is_empty() {
        let msg = match busy {
            Some(m) => format!(" {m} "),
            None => " no devices loaded — press r (ARP cache) or s (sweep subnet) ".to_string(),
        };
        f.render_widget(Paragraph::new(msg).block(block), area);
        return;
    }
    let rows: Vec<Row> = devices
        .iter()
        .map(|d| {
            let status = if pinned.contains(&d.ip) {
                Cell::from("▶ pinging").style(Style::default().fg(Color::Green))
            } else {
                Cell::from("")
            };
            Row::new(vec![
                Cell::from(d.ip.clone()),
                Cell::from(d.mac.clone()),
                Cell::from(if d.name.is_empty() {
                    "—".to_string()
                } else {
                    truncate(&d.name, 30)
                }),
                Cell::from(if d.vendor.is_empty() {
                    "—".to_string()
                } else {
                    truncate(&d.vendor, 26)
                }),
                Cell::from(d.iface.clone()),
                status,
            ])
        })
        .collect();
    let table = Table::new(
        rows,
        [
            Constraint::Length(16),
            Constraint::Length(18),
            Constraint::Min(12),
            Constraint::Length(26),
            Constraint::Length(8),
            Constraint::Length(10),
        ],
    )
    .header(
        Row::new(vec!["IP", "MAC", "NAME", "VENDOR", "IFACE", ""]).style(
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Yellow)
            .fg(Color::Black)
            .add_modifier(Modifier::BOLD),
    );
    f.render_stateful_widget(table, area, state);
}
