use crate::{app::*, docker::*, ui::areas};
use bollard::Docker;
use ratatui::{
    crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind},
    layout::{Position, Rect},
};
use tokio::sync::mpsc::UnboundedSender;

pub enum Next {
    Continue,
    Quit,
    Shell(String),
}

fn go_to(app: &mut App, menu: usize) {
    app.focus = menu;
    app.open = false;
    app.filter.clear();
    app.log_filter.clear();
}

fn select(app: &mut App, row: usize) {
    let last = app.visible(app.focus).len().saturating_sub(1);
    app.selected[app.focus] = row.min(last);
    app.scroll = 0;
    app.cpu.clear();
    app.mem.clear();
    app.reload = true;
}

fn edit(text: &mut String, key: KeyCode) {
    match key {
        KeyCode::Backspace => {
            text.pop();
        }
        KeyCode::Char(c) => text.push(c),
        _ => {}
    }
}

pub fn key(app: &mut App, key: KeyCode, docker: &Docker, tx: &UnboundedSender<String>) -> Next {
    match std::mem::replace(&mut app.mode, Mode::Normal) {
        Mode::Normal => return normal(app, key, docker, tx),
        Mode::Help => {}
        Mode::Cleanup => {
            if key == KeyCode::Char('y') {
                start_job(docker, tx, app, Action::Cleanup, String::new());
            }
        }
        Mode::Confirm(id) => {
            if key == KeyCode::Char('y') {
                let action = if app.focus == 0 { Action::Remove } else { Action::RemoveImage };
                start_job(docker, tx, app, action, id);
            }
        }
        Mode::Filter => match key {
            KeyCode::Enter => {}
            KeyCode::Esc => app.filter.clear(),
            _ => {
                edit(&mut app.filter, key);
                select(app, 0);
                app.mode = Mode::Filter;
            }
        },
        Mode::LogFilter => match key {
            KeyCode::Enter => {}
            KeyCode::Esc => app.log_filter.clear(),
            _ => {
                edit(&mut app.log_filter, key);
                app.scroll = 0;
                app.mode = Mode::LogFilter;
            }
        },
        Mode::Port { id, private, mut input } => match key {
            KeyCode::Enter => match input.parse::<u16>() {
                Ok(host) if host > 0 => {
                    start_job(docker, tx, app, Action::Rebind { private, host }, id)
                }
                _ => app.status = "Error: enter a port from 1 to 65535".to_string(),
            },
            KeyCode::Esc => {}
            _ => {
                edit(&mut input, key);
                app.mode = Mode::Port { id, private, input };
            }
        },
        Mode::Pull(mut name) => match key {
            KeyCode::Enter if !name.is_empty() => start_job(docker, tx, app, Action::Pull, name),
            KeyCode::Esc => {}
            _ => {
                edit(&mut name, key);
                app.mode = Mode::Pull(name);
            }
        },
        Mode::Form { image, mut fields, mut at } => match key {
            KeyCode::Enter => start_job(docker, tx, app, Action::Run(fields), image),
            KeyCode::Esc => {}
            _ => {
                if key == KeyCode::Tab {
                    at = (at + 1) % 3;
                } else {
                    edit(&mut fields[at], key);
                }
                app.mode = Mode::Form { image, fields, at };
            }
        },
    }
    Next::Continue
}

fn normal(app: &mut App, key: KeyCode, docker: &Docker, tx: &UnboundedSender<String>) -> Next {
    let focus = app.focus;
    let row = app.selected[focus];
    // actions only work while you are in the table
    let item = app.current().filter(|_| !app.in_sidebar);
    let paused = item.is_some_and(|i| i.details.contains("State:   paused"));
    let id = item.map(|i| i.id.clone());
    // the container port of the selected row in the Ports menu
    let private = item.and_then(|i| {
        i.details.lines().find_map(|l| l.strip_prefix("Port:")?.trim().parse::<u16>().ok())
    });

    match (key, id) {
        (KeyCode::Char('q'), _) => return Next::Quit,
        (KeyCode::Char('?'), _) => app.mode = Mode::Help,
        (KeyCode::Char('/'), _) => {
            app.in_sidebar = false;
            app.mode = Mode::Filter;
        }
        (KeyCode::Char('f'), _) if focus == 0 && app.open => app.mode = Mode::LogFilter,
        (KeyCode::Char('m'), Some(id)) if focus == 4 => {
            if let Some(private) = private {
                app.mode = Mode::Port { id, private, input: String::new() };
            }
        }
        (KeyCode::Char('c'), _) => app.mode = Mode::Cleanup,
        (KeyCode::Char('p'), _) => app.mode = Mode::Pull(String::new()),
        (KeyCode::Char(c @ '1'..='5'), _) => go_to(app, c as usize - '1' as usize),
        (KeyCode::Tab, _) => app.in_sidebar = !app.in_sidebar,
        (KeyCode::Right | KeyCode::Enter, _) if app.in_sidebar => app.in_sidebar = false,
        (KeyCode::Enter, Some(_)) if focus != 3 => {
            app.open = true;
            app.reload = true;
        }
        (KeyCode::Esc | KeyCode::Left, _) => {
            if !app.log_filter.is_empty() {
                app.log_filter.clear();
            } else if app.open {
                app.open = false;
            } else if !app.filter.is_empty() {
                app.filter.clear();
            } else {
                app.in_sidebar = true;
            }
        }
        (KeyCode::Up, _) if app.in_sidebar => go_to(app, focus.saturating_sub(1)),
        (KeyCode::Down, _) if app.in_sidebar => go_to(app, (focus + 1).min(4)),
        (KeyCode::Up, _) => select(app, row.saturating_sub(1)),
        (KeyCode::Down, _) => select(app, row + 1),
        (KeyCode::PageUp | KeyCode::Char('['), _) => {
            app.scroll = (app.scroll + 10).min(app.logs.lines().count());
        }
        (KeyCode::PageDown | KeyCode::Char(']'), _) => app.scroll = app.scroll.saturating_sub(10),
        (KeyCode::Char('r'), Some(id)) if focus == 0 => start_job(docker, tx, app, Action::Start, id),
        (KeyCode::Char('r'), Some(image)) if focus == 1 => {
            app.mode = Mode::Form { image, fields: Default::default(), at: 0 };
        }
        (KeyCode::Char('s'), Some(id)) if focus == 0 => start_job(docker, tx, app, Action::Stop, id),
        (KeyCode::Char('k'), Some(id)) if focus == 0 => start_job(docker, tx, app, Action::Kill, id),
        (KeyCode::Char('t'), Some(id)) if focus == 0 => start_job(docker, tx, app, Action::Restart, id),
        (KeyCode::Char('z'), Some(id)) if focus == 0 => {
            let action = if paused { Action::Unpause } else { Action::Pause };
            start_job(docker, tx, app, action, id)
        }
        (KeyCode::Char('e'), Some(id)) if focus == 0 => return Next::Shell(id),
        (KeyCode::Char('d'), Some(id)) if focus < 2 => app.mode = Mode::Confirm(id),
        _ => {}
    }
    Next::Continue
}

pub fn mouse(app: &mut App, event: MouseEvent, screen: Rect) {
    if !matches!(app.mode, Mode::Normal) {
        return;
    }
    let [sidebar, table, drawer] = areas(app, screen);
    let point = Position::new(event.column, event.row);
    let row = app.selected[app.focus];
    match event.kind {
        MouseEventKind::ScrollUp if drawer.contains(point) => {
            app.scroll = (app.scroll + 3).min(app.logs.lines().count());
        }
        MouseEventKind::ScrollDown if drawer.contains(point) => {
            app.scroll = app.scroll.saturating_sub(3);
        }
        MouseEventKind::ScrollUp => select(app, row.saturating_sub(1)),
        MouseEventKind::ScrollDown => select(app, row + 1),
        MouseEventKind::Down(MouseButton::Left) if sidebar.contains(point) => {
            let menu = event.row.saturating_sub(sidebar.y + 1) as usize;
            if menu < 5 {
                go_to(app, menu);
                app.in_sidebar = true;
            }
        }
        // table rows start below the border, the header and a blank line
        MouseEventKind::Down(MouseButton::Left) if table.contains(point) && event.row >= table.y + 3 => {
            let shown = table.height.saturating_sub(4) as usize;
            let first = (row + 1).saturating_sub(shown);
            let clicked = first + (event.row - table.y - 3) as usize;
            if clicked < app.visible(app.focus).len() {
                select(app, clicked);
                app.in_sidebar = false;
                app.open = app.focus != 3;
            }
        }
        _ => {}
    }
}