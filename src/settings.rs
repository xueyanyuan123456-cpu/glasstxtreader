//! Portable paths + settings. Everything generated lives under
//! `<exe dir>/data/`; nothing touches AppData, the registry, or %TEMP%.
//! Field names match the Python version's settings.json so an old
//! data folder can be carried over.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct PortablePaths {
    pub root: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
    pub logs: PathBuf,
    pub tmp: PathBuf,
    pub fonts: PathBuf,
}

impl PortablePaths {
    pub fn from_exe() -> Self {
        let root = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        Self::from_root(root)
    }

    pub fn from_root(root: PathBuf) -> Self {
        let data = root.join("data");
        Self {
            cache: data.join("cache"),
            logs: data.join("logs"),
            tmp: data.join("tmp"),
            fonts: root.join("fonts"),
            data,
            root,
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.data.join("settings.json")
    }

    pub fn ensure_dirs(&self) {
        for d in [&self.data, &self.cache, &self.logs, &self.tmp] {
            let _ = std::fs::create_dir_all(d);
        }
    }

    pub fn log(&self, msg: &str) {
        use std::io::Write;
        let path = self.logs.join("app.log");
        // Cap the log at 1 MiB, keep the newest half.
        if let Ok(md) = std::fs::metadata(&path) {
            if md.len() > 1024 * 1024 {
                if let Ok(bytes) = std::fs::read(&path) {
                    let keep = &bytes[bytes.len() / 2..];
                    let start = keep.iter().position(|b| *b == b'\n').map(|i| i + 1).unwrap_or(0);
                    let _ = std::fs::write(&path, &keep[start..]);
                }
            }
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{msg}");
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub font_size: f32,
    pub line_spacing: f32,
    pub page_theme: String, // "white" | "teal"
    pub sort_key: String,
    pub sort_desc: bool,
    pub reflow: bool,
    pub encoding: String,
    pub side_w: f32,
    pub anim_bg: bool,
    pub remember_position: bool,
    pub last_folder: String,
    pub last_file: String,
    pub last_lines: HashMap<String, usize>,
    pub maximized: bool,
    pub win_rect: Option<WinRect>,
    pub search_fields: usize,
    pub search_texts: Vec<String>,
    pub search_enabled: Vec<bool>,
    pub search_all_files: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub struct WinRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_size: 22.0,
            line_spacing: 1.5,
            page_theme: "white".into(),
            sort_key: "name".into(),
            sort_desc: false,
            reflow: false,
            encoding: "auto".into(),
            side_w: 290.0,
            anim_bg: true,
            remember_position: true,
            last_folder: String::new(),
            last_file: String::new(),
            last_lines: HashMap::new(),
            maximized: false,
            win_rect: None,
            search_fields: 2,
            search_texts: Vec::new(),
            search_enabled: Vec::new(),
            search_all_files: true,
        }
    }
}

impl Settings {
    pub fn load(paths: &PortablePaths) -> Self {
        let mut s: Settings = std::fs::read_to_string(paths.settings_file())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        s.font_size = s.font_size.clamp(10.0, 96.0);
        s.line_spacing = s.line_spacing.clamp(1.0, 3.0);
        s.side_w = s.side_w.clamp(190.0, 900.0);
        s.search_fields = s.search_fields.clamp(1, 6);
        s
    }

    /// Atomic save via a temp file inside data/ (never %TEMP%).
    pub fn save(&self, paths: &PortablePaths) {
        // Cap remembered positions so the file cannot grow forever.
        let mut out = self.clone();
        if out.last_lines.len() > 2000 {
            let keep: Vec<String> = out.last_lines.keys().take(2000).cloned().collect();
            out.last_lines.retain(|k, _| keep.contains(k));
        }
        if let Ok(text) = serde_json::to_string_pretty(&out) {
            let tmp = paths.data.join("settings.json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, paths.settings_file());
            }
        }
    }
}
