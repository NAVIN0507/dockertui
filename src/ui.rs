use crate::{app::*, theme::*};
use ratatui::{
    layout::{Constraint, Flex, Layout, Rect},
    style::{Style, Stylize},
    text::Line,
    widgets::{Block, Clear, List, ListState, Paragraph, Row, Sparkline, Table, TableState, Wrap},
    Frame,
};

// Menu, table and drawer areas (the mouse code needs them too)
pub fn areas(app: &App, screen: Rect) -> [Rect; 3] {
    let body = Rect { y: screen.y + 1, height: screen.height.saturating_sub(3), ..screen };
    let drawer = if app.open && app.current().is_some() { 45 } else { 0 };
    Layout::horizontal([Constraint::Length(20), Constraint::Fill(1), Constraint::Percentage(drawer)])
        .areas(body)
}

// Read one "Key: value" line from the details text
fn field<'a>(details: &'a str, key: &str) -> &'a str {
    details
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| *name == key)
        .map_or("", |(_, value)| value.trim())
}

pub fn draw(frame: &mut Frame, app: &App) {
    frame.render_widget(Block::new().style(Style::new().bg(BG).fg(TEXT)), frame.area());
    let [header, _, status, help] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    let [sidebar, main, right] = areas(app, frame.area());

    let running = app.panels[0].iter().filter(|c| c.color == GREEN).count();
    let top = Line::from(vec![
        " 🐳 DockerTUI ".fg(BG).bg(BLUE).bold(),
        format!("  ● {running} running").fg(GREEN),
        format!("  ○ {} not running", app.panels[0].len() - running).fg(MUTED),
    ]);
    frame.render_widget(top, header);

    draw_menu(frame, app, sidebar);
    draw_table(frame, app, main);
    if right.width > 0 {
        draw_drawer(frame, app, right);
    }

    let color = if app.status.starts_with("Error") { RED } else { GREEN };
    frame.render_widget(Line::from(format!(" {}", app.status)).fg(color), status);
    let hints = " ↑↓ move  Enter open  Esc back  / filter  p pull  r run  e shell  w why  ? help  q quit";
    frame.render_widget(Line::from(hints).fg(CYAN), help);
    draw_popup(frame, app);
}

fn draw_menu(frame: &mut Frame, app: &App, area: Rect) {
    let menu = (0..5).map(|i| format!(" {:<11}{:>3}", TITLES[i], app.panels[i].len()));
    let menu = List::new(menu)
        .block(panel(" Menu ".to_string(), app.in_sidebar))
        .highlight_style(Style::new().bg(SELECT).fg(CYAN).bold())
        .highlight_symbol("▌");
    let mut state = ListState::default().with_selected(Some(app.focus));
    frame.render_stateful_widget(menu, area, &mut state);
}

fn draw_table(frame: &mut Frame, app: &App, area: Rect) {
    let columns = match app.focus {
        0 => ["Image", "Status"],
        1 => ["Size", ""],
        2 => ["Driver", ""],
        3 => ["Driver", "Scope"],
        _ => ["Container", "Status"],
    };
    let rows = app.visible(app.focus).into_iter().map(|item| {
        Row::new([
            Line::from(vec!["● ".fg(item.color), item.label.as_str().fg(TEXT)]),
            Line::from(field(&item.details, columns[0])),
            Line::from(field(&item.details, columns[1])),
        ])
    });
    let mut title = format!(" {} ", TITLES[app.focus]);
    if !app.filter.is_empty() || matches!(app.mode, Mode::Filter) {
        title = format!("{title}/{} ", app.filter);
    }
    let table = Table::new(rows, [Constraint::Fill(2), Constraint::Fill(2), Constraint::Fill(1)])
        .header(Row::new(["Name", columns[0], columns[1]]).fg(MUTED).bold().bottom_margin(1))
        .block(panel(title, !app.in_sidebar))
        .row_highlight_style(Style::new().bg(SELECT).bold());
    let mut state = TableState::default().with_selected(Some(app.selected[app.focus]));
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_drawer(frame: &mut Frame, app: &App, area: Rect) {
    let containers = app.focus == 0;
    let top = if containers { Constraint::Length(10) } else { Constraint::Fill(1) };
    let graphs = Constraint::Length(if containers { 8 } else { 0 });
    let [details, usage, logs] = Layout::vertical([top, graphs, Constraint::Fill(1)]).areas(area);

    let text = app.current().map_or("Nothing here", |item| item.details.as_str());
    let lines: Vec<Line> = text
        .lines()
        .map(|line| match line.split_once(':') {
            Some((key, value)) => Line::from(vec![format!("{key}:").fg(PURPLE), value.fg(TEXT)]),
            None => Line::from(line),
        })
        .collect();
    let block = panel(" Details · Esc to close ".to_string(), false);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(block), details);
    if !containers {
        return;
    }

    let [cpu, mem] = Layout::vertical([Constraint::Fill(1); 2]).areas(usage);
    let now = app.cpu.last().copied().unwrap_or(0) as f64 / 10.0;
    let used = app.mem.last().copied().unwrap_or(0);
    let graphs = [
        (cpu, &app.cpu, format!(" CPU {now:.1}% "), GREEN),
        (mem, &app.mem, format!(" Memory {used} MB "), PURPLE),
    ];
    for (area, data, title, color) in graphs {
        let width = area.width.saturating_sub(2) as usize;
        let recent = &data[data.len().saturating_sub(width)..];
        let graph = Sparkline::default().data(recent).fg(color).block(panel(title, false));
        frame.render_widget(graph, area);
    }

    let needle = app.log_filter.to_lowercase();
    let matching: Vec<&str> =
        app.logs.lines().filter(|l| l.to_lowercase().contains(&needle)).collect();
    let height = logs.height.saturating_sub(2) as usize;
    let bottom = matching.len().saturating_sub(height);
    let log_lines: Vec<Line> = matching
        .into_iter()
        .skip(bottom.saturating_sub(app.scroll))
        .map(|line| {
            let lower = line.to_lowercase();
            let color = if lower.contains("error") {
                RED
            } else if lower.contains("warn") {
                YELLOW
            } else {
                TEXT
            };
            Line::from(line).fg(color)
        })
        .collect();
    let title = if needle.is_empty() && !matches!(app.mode, Mode::LogFilter) {
        " Logs · f filter · [ ] scroll ".to_string()
    } else {
        format!(" Logs · filter: {} ", app.log_filter)
    };
    let block = panel(title, matches!(app.mode, Mode::LogFilter));
    frame.render_widget(Paragraph::new(log_lines).block(block), logs);
}

fn draw_popup(frame: &mut Frame, app: &App) {
    let popup = match &app.mode {
        Mode::Normal | Mode::Filter | Mode::LogFilter => return,
        Mode::Port { private, input, .. } => format!(
            "\n New host port for container port {private}: {input}█\n The container is recreated. The old one is kept.\n\n Enter apply · Esc cancel"
        ),
        Mode::Help => "p pull      r run/start   s stop     k kill\nt restart   z pause       e shell    d remove\nc cleanup   / filter      [ ] logs   1-5 menus\nf log filter  m change port\nEnter open  Esc back      q quit".to_string(),
        Mode::Cleanup => "\n Remove dangling images and unused\n anonymous volumes?\n\n y yes · any other key no".to_string(),
        Mode::Pull(name) => format!("\n Image: {name}█\n\n Enter pull · Esc cancel"),
        Mode::Confirm(_) => "\n Remove the selected item?\n\n y yes · any other key no".to_string(),
        Mode::Form { image, fields, at } => {
            let mark = |i: usize| if i == *at { "█" } else { "" };
            format!(
                "{image}\nPorts (8080:80)    {}{}\nEnv (KEY=value)    {}{}\nVolumes (name:/path) {}{}\n\nTab next · Enter run · Esc cancel",
                fields[0], mark(0), fields[1], mark(1), fields[2], mark(2)
            )
        }
    };
    let [row] = Layout::vertical([Constraint::Length(8)]).flex(Flex::Center).areas(frame.area());
    let [area] = Layout::horizontal([Constraint::Length(60)]).flex(Flex::Center).areas(row);
    frame.render_widget(Clear, area);
    let block = panel(" Action ".to_string(), true);
    frame.render_widget(Paragraph::new(popup).style(Style::new().bg(BG).fg(TEXT)).block(block), area);
}