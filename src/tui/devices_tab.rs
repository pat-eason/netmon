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
    sweeping: bool,
    pinned: &[String],
) {
    let title = if sweeping {
        " LAN devices · sweeping subnet… "
    } else {
        " LAN devices · ARP cache "
    };
    let block = Block::default().borders(Borders::ALL).title(title);
    if devices.is_empty() {
        let msg = if sweeping {
            " sweeping the subnet… "
        } else {
            " no devices loaded — press r (ARP cache) or s (sweep subnet) "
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
                Cell::from(truncate(&d.host, 30)),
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
            Constraint::Min(8),
            Constraint::Length(8),
            Constraint::Length(10),
        ],
    )
    .header(
        Row::new(vec!["IP", "MAC", "HOSTNAME", "IFACE", ""]).style(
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
