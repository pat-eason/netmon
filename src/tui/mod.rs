pub mod help;
pub mod live;
pub mod reports;

use std::io::{self, Stdout};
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

use crate::config::Config;
use crate::report::{self, Report, ReportCursor};
use crate::state::{lock_shared, SharedRef, ViewData};

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Tab {
    Live,
    Reports,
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
    pub toast: Option<(String, Instant)>,
}

impl Ui {
    fn new() -> Self {
        let mut app_state = TableState::default();
        app_state.select(Some(0));
        let mut report_state = ListState::default();
        report_state.select(Some(0));
        Self {
            tab: Tab::Live,
            paused: false,
            quit: false,
            view: None,
            app_state,
            reports: Vec::new(),
            report_state,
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
    }
}

pub fn run_tui(
    shared: &SharedRef,
    cfg: &Config,
    deadline: Option<Instant>,
    cursor: &mut ReportCursor,
) -> anyhow::Result<()> {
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
    result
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
                Tab::Reports => Tab::Help,
                Tab::Help => Tab::Live,
            };
            ui.switch_tab(next, cfg);
        }
        KeyCode::Char('1') => ui.switch_tab(Tab::Live, cfg),
        KeyCode::Char('2') => ui.switch_tab(Tab::Reports, cfg),
        KeyCode::Char('3') => ui.switch_tab(Tab::Help, cfg),
        KeyCode::Char('h') | KeyCode::Char('?') => ui.switch_tab(Tab::Help, cfg),
        KeyCode::Char('p') if ui.tab == Tab::Live => {
            ui.paused = !ui.paused;
            ui.toast(if ui.paused {
                "display paused (collectors still running)".to_string()
            } else {
                "display resumed".to_string()
            });
        }
        KeyCode::Char('s') => {
            snapshot(shared, cfg, cursor, ui, last_snap);
        }
        KeyCode::Char('r') if ui.tab == Tab::Reports => {
            ui.reload_reports(cfg);
            ui.toast(format!("{} report(s) reloaded", ui.reports.len()));
        }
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
        Tab::Help => 2,
    };
    let titles = vec![
        Line::from(" 1 · Live "),
        Line::from(" 2 · Reports "),
        Line::from(" 3 · Help "),
    ];
    let tabs = Tabs::new(titles).select(idx).divider("│").highlight_style(
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    );
    f.render_widget(tabs, rows[0]);

    let hints = match ui.tab {
        Tab::Live => {
            "q quit · Tab/1·2·3 switch · p pause display · s save snapshot now · ↑↓ scroll apps"
        }
        Tab::Reports => "q quit · Tab switch · ↑↓ select report · r reload list",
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
