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

    pub fn favorites_file(&self) -> PathBuf {
        self.data.join("favorites.txt")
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
    pub glass: Glass,
    pub anim: Anim,
    /// Imported wallpaper file name inside data/ (empty = theme colours).
    pub background: String,
    pub card_opacity: f32,
    /// Reading column cap in characters (0 = full width).
    pub text_width: f32,
    /// Folder search threads (0 = auto: 1 on HDD, up to 8 on SSD).
    pub search_threads: usize,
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
    /// Search panel position in logical px (-1 = default top-right).
    pub search_x: f32,
    pub search_y: f32,
    /// Favorite button: diameter in logical px, position (-1 = default
    /// bottom-right), pinned vs auto-hide, hide delay in seconds.
    pub fav_size: f32,
    pub fav_x: f32,
    pub fav_y: f32,
    pub fav_pinned: bool,
    /// Blue pin dot on the favorite button (default on).
    pub fav_pin_dot: bool,
    pub fav_hide_delay: f32,
    /// Performance mode: backdrop sampled at 50% height instead of
    /// native resolution (default off = native, sharpest glass).
    pub performance_mode: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Glass {
    /// White/dark film over the refraction, 0..0.95.
    pub opacity: f32,
    pub frost: f32,
    pub blur: f32,
    pub refraction: f32,
    pub dispersion: f32,
    pub vibrancy: f32,
    pub rim: f32,
    /// Edge darkening strength 0..0.3 (0 = no dark rim).
    pub edge_dim: f32,
    pub lens: f32,
    pub radius: f32,
}
impl Default for Glass {
    fn default() -> Self {
        Self { opacity: 0.38, frost: 0.6, blur: 3.0, refraction: 1.0, dispersion: 0.2, vibrancy: 1.35, rim: 1.0, edge_dim: 0.1, lens: 40.0, radius: 24.0 }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Anim {
    pub enabled: bool,
    pub morph_menu: bool,
    /// Spring response in seconds (Apple default 0.35).
    pub duration: f32,
    pub damping: f32,
    pub scroll_speed: f32,
    /// Wheel distance in text lines per notch (default 3).
    pub scroll_lines: f32,
}
impl Default for Anim {
    fn default() -> Self {
        Self { enabled: true, morph_menu: true, duration: 0.35, damping: 0.75, scroll_speed: 18.0, scroll_lines: 3.0 }
    }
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
            glass: Glass::default(),
            anim: Anim::default(),
            background: String::new(),
            card_opacity: 0.88,
            text_width: 48.0,
            search_threads: 0,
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
            search_x: -1.0,
            search_y: -1.0,
            fav_size: 52.0,
            fav_x: -1.0,
            fav_y: -1.0,
            fav_pinned: true,
            fav_pin_dot: true,
            fav_hide_delay: 1.2,
            performance_mode: false,
        }
    }
}

impl Settings {
    pub fn load(paths: &PortablePaths) -> Self {
        let mut s: Settings = match std::fs::read_to_string(paths.settings_file()) {
            Ok(t) => serde_json::from_str(t.trim_start_matches('\u{feff}')).unwrap_or_else(|_| {
                // Keep the unreadable file: the next save would
                // otherwise wipe every remembered reading position.
                let _ = std::fs::copy(paths.settings_file(), paths.data.join("settings.json.bad"));
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        s.font_size = s.font_size.clamp(10.0, 96.0);
        s.line_spacing = s.line_spacing.clamp(1.0, 3.0);
        s.side_w = s.side_w.clamp(190.0, 900.0);
        s.search_fields = s.search_fields.clamp(1, 20);
        s.fav_size = s.fav_size.clamp(36.0, 160.0);
        s.fav_hide_delay = s.fav_hide_delay.clamp(0.01, 5.0);
        s.card_opacity = s.card_opacity.clamp(0.3, 1.0);
        let g = &mut s.glass;
        g.opacity = g.opacity.clamp(0.0, 0.95);
        g.radius = g.radius.clamp(0.0, 40.0);
        g.lens = g.lens.clamp(4.0, 80.0);
        g.frost = g.frost.clamp(0.0, 1.0);
        g.edge_dim = g.edge_dim.clamp(0.0, 0.3);
        s.anim.duration = s.anim.duration.clamp(0.1, 0.8);
        s.anim.damping = s.anim.damping.clamp(0.4, 1.0);
        s.anim.scroll_speed = s.anim.scroll_speed.clamp(6.0, 60.0);
        s.anim.scroll_lines = s.anim.scroll_lines.clamp(1.0, 10.0);
        s
    }

    /// Atomic save via a temp file inside data/ (never %TEMP%).
    pub fn save(&self, paths: &PortablePaths) {
        // Cap remembered positions; the last opened file is always kept.
        let mut out = self.clone();
        let excess = out.last_lines.len().saturating_sub(20_000);
        if excess > 0 {
            let drop: Vec<String> = out
                .last_lines
                .keys()
                .filter(|k| !k.starts_with(&self.last_file))
                .take(excess)
                .cloned()
                .collect();
            for k in drop {
                out.last_lines.remove(&k);
            }
        }
        if let Ok(text) = serde_json::to_string_pretty(&out) {
            let tmp = paths.data.join(format!("settings.json.tmp{}", std::process::id()));
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, paths.settings_file());
            }
        }
    }
}
