use bollard::{
    container::{
        Config, CreateContainerOptions, KillContainerOptions, ListContainersOptions, LogsOptions,
        RemoveContainerOptions, StartContainerOptions, StopContainerOptions,
    },
    errors::Error,
    image::{CreateImageOptions, ListImagesOptions, RemoveImageOptions},
    models::ContainerSummary,
    network::ListNetworksOptions,
    volume::ListVolumesOptions,
    Docker,
};
use futures_util::{StreamExt, TryStreamExt};
use ratatui::{
    crossterm::event::{self, Event, KeyCode, KeyEventKind},
    layout::{Constraint, Flex, Layout},
    style::{Color, Style, Stylize},
    text::Line,
    widgets::{Block, BorderType, Clear, List, ListState, Paragraph, Row, Table, TableState, Wrap},
    Frame,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

const TITLES: [&str; 4] = ["Containers", "Images", "Volumes", "Networks"];

// One row in any of the left panels
struct Item {
    id: String,
    label: String,
    color: Color,
    details: String,
}

// What the keyboard is doing right now
enum Mode {
    Normal,
    Pull(String),    // typing an image name
    Confirm(String), // waiting for y before removing this id
}

struct App {
    panels: [Vec<Item>; 4],
    selected: [usize; 4],
    focus: usize,      // which menu
    in_sidebar: bool,  // arrows control the menu or the table
    open: bool,        // is the details drawer showing
    mode: Mode,
    status: String,
    logs: String,
    scroll: usize, // log lines scrolled up from the newest
}

impl App {
    fn current(&self) -> Option<&Item> {
        self.panels[self.focus].get(self.selected[self.focus])
    }
}

#[derive(Clone, Copy)]
enum Action {
    Run,
    Start,
    Stop,
    Kill,
    Remove,
    RemoveImage,
    Pull,
}

async fn perform(docker: &Docker, action: Action, id: &str) -> Result<(), Error> {
    match action {
        Action::Start => docker.start_container(id, None::<StartContainerOptions<String>>).await,
        Action::Stop => docker.stop_container(id, None::<StopContainerOptions>).await,
        Action::Kill => docker.kill_container(id, None::<KillContainerOptions<String>>).await,
        Action::Remove => docker.remove_container(id, None::<RemoveContainerOptions>).await,
        Action::RemoveImage => docker
            .remove_image(id, None::<RemoveImageOptions>, None)
            .await
            .map(|_| ()),
        Action::Run => {
            let config = Config { image: Some(id.to_string()), ..Default::default() };
            let new = docker
                .create_container(None::<CreateContainerOptions<String>>, config)
                .await?;
            docker.start_container(&new.id, None::<StartContainerOptions<String>>).await
        }
        Action::Pull => {
            // without a tag, the API would download every tag
            let last = id.rsplit('/').next().unwrap_or(id);
            let name = if last.contains(':') || last.contains('@') {
                id.to_string()
            } else {
                format!("{id}:latest")
            };
            let options = CreateImageOptions { from_image: name, ..Default::default() };
            docker
                .create_image(Some(options), None, None)
                .try_collect::<Vec<_>>()
                .await
                .map(|_| ())
        }
    }
}

// Run an action in the background so the screen does not freeze
fn start_job(docker: &Docker, tx: &UnboundedSender<String>, app: &mut App, action: Action, id: String) {
    let (docker, tx) = (docker.clone(), tx.clone());
    app.status = "Working...".to_string();
    tokio::spawn(async move {
        let message = match perform(&docker, action, &id).await {
            Ok(()) => "Done".to_string(),
            Err(e) => format!("Error: {e}"),
        };
        let _ = tx.send(message);
    });
}

// Names of the given containers, or "none"
fn names_of<'a>(containers: impl Iterator<Item = &'a ContainerSummary>) -> String {
    let names: Vec<String> = containers
        .flat_map(|c| c.names.iter().flatten())
        .map(|name| name.trim_start_matches('/').to_string())
        .collect();
    if names.is_empty() { "none".to_string() } else { names.join(", ") }
}

// Show labels or options one per line
fn pairs(map: &HashMap<String, String>) -> String {
    let mut lines: Vec<String> = map.iter().map(|(k, v)| format!("  {k} = {v}")).collect();
    lines.sort();
    if lines.is_empty() { "  none".to_string() } else { lines.join("\n") }
}

async fn load(docker: &Docker) -> Result<[Vec<Item>; 4], Error> {
    let options = ListContainersOptions::<String> { all: true, ..Default::default() };
    let raw = docker.list_containers(Some(options)).await?;
    let containers = raw
        .clone()
        .into_iter()
        .map(|c| {
            let name = c.names.unwrap_or_default().join(", ").replace('/', "");
            let state = c.state.unwrap_or_default();
            let ports: Vec<String> = c
                .ports
                .unwrap_or_default()
                .iter()
                .map(|p| match p.public_port {
                    Some(public) => format!("{public}->{}", p.private_port),
                    None => p.private_port.to_string(),
                })
                .collect();
            let id = c.id.unwrap_or_default();
            Item {
                color: match state.as_str() {
                    "running" => GREEN,
                    "paused" | "restarting" => YELLOW,
                    _ => RED,
                },
                details: format!(
                    "Name:    {name}\nImage:   {}\nState:   {state}\nStatus:  {}\nPorts:   {}\nCommand: {}\nID:      {id}",
                    c.image.unwrap_or_default(),
                    c.status.unwrap_or_default(),
                    ports.join(", "),
                    c.command.unwrap_or_default(),
                ),
                label: name,
                id,
            }
        })
        .collect();

    let images = docker
        .list_images(None::<ListImagesOptions<String>>)
        .await?
        .into_iter()
        .map(|i| {
            let tag = i.repo_tags.first().cloned();
            let label = tag.clone().unwrap_or_else(|| "<untagged>".to_string());
            let used_by = names_of(raw.iter().filter(|c| c.image_id.as_ref() == Some(&i.id)));
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            let age = (now.as_secs() as i64 - i.created) / 86_400;
            Item {
                color: CYAN,
                details: format!(
                    "Tags:    {}\nSize:    {} MB\nCreated: {age} days ago\nUsed by: {used_by}\nID:      {}\nDigest:  {}\nParent:  {}\nLabels:\n{}",
                    i.repo_tags.join(", "),
                    i.size / 1_000_000,
                    i.id,
                    i.repo_digests.join(", "),
                    i.parent_id,
                    pairs(&i.labels),
                ),
                id: tag.unwrap_or(i.id),
                label,
            }
        })
        .collect();

    let volumes = docker
        .list_volumes(None::<ListVolumesOptions<String>>)
        .await?
        .volumes
        .unwrap_or_default()
        .into_iter()
        .map(|v| {
            let used_by = names_of(raw.iter().filter(|c| {
                c.mounts.iter().flatten().any(|m| m.name.as_ref() == Some(&v.name))
            }));
            Item {
                color: PURPLE,
                details: format!(
                    "Name:    {}\nDriver:  {}\nScope:   {}\nCreated: {}\nUsed by: {used_by}\nPath:    {}\nLabels:\n{}\nOptions:\n{}",
                    v.name,
                    v.driver,
                    v.scope.map(|x| x.to_string()).unwrap_or_default(),
                    v.created_at.map(|x| x.to_string()).unwrap_or_default(),
                    v.mountpoint,
                    pairs(&v.labels),
                    pairs(&v.options),
                ),
                id: v.name.clone(),
                label: v.name,
            }
        })
        .collect();

    let networks = docker
        .list_networks(None::<ListNetworksOptions<String>>)
        .await?
        .into_iter()
        .map(|n| {
            let name = n.name.unwrap_or_default();
            let id = n.id.unwrap_or_default();
            Item {
                color: BLUE,
                details: format!(
                    "Name:   {name}\nDriver: {}\nScope:  {}\nID:     {id}",
                    n.driver.unwrap_or_default(),
                    n.scope.unwrap_or_default()
                ),
                label: name,
                id,
            }
        })
        .collect();

    Ok([containers, images, volumes, networks])
}

async fn refresh(docker: &Docker, app: &mut App) {
    match load(docker).await {
        Ok(panels) => app.panels = panels,
        Err(e) => app.status = format!("Error: {e}"),
    }
    for i in 0..4 {
        app.selected[i] = app.selected[i].min(app.panels[i].len().saturating_sub(1));
    }
}

async fn load_logs(docker: &Docker, app: &mut App) {
    app.logs.clear();
    let Some(item) = app.panels[0].get(app.selected[0]) else { return };
    let options = LogsOptions::<String> {
        stdout: true,
        stderr: true,
        tail: "500".to_string(),
        ..Default::default()
    };
    let lines: Vec<_> = docker.logs(&item.id, Some(options)).collect().await;
    for line in lines.into_iter().flatten() {
        let clean: String = line.to_string().chars().filter(|c| !c.is_control()).collect();
        app.logs.push_str(&clean);
        app.logs.push('\n');
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let docker = Docker::connect_with_local_defaults()?;
    let mut terminal = ratatui::init();
    let (tx, mut rx) = unbounded_channel();
    let mut app = App {
        panels: Default::default(),
        selected: [0; 4],
        focus: 0,
        in_sidebar: true,
        open: false,
        mode: Mode::Normal,
        status: "Ready".to_string(),
        logs: String::new(),
        scroll: 0,
    };
    let mut last_load: Option<Instant> = None;

    let result = loop {
        // a finished job sends a message and forces a reload
        while let Ok(message) = rx.try_recv() {
            app.status = message;
            last_load = None;
        }
        if last_load.map_or(true, |t| t.elapsed() > Duration::from_secs(2)) {
            refresh(&docker, &mut app).await;
            load_logs(&docker, &mut app).await;
            last_load = Some(Instant::now());
        }
        if let Err(e) = terminal.draw(|frame| draw(frame, &app)) {
            break Err(e.into());
        }
        // wait a short time for a key, so the screen keeps updating
        match event::poll(Duration::from_millis(200)) {
            Ok(false) => continue,
            Err(e) => break Err(e.into()),
            Ok(true) => {}
        }
        let key = match event::read() {
            Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => key.code,
            Ok(_) => continue,
            Err(e) => break Err(e.into()),
        };

        match std::mem::replace(&mut app.mode, Mode::Normal) {
            Mode::Pull(mut name) => match key {
                KeyCode::Enter if !name.is_empty() => {
                    start_job(&docker, &tx, &mut app, Action::Pull, name)
                }
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    name.pop();
                    app.mode = Mode::Pull(name);
                }
                KeyCode::Char(c) => {
                    name.push(c);
                    app.mode = Mode::Pull(name);
                }
                _ => app.mode = Mode::Pull(name),
            },
            Mode::Confirm(id) => {
                if key == KeyCode::Char('y') {
                    let action = if app.focus == 0 { Action::Remove } else { Action::RemoveImage };
                    start_job(&docker, &tx, &mut app, action, id);
                }
            }
            Mode::Normal => {
                let focus = app.focus;
                let max = app.panels[focus].len().saturating_sub(1);
                // actions only work while you are in the table
                let id = app.current().filter(|_| !app.in_sidebar).map(|item| item.id.clone());
                let selected_before = (app.focus, app.selected[app.focus]);
                match (key, id) {
                    (KeyCode::PageUp | KeyCode::Char('['), _) => {
                        app.scroll = (app.scroll + 10).min(app.logs.lines().count());
                    }
                    (KeyCode::PageDown | KeyCode::Char(']'), _) => {
                        app.scroll = app.scroll.saturating_sub(10);
                    }
                    (KeyCode::Char('q'), _) => break Ok(()),
                    (KeyCode::Char('p'), _) => app.mode = Mode::Pull(String::new()),
                    (KeyCode::Char(c @ '1'..='4'), _) => {
                        app.focus = c as usize - '1' as usize;
                        app.open = false;
                    }
                    (KeyCode::Tab, _) => app.in_sidebar = !app.in_sidebar,
                    (KeyCode::Right | KeyCode::Enter, _) if app.in_sidebar => app.in_sidebar = false,
                    (KeyCode::Enter, Some(_)) if focus < 3 => {
                        app.open = true;
                        last_load = None;
                    }
                    (KeyCode::Esc | KeyCode::Left, _) => {
                        if app.open {
                            app.open = false;
                        } else {
                            app.in_sidebar = true;
                        }
                    }
                    (KeyCode::Up, _) if app.in_sidebar => {
                        app.focus = focus.saturating_sub(1);
                        app.open = false;
                    }
                    (KeyCode::Down, _) if app.in_sidebar => {
                        app.focus = (focus + 1).min(3);
                        app.open = false;
                    }
                    (KeyCode::Up, _) => {
                        app.selected[focus] = app.selected[focus].saturating_sub(1);
                        last_load = None;
                    }
                    (KeyCode::Down, _) => {
                        app.selected[focus] = (app.selected[focus] + 1).min(max);
                        last_load = None;
                    }
                    (KeyCode::Char('r'), Some(id)) if focus < 2 => {
                        let action = if focus == 0 { Action::Start } else { Action::Run };
                        start_job(&docker, &tx, &mut app, action, id);
                    }
                    (KeyCode::Char('s'), Some(id)) if focus == 0 => {
                        start_job(&docker, &tx, &mut app, Action::Stop, id)
                    }
                    (KeyCode::Char('k'), Some(id)) if focus == 0 => {
                        start_job(&docker, &tx, &mut app, Action::Kill, id)
                    }
                    (KeyCode::Char('d'), Some(id)) if focus < 2 => app.mode = Mode::Confirm(id),
                    _ => {}
                }
                // a different item starts at its newest log line
                if selected_before != (app.focus, app.selected[app.focus]) {
                    app.scroll = 0;
                }
            }
        }
    };

    ratatui::restore();
    result
}

// Theme (Tokyo Night). Change these to restyle the whole app.
const BG: Color = Color::Rgb(26, 27, 38);
const TEXT: Color = Color::Rgb(192, 202, 245);
const MUTED: Color = Color::Rgb(86, 95, 137);
const SELECT: Color = Color::Rgb(41, 46, 66);
const BLUE: Color = Color::Rgb(122, 162, 247);
const CYAN: Color = Color::Rgb(125, 207, 255);
const GREEN: Color = Color::Rgb(158, 206, 106);
const YELLOW: Color = Color::Rgb(224, 175, 104);
const RED: Color = Color::Rgb(247, 118, 142);
const PURPLE: Color = Color::Rgb(187, 154, 247);

fn panel(title: String, focused: bool) -> Block<'static> {
    let (border, heading) = if focused { (BLUE, CYAN) } else { (MUTED, TEXT) };
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border))
        .title(Line::from(title).fg(heading).bold())
}

// Read one "Key: value" line from the details text
fn field<'a>(details: &'a str, key: &str) -> &'a str {
    details
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| *name == key)
        .map_or("", |(_, value)| value.trim())
}

fn draw(frame: &mut Frame, app: &App) {
    frame.render_widget(Block::new().style(Style::new().bg(BG).fg(TEXT)), frame.area());

    let [header, body, status, help] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    let drawer = if app.open && app.current().is_some() { 45 } else { 0 };
    let [sidebar, main, right] = Layout::horizontal([
        Constraint::Length(20),
        Constraint::Fill(1),
        Constraint::Percentage(drawer),
    ])
    .areas(body);

    let running = app.panels[0].iter().filter(|c| c.color == GREEN).count();
    let top = Line::from(vec![
        " 🐳 DockTUI ".fg(BG).bg(BLUE).bold(),
        format!("  ● {running} running").fg(GREEN),
        format!("  ○ {} not running", app.panels[0].len() - running).fg(MUTED),
    ]);
    frame.render_widget(top, header);

    let menu = (0..4).map(|i| format!(" {:<11}{:>3}", TITLES[i], app.panels[i].len()));
    let menu = List::new(menu)
        .block(panel(" Menu ".to_string(), app.in_sidebar))
        .highlight_style(Style::new().bg(SELECT).fg(CYAN).bold())
        .highlight_symbol("▌");
    let mut menu_state = ListState::default().with_selected(Some(app.focus));
    frame.render_stateful_widget(menu, sidebar, &mut menu_state);

    let columns = match app.focus {
        0 => ["Image", "Status"],
        1 => ["Size", ""],
        2 => ["Driver", ""],
        _ => ["Driver", "Scope"],
    };
    let rows = app.panels[app.focus].iter().map(|item| {
        Row::new([
            Line::from(vec!["● ".fg(item.color), item.label.as_str().fg(TEXT)]),
            Line::from(field(&item.details, columns[0])),
            Line::from(field(&item.details, columns[1])),
        ])
    });
    let table = Table::new(rows, [Constraint::Fill(2), Constraint::Fill(2), Constraint::Fill(1)])
        .header(Row::new(["Name", columns[0], columns[1]]).fg(MUTED).bold().bottom_margin(1))
        .block(panel(format!(" {} ", TITLES[app.focus]), !app.in_sidebar))
        .row_highlight_style(Style::new().bg(SELECT).bold());
    let mut table_state = TableState::default().with_selected(Some(app.selected[app.focus]));
    frame.render_stateful_widget(table, main, &mut table_state);

    // only containers have logs; other items use the whole drawer for details
    let height = if app.focus == 0 { Constraint::Length(10) } else { Constraint::Fill(1) };
    let [details, logs] = Layout::vertical([height, Constraint::Fill(1)]).areas(right);
    if drawer > 0 {
    let text = app.current().map_or("Nothing here", |item| item.details.as_str());
    let lines: Vec<Line> = text
        .lines()
        .map(|line| match line.split_once(':') {
            Some((key, value)) => Line::from(vec![format!("{key}:").fg(PURPLE), value.fg(TEXT)]),
            None => Line::from(line),
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(panel(" Details · Esc to close ".to_string(), false)),
        details,
    );

    if app.focus == 0 {
    let height = logs.height.saturating_sub(2) as usize;
    let bottom = app.logs.lines().count().saturating_sub(height);
    let skip = bottom.saturating_sub(app.scroll);
    let log_lines: Vec<Line> = app
        .logs
        .lines()
        .skip(skip)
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
    frame.render_widget(
        Paragraph::new(log_lines).block(panel(" Logs · [ ] or PgUp/PgDn ".to_string(), false)),
        logs,
    );
    }
    }

    let color = if app.status.starts_with("Error") { RED } else { GREEN };
    frame.render_widget(Line::from(format!(" {}", app.status)).fg(color), status);

    let keys = [("↑↓", "move"), ("Enter", "open"), ("Esc", "back"), ("p", "pull"), ("r", "run"),
        ("s", "stop"), ("k", "kill"), ("d", "remove"), ("q", "quit")];
    let mut hints = Vec::new();
    for (key, action) in keys {
        hints.push(format!(" {key} ").fg(BG).bg(CYAN).bold());
        hints.push(format!(" {action}  ").fg(MUTED));
    }
    frame.render_widget(Line::from(hints), help);

    let popup = match &app.mode {
        Mode::Normal => return,
        Mode::Pull(name) => format!("\n Image: {name}█\n\n Enter pull · Esc cancel"),
        Mode::Confirm(_) => "\n Remove the selected item?\n\n y yes · any other key no".to_string(),
    };
    let [row] = Layout::vertical([Constraint::Length(7)]).flex(Flex::Center).areas(frame.area());
    let [area] = Layout::horizontal([Constraint::Length(50)]).flex(Flex::Center).areas(row);
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(popup)
            .style(Style::new().bg(BG).fg(TEXT))
            .block(panel(" Action ".to_string(), true)),
        area,
    );
}