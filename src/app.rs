use ratatui::style::Color;

pub const TITLES: [&str; 5] = ["Containers", "Images", "Volumes", "Networks", "Ports"];

pub struct Item {
    pub id: String,
    pub label: String,
    pub color: Color,
    pub details: String,
}

pub enum Mode {
    Normal,
    Filter,
    LogFilter,
    Port { id: String, private: u16, input: String },
    Help,
    Cleanup,
    Pull(String),
    Confirm(String),
    Form { image: String, fields: [String; 3], at: usize },
}

pub struct App {
    pub panels: [Vec<Item>; 5],
    pub selected: [usize; 5],
    pub focus: usize,
    pub in_sidebar: bool,
    pub open: bool,
    pub mode: Mode,
    pub status: String,
    pub logs: String,
    pub scroll: usize,
    pub filter: String,
    pub log_filter: String,
    pub cpu: Vec<u64>, // tenths of a percent
    pub mem: Vec<u64>, // MB
    pub stats_busy: bool,
    pub reload: bool,
    pub report: Option<(String, String)>, // title and text
    pub report_scroll: u16,
    pub seen: Option<std::collections::BTreeMap<String, String>>,
}

impl App {
    pub fn new() -> App {
        App {
            panels: Default::default(),
            selected: [0; 5],
            focus: 0,
            in_sidebar: true,
            open: false,
            mode: Mode::Normal,
            status: "Ready".to_string(),
            logs: String::new(),
            scroll: 0,
            filter: String::new(),
            log_filter: String::new(),
            cpu: Vec::new(),
            mem: Vec::new(),
            stats_busy: false,
            reload: true,
            report: None,
            report_scroll: 0,
            seen: None,
        }
    }

    // Rows of one menu; the filter applies to the menu you are on
    pub fn visible(&self, menu: usize) -> Vec<&Item> {
        let needle = if menu == self.focus { self.filter.to_lowercase() } else { String::new() };
        self.panels[menu].iter().filter(|i| i.label.to_lowercase().contains(&needle)).collect()
    }

    pub fn current(&self) -> Option<&Item> {
        self.visible(self.focus).get(self.selected[self.focus]).copied()
    }
}