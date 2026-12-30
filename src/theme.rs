use ratatui::{style::{Color, Style, Stylize}, text::Line, widgets::{Block, BorderType}};

pub const BG: Color = Color::Rgb(26, 27, 38);
pub const TEXT: Color = Color::Rgb(192, 202, 245);
pub const MUTED: Color = Color::Rgb(86, 95, 137);
pub const SELECT: Color = Color::Rgb(41, 46, 66);
pub const BLUE: Color = Color::Rgb(122, 162, 247);
pub const CYAN: Color = Color::Rgb(125, 207, 255);
pub const GREEN: Color = Color::Rgb(158, 206, 106);
pub const YELLOW: Color = Color::Rgb(224, 175, 104);
pub const RED: Color = Color::Rgb(247, 118, 142);
pub const PURPLE: Color = Color::Rgb(187, 154, 247);

pub fn panel(title: String, focused: bool) -> Block<'static> {
    let (border, heading) = if focused { (BLUE, CYAN) } else { (MUTED, TEXT) };
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border))
        .title(Line::from(title).fg(heading).bold())
}