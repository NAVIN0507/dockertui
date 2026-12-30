use crate::{app::App, theme::*};
use bollard::{container::InspectContainerOptions, errors::Error, Docker};
use ratatui::{
    layout::{Constraint, Layout},
    style::{Style, Stylize},
    widgets::{Clear, Paragraph, Wrap},
    Frame,
};
use std::{collections::BTreeMap, fs, io::Write};
use tokio::process::Command;

const HISTORY: &str = "dockertui-history.log";

// ---------- 1. Why is it broken? ----------
pub async fn why(docker: &Docker, id: &str, logs: &str) -> Result<String, Error> {
    let info = docker.inspect_container(id, None::<InspectContainerOptions>).await?;
    let state = info.state.unwrap_or_default();
    let code = state.exit_code.unwrap_or(0);
    let status = state.status.map(|s| s.to_string()).unwrap_or_default();
    let health = state.health.and_then(|h| h.status).map(|s| s.to_string()).unwrap_or_default();
    let mut out = format!(
        "State: {status}   Exit code: {code}   Restarts: {}\n\nLikely causes:\n",
        info.restart_count.unwrap_or(0)
    );
    let mut causes = Vec::new();
    if state.oom_killed == Some(true) {
        causes.push("It ran out of memory. Raise the memory limit or reduce usage.".to_string());
    }
    if let Some(error) = state.error.filter(|e| !e.is_empty()) {
        causes.push(format!("Docker reported: {error}"));
    }
    if health == "unhealthy" {
        causes.push("Its health check is failing.".to_string());
    }
    match (status.as_str(), code) {
        ("exited", 126) => causes.push("The start command is not executable.".into()),
        ("exited", 127) => causes.push("The start command was not found.".into()),
        ("exited", 137) => causes.push("It was killed (by kill, stop or low memory).".into()),
        ("exited", c) if c != 0 => causes.push(format!("The program failed with code {c}.")),
        _ => {}
    }
    let rules = [
        ("address already in use", "A port is already taken."),
        ("permission denied", "A file or port permission problem."),
        ("connection refused", "A service it depends on is not accepting connections."),
        ("no such file", "A file or folder is missing."),
        ("password authentication failed", "Wrong database password."),
        ("name or service not known", "A host name cannot be resolved."),
    ];
    for (pattern, meaning) in rules {
        if let Some(line) = logs.lines().rev().find(|l| l.to_lowercase().contains(pattern)) {
            causes.push(format!("{meaning}\n    log: {line}"));
        }
    }
    if causes.is_empty() {
        causes.push("No known problem found. Check the logs.".to_string());
    }
    for cause in causes {
        out.push_str(&format!("  • {cause}\n"));
    }
    Ok(out)
}

// ---------- 2. Time machine ----------
// Compare containers with the last refresh and write down what changed
pub fn record(app: &mut App) {
    let mut now = BTreeMap::new();
    for item in &app.panels[0] {
        let facts: Vec<String> = item
            .details
            .lines()
            .filter(|l| ["Image:", "State:", "Ports:"].iter().any(|k| l.starts_with(k)))
            .map(|l| {
                let mut words: Vec<&str> = l.split_whitespace().collect();
                words[1..].sort(); // Docker does not keep port order
                words.join(" ").replace(',', "")
            })
            .collect();
        now.insert(item.label.clone(), facts.join(" | "));
    }
    let mut changes = Vec::new();
    if let Some(before) = &app.seen {
        for (name, facts) in &now {
            match before.get(name) {
                None => changes.push(format!("{name}: created  {facts}")),
                Some(old) if old != facts => changes.push(format!("{name}:\n    was {old}\n    now {facts}")),
                _ => {}
            }
        }
        for name in before.keys().filter(|n| !now.contains_key(*n)) {
            changes.push(format!("{name}: removed"));
        }
    }
    app.seen = Some(now);
    if changes.is_empty() {
        return;
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(HISTORY) {
        let time = chrono::Local::now().format("%d %b %H:%M:%S");
        for change in changes {
            let _ = writeln!(file, "[{time}] {change}");
        }
    }
}





pub fn draw_report(frame: &mut Frame, app: &App) {
    let Some((title, text)) = &app.report else { return };
    let [area] = Layout::horizontal([Constraint::Percentage(85)])
        .flex(ratatui::layout::Flex::Center)
        .areas(frame.area());
    let [area] = Layout::vertical([Constraint::Percentage(80)])
        .flex(ratatui::layout::Flex::Center)
        .areas(area);
    frame.render_widget(Clear, area);
    let report = Paragraph::new(text.as_str())
        .wrap(Wrap { trim: false })
        .scroll((app.report_scroll, 0))
        .style(Style::new().bg(BG).fg(TEXT))
        .block(panel(format!(" {title} · ↑↓ scroll · Esc close "), true));
    frame.render_widget(report, area);
}