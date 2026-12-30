mod app;
mod docker;
mod input;
mod insight;
mod theme;
mod ui;

use app::{App, Mode};
use bollard::Docker;
use input::Next;
use ratatui::{
    crossterm::{
        event::{self, KeyCode, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind},
        execute,
    },
    layout::Rect,
    DefaultTerminal,
};
use std::{io, process::Command, time::{Duration, Instant}};
use tokio::sync::mpsc::unbounded_channel;

fn start_screen() -> io::Result<DefaultTerminal> {
    let terminal = ratatui::init();
    execute!(io::stdout(), EnableMouseCapture)?;
    Ok(terminal)
}

fn stop_screen() -> io::Result<()> {
    execute!(io::stdout(), DisableMouseCapture)?;
    ratatui::restore();
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let docker = Docker::connect_with_local_defaults()?;
    let mut terminal = start_screen()?;
    let result = run(&mut terminal, &docker).await;
    stop_screen()?;
    result
}

async fn run(terminal: &mut DefaultTerminal, docker: &Docker) -> Result<(), Box<dyn std::error::Error>> {
    let (tx, mut rx) = unbounded_channel();
    let (stats_tx, mut stats_rx) = unbounded_channel();
    let mut app = App::new();
    let mut last_load = Instant::now();

    loop {
        while let Ok(message) = rx.try_recv() {
            app.status = message;
            app.reload = true;
        }
        while let Ok((id, result)) = stats_rx.try_recv() {
            app.stats_busy = false;
            // ignore numbers for a container that is no longer selected
            if app.current().is_some_and(|item| item.id == id) {
                if let Some((cpu, mem)) = result {
                    app.cpu.push(cpu);
                    app.mem.push(mem);
                }
            }
        }
        if app.reload || last_load.elapsed() > Duration::from_secs(2) {
            app.reload = false;
            last_load = Instant::now();
            docker::refresh(docker, &mut app).await;
            docker::load_logs(docker, &mut app).await;
            insight::record(&mut app);
        }
        // stats are slow, so fetch them in the background, one at a time
        if app.open && app.focus == 0 && !app.stats_busy {
            if let Some(id) = app.current().map(|item| item.id.clone()) {
                app.stats_busy = true;
                let (docker, stats_tx) = (docker.clone(), stats_tx.clone());
                tokio::spawn(async move {
                    let result = docker::stats(&docker, &id).await;
                    let _ = stats_tx.send((id, result));
                });
            }
        }

        terminal.draw(|frame| {
            ui::draw(frame, &app);
            insight::draw_report(frame, &app);
        })?;
        if !event::poll(Duration::from_millis(200))? {
            continue;
        }
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press && app.report.is_some() => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => app.report = None,
                KeyCode::Up => app.report_scroll = app.report_scroll.saturating_sub(1),
                KeyCode::Down => app.report_scroll = app.report_scroll.saturating_add(1),
                _ => {}
            },
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                if matches!(app.mode, Mode::Normal) && report(&mut app, key.code, docker).await {
                    continue;
                }
                match input::key(&mut app, key.code, docker, &tx) {
                    Next::Quit => return Ok(()),
                    Next::Shell(id) => {
                        // leave the app, open a shell, then come back
                        stop_screen()?;
                        println!("Type exit to return.");
                        let status = Command::new("docker").args(["exec", "-it", &id, "sh"]).status();
                        *terminal = start_screen()?;
                        app.status = match status {
                            Ok(s) if s.success() => "Shell closed".to_string(),
                            _ => "Error: the shell failed (is the container running?)".to_string(),
                        };
                    }
                    Next::Continue => {}
                }
            }
            Event::Mouse(mouse) if app.report.is_none() => {
                let size = terminal.size()?;
                input::mouse(&mut app, mouse, Rect::new(0, 0, size.width, size.height));
            }
            _ => {}
        }
    }
}

// Open one of the report screens; returns false for any other key
async fn report(app: &mut App, key: KeyCode, docker: &Docker) -> bool {
    let selected = app.current().map(|item| item.id.clone());
    let id = selected.filter(|_| app.focus == 0 && !app.in_sidebar);
    let (title, result) = match (key, id) {
        
        (KeyCode::Char('w'), Some(id)) => {
            // make sure the logs belong to this container
            docker::load_logs(docker, app).await;
            ("Why is it broken?", insight::why(docker, &id, &app.logs).await)
        }
        
        _ => return false,
    };
    let text = result.unwrap_or_else(|e| format!("Error: {e}"));
    app.report = Some((title.to_string(), text));
    app.report_scroll = 0;
    true
}