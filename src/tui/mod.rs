pub mod devices_tab;
pub mod help;
pub mod live;
pub mod reports;

use std::io::{self, Stdout};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration as StdDuration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListState, Paragraph, TableState, Tabs};
use ratatui::{Frame, Terminal};

use crate::collector::ping;
use crate::config::Config;
use crate::devices::{self, Device};
use crate::report::{self, Report, ReportCursor};
use crate::state::{lock_shared, SharedRef, ViewData};

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Tab {
    Live,
    Reports,
    Devices,
    Help,
}

pub struct Ui {
    pub tab: Tab,
    pub paused: bool,
    pub quit: bool,
    pub view: Option<ViewData>,
    pub app_state: TableState,
    pub reports: Vec<Report>,
    pub report_state: ListState,
    pub devices: Vec<Device>,
    pub device_state: TableState,
    /// Background device loading (passive refresh or sweep) — the message
    /// shows in the tab title; the result lands in sweep_slot.
    pub busy: Option<String>,
    pub pinned: Vec<String>,
    /// Background loads drop their result here; the tick loop drains it.
    pub sweep_slot: Arc<Mutex<Option<Vec<Device>>>>,
    /// Collector threads spawned by Devices-tab pins; joined at shutdown.
    pub extra_handles: Vec<JoinHandle<()>>,
    pub toast: Option<(String, Instant)>,
}

impl Ui {
    fn new() -> Self {
        let mut app_state = TableState::default();
        app_state.select(Some(0));
        let mut report_state = ListState::default();
        report_state.select(Some(0));
        let mut device_state = TableState::default();
        device_state.select(Some(0));
        Self {
            tab: Tab::Live,
            paused: false,
            quit: false,
            view: None,
            app_state,
            reports: Vec::new(),
            report_state,
            devices: Vec::new(),
            device_state,
            busy: None,
            pinned: Vec::new(),
            sweep_slot: Arc::new(Mutex::new(None)),
            extra_handles: Vec::new(),
            toast: None,
        }
    }

    pub fn toast(&mut self, msg: String) {
        self.toast = Some((msg, Instant::now()));
    }

    fn reload_reports(&mut self, cfg: &Config) {
        self.reports = report::load_all(&cfg.report_dir);
        let len = self.reports.len();
        if len == 0 {
            self.report_state.select(None);
        } else {
            let sel = self.report_state.selected().unwrap_or(0).min(len - 1);
            self.report_state.select(Some(sel));
        }
    }

    fn switch_tab(&mut self, tab: Tab, cfg: &Config) {
        self.tab = tab;
        if tab == Tab::Reports {
            self.reload_reports(cfg);
        }
        if tab == Tab::Devices && self.devices.is_empty() && self.busy.is_none() {
            self.refresh_devices();
        }
    }

    /// Loads the ARP cache and resolves names/vendors on a background thread
    /// (mDNS + OUI registry are too slow for the key handler).
    fn refresh_devices(&mut self) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some("loading ARP cache…".to_string());
        let slot = self.sweep_slot.clone();
        thread::spawn(move || {
            let (devs, _unresolved) = devices::list_devices();
            if let Ok(mut s) = slot.lock() {
                *s = Some(devs);
            }
        });
    }

    fn fix_device_selection(&mut self) {
        let len = self.devices.len();
        if len == 0 {
            self.device_state.select(None);
        } else {
            let sel = self.device_state.selected().unwrap_or(0).min(len - 1);
            self.device_state.select(Some(sel));
        }
    }

    fn start_sweep(&mut self) {
        if self.busy.is_some() {
            return;
        }
        match devices::sweep_subnet() {
            Some(hosts) => {
                let n = hosts.len();
                self.busy = Some(format!("sweeping {n} addresses…"));
                let slot = self.sweep_slot.clone();
                thread::spawn(move || {
                    devices::touch(&hosts);
                    thread::sleep(StdDuration::from_millis(2500));
                    let (devs, _unresolved) = devices::list_devices();
                    if let Ok(mut s) = slot.lock() {
                        *s = Some(devs);
                    }
                });
            }
            None => self.toast("no sweepable subnet found".to_string()),
        }
    }

    fn pin_selected(&mut self, shared: &SharedRef, cfg: &Config) {
        let Some(sel) = self.device_state.selected() else {
            return;
        };
        let Some(dev) = self.devices.get(sel) else {
            return;
        };
        let ip = dev.ip.clone();
        let interval = cfg.ping_interval.max(1.0);
        let idx = {
            let mut s = lock_shared(shared);
            s.add_ping_target(ip.clone(), interval)
        };
        match idx {
            Some(idx) => {
                self.extra_handles
                    .push(ping::spawn_one(shared.clone(), idx, ip.clone(), interval));
                self.pinned.push(ip.clone());
                self.toast(format!("pinging {ip} — watch the Live tab"));
            }
            None => self.toast(format!("{ip} is already a ping target")),
        }
    }
}

pub fn run_tui(
    shared: &SharedRef,
    cfg: &Config,
    deadline: Option<Instant>,
    cursor: &mut ReportCursor,
) -> anyhow::Result<Vec<JoinHandle<()>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.hide_cursor()?;

    let mut ui = Ui::new();
    let result = tui_loop(&mut terminal, shared, cfg, deadline, cursor, &mut ui);

    terminal.show_cursor()?;
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    result?;
    Ok(std::mem::take(&mut ui.extra_handles))
}

fn tui_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    shared: &SharedRef,
    cfg: &Config,
    deadline: Option<Instant>,
    cursor: &mut ReportCursor,
    ui: &mut Ui,
) -> anyhow::Result<()> {
    use std::sync::atomic::Ordering;
    let mut last_snap = 0.0f64;
    loop {
        if event::poll(StdDuration::from_millis(80))? {
            if let Event::Key(key) = event::read()? {
                handle_key(ui, key, shared, cfg, cursor, &mut last_snap);
            }
        }
        // Shutdown requested externally (ctrl-c handler).
        if !lock_shared(shared).running.load(Ordering::Relaxed) {
            break;
        }
        if ui.quit {
            break;
        }
        if let Some(dl) = deadline {
            if Instant::now() >= dl {
                break;
            }
        }
        // Periodic snapshot reports.
        let uptime = lock_shared(shared).now_t();
        if cfg.snapshot_interval > 0 && uptime - last_snap >= cfg.snapshot_interval as f64 {
            snapshot(shared, cfg, cursor, ui, &mut last_snap);
        }
        if !ui.paused {
            let v = lock_shared(shared).view(300.0);
            ui.view = Some(v);
        }
        // Background device loads (refresh or sweep) landing.
        if ui.busy.is_some() {
            let landed = ui.sweep_slot.lock().ok().and_then(|mut slot| slot.take());
            if let Some(devs) = landed {
                ui.busy = None;
                ui.devices = devs;
                ui.fix_device_selection();
                ui.toast(format!("{} device(s) loaded", ui.devices.len()));
            }
        }
        terminal.draw(|f| draw(f, ui, cfg, deadline))?;
    }
    Ok(())
}

fn snapshot(
    shared: &SharedRef,
    cfg: &Config,
    cursor: &mut ReportCursor,
    ui: &mut Ui,
    last_snap: &mut f64,
) {
    let r = {
        let s = lock_shared(shared);
        report::build_report(&s, cursor, "snapshot")
    };
    *last_snap = cursor.last_t;
    match report::save_report(&r, &cfg.report_dir) {
        Ok(_) => ui.toast(format!("snapshot saved · {}", r.id)),
        Err(e) => ui.toast(format!("snapshot failed: {e}")),
    }
}

fn handle_key(
    ui: &mut Ui,
    key: KeyEvent,
    shared: &SharedRef,
    cfg: &Config,
    cursor: &mut ReportCursor,
    last_snap: &mut f64,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('c') if ctrl => ui.quit = true,
        KeyCode::Char('q') => ui.quit = true,
        KeyCode::Esc => ui.quit = true,
        KeyCode::Tab | KeyCode::BackTab => {
            let next = match ui.tab {
                Tab::Live => Tab::Reports,
                Tab::Reports => Tab::Devices,
                Tab::Devices => Tab::Help,
                Tab::Help => Tab::Live,
            };
            ui.switch_tab(next, cfg);
        }
        KeyCode::Char('1') => ui.switch_tab(Tab::Live, cfg),
        KeyCode::Char('2') => ui.switch_tab(Tab::Reports, cfg),
        KeyCode::Char('3') => ui.switch_tab(Tab::Devices, cfg),
        KeyCode::Char('4') => ui.switch_tab(Tab::Help, cfg),
        KeyCode::Char('h') | KeyCode::Char('?') => ui.switch_tab(Tab::Help, cfg),
        KeyCode::Char('p') if ui.tab == Tab::Live => {
            ui.paused = !ui.paused;
            ui.toast(if ui.paused {
                "display paused (collectors still running)".to_string()
            } else {
                "display resumed".to_string()
            });
        }
        KeyCode::Char('p') if ui.tab == Tab::Devices => ui.pin_selected(shared, cfg),
        KeyCode::Char('s') if ui.tab == Tab::Devices => ui.start_sweep(),
        KeyCode::Char('s') => {
            snapshot(shared, cfg, cursor, ui, last_snap);
        }
        KeyCode::Char('r') if ui.tab == Tab::Reports => {
            ui.reload_reports(cfg);
            ui.toast(format!("{} report(s) reloaded", ui.reports.len()));
        }
        KeyCode::Char('r') if ui.tab == Tab::Devices => ui.refresh_devices(),
        KeyCode::Up | KeyCode::Char('k') => scroll(ui, cfg, -1),
        KeyCode::Down | KeyCode::Char('j') => scroll(ui, cfg, 1),
        KeyCode::PageUp => scroll(ui, cfg, -10),
        KeyCode::PageDown => scroll(ui, cfg, 10),
        _ => {}
    }
}

fn scroll(ui: &mut Ui, _cfg: &Config, delta: i64) {
    match ui.tab {
        Tab::Live => {
            let len = ui.view.as_ref().map(|v| v.apps.len()).unwrap_or(0);
            if len == 0 {
                return;
            }
            let cur = ui.app_state.selected().unwrap_or(0) as i64;
            let next = (cur + delta).clamp(0, len as i64 - 1) as usize;
            ui.app_state.select(Some(next));
        }
        Tab::Reports => {
            let len = ui.reports.len();
            if len == 0 {
                return;
            }
            let cur = ui.report_state.selected().unwrap_or(0) as i64;
            let next = (cur + delta).clamp(0, len as i64 - 1) as usize;
            ui.report_state.select(Some(next));
        }
        Tab::Devices => {
            let len = ui.devices.len();
            if len == 0 {
                return;
            }
            let cur = ui.device_state.selected().unwrap_or(0) as i64;
            let next = (cur + delta).clamp(0, len as i64 - 1) as usize;
            ui.device_state.select(Some(next));
        }
        Tab::Help => {}
    }
}

fn draw(f: &mut Frame, ui: &mut Ui, cfg: &Config, deadline: Option<Instant>) {
    let area = f.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(12), Constraint::Length(3)])
        .split(area);

    // Take the view out so table state can be borrowed mutably at the same time.
    let owned = ui.view.take();
    match ui.tab {
        Tab::Live => live::draw(f, chunks[0], owned.as_ref(), ui, deadline),
        Tab::Reports => reports::draw(f, chunks[0], &ui.reports, &mut ui.report_state),
        Tab::Devices => devices_tab::draw(
            f,
            chunks[0],
            &ui.devices,
            &mut ui.device_state,
            ui.busy.as_deref(),
            &ui.pinned,
        ),
        Tab::Help => help::draw(f, chunks[0], cfg),
    }
    ui.view = owned;

    footer(f, chunks[1], ui);
}

fn footer(f: &mut Frame, area: Rect, ui: &mut Ui) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

    let idx = match ui.tab {
        Tab::Live => 0,
        Tab::Reports => 1,
        Tab::Devices => 2,
        Tab::Help => 3,
    };
    let titles = vec![
        Line::from(" 1 · Live "),
        Line::from(" 2 · Reports "),
        Line::from(" 3 · Devices "),
        Line::from(" 4 · Help "),
    ];
    let tabs = Tabs::new(titles).select(idx).divider("│").highlight_style(
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    );
    f.render_widget(tabs, rows[0]);

    let hints = match ui.tab {
        Tab::Live => {
            "q quit · Tab/1-4 switch · p pause display · s save snapshot now · ↑↓ scroll apps"
        }
        Tab::Reports => "q quit · Tab switch · ↑↓ select report · r reload list",
        Tab::Devices => {
            "q quit · Tab switch · ↑↓ select device · r refresh · s sweep subnet · p pin → live ping"
        }
        Tab::Help => "q quit · Tab switch",
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ", Style::default()),
            Span::styled(hints, Style::default().fg(Color::DarkGray)),
        ])),
        rows[1],
    );

    let toast_line = match &ui.toast {
        Some((msg, at)) if at.elapsed() < StdDuration::from_secs(4) => Line::from(Span::styled(
            format!(" ◆ {msg}"),
            Style::default().fg(Color::Green),
        )),
        _ => {
            ui.toast = None;
            Line::from("")
        }
    };
    f.render_widget(Paragraph::new(toast_line), rows[2]);
}
