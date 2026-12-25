//! glasstxtreader build 2: borderless Win32 window, D3D11 + D2D +
//! DirectComposition single composition swap chain, DirectWrite text.
//! Layout follows Apple HIG Layout (content first, 8pt spacing rhythm,
//! clear hierarchy, >=44pt targets where practical, safe margins);
//! motion follows emil-design-eng / animate / apple-design tokens
//! carried from GlassView-Player (ease-out entrances, press feedback,
//! no animation on keyboard actions, interruptible scroll retargeting).

use crate::search::{self, Match, SearchHandle, SearchMsg};
use crate::settings::{PortablePaths, Settings, WinRect};
use crate::textlogic;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;
use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemServices::MK_CONTROL;
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Vector2;

pub const BUILD: u32 = 2;
const WM_APP_SEARCH: u32 = WM_APP + 1;
const WM_APP_EDIT_KEY: u32 = WM_APP + 2;
const TIMER_SAVE: usize = 1;
const TIMER_SEARCH_DEBOUNCE: usize = 2;
const TIMER_FRAME: usize = 3;
const EM_SETCUEBANNER: u32 = 0x1501;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
fn widez(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
fn col(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}
fn ink(a: f32) -> D2D1_COLOR_F {
    col(0.10, 0.13, 0.16, a)
}
fn white(a: f32) -> D2D1_COLOR_F {
    col(1.0, 1.0, 1.0, a)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Rect {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    fn right(&self) -> f32 {
        self.x + self.w
    }
    fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
    fn inset(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, (self.w - dx * 2.0).max(0.0), (self.h - dy * 2.0).max(0.0))
    }
}
fn d2d_rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
}
fn rounded(r: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: d2d_rect(r), radiusX: radius, radiusY: radius }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    None,
    OpenFolder,
    Parent,
    FontMinus,
    FontPlus,
    SpacingMinus,
    SpacingPlus,
    ThemeWhite,
    ThemeTeal,
    Reflow,
    SidebarToggle,
    SortBtn,
    EncodingBtn,
    SearchBtn,
    MinBtn,
    MaxBtn,
    CloseBtn,
    FileRow(usize),
    Splitter,
    Scrollbar,
    SidebarScrollbar,
    Card,
    Sidebar,
    SearchClose,
    SearchScope,
    SearchPrev,
    SearchNext,
    FieldMinus,
    FieldPlus,
    FieldToggle(usize),
    FieldEdit(usize),
    SearchPanel,
    SearchCollapse,
}

#[derive(Clone)]
struct Entry {
    is_dir: bool,
    name: String,
    path: PathBuf,
    size: u64,
    mtime_text: String,
    mtime: Option<std::time::SystemTime>,
    ctime: Option<std::time::SystemTime>,
}

#[derive(Clone, Copy)]
struct Row {
    line: usize,
    start: usize, // char offset in line
    end: usize,
}

struct Layout {
    sidebar_visible: bool,
    sidebar: Rect,
    splitter: Rect,
    toolbar: Rect,
    card: Rect,
    sidebar_list: Rect,
    search_panel: Rect,
}

pub struct App {
    hwnd: HWND,
    paths: PortablePaths,
    settings: Settings,
    // rendering
    swap_chain: IDXGISwapChain1,
    d2d: ID2D1DeviceContext,
    dwrite: IDWriteFactory,
    _dcomp_target: IDCompositionTarget,
    _root_visual: IDCompositionVisual,
    _dcomp_device: IDCompositionDevice,
    width: f32,
    height: f32,
    scale: f32,
    needs_redraw: bool,
    last_frame: Instant,
    // document
    folder: PathBuf,
    entries: Vec<Entry>,
    files: Vec<usize>, // indices into entries that are txt files
    current_index: Option<usize>, // index into files
    current_path: PathBuf,
    lines: Vec<String>,
    encoding_used: String,
    char_prefix: Vec<usize>,
    total_chars: usize,
    rows: Vec<Row>,
    rows_width_key: u32,
    scroll_y: f32,
    scroll_target: f32,
    sidebar_scroll: f32,
    sidebar_target: f32,
    // input
    hover: Hit,
    mouse: (f32, f32),
    dragging_splitter: bool,
    dragging_scrollbar: bool,
    dragging_sidebar_scrollbar: bool,
    autoscroll: Option<Autoscroll>,
    // search
    search_open: bool,
    search_edits: [HWND; 6],
    search_enabled: [bool; 6],
    terms: Vec<String>,
    matches: Vec<Match>,
    match_index: i64,
    match_anchor: Option<usize>,
    current_line_hits: HashMap<usize, Vec<(usize, usize)>>,
    current_match_line: Option<usize>,
    search_handle: Option<SearchHandle>,
    search_generation: u64,
    searching: bool,
    search_progress: (usize, usize),
    search_cache: HashMap<String, Vec<Match>>,
    edit_brush: HBRUSH,
    formats_cache: Option<(u32, TextFormats)>,
    sidebar_visible: bool,
    search_collapsed: bool,
    toast: Option<(String, Instant)>,
    font_collection: Option<IDWriteFontCollection>,
    layout_cache: HashMap<(usize, usize, usize, u32), IDWriteTextLayout>,
    brush_cache: std::cell::RefCell<HashMap<u32, ID2D1SolidColorBrush>>,
    glass_brush_cache: std::cell::RefCell<HashMap<u32, ID2D1LinearGradientBrush>>,
}

#[derive(Clone)]
struct TextFormats {
    ui: IDWriteTextFormat,
    ui_small: IDWriteTextFormat,
    ui_bold: IDWriteTextFormat,
    ui_center: IDWriteTextFormat,
    body: IDWriteTextFormat,
}

#[derive(Clone, Copy)]
struct Autoscroll {
    oy: f32,
    cy: f32,
    sticky: bool,
    press: Instant,
    moved: bool,
}

impl App {
    fn s(&self, v: f32) -> f32 {
        v * self.scale
    }

    fn layout(&self) -> Layout {
        // HIG Layout: content first; chrome collapses/wraps instead of
        // squeezing. Sidebar auto-collapses on narrow windows, the
        // toolbar wraps to a second row, reading card keeps a floor.
        let gap = self.s(14.0);
        let sidebar_visible = self.sidebar_visible && self.width >= self.s(700.0);
        let side_w = if sidebar_visible {
            (self.settings.side_w * self.scale)
                .clamp(self.s(190.0), (self.width * 0.45).min(self.s(560.0)))
        } else {
            0.0
        };
        let sidebar = if sidebar_visible {
            Rect::new(gap, gap, side_w, (self.height - gap * 2.0).max(50.0))
        } else {
            Rect::new(-10000.0, gap, 0.0, 0.0)
        };
        let splitter = if sidebar_visible {
            Rect::new(gap + side_w, 0.0, gap, self.height)
        } else {
            Rect::new(-10000.0, 0.0, 0.0, 0.0)
        };
        let content_x = if sidebar_visible { gap * 2.0 + side_w } else { gap };
        let toolbar_w = (self.width - content_x - gap).max(self.s(280.0));
        let toolbar_h = if toolbar_w < self.s(900.0) { self.s(100.0) } else { self.s(56.0) };
        let toolbar = Rect::new(content_x, gap, toolbar_w, toolbar_h);
        let card = Rect::new(
            toolbar.x,
            toolbar.bottom() + self.s(10.0),
            toolbar.w,
            (self.height - toolbar.bottom() - self.s(10.0) - gap).max(50.0),
        );
        let head_h = self.s(196.0);
        let sidebar_list = Rect::new(
            sidebar.x + self.s(14.0),
            sidebar.y + head_h,
            (sidebar.w - self.s(28.0)).max(0.0),
            (sidebar.h - head_h - self.s(14.0)).max(30.0),
        );
        let sp_w = self
            .s(470.0)
            .min(card.w - self.s(24.0))
            .max(self.s(260.0).min(card.w - self.s(16.0)));
        let search_panel = Rect::new(
            card.right() - sp_w - self.s(16.0),
            card.y + self.s(16.0),
            sp_w,
            self.s(430.0).min(card.h - self.s(32.0)).max(self.s(260.0).min(card.h - self.s(16.0))),
        );
        Layout { sidebar_visible, sidebar, splitter, toolbar, card, sidebar_list, search_panel }
    }

    fn row_h(&self) -> f32 {
        self.settings.font_size * self.scale * self.settings.line_spacing
    }

    fn content_h(&self) -> f32 {
        self.rows.len() as f32 * self.row_h() + self.s(114.0)
    }

    fn max_scroll(&self) -> f32 {
        let lay = self.layout();
        (self.content_h() - lay.card.h).max(0.0)
    }

    fn top_line(&self) -> usize {
        let rh = self.row_h();
        if rh <= 0.0 || self.rows.is_empty() {
            return 0;
        }
        let row = ((self.scroll_y - self.s(24.0)).max(0.0) / rh) as usize;
        self.rows.get(row.min(self.rows.len() - 1)).map(|r| r.line).unwrap_or(0)
    }

    fn progress(&self) -> f32 {
        if self.total_chars == 0 {
            return 0.0;
        }
        if self.scroll_target >= self.max_scroll() - 1.0 && self.max_scroll() > 0.0 {
            return 100.0;
        }
        let line = self.top_line();
        let chars = self.char_prefix.get(line).copied().unwrap_or(0);
        (chars as f32 * 100.0 / self.total_chars as f32).clamp(0.0, 100.0)
    }

    fn save_line_pos(&mut self) {
        if self.settings.remember_position && !self.current_path.as_os_str().is_empty() {
            let key = format!(
                "{}{}",
                self.current_path.display(),
                if self.settings.reflow { "|r" } else { "" }
            );
            self.settings.last_lines.insert(key, self.top_line());
        }
    }

    fn schedule_save(&self) {
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_SAVE, 600, None);
        }
    }

    fn save_all(&mut self) {
        self.save_line_pos();
        unsafe {
            let mut rect = RECT::default();
            if GetWindowRect(self.hwnd, &mut rect).is_ok() {
                let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32;
                self.settings.maximized = style & WS_MAXIMIZE.0 != 0;
                if !self.settings.maximized {
                    self.settings.win_rect = Some(WinRect {
                        x: rect.left,
                        y: rect.top,
                        w: rect.right - rect.left,
                        h: rect.bottom - rect.top,
                    });
                }
            }
        }
        self.settings.last_folder = self.folder.display().to_string();
        self.settings.last_file = self.current_path.display().to_string();
        self.settings.search_texts = (0..6).map(|i| self.edit_text(i)).collect();
        self.settings.search_enabled = self.search_enabled.to_vec();
        self.settings.save(&self.paths);
    }
}

// ------------------------------------------------------------ documents
fn char_width(ch: char, font: f32) -> f32 {
    let o = ch as u32;
    if ch == '\t' {
        font * 2.0
    } else if ch == ' ' {
        font * 0.28
    } else if o < 0x1100 {
        font * 0.52
    } else {
        font // CJK / fullwidth / kana / hangul: one em in NSimSun-like fonts
    }
}

fn fmt_size(b: u64) -> String {
    if b < 1024 {
        format!("{b} B")
    } else if b < 1024 * 1024 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else {
        format!("{:.2} MB", b as f64 / 1048576.0)
    }
}

fn mtime_text(t: Option<std::time::SystemTime>) -> String {
    // Local-time formatting without a chrono dependency: use the
    // Win32 FileTimeToSystemTime via a tiny conversion on days.
    let Some(t) = t else { return String::new() };
    let Ok(dur) = t.duration_since(std::time::UNIX_EPOCH) else { return String::new() };
    let secs = dur.as_secs() as i64;
    // UTC+8 display is wrong for other zones; keep it simple and use
    // the system local offset through GetTimeZoneInformation.
    let offset_min = unsafe {
        let mut tzi = TIME_ZONE_INFORMATION::default();
        let r = GetTimeZoneInformation(&mut tzi);
        let bias = if r == 2 { tzi.Bias + tzi.DaylightBias } else { tzi.Bias };
        -bias as i64
    };
    let local = secs + offset_min * 60;
    let days = local.div_euclid(86400);
    let tod = local.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", tod / 3600, (tod % 3600) / 60)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

impl App {
    fn load_folder(&mut self, folder: PathBuf, want_file: Option<PathBuf>) {
        self.save_line_pos();
        self.folder = folder;
        self.entries.clear();
        self.files.clear();
        if let Ok(rd) = std::fs::read_dir(&self.folder) {
            for e in rd.flatten() {
                let path = e.path();
                let Ok(ft) = e.file_type() else { continue };
                let name = e.file_name().to_string_lossy().into_owned();
                if ft.is_dir() {
                    self.entries.push(Entry { is_dir: true, name, path, size: 0, mtime_text: String::new(), mtime: None, ctime: None });
                } else if ft.is_file() && name.to_lowercase().ends_with(".txt") {
                    let md = e.metadata().ok();
                    self.entries.push(Entry {
                        is_dir: false,
                        name,
                        path,
                        size: md.as_ref().map(|m| m.len()).unwrap_or(0),
                        mtime_text: mtime_text(md.as_ref().and_then(|m| m.modified().ok())),
                        mtime: md.as_ref().and_then(|m| m.modified().ok()),
                        ctime: md.as_ref().and_then(|m| m.created().ok()),
                    });
                }
            }
        }
        self.sort_entries();
        self.sidebar_scroll = 0.0;
        self.sidebar_target = 0.0;
        self.current_index = None;
        self.current_path = PathBuf::new();
        if self.files.is_empty() {
            self.lines.clear();
            self.rows.clear();
            self.total_chars = 0;
            self.encoding_used.clear();
            self.update_title();
            self.needs_redraw = true;
            self.schedule_save();
            return;
        }
        let mut idx = 0usize;
        if let Some(want) = &want_file {
            for (i, &ei) in self.files.iter().enumerate() {
                if &self.entries[ei].path == want {
                    idx = i;
                    break;
                }
            }
        }
        self.open_index(idx, None);
        self.schedule_save();
    }

    fn sort_entries(&mut self) {
        let key = self.settings.sort_key.clone();
        let desc = self.settings.sort_desc;
        self.entries.sort_by(|a, b| {
            match (a.is_dir, b.is_dir) {
                (true, false) => return std::cmp::Ordering::Less,
                (false, true) => return std::cmp::Ordering::Greater,
                _ => {}
            }
            let ord = match key.as_str() {
                "modified" => a.mtime.cmp(&b.mtime),
                "created" => a.ctime.cmp(&b.ctime),
                "size" => a.size.cmp(&b.size),
                _ => textlogic::natural_cmp(&a.name, &b.name),
            };
            let ord = if ord == std::cmp::Ordering::Equal {
                textlogic::natural_cmp(&a.name, &b.name)
            } else {
                ord
            };
            if desc { ord.reverse() } else { ord }
        });
        self.files = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.is_dir)
            .map(|(i, _)| i)
            .collect();
        if !self.current_path.as_os_str().is_empty() {
            self.current_index = self
                .files
                .iter()
                .position(|&ei| self.entries[ei].path == self.current_path);
        }
    }

    fn sort_label(&self) -> &'static str {
        match self.settings.sort_key.as_str() {
            "modified" => "修改时间",
            "created" => "创建时间",
            "size" => "文件大小",
            _ => "自然排序",
        }
    }

    fn encoding_label(&self) -> &'static str {
        match self.settings.encoding.as_str() {
            "utf-8" => "UTF-8",
            "gb18030" => "GB18030",
            "big5" => "Big5",
            "shift-jis" => "Shift-JIS",
            "euc-kr" => "EUC-KR",
            "utf-16" => "UTF-16",
            "windows-1252" => "cp1252",
            _ => "自动",
        }
    }

    fn open_index(&mut self, idx: usize, start_line: Option<usize>) {
        if idx >= self.files.len() {
            return;
        }
        self.save_line_pos();
        let path = self.entries[self.files[idx]].path.clone();
        if self.search_open
            && self.settings.search_all_files
            && !self.terms.is_empty()
            && path != self.current_path
            && !self.current_path.as_os_str().is_empty()
        {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.toast = Some((name, Instant::now()));
        }
        self.layout_cache.clear();
        self.current_index = Some(idx);
        self.current_path = path.clone();
        self.current_match_line = None;
        match std::fs::read(&path) {
            Ok(raw) => {
                let (text, enc) = textlogic::decode_bytes(&raw, &self.settings.encoding);
                self.encoding_used = enc;
                let mut lines = textlogic::split_lines(&text);
                if self.settings.reflow {
                    lines = textlogic::smart_reflow(&lines);
                }
                self.lines = lines;
            }
            Err(e) => {
                self.encoding_used = "error".into();
                self.lines = vec![format!("无法读取文件：{e}")];
            }
        }
        self.char_prefix = Vec::with_capacity(self.lines.len() + 1);
        let mut total = 0usize;
        self.char_prefix.push(0);
        for line in &self.lines {
            total += line.chars().filter(|c| !c.is_whitespace()).count();
            self.char_prefix.push(total);
        }
        self.total_chars = total;
        self.rebuild_rows(true);
        let line = start_line.unwrap_or_else(|| {
            if self.settings.remember_position {
                let key = format!(
                    "{}{}",
                    self.current_path.display(),
                    if self.settings.reflow { "|r" } else { "" }
                );
                self.settings.last_lines.get(&key).copied().unwrap_or(0)
            } else {
                0
            }
        });
        self.scroll_to_line(line, false);
        self.recompute_current_hits();
        if start_line.is_none() && !self.terms.is_empty() {
            self.sync_match_anchor();
        }
        self.ensure_sidebar_visible();
        self.update_title();
        self.needs_redraw = true;
        self.schedule_save();
    }

    fn step_file(&mut self, d: i64) {
        if self.files.is_empty() {
            return;
        }
        let cur = self.current_index.map(|i| i as i64).unwrap_or(-1);
        let next = cur + d;
        if next >= 0 && (next as usize) < self.files.len() {
            self.open_index(next as usize, None);
            if self.search_open && !self.settings.search_all_files {
                self.run_search();
            }
        }
    }

    fn rebuild_rows(&mut self, force: bool) {
        let lay = self.layout();
        let text_w = (lay.card.w - self.s(80.0) - self.s(14.0)).max(self.s(120.0));
        let key = ((text_w as u32) << 8)
            ^ ((self.settings.font_size * 10.0) as u32)
            ^ (self.lines.len() as u32).rotate_left(7);
        if !force && key == self.rows_width_key && !self.rows.is_empty() {
            return;
        }
        self.rows_width_key = key;
        let font = self.settings.font_size * self.scale;
        let mut rows = Vec::with_capacity(self.lines.len() + 1024);
        for (line_no, line) in self.lines.iter().enumerate() {
            let chars: Vec<char> = line.chars().collect();
            if chars.is_empty() {
                rows.push(Row { line: line_no, start: 0, end: 0 });
                continue;
            }
            // Split overlong lines into display rows by estimated
            // width; this also tames whole-book-on-one-line files.
            let mut start = 0usize;
            let mut w = 0f32;
            let mut last_break: Option<usize> = None;
            for (i, &ch) in chars.iter().enumerate() {
                let cw = char_width(ch, font);
                if w + cw > text_w && i > start {
                    let brk = match last_break {
                        Some(b) if b > start && (i - b) < 24 => b,
                        _ => i,
                    };
                    rows.push(Row { line: line_no, start, end: brk });
                    // Re-measure the remainder carried to the next row.
                    start = brk;
                    w = chars[start..=i].iter().map(|&c| char_width(c, font)).sum();
                    last_break = None;
                } else {
                    w += cw;
                }
                if ch == ' ' || "，。！？；：、,.!?;:".contains(ch) {
                    last_break = Some(i + 1);
                }
            }
            rows.push(Row { line: line_no, start, end: chars.len() });
        }
        self.rows = rows;
        let max = self.max_scroll();
        self.scroll_y = self.scroll_y.clamp(0.0, max);
        self.scroll_target = self.scroll_target.clamp(0.0, max);
    }

    fn row_of_line(&self, line: usize) -> usize {
        self.rows.partition_point(|r| r.line < line).min(self.rows.len().saturating_sub(1))
    }

    fn scroll_to_line(&mut self, line: usize, center: bool) {
        if self.rows.is_empty() {
            self.scroll_y = 0.0;
            self.scroll_target = 0.0;
            return;
        }
        let row = self.row_of_line(line);
        let lay = self.layout();
        let mut y = self.s(24.0) + row as f32 * self.row_h();
        if center {
            y -= lay.card.h * 0.42;
        }
        self.scroll_target = y.clamp(0.0, self.max_scroll());
        if !center {
            self.scroll_y = self.scroll_target;
        }
        self.needs_redraw = true;
    }

    fn ensure_sidebar_visible(&mut self) {
        let Some(cur) = self.current_index else { return };
        let entry_idx = self.files[cur];
        let lay = self.layout();
        let row_h = self.s(54.0);
        let y = entry_idx as f32 * row_h;
        if y < self.sidebar_target {
            self.sidebar_target = y;
        } else if y + row_h > self.sidebar_target + lay.sidebar_list.h {
            self.sidebar_target = y + row_h - lay.sidebar_list.h;
        }
        self.sidebar_scroll = self.sidebar_target;
    }

    fn update_title(&self) {
        let title = if self.current_path.as_os_str().is_empty() {
            format!("glasstxtreader build {BUILD}")
        } else {
            let name = self
                .current_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            format!("glasstxtreader build {BUILD} — {name}  [{}]", self.encoding_used)
        };
        unsafe {
            let w = widez(&title);
            let _ = SetWindowTextW(self.hwnd, PCWSTR(w.as_ptr()));
        }
    }

    fn toggle_reflow(&mut self) {
        let frac = if self.content_h() > 0.0 {
            self.scroll_target / self.content_h()
        } else {
            0.0
        };
        self.settings.reflow = !self.settings.reflow;
        if let Some(idx) = self.current_index {
            let line = self.top_line();
            self.open_index(idx, Some(line));
            self.scroll_target = (frac * self.content_h()).clamp(0.0, self.max_scroll());
            self.scroll_y = self.scroll_target;
        }
        if self.search_open {
            self.run_search();
        }
        self.schedule_save();
        self.needs_redraw = true;
    }
}

// ------------------------------------------------------------ search
impl App {
    fn edit_text(&self, i: usize) -> String {
        unsafe {
            let hwnd = self.search_edits[i];
            if hwnd.0.is_null() {
                return self.settings.search_texts.get(i).cloned().unwrap_or_default();
            }
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(hwnd, &mut buf);
            String::from_utf16_lossy(&buf[..n.max(0) as usize])
        }
    }

    fn set_edit_text(&self, i: usize, text: &str) {
        unsafe {
            let w = widez(text);
            let _ = SetWindowTextW(self.search_edits[i], PCWSTR(w.as_ptr()));
        }
    }

    fn collect_terms(&self) -> Vec<String> {
        let mut terms: Vec<String> = Vec::new();
        for i in 0..self.settings.search_fields.min(6) {
            if self.search_enabled[i] {
                let t = self.edit_text(i).trim().to_string();
                if !t.is_empty() && !terms.contains(&t) {
                    terms.push(t);
                }
            }
        }
        terms
    }

    fn show_search(&mut self) {
        let restoring = self.search_collapsed;
        self.search_open = true;
        self.search_collapsed = false;
        self.layout_search_edits();
        unsafe {
            for i in 0..6 {
                let show = i < self.settings.search_fields;
                if show {
                    // Ordinary visible children above the (non-topmost)
                    // DComp visual; HWND_TOP only orders siblings.
                    let _ = SetWindowPos(
                        self.search_edits[i],
                        Some(HWND_TOP),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                    );
                } else {
                    let _ = ShowWindow(self.search_edits[i], SW_HIDE);
                }
            }
            let _ = SetFocus(Some(self.search_edits[0]));
            SendMessageW(self.search_edits[0], EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
        // Restoring a collapsed panel keeps state as-is: no re-search,
        // no jump. Only a fresh open runs the query.
        if !restoring {
            self.run_search();
        }
        self.needs_redraw = true;
    }

    fn collapse_search(&mut self) {
        // Hide only: terms, matches and highlights are retained.
        self.search_open = false;
        self.search_collapsed = true;
        unsafe {
            for e in self.search_edits {
                let _ = ShowWindow(e, SW_HIDE);
            }
            let _ = SetFocus(Some(self.hwnd));
        }
        self.schedule_save();
        self.needs_redraw = true;
    }

    fn close_search(&mut self) {
        self.search_open = false;
        self.search_collapsed = false;
        if let Some(h) = self.search_handle.take() {
            h.cancel();
        }
        self.searching = false;
        self.terms.clear();
        self.matches.clear();
        self.match_index = -1;
        self.match_anchor = None;
        self.current_line_hits.clear();
        self.current_match_line = None;
        unsafe {
            for e in self.search_edits {
                let _ = ShowWindow(e, SW_HIDE);
            }
            let _ = SetFocus(Some(self.hwnd));
        }
        self.schedule_save();
        self.needs_redraw = true;
    }

    fn layout_search_edits(&self) {
        if !self.search_open {
            return;
        }
        let lay = self.layout();
        let p = lay.search_panel;
        let field_rects = self.search_field_rects(p);
        for (i, r) in field_rects.iter().enumerate() {
            unsafe {
                let _ = MoveWindow(
                    self.search_edits[i],
                    (r.x + self.s(10.0)) as i32,
                    (r.y + self.s(9.0)) as i32,
                    (r.w - self.s(58.0)).max(20.0) as i32,
                    self.s(24.0) as i32,
                    true,
                );
            }
        }
    }

    fn search_field_rects(&self, p: Rect) -> Vec<Rect> {
        let n = self.settings.search_fields.min(6);
        let cols = if p.w > self.s(380.0) { 2 } else { 1 };
        let fw = (p.w - self.s(28.0) - self.s(8.0) * (cols as f32 - 1.0)) / cols as f32;
        (0..n)
            .map(|i| {
                let cx = i % cols;
                let cy = i / cols;
                Rect::new(
                    p.x + self.s(14.0) + cx as f32 * (fw + self.s(8.0)),
                    p.y + self.s(118.0) + cy as f32 * self.s(50.0),
                    fw,
                    self.s(42.0),
                )
            })
            .collect()
    }

    fn run_search(&mut self) {
        self.terms = self.collect_terms();
        self.match_index = -1;
        self.match_anchor = None;
        self.current_match_line = None;
        if let Some(h) = self.search_handle.take() {
            h.cancel();
        }
        self.searching = false;
        if self.terms.is_empty() {
            self.matches.clear();
            self.current_line_hits.clear();
            self.needs_redraw = true;
            return;
        }
        self.recompute_current_hits();
        if self.settings.search_all_files {
            let key = format!(
                "{}|{}|{}|{}",
                self.folder.display(),
                self.terms.join("\u{1}"),
                self.settings.encoding,
                self.settings.reflow
            );
            if let Some(cached) = self.search_cache.get(&key) {
                self.matches = cached.clone();
                self.jump_to_first_from_top();
                self.needs_redraw = true;
                return;
            }
            self.search_generation += 1;
            let paths: Vec<PathBuf> =
                self.files.iter().map(|&ei| self.entries[ei].path.clone()).collect();
            self.search_progress = (0, paths.len());
            self.matches.clear();
            self.searching = true;
            self.search_handle = Some(search::start_folder_search(
                self.search_generation,
                paths,
                self.terms.clone(),
                self.settings.encoding.clone(),
                self.settings.reflow,
            ));
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_FRAME, 16, None);
            }
        } else {
            self.matches = self
                .lines
                .iter()
                .enumerate()
                .filter(|(_, l)| textlogic::line_matches(l, &self.terms))
                .map(|(line, _)| Match { path: self.current_path.clone(), line })
                .collect();
            self.jump_to_first_from_top();
        }
        self.needs_redraw = true;
    }

    fn jump_to_first_from_top(&mut self) {
        if self.matches.is_empty() {
            return;
        }
        let top = self.top_line();
        let mut idx = 0usize;
        for (i, m) in self.matches.iter().enumerate() {
            if m.path == self.current_path && m.line >= top {
                idx = i;
                break;
            }
        }
        self.go_match(idx as i64);
    }

    fn poll_search(&mut self) {
        let Some(handle) = &self.search_handle else { return };
        let mut got = false;
        let mut done = false;
        while let Ok(msg) = handle.rx.try_recv() {
            match msg {
                SearchMsg::Batch { generation, matches, files_done, files_total } => {
                    if generation != self.search_generation {
                        continue;
                    }
                    self.search_progress = (files_done, files_total);
                    if !matches.is_empty() {
                        self.matches.extend(matches);
                        got = true;
                    }
                }
                SearchMsg::Done { generation, files_total } => {
                    if generation == self.search_generation {
                        self.search_progress = (files_total, files_total);
                        done = true;
                    }
                }
            }
        }
        if got {
            // Keep global order = file display order, then line.
            let order: HashMap<PathBuf, usize> = self
                .files
                .iter()
                .enumerate()
                .map(|(i, &ei)| (self.entries[ei].path.clone(), i))
                .collect();
            self.matches.sort_by(|a, b| {
                let oa = order.get(&a.path).copied().unwrap_or(usize::MAX);
                let ob = order.get(&b.path).copied().unwrap_or(usize::MAX);
                oa.cmp(&ob).then(a.line.cmp(&b.line))
            });
            if self.match_index < 0 && !self.matches.is_empty() {
                self.jump_to_first_from_top();
            }
            self.needs_redraw = true;
        }
        if done {
            self.searching = false;
            self.search_handle = None;
            let key = format!(
                "{}|{}|{}|{}",
                self.folder.display(),
                self.terms.join("\u{1}"),
                self.settings.encoding,
                self.settings.reflow
            );
            if self.search_cache.len() > 8 {
                self.search_cache.clear();
            }
            self.search_cache.insert(key, self.matches.clone());
            self.needs_redraw = true;
        }
    }

    fn recompute_current_hits(&mut self) {
        self.current_line_hits.clear();
        if self.terms.is_empty() {
            return;
        }
        for (i, line) in self.lines.iter().enumerate() {
            let ranges = textlogic::find_ranges(line, &self.terms);
            if !ranges.is_empty() {
                self.current_line_hits.insert(i, ranges);
            }
        }
    }

    fn sync_match_anchor(&mut self) {
        self.match_index = -1;
        let cur = self.current_index.unwrap_or(0);
        let order: HashMap<PathBuf, usize> = self
            .files
            .iter()
            .enumerate()
            .map(|(i, &ei)| (self.entries[ei].path.clone(), i))
            .collect();
        let mut base = self.matches.len();
        for (i, m) in self.matches.iter().enumerate() {
            if order.get(&m.path).copied().unwrap_or(usize::MAX) >= cur {
                base = i;
                break;
            }
        }
        self.match_anchor = Some(base);
    }

    fn go_match(&mut self, idx: i64) {
        if self.matches.is_empty() {
            return;
        }
        let n = self.matches.len() as i64;
        let idx = ((idx % n) + n) % n;
        self.match_index = idx;
        self.match_anchor = None;
        let m = self.matches[idx as usize].clone();
        if m.path != self.current_path {
            if let Some(fi) = self.files.iter().position(|&ei| self.entries[ei].path == m.path) {
                self.open_index(fi, Some(m.line));
            }
        }
        self.current_match_line = Some(m.line);
        self.scroll_to_line(m.line, true);
        self.needs_redraw = true;
    }

    fn go_next_match(&mut self) {
        if let Some(base) = self.match_anchor {
            self.go_match(base as i64);
        } else {
            self.go_match(self.match_index + 1);
        }
    }

    fn go_prev_match(&mut self) {
        if let Some(base) = self.match_anchor {
            self.go_match(base as i64 - 1);
        } else {
            self.go_match(self.match_index - 1);
        }
    }

    fn file_match_stats(&self) -> (usize, usize) {
        // (count in current file, 1-based position or 0)
        let mut count = 0usize;
        let mut pos = 0usize;
        for (i, m) in self.matches.iter().enumerate() {
            if m.path == self.current_path {
                count += 1;
                if i as i64 == self.match_index {
                    pos = count;
                }
            }
        }
        (count, pos)
    }
}

// ------------------------------------------------------------ rendering
impl App {
    fn formats(&mut self) -> Option<TextFormats> {
        let key = self.scale.to_bits() ^ ((self.settings.font_size * 10.0) as u32).rotate_left(13);
        if let Some((k, f)) = &self.formats_cache {
            if *k == key {
                return Some(f.clone());
            }
        }
        let s = self.scale;
        let make = |family: &str, size: f32, weight: DWRITE_FONT_WEIGHT, center: bool| unsafe {
            let fam = widez(family);
            let locale = widez("zh-CN");
            let fmt = self
                .dwrite
                .CreateTextFormat(
                    PCWSTR(fam.as_ptr()),
                    self.font_collection.as_ref(),
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size * s,
                    PCWSTR(locale.as_ptr()),
                )
                .ok()?;
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = fmt.SetTextAlignment(if center {
                DWRITE_TEXT_ALIGNMENT_CENTER
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            });
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            Some(fmt)
        };
        // Body font: NSimSun first, like the Python version; DirectWrite
        // falls back automatically if a family is missing.
        let body = make("NSimSun", self.settings.font_size, DWRITE_FONT_WEIGHT_NORMAL, false)?;
        let formats = TextFormats {
            ui: make("Microsoft YaHei UI", 14.0, DWRITE_FONT_WEIGHT_NORMAL, false)?,
            ui_small: make("Microsoft YaHei UI", 11.5, DWRITE_FONT_WEIGHT_NORMAL, false)?,
            ui_bold: make("Microsoft YaHei UI", 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
            ui_center: make("Microsoft YaHei UI", 14.0, DWRITE_FONT_WEIGHT_NORMAL, true)?,
            body,
        };
        self.formats_cache = Some((key, formats.clone()));
        Some(formats)
    }

    fn brush(&self, c: D2D1_COLOR_F) -> Option<ID2D1SolidColorBrush> {
        // Cached: creating a brush per primitive per frame churns COM
        // objects and font/brush resources on the scroll path.
        let key = ((c.r * 255.0) as u32) << 24
            | ((c.g * 255.0) as u32) << 16
            | ((c.b * 255.0) as u32) << 8
            | ((c.a * 255.0) as u32);
        if let Some(b) = self.brush_cache.borrow().get(&key) {
            return Some(b.clone());
        }
        let b = unsafe { self.d2d.CreateSolidColorBrush(&c, None).ok()? };
        self.brush_cache.borrow_mut().insert(key, b.clone());
        Some(b)
    }

    fn fill_rounded(&self, r: Rect, radius: f32, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            unsafe { self.d2d.FillRoundedRectangle(&rounded(r, radius), &b) }
        }
    }

    fn stroke_rounded(&self, r: Rect, radius: f32, c: D2D1_COLOR_F, width: f32) {
        if let Some(b) = self.brush(c) {
            unsafe { self.d2d.DrawRoundedRectangle(&rounded(r, radius), &b, width, None) }
        }
    }

    fn fill_rect(&self, r: Rect, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            unsafe { self.d2d.FillRectangle(&d2d_rect(r), &b) }
        }
    }

    fn text(&self, s: &str, r: Rect, fmt: &IDWriteTextFormat, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            let w = wide(s);
            unsafe {
                self.d2d.DrawText(
                    &w,
                    fmt,
                    &d2d_rect(r),
                    &b,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                )
            }
        }
    }

    fn glass_panel(&self, r: Rect, radius: f32) {
        self.glass_panel_alpha(r, radius, 0.58, 0.40);
    }

    fn glass_panel_strong(&self, r: Rect, radius: f32) {
        // Search panel floats over body text: higher alpha keeps the
        // glass look without text fighting through.
        self.glass_panel_alpha(r, radius, 0.90, 0.82);
    }

    fn glass_panel_alpha(&self, r: Rect, radius: f32, a_top: f32, a_bottom: f32) {
        // Transparent neutral glass, after GlassView-Player's latest:
        // ONE tint gradient (sheen folded into the top stop), ONE
        // concentric hairline. No colorful backdrop, no shader pass.
        let key = ((a_top * 100.0) as u32) << 16 | ((a_bottom * 100.0) as u32);
        let cached = self.glass_brush_cache.borrow().get(&key).cloned();
        let brush = match cached {
            Some(b) => Some(b),
            None => unsafe {
                let stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: white(a_top) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: white(a_bottom) },
                ];
                let made = self
                    .d2d
                    .CreateGradientStopCollection(&stops, D2D1_COLOR_SPACE_SRGB, D2D1_COLOR_SPACE_SRGB, D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_EXTEND_MODE_CLAMP, D2D1_COLOR_INTERPOLATION_MODE_STRAIGHT)
                    .ok()
                    .and_then(|collection| {
                        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                            startPoint: Vector2 { X: 0.0, Y: 0.0 },
                            endPoint: Vector2 { X: 0.0, Y: 1.0 },
                        };
                        self.d2d.CreateLinearGradientBrush(&props, None, &collection).ok()
                    });
                if let Some(b) = &made {
                    self.glass_brush_cache.borrow_mut().insert(key, b.clone());
                }
                made
            },
        };
        if let Some(brush) = brush {
            unsafe {
                brush.SetStartPoint(Vector2 { X: r.x, Y: r.y });
                brush.SetEndPoint(Vector2 { X: r.x, Y: r.bottom() });
                self.d2d.FillRoundedRectangle(&rounded(r, radius), &brush);
            }
        } else {
            self.fill_rounded(r, radius, white(a_bottom));
        }
        let inset = 0.5;
        self.stroke_rounded(
            r.inset(inset, inset),
            (radius - inset).max(0.0),
            white(0.70),
            1.0,
        );
    }

    fn pill(&self, r: Rect, label: &str, fmt: &IDWriteTextFormat, active: bool, hover: bool) {
        let a = if active {
            0.92
        } else if hover {
            0.78
        } else {
            0.50
        };
        self.fill_rounded(r, r.h / 2.0, white(a));
        self.stroke_rounded(r, r.h / 2.0, white(0.85), 1.0);
        self.text(label, r, fmt, ink(0.92));
    }

    fn render(&mut self) {
        let Some(fmt) = self.formats() else { return };
        unsafe {
            let surface = match self.swap_chain.GetBuffer::<IDXGISurface>(0) {
                Ok(s) => s,
                Err(_) => return,
            };
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let bitmap = match self.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props)) {
                Ok(b) => b,
                Err(_) => return,
            };
            self.d2d.SetTarget(&bitmap);
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&col(0.90, 0.93, 0.95, 1.0)));
            self.draw_scene(&fmt);
            let _ = self.d2d.EndDraw(None, None);
            self.d2d.SetTarget(None::<&ID2D1Image>);
            let _ = self.swap_chain.Present(1, DXGI_PRESENT(0));
        }
        self.needs_redraw = false;
    }

    fn draw_background(&self) {
        // Neutral backdrop only: a quiet vertical gradient so the
        // transparent glass panels read as glass. No colorful blobs,
        // no continuous animation (static = zero idle GPU).
        let (w, h) = (self.width, self.height);
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: col(0.95, 0.97, 0.98, 1.0) },
                D2D1_GRADIENT_STOP { position: 1.0, color: col(0.84, 0.89, 0.92, 1.0) },
            ];
            if let Ok(collection) = self.d2d.CreateGradientStopCollection(&stops, D2D1_COLOR_SPACE_SRGB, D2D1_COLOR_SPACE_SRGB, D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_EXTEND_MODE_CLAMP, D2D1_COLOR_INTERPOLATION_MODE_STRAIGHT) {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 { X: 0.0, Y: 0.0 },
                    endPoint: Vector2 { X: 0.0, Y: h },
                };
                if let Ok(brush) = self.d2d.CreateLinearGradientBrush(&props, None, &collection) {
                    self.d2d.FillRectangle(&d2d_rect(Rect::new(0.0, 0.0, w, h)), &brush);
                }
            }
        }
    }
}

// ------------------------------------------------------------ scene + hits
impl App {
    fn sidebar_buttons(&self) -> Vec<(Hit, Rect, String, bool)> {
        let lay = self.layout();
        if !lay.sidebar_visible {
            return Vec::new();
        }
        let x = lay.sidebar.x + self.s(14.0);
        let w = lay.sidebar.w - self.s(28.0);
        let mut v = vec![(
            Hit::OpenFolder,
            Rect::new(x, lay.sidebar.y + self.s(14.0), w, self.s(40.0)),
            "打开文件夹".to_string(),
            false,
        )];
        let mut y = lay.sidebar.y + self.s(62.0);
        if self.folder.parent().is_some() && !self.folder.as_os_str().is_empty() {
            v.push((
                Hit::Parent,
                Rect::new(x, y, w, self.s(40.0)),
                "← 上级文件夹".to_string(),
                false,
            ));
            y += self.s(48.0);
        }
        v.push((
            Hit::SortBtn,
            Rect::new(x, y, w, self.s(40.0)),
            format!(
                "排序：{}{}",
                self.sort_label(),
                if self.settings.sort_desc { " ↓" } else { " ↑" }
            ),
            false,
        ));
        v
    }

    fn toolbar_buttons(&self) -> Vec<(Hit, Rect, String, bool)> {
        let lay = self.layout();
        let t = lay.toolbar;
        let h = self.s(36.0);
        // Window buttons own the right end of the first row.
        let right_limit = t.right() - self.s(12.0) - self.s(36.0) * 3.0 - self.s(8.0) * 3.0;
        let mut row = 0usize;
        let mut x = t.x + self.s(98.0); // sidebar toggle + 字号 label
        let mut v: Vec<(Hit, Rect, String, bool)> = Vec::new();
        macro_rules! push {
            ($hit:expr, $w:expr, $label:expr, $active:expr) => {{
                let bw = self.s($w);
                if row == 0 && x + bw > right_limit && t.h > self.s(80.0) {
                    row = 1;
                    x = t.x + self.s(14.0);
                }
                let y = t.y + self.s(10.0) + row as f32 * self.s(44.0);
                v.push(($hit, Rect::new(x, y, bw, h), $label, $active));
                x += bw + self.s(8.0);
            }};
        }
        push!(Hit::FontMinus, 36.0, "−".into(), false);
        x += self.s(30.0); // font size value
        push!(Hit::FontPlus, 36.0, "＋".into(), false);
        x += self.s(40.0); // room for the 行距 label
        push!(Hit::SpacingMinus, 36.0, "−".into(), false);
        x += self.s(34.0); // spacing value
        push!(Hit::SpacingPlus, 36.0, "＋".into(), false);
        x += self.s(8.0);
        push!(Hit::ThemeWhite, 36.0, "白".into(), self.settings.page_theme == "white");
        push!(Hit::ThemeTeal, 36.0, "青".into(), self.settings.page_theme == "teal");
        push!(Hit::Reflow, 84.0, "智能重排".into(), self.settings.reflow);
        push!(
            Hit::EncodingBtn,
            118.0,
            format!("编码：{}", self.encoding_label()),
            self.settings.encoding != "auto"
        );
        push!(
            Hit::SearchBtn,
            104.0,
            "搜索 Ctrl+F".into(),
            self.search_open || self.search_collapsed
        );
        v
    }

    fn sidebar_toggle_rect(&self) -> Rect {
        let lay = self.layout();
        Rect::new(lay.toolbar.x + self.s(10.0), lay.toolbar.y + self.s(10.0), self.s(36.0), self.s(36.0))
    }

    fn window_buttons(&self) -> Vec<(Hit, Rect, &'static str)> {
        let lay = self.layout();
        let t = lay.toolbar;
        let d = self.s(36.0);
        let y = t.y + self.s(10.0);
        let mut x = t.right() - self.s(12.0) - d;
        let mut v = Vec::new();
        for (hit, glyph) in [(Hit::CloseBtn, "✕"), (Hit::MaxBtn, "□"), (Hit::MinBtn, "−")] {
            v.push((hit, Rect::new(x, y, d, d), glyph));
            x -= d + self.s(8.0);
        }
        v
    }

    fn search_buttons(&self) -> Vec<(Hit, Rect, String, bool)> {
        let lay = self.layout();
        let p = lay.search_panel;
        let mut v = Vec::new();
        v.push((
            Hit::SearchClose,
            Rect::new(p.right() - self.s(46.0), p.y + self.s(12.0), self.s(34.0), self.s(34.0)),
            "✕".into(),
            false,
        ));
        v.push((
            Hit::SearchCollapse,
            Rect::new(p.right() - self.s(88.0), p.y + self.s(12.0), self.s(34.0), self.s(34.0)),
            "—".into(),
            false,
        ));
        v.push((
            Hit::FieldMinus,
            Rect::new(p.x + self.s(118.0), p.y + self.s(12.0), self.s(34.0), self.s(34.0)),
            "−".into(),
            false,
        ));
        v.push((
            Hit::FieldPlus,
            Rect::new(p.x + self.s(196.0), p.y + self.s(12.0), self.s(34.0), self.s(34.0)),
            "＋".into(),
            false,
        ));
        v.push((
            Hit::SearchScope,
            Rect::new(p.x + self.s(14.0), p.y + self.s(58.0), p.w - self.s(28.0), self.s(40.0)),
            format!(
                "搜索范围：{}",
                if self.settings.search_all_files {
                    "当前文件夹内全部 TXT"
                } else {
                    "仅当前文件"
                }
            ),
            self.settings.search_all_files,
        ));
        let rows = (self.settings.search_fields.min(6) + 1) / 2;
        let by = p.y + self.s(118.0) + rows as f32 * self.s(50.0) + self.s(6.0);
        v.push((
            Hit::SearchPrev,
            Rect::new(p.x + self.s(14.0), by, self.s(84.0), self.s(38.0)),
            "上一个".into(),
            false,
        ));
        v.push((
            Hit::SearchNext,
            Rect::new(p.x + self.s(106.0), by, self.s(84.0), self.s(38.0)),
            "下一个".into(),
            false,
        ));
        v
    }

    fn draw_scene(&mut self, fmt: &TextFormats) {
        self.draw_background();
        let lay = self.layout();
        // Sidebar glass + toolbar glass + reading card (HIG: content
        // card is the visual focus; chrome stays translucent).
        if lay.sidebar_visible {
            self.glass_panel(lay.sidebar, self.s(20.0));
        }
        self.glass_panel(lay.toolbar, self.s(28.0));
        let card_color = if self.settings.page_theme == "teal" {
            col(0.75, 0.91, 0.85, 1.0)
        } else {
            white(1.0)
        };
        self.fill_rounded(lay.card, self.s(20.0), card_color);
        self.stroke_rounded(lay.card, self.s(20.0), white(0.8), 1.0);

        if lay.sidebar_visible {
            self.draw_sidebar(fmt, &lay);
        }
        self.draw_toolbar(fmt, &lay);
        self.draw_card(fmt, &lay);
        if self.search_open {
            self.draw_search(fmt, &lay);
        }
        self.draw_toast(fmt, &lay);
        // Splitter grip.
        if lay.sidebar_visible {
        let grip_h = if self.hover == Hit::Splitter || self.dragging_splitter {
            self.s(90.0)
        } else {
            self.s(46.0)
        };
        self.fill_rounded(
            Rect::new(
                lay.splitter.x + lay.splitter.w / 2.0 - self.s(2.0),
                self.height / 2.0 - grip_h / 2.0,
                self.s(4.0),
                grip_h,
            ),
            self.s(2.0),
            white(0.7),
        );
        }
    }

    fn draw_toast(&mut self, fmt: &TextFormats, lay: &Layout) {
        // Transient filename toast on folder-search file switches:
        // drawn only, never takes focus or clicks.
        let Some((name, at)) = &self.toast else { return };
        let elapsed = at.elapsed().as_secs_f32();
        if elapsed > 0.55 {
            self.toast = None;
            return;
        }
        let alpha = if elapsed > 0.4 { (0.55 - elapsed) / 0.15 } else { 1.0 };
        let w = (self.s(120.0) + name.chars().count() as f32 * self.s(15.0))
            .min(lay.card.w - self.s(48.0));
        let r = Rect::new(
            lay.card.x + (lay.card.w - w) / 2.0,
            lay.card.y + lay.card.h / 2.0 - self.s(26.0),
            w,
            self.s(52.0),
        );
        self.fill_rounded(r, self.s(16.0), white(0.88 * alpha));
        self.stroke_rounded(r, self.s(16.0), white(0.75 * alpha), 1.0);
        self.text(name, r.inset(self.s(16.0), 0.0), &fmt.ui_center, ink(0.92 * alpha));
    }

    fn draw_sidebar(&mut self, fmt: &TextFormats, lay: &Layout) {
        for (hit, r, label, active) in self.sidebar_buttons() {
            self.pill(r, &label, &fmt.ui_center, active, self.hover == hit);
        }
        let folder_name = self
            .folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.folder.display().to_string());
        let dirs = self.entries.iter().filter(|e| e.is_dir).count();
        let info = if self.folder.as_os_str().is_empty() {
            "尚未打开文件夹".to_string()
        } else {
            format!("{folder_name}  ·  {dirs} 个文件夹 / {} 个 txt", self.files.len())
        };
        self.text(
            &info,
            Rect::new(
                lay.sidebar.x + self.s(14.0),
                lay.sidebar.y + self.s(160.0),
                lay.sidebar.w - self.s(28.0),
                self.s(24.0),
            ),
            &fmt.ui_small,
            ink(0.65),
        );
        // Virtualized file list: only visible rows are drawn, so a
        // folder with tens of thousands of TXT stays cheap.
        let list = lay.sidebar_list;
        let row_h = self.s(54.0);
        unsafe {
            self.d2d.PushAxisAlignedClip(&d2d_rect(list), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let first = (self.sidebar_scroll / row_h).floor().max(0.0) as usize;
        let visible = (list.h / row_h).ceil() as usize + 2;
        for vi in 0..visible {
            let i = first + vi;
            if i >= self.entries.len() {
                break;
            }
            let e = self.entries[i].clone();
            let y = list.y + i as f32 * row_h - self.sidebar_scroll;
            let r = Rect::new(list.x, y + self.s(2.0), list.w - self.s(10.0), row_h - self.s(4.0));
            let is_current = !e.is_dir && e.path == self.current_path;
            if is_current {
                self.fill_rounded(r, self.s(12.0), white(0.62));
                self.stroke_rounded(r, self.s(12.0), white(0.95), 1.0);
            } else if e.is_dir {
                let a = if self.hover == Hit::FileRow(i) { 0.48 } else { 0.22 };
                self.fill_rounded(r, self.s(12.0), white(a));
            } else if self.hover == Hit::FileRow(i) {
                self.fill_rounded(r, self.s(12.0), white(0.28));
            }
            let title = format!("{}  {}", if e.is_dir { "▰" } else { "▤" }, e.name);
            self.text(
                &title,
                Rect::new(r.x + self.s(12.0), r.y + self.s(4.0), r.w - self.s(24.0), self.s(24.0)),
                if is_current || e.is_dir { &fmt.ui_bold } else { &fmt.ui },
                ink(0.92),
            );
            let sub = if e.is_dir {
                "文件夹 · 点击进入".to_string()
            } else {
                format!("{}  ·  {}", fmt_size(e.size), e.mtime_text)
            };
            self.text(
                &sub,
                Rect::new(r.x + self.s(12.0), r.y + self.s(28.0), r.w - self.s(24.0), self.s(20.0)),
                &fmt.ui_small,
                ink(0.58),
            );
        }
        unsafe { self.d2d.PopAxisAlignedClip() };
        // Sidebar scrollbar.
        let total_h = self.entries.len() as f32 * row_h;
        if total_h > list.h {
            let thumb_h = (list.h * list.h / total_h).max(self.s(36.0));
            let max_s = total_h - list.h;
            let thumb_y = list.y + (list.h - thumb_h) * (self.sidebar_scroll / max_s).clamp(0.0, 1.0);
            self.fill_rounded(
                Rect::new(list.right() - self.s(7.0), thumb_y, self.s(5.0), thumb_h),
                self.s(2.5),
                col(0.25, 0.32, 0.38, 0.45),
            );
        }
    }

    fn draw_toolbar(&mut self, fmt: &TextFormats, lay: &Layout) {
        let t = lay.toolbar;
        let cy = t.y + self.s(28.0);
        // Sidebar toggle pill.
        let tr = self.sidebar_toggle_rect();
        let ta = if self.hover == Hit::SidebarToggle { 0.78 } else { 0.50 };
        self.fill_rounded(tr, tr.h / 2.0, white(ta));
        self.stroke_rounded(tr, tr.h / 2.0, white(0.8), 1.0);
        self.text("☰", tr, &fmt.ui_center, ink(0.9));
        // Labels + values (HIG: group by spacing, no divider clutter).
        let x = t.x + self.s(54.0);
        self.text("字号", Rect::new(x, cy - self.s(12.0), self.s(36.0), self.s(24.0)), &fmt.ui, ink(0.85));
        // Buttons are drawn from the shared rect list; labels sit in gaps.
        for (hit, r, label, active) in self.toolbar_buttons() {
            self.pill(r, &label, &fmt.ui_center, active, self.hover == hit);
        }
        // Font size / spacing values between - and +.
        let btns = self.toolbar_buttons();
        if btns.len() >= 4 {
            let v1 = Rect::new(btns[0].1.right(), cy - self.s(12.0), self.s(38.0), self.s(24.0));
            self.text(
                &format!("{}", self.settings.font_size as i32),
                v1,
                &fmt.ui_center,
                ink(0.9),
            );
            let v2 = Rect::new(btns[2].1.right(), cy - self.s(12.0), self.s(42.0), self.s(24.0));
            self.text(
                &format!("{:.1}", self.settings.line_spacing),
                v2,
                &fmt.ui_center,
                ink(0.9),
            );
            self.text(
                "行距",
                Rect::new(btns[2].1.x - self.s(40.0), cy - self.s(12.0), self.s(36.0), self.s(24.0)),
                &fmt.ui,
                ink(0.85),
            );
        }
        // Stats + progress, right side before window buttons.
        let win_btns = self.window_buttons();
        let stats_right = win_btns.iter().map(|(_, r, _)| r.x).fold(f32::MAX, f32::min) - self.s(16.0);
        let search_right = btns.last().map(|(_, r, _, _)| r.right()).unwrap_or(t.x);
        if stats_right - search_right > self.s(150.0) {
            let sx = stats_right - self.s(140.0);
            self.text(
                &format!("字数 {} · 已读 {}%", self.total_chars, self.progress() as i32),
                Rect::new(sx, t.y + self.s(6.0), self.s(140.0), self.s(20.0)),
                &fmt.ui_small,
                ink(0.75),
            );
            let track = Rect::new(sx, t.y + self.s(34.0), self.s(112.0), self.s(4.0));
            self.fill_rounded(track, self.s(2.0), white(0.4));
            let fill = Rect::new(track.x, track.y, track.w * self.progress() / 100.0, track.h);
            self.fill_rounded(fill, self.s(2.0), white(0.95));
        }
        for (hit, r, glyph) in win_btns {
            let a = if self.hover == hit { 0.75 } else { 0.4 };
            self.fill_rounded(r, r.h / 2.0, white(a));
            self.stroke_rounded(r, r.h / 2.0, white(0.8), 1.0);
            self.text(glyph, r, &fmt.ui_center, ink(0.9));
        }
        let _ = x;
    }

    fn draw_card(&mut self, fmt: &TextFormats, lay: &Layout) {
        let card = lay.card;
        if self.rows.is_empty() {
            let msg = if self.folder.as_os_str().is_empty() {
                "点击左侧「打开文件夹」开始阅读"
            } else {
                "该文件夹中没有 txt 文件"
            };
            self.text(
                msg,
                Rect::new(card.x, card.y + card.h / 2.0 - self.s(16.0), card.w, self.s(32.0)),
                &fmt.ui_center,
                ink(0.55),
            );
            return;
        }
        unsafe {
            self.d2d.PushAxisAlignedClip(
                &d2d_rect(card.inset(self.s(4.0), self.s(4.0))),
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
        }
        let rh = self.row_h();
        let pad_x = self.s(40.0);
        let text_x = card.x + pad_x;
        let text_w = card.w - pad_x * 2.0 - self.s(14.0);
        let first = (((self.scroll_y - self.s(24.0)) / rh).floor().max(0.0) as usize)
            .min(self.rows.len() - 1);
        let visible = (card.h / rh).ceil() as usize + 3;
        for vi in 0..visible {
            let ri = first + vi;
            if ri >= self.rows.len() {
                break;
            }
            let row = self.rows[ri];
            let y = card.y + self.s(24.0) + ri as f32 * rh - self.scroll_y;
            if y + rh < card.y || y > card.bottom() {
                continue;
            }
            if self.current_match_line == Some(row.line) {
                self.fill_rect(
                    Rect::new(card.x + self.s(6.0), y, card.w - self.s(12.0), rh),
                    col(1.0, 0.72, 0.0, 0.28),
                );
            }
            let line = &self.lines[row.line];
            let chars: Vec<char> = line.chars().collect();
            let seg: String = chars[row.start.min(chars.len())..row.end.min(chars.len())]
                .iter()
                .collect();
            if seg.trim().is_empty() {
                continue;
            }
            // Plain-text layout for every row; highlight rects come
            // from cached hit ranges (no rich-text relayout on scroll).
            // Layouts are cached per row: recreating them every frame
            // re-ran DirectWrite font fallback each time (ProcMon saw
            // msyhbd.ttc opened 12465 times in one session).
            let cache_key = (
                row.line,
                row.start,
                row.end,
                text_w.to_bits() ^ self.settings.font_size.to_bits().rotate_left(7),
            );
            let layout = match self.layout_cache.get(&cache_key) {
                Some(l) => l.clone(),
                None => {
                    let wide_seg = wide(&seg);
                    let made = unsafe {
                        self.dwrite.CreateTextLayout(&wide_seg, &fmt.body, text_w, rh)
                    };
                    let Ok(made) = made else { continue };
                    if self.layout_cache.len() > 6000 {
                        self.layout_cache.clear();
                    }
                    self.layout_cache.insert(cache_key, made.clone());
                    made
                }
            };
            if let Some(ranges) = self.current_line_hits.get(&row.line) {
                for &(hs, he) in ranges {
                    if he <= row.start || hs >= row.end {
                        continue;
                    }
                    let ls = hs.max(row.start) - row.start;
                    let le = he.min(row.end) - row.start;
                    // Convert char offsets to UTF-16 offsets.
                    let u16_start: usize =
                        chars[row.start..row.start + ls].iter().map(|c| c.len_utf16()).sum();
                    let u16_len: usize =
                        chars[row.start + ls..row.start + le].iter().map(|c| c.len_utf16()).sum();
                    let mut count = 0u32;
                    let mut metrics = vec![DWRITE_HIT_TEST_METRICS::default(); 4];
                    let hr = unsafe {
                        layout.HitTestTextRange(
                            u16_start as u32,
                            u16_len as u32,
                            0.0,
                            0.0,
                            Some(&mut metrics),
                            &mut count,
                        )
                    };
                    if hr.is_ok() {
                        for m in metrics.iter().take(count.min(4) as usize) {
                            self.fill_rect(
                                Rect::new(
                                    text_x + m.left,
                                    y + (rh - self.settings.font_size * self.scale) / 2.0,
                                    m.width,
                                    self.settings.font_size * self.scale * 1.08,
                                ),
                                col(1.0, 0.84, 0.29, 0.85),
                            );
                        }
                    }
                }
            }
            if let Some(b) = self.brush(col(0.11, 0.11, 0.11, 1.0)) {
                unsafe {
                    self.d2d.DrawTextLayout(
                        Vector2 { X: text_x, Y: y + (rh - self.settings.font_size * self.scale) / 2.0 },
                        &layout,
                        &b,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                }
            }
        }
        unsafe { self.d2d.PopAxisAlignedClip() };
        // Reading scrollbar.
        let max_s = self.max_scroll();
        if max_s > 0.0 {
            let track_h = card.h - self.s(16.0);
            let thumb_h = (track_h * card.h / self.content_h()).max(self.s(40.0));
            let thumb_y =
                card.y + self.s(8.0) + (track_h - thumb_h) * (self.scroll_y / max_s).clamp(0.0, 1.0);
            self.fill_rounded(
                Rect::new(card.right() - self.s(11.0), thumb_y, self.s(6.0), thumb_h),
                self.s(3.0),
                col(0.25, 0.32, 0.38, 0.4),
            );
        }
        // Middle-click autoscroll anchor marker.
        if let Some(a) = self.autoscroll {
            let r = Rect::new(self.mouse.0 - self.s(15.0), a.oy - self.s(15.0), self.s(30.0), self.s(30.0));
            self.fill_rounded(r, self.s(15.0), white(0.7));
            self.stroke_rounded(r, self.s(15.0), col(0.20, 0.45, 0.55, 1.0), 2.0);
            self.text("↕", r, &fmt.ui_center, ink(0.9));
        }
    }

    fn draw_search(&mut self, fmt: &TextFormats, lay: &Layout) {
        let p = lay.search_panel;
        self.glass_panel_strong(p, self.s(20.0));
        self.text(
            "关键词字段",
            Rect::new(p.x + self.s(14.0), p.y + self.s(16.0), self.s(100.0), self.s(28.0)),
            &fmt.ui,
            ink(0.9),
        );
        self.text(
            &format!("{} / 6", self.settings.search_fields),
            Rect::new(p.x + self.s(152.0), p.y + self.s(16.0), self.s(44.0), self.s(28.0)),
            &fmt.ui_center,
            ink(0.8),
        );
        for (hit, r, label, active) in self.search_buttons() {
            self.pill(r, &label, &fmt.ui_center, active, self.hover == hit);
        }
        // Field backgrounds + enable toggles (EDIT controls sit on top).
        for (i, r) in self.search_field_rects(p).into_iter().enumerate() {
            let enabled = self.search_enabled[i];
            self.fill_rounded(r, self.s(12.0), white(if enabled { 0.88 } else { 0.45 }));
            self.stroke_rounded(r, self.s(12.0), white(0.9), 1.0);
            let toggle = Rect::new(r.right() - self.s(47.0), r.y + self.s(7.0), self.s(42.0), self.s(28.0));
            self.fill_rounded(
                toggle,
                self.s(9.0),
                if enabled { white(0.75) } else { col(0.47, 0.56, 0.61, 0.55) },
            );
            self.text(
                if enabled { "屏蔽" } else { "启用" },
                toggle,
                &fmt.ui_small,
                ink(0.85),
            );
        }
        let rows = (self.settings.search_fields.min(6) + 1) / 2;
        let by = p.y + self.s(118.0) + rows as f32 * self.s(50.0) + self.s(6.0);
        let count_text = if self.searching {
            format!(
                "搜索中… {}/{} 个文件，已找到 {} 处",
                self.search_progress.0,
                self.search_progress.1,
                self.matches.len()
            )
        } else if self.terms.is_empty() {
            String::new()
        } else if self.matches.is_empty() {
            "无结果".to_string()
        } else if self.match_index >= 0 {
            format!("{} / {} 处", self.match_index + 1, self.matches.len())
        } else {
            format!("{} 处", self.matches.len())
        };
        self.text(
            &count_text,
            Rect::new(p.x + self.s(198.0), by + self.s(6.0), p.w - self.s(212.0), self.s(26.0)),
            &fmt.ui,
            ink(0.8),
        );
        let mut ty = by + self.s(48.0);
        if self.settings.search_all_files && !self.terms.is_empty() {
            let (count, pos) = self.file_match_stats();
            let s = if count == 0 {
                "当前文件：未检测到目标字段".to_string()
            } else if pos > 0 {
                format!("当前文件：含 {count} 处目标字段 · 目前在第 {pos} 处")
            } else {
                format!("当前文件：含 {count} 处目标字段 · 尚未定位")
            };
            self.text(&s, Rect::new(p.x + self.s(14.0), ty, p.w - self.s(28.0), self.s(24.0)), &fmt.ui, ink(0.75));
            ty += self.s(28.0);
        }
        self.text(
            "多个关键词为「或」。← 上一个命中，→ 下一个命中，Enter 下一个文件，Esc 收起（保留状态），✕ 关闭并清除。",
            Rect::new(p.x + self.s(14.0), ty, p.w - self.s(28.0), self.s(44.0)),
            &fmt.ui_small,
            ink(0.6),
        );
    }
}

// ------------------------------------------------------------ input
impl App {
    fn hit_test(&self, x: f32, y: f32) -> Hit {
        let lay = self.layout();
        if self.search_open && lay.search_panel.contains(x, y) {
            for (hit, r, _, _) in self.search_buttons() {
                if r.contains(x, y) {
                    return hit;
                }
            }
            for (i, r) in self.search_field_rects(lay.search_panel).into_iter().enumerate() {
                let toggle =
                    Rect::new(r.right() - self.s(47.0), r.y + self.s(7.0), self.s(42.0), self.s(28.0));
                if toggle.contains(x, y) {
                    return Hit::FieldToggle(i);
                }
                if r.contains(x, y) {
                    return Hit::FieldEdit(i);
                }
            }
            return Hit::SearchPanel; // swallow clicks, keep EDIT focus
        }
        for (hit, r, _) in self.window_buttons() {
            if r.contains(x, y) {
                return hit;
            }
        }
        if self.sidebar_toggle_rect().contains(x, y) {
            return Hit::SidebarToggle;
        }
        for (hit, r, _, _) in self.toolbar_buttons() {
            if r.contains(x, y) {
                return hit;
            }
        }
        for (hit, r, _, _) in self.sidebar_buttons() {
            if r.contains(x, y) {
                return hit;
            }
        }
        if lay.sidebar_visible && lay.splitter.contains(x, y) {
            return Hit::Splitter;
        }
        if lay.sidebar_visible && lay.sidebar_list.contains(x, y) {
            if x > lay.sidebar_list.right() - self.s(12.0) {
                return Hit::SidebarScrollbar;
            }
            let row_h = self.s(54.0);
            let i = ((y - lay.sidebar_list.y + self.sidebar_scroll) / row_h).floor() as i64;
            if i >= 0 && (i as usize) < self.entries.len() {
                return Hit::FileRow(i as usize);
            }
            return Hit::Sidebar;
        }
        if lay.card.contains(x, y) {
            if x > lay.card.right() - self.s(16.0) {
                return Hit::Scrollbar;
            }
            return Hit::Card;
        }
        if lay.sidebar_visible && lay.sidebar.contains(x, y) {
            return Hit::Sidebar;
        }
        Hit::None
    }

    fn set_font(&mut self, v: f32) {
        let v = v.round().clamp(10.0, 96.0);
        if (v - self.settings.font_size).abs() < 0.01 {
            return;
        }
        let line = self.top_line();
        self.settings.font_size = v;
        self.formats_cache = None;
        self.rebuild_rows(true);
        self.scroll_to_line(line, false);
        self.schedule_save();
        self.needs_redraw = true;
    }

    fn set_spacing(&mut self, v: f32) {
        let v = (v * 10.0).round() / 10.0;
        let v = v.clamp(1.0, 3.0);
        if (v - self.settings.line_spacing).abs() < 0.001 {
            return;
        }
        let line = self.top_line();
        self.settings.line_spacing = v;
        self.scroll_to_line(line, false);
        self.schedule_save();
        self.needs_redraw = true;
    }

    fn scroll_by(&mut self, dy: f32) {
        self.scroll_target = (self.scroll_target + dy).clamp(0.0, self.max_scroll());
        self.needs_redraw = true;
    }

    fn on_click(&mut self, hit: Hit) {
        match hit {
            Hit::OpenFolder => {
                if let Some(folder) = pick_folder(self.hwnd, &self.folder) {
                    self.load_folder(folder, None);
                    if self.search_open {
                        self.run_search();
                    }
                }
            }
            Hit::Parent => {
                if let Some(parent) = self.folder.parent().map(|p| p.to_path_buf()) {
                    self.load_folder(parent, None);
                    if self.search_open {
                        self.run_search();
                    }
                }
            }
            Hit::FontMinus => self.set_font(self.settings.font_size - 1.0),
            Hit::FontPlus => self.set_font(self.settings.font_size + 1.0),
            Hit::SpacingMinus => self.set_spacing(self.settings.line_spacing - 0.1),
            Hit::SpacingPlus => self.set_spacing(self.settings.line_spacing + 0.1),
            Hit::ThemeWhite => {
                self.settings.page_theme = "white".into();
                self.schedule_save();
                self.needs_redraw = true;
            }
            Hit::ThemeTeal => {
                self.settings.page_theme = "teal".into();
                self.schedule_save();
                self.needs_redraw = true;
            }
            Hit::Reflow => self.toggle_reflow(),
            Hit::SidebarToggle => {
                self.sidebar_visible = !self.sidebar_visible;
                self.rebuild_rows(false);
                self.layout_search_edits();
                self.needs_redraw = true;
            }
            Hit::SortBtn => self.show_sort_menu(),
            Hit::EncodingBtn => self.show_encoding_menu(),
            Hit::SearchBtn => {
                if self.search_open {
                    self.collapse_search();
                } else {
                    self.show_search();
                }
            }
            Hit::SearchCollapse => self.collapse_search(),
            Hit::FieldEdit(i) => unsafe {
                let _ = SetFocus(Some(self.search_edits[i]));
                let len = GetWindowTextLengthW(self.search_edits[i]);
                SendMessageW(
                    self.search_edits[i],
                    EM_SETSEL,
                    Some(WPARAM(len.max(0) as usize)),
                    Some(LPARAM(len as isize)),
                );
            },
            Hit::MinBtn => unsafe {
                let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
            },
            Hit::MaxBtn => unsafe {
                let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32;
                let _ = ShowWindow(
                    self.hwnd,
                    if style & WS_MAXIMIZE.0 != 0 { SW_RESTORE } else { SW_MAXIMIZE },
                );
            },
            Hit::CloseBtn => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            Hit::FileRow(i) => {
                if i < self.entries.len() {
                    let e = self.entries[i].clone();
                    if e.is_dir {
                        self.load_folder(e.path, None);
                        if self.search_open {
                            self.run_search();
                        }
                    } else if let Some(fi) =
                        self.files.iter().position(|&ei| self.entries[ei].path == e.path)
                    {
                        self.open_index(fi, None);
                        if self.search_open && !self.settings.search_all_files {
                            self.run_search();
                        }
                    }
                }
            }
            Hit::SearchClose => self.close_search(),
            Hit::SearchScope => {
                self.settings.search_all_files = !self.settings.search_all_files;
                self.run_search();
                self.schedule_save();
            }
            Hit::SearchPrev => self.go_prev_match(),
            Hit::SearchNext => self.go_next_match(),
            Hit::FieldMinus => {
                self.settings.search_fields = self.settings.search_fields.saturating_sub(1).max(1);
                self.refresh_search_fields();
            }
            Hit::FieldPlus => {
                self.settings.search_fields = (self.settings.search_fields + 1).min(6);
                self.refresh_search_fields();
            }
            Hit::FieldToggle(i) => {
                self.search_enabled[i] = !self.search_enabled[i];
                unsafe {
                    let _ = EnableWindow(self.search_edits[i], self.search_enabled[i]);
                }
                self.run_search();
                self.schedule_save();
                self.needs_redraw = true;
            }
            _ => {}
        }
    }

    fn popup_menu(&self, anchor: Rect, items: &[(u32, &str, bool)]) -> Option<u32> {
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            for (id, label, checked) in items {
                if *id == 0 {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                } else {
                    let w = widez(label);
                    let flags = if *checked { MF_STRING | MF_CHECKED } else { MF_STRING };
                    let _ = AppendMenuW(menu, flags, *id as usize, PCWSTR(w.as_ptr()));
                }
            }
            let mut pt = POINT { x: anchor.x as i32, y: anchor.bottom() as i32 };
            let _ = ClientToScreen(self.hwnd, &mut pt);
            let cmd = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
                pt.x,
                pt.y,
                Some(0),
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            if cmd.0 > 0 {
                Some(cmd.0 as u32)
            } else {
                None
            }
        }
    }

    fn show_sort_menu(&mut self) {
        let anchor = self
            .sidebar_buttons()
            .into_iter()
            .find(|(h, _, _, _)| *h == Hit::SortBtn)
            .map(|(_, r, _, _)| r)
            .unwrap_or(Rect::new(0.0, 0.0, 10.0, 10.0));
        let cur = self.settings.sort_key.as_str();
        let items: [(u32, &str, bool); 7] = [
            (1, "自然排序", cur == "name"),
            (2, "修改时间", cur == "modified"),
            (3, "创建时间", cur == "created"),
            (4, "文件大小", cur == "size"),
            (0, "", false),
            (5, "升序", !self.settings.sort_desc),
            (6, "降序", self.settings.sort_desc),
        ];
        if let Some(cmd) = self.popup_menu(anchor, &items) {
            match cmd {
                1 => self.settings.sort_key = "name".into(),
                2 => self.settings.sort_key = "modified".into(),
                3 => self.settings.sort_key = "created".into(),
                4 => self.settings.sort_key = "size".into(),
                5 => self.settings.sort_desc = false,
                6 => self.settings.sort_desc = true,
                _ => return,
            }
            self.sort_entries();
            self.ensure_sidebar_visible();
            if self.search_open {
                self.run_search();
            }
            self.schedule_save();
            self.needs_redraw = true;
        }
    }

    fn show_encoding_menu(&mut self) {
        let anchor = self
            .toolbar_buttons()
            .into_iter()
            .find(|(h, _, _, _)| *h == Hit::EncodingBtn)
            .map(|(_, r, _, _)| r)
            .unwrap_or(Rect::new(0.0, 0.0, 10.0, 10.0));
        let cur = self.settings.encoding.as_str();
        let items: [(u32, &str, bool); 8] = [
            (1, "自动识别", cur == "auto"),
            (2, "UTF-8", cur == "utf-8"),
            (3, "GB18030", cur == "gb18030"),
            (4, "Big5", cur == "big5"),
            (5, "Shift-JIS", cur == "shift-jis"),
            (6, "EUC-KR", cur == "euc-kr"),
            (7, "UTF-16", cur == "utf-16"),
            (8, "cp1252", cur == "windows-1252"),
        ];
        if let Some(cmd) = self.popup_menu(anchor, &items) {
            self.settings.encoding = match cmd {
                2 => "utf-8",
                3 => "gb18030",
                4 => "big5",
                5 => "shift-jis",
                6 => "euc-kr",
                7 => "utf-16",
                8 => "windows-1252",
                _ => "auto",
            }
            .into();
            if let Some(idx) = self.current_index {
                let line = self.top_line();
                self.open_index(idx, Some(line));
            }
            if self.search_open {
                self.run_search();
            }
            self.schedule_save();
            self.needs_redraw = true;
        }
    }

    fn refresh_search_fields(&mut self) {
        self.layout_search_edits();
        unsafe {
            for i in 0..6 {
                let show = self.search_open && i < self.settings.search_fields;
                if show {
                    let _ = SetWindowPos(
                        self.search_edits[i],
                        Some(HWND_TOP),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                    );
                } else {
                    let _ = ShowWindow(self.search_edits[i], SW_HIDE);
                }
            }
        }
        self.run_search();
        self.schedule_save();
        self.needs_redraw = true;
    }

    fn on_key(&mut self, vk: u16, ctrl: bool, shift: bool) {
        match vk {
            v if v == VK_F.0 && ctrl => {
                if self.search_open {
                    unsafe {
                        let _ = SetFocus(Some(self.search_edits[0]));
                    }
                } else {
                    self.show_search();
                }
            }
            v if v == VK_ESCAPE.0 => {
                if self.search_open {
                    self.collapse_search();
                } else if self.autoscroll.is_some() {
                    self.autoscroll = None;
                    self.needs_redraw = true;
                }
            }
            v if v == VK_LEFT.0 => {
                if !self.matches.is_empty() {
                    self.go_prev_match();
                }
            }
            v if v == VK_RIGHT.0 => {
                if !self.matches.is_empty() {
                    self.go_next_match();
                }
            }
            v if v == VK_RETURN.0 => self.step_file(if shift { -1 } else { 1 }),
            v if v == VK_UP.0 => {
                let dy = self.settings.font_size * self.scale * self.settings.line_spacing * 2.0;
                self.scroll_by(-dy);
            }
            v if v == VK_DOWN.0 => {
                let dy = self.settings.font_size * self.scale * self.settings.line_spacing * 2.0;
                self.scroll_by(dy);
            }
            v if v == VK_PRIOR.0 => {
                let h = self.layout().card.h;
                self.scroll_by(-h * 0.9);
            }
            v if v == VK_NEXT.0 => {
                let h = self.layout().card.h;
                self.scroll_by(h * 0.9);
            }
            v if v == VK_HOME.0 => {
                self.scroll_target = 0.0;
                self.needs_redraw = true;
            }
            v if v == VK_END.0 => {
                self.scroll_target = self.max_scroll();
                self.needs_redraw = true;
            }
            _ => {}
        }
    }

    fn frame_tick(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().clamp(0.001, 0.1);
        self.last_frame = now;
        self.poll_search();
        // Interruptible smooth scroll: retarget from current value.
        let k = 1.0 - (-dt * 18.0).exp();
        if (self.scroll_target - self.scroll_y).abs() > 0.05 {
            self.scroll_y += (self.scroll_target - self.scroll_y) * k;
            self.needs_redraw = true;
        } else if self.scroll_y != self.scroll_target {
            self.scroll_y = self.scroll_target;
            self.needs_redraw = true;
        }
        if (self.sidebar_target - self.sidebar_scroll).abs() > 0.05 {
            self.sidebar_scroll += (self.sidebar_target - self.sidebar_scroll) * k;
            self.needs_redraw = true;
        }
        if let Some(a) = self.autoscroll {
            let d = a.cy - a.oy;
            let dead = self.s(10.0);
            if d.abs() > dead {
                let v = ((d.abs() - dead) * 0.04).powf(1.15) * 60.0;
                let step = d.signum() * v * dt;
                self.scroll_y = (self.scroll_y + step).clamp(0.0, self.max_scroll());
                self.scroll_target = self.scroll_y;
                self.needs_redraw = true;
            }
        }
        if self.toast.is_some() {
            self.needs_redraw = true;
        }
        if self.needs_redraw {
            self.render();
        }
    }

    fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        self.width = w as f32;
        self.height = h as f32;
        unsafe {
            let _ = self.swap_chain.ResizeBuffers(
                2,
                w,
                h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG(0),
            );
        }
        self.rebuild_rows(false);
        self.layout_search_edits();
        self.needs_redraw = true;
    }
}

fn pick_folder(hwnd: HWND, initial: &Path) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        if !initial.as_os_str().is_empty() && initial.is_dir() {
            let w = widez(&initial.display().to_string());
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(
                PCWSTR(w.as_ptr()),
                None,
            ) {
                let _ = dialog.SetFolder(&item);
            }
        }
        dialog.Show(Some(hwnd)).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = pwstr.to_string().ok()?;
        CoTaskMemFree(Some(pwstr.0 as *const std::ffi::c_void));
        Some(PathBuf::from(s))
    }
}

// ------------------------------------------------------------ window
fn frame_thickness(hwnd: HWND) -> (i32, i32) {
    unsafe {
        let dpi = match GetDpiForWindow(hwnd) {
            0 => 96,
            d => d,
        };
        let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        (
            (GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + pad).max(1),
            (GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + pad).max(1),
        )
    }
}

fn nc_calc_size(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if wparam.0 != 0 {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            if style & WS_MAXIMIZE.0 != 0 {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let (fx, fy) = frame_thickness(hwnd);
                params.rgrc[0].left += fx;
                params.rgrc[0].top += fy;
                params.rgrc[0].right -= fx;
                params.rgrc[0].bottom -= fy;
            }
        }
    }
    LRESULT(0)
}

fn nc_hit_test(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if style & WS_MAXIMIZE.0 != 0 {
            return LRESULT(HTCLIENT as isize);
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return LRESULT(HTCLIENT as isize);
        }
        let x = (lparam.0 & 0xffff) as i16 as i32 - rect.left;
        let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32 - rect.top;
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        let (fx, fy) = frame_thickness(hwnd);
        let hit = match (y < fy, y >= h - fy, x < fx, x >= w - fx) {
            (true, _, true, _) => HTTOPLEFT,
            (true, _, _, true) => HTTOPRIGHT,
            (_, true, true, _) => HTBOTTOMLEFT,
            (_, true, _, true) => HTBOTTOMRIGHT,
            (_, _, true, _) => HTLEFT,
            (_, _, _, true) => HTRIGHT,
            (true, _, _, _) => HTTOP,
            (_, true, _, _) => HTBOTTOM,
            _ => HTCLIENT,
        };
        LRESULT(hit as isize)
    }
}

fn mouse_xy(lparam: LPARAM) -> (f32, f32) {
    (
        (lparam.0 & 0xffff) as i16 as f32,
        ((lparam.0 >> 16) & 0xffff) as i16 as f32,
    )
}

unsafe extern "system" fn edit_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_KEYDOWN {
        let vk = wparam.0 as u16;
        let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
        if vk == VK_RETURN.0 || vk == VK_ESCAPE.0 || (ctrl && vk == VK_F.0) {
            if let Ok(parent) = GetParent(hwnd) {
                let _ = PostMessageW(
                    Some(parent),
                    WM_APP_EDIT_KEY,
                    WPARAM(vk as usize),
                    LPARAM(if ctrl { 1 } else { 0 }),
                );
            }
            return LRESULT(0);
        }
    }
    if msg == WM_CHAR && wparam.0 == 0x0d {
        return LRESULT(0); // swallow Enter beep
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => return nc_calc_size(hwnd, wparam, lparam),
        WM_NCHITTEST => return nc_hit_test(hwnd, lparam),
        _ => {}
    }
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *app_ptr;
    match msg {
        WM_DESTROY => {
            app.save_all();
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xffff) as u32;
            let h = ((lparam.0 >> 16) & 0xffff) as u32;
            app.resize(w, h);
            app.frame_tick();
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xffff) as u32;
            app.scale = (dpi as f32 / 96.0).clamp(0.5, 4.0);
            app.formats_cache = None;
            let rect = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            app.rebuild_rows(true);
            app.needs_redraw = true;
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            info.ptMinTrackSize.x = (640.0 * app.scale) as i32;
            info.ptMinTrackSize.y = (420.0 * app.scale) as i32;
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            app.needs_redraw = true;
            app.frame_tick();
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_SAVE => {
                    let _ = KillTimer(Some(hwnd), TIMER_SAVE);
                    app.save_all();
                }
                TIMER_SEARCH_DEBOUNCE => {
                    let _ = KillTimer(Some(hwnd), TIMER_SEARCH_DEBOUNCE);
                    if app.search_open {
                        app.run_search();
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_SEARCH => {
            app.poll_search();
            LRESULT(0)
        }
        WM_APP_EDIT_KEY => {
            let vk = wparam.0 as u16;
            let ctrl = lparam.0 != 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            app.on_key(vk, ctrl, shift);
            LRESULT(0)
        }
        WM_COMMAND => {
            // EN_CHANGE from a search EDIT: debounce, then search.
            if ((wparam.0 >> 16) & 0xffff) as u32 == EN_CHANGE {
                let _ = SetTimer(Some(hwnd), TIMER_SEARCH_DEBOUNCE, 250, None);
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            SetTextColor(HDC(wparam.0 as *mut std::ffi::c_void), COLORREF(0x0029221a));
            SetBkColor(HDC(wparam.0 as *mut std::ffi::c_void), COLORREF(0x00faf9f7));
            LRESULT(app.edit_brush.0 as isize)
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse_xy(lparam);
            app.mouse = (x, y);
            if app.dragging_splitter {
                let gap = app.s(14.0);
                let w = ((x - gap) / app.scale).clamp(190.0, (app.width / app.scale * 0.45).min(560.0));
                app.settings.side_w = w;
                app.rebuild_rows(false);
                app.layout_search_edits();
                app.needs_redraw = true;
                return LRESULT(0);
            }
            if app.dragging_scrollbar {
                let lay = app.layout();
                let track_h = lay.card.h - app.s(16.0);
                let thumb_h = (track_h * lay.card.h / app.content_h()).max(app.s(40.0));
                let frac = ((y - lay.card.y - app.s(8.0) - thumb_h / 2.0)
                    / (track_h - thumb_h).max(1.0))
                    .clamp(0.0, 1.0);
                app.scroll_y = frac * app.max_scroll();
                app.scroll_target = app.scroll_y;
                app.needs_redraw = true;
                return LRESULT(0);
            }
            if app.dragging_sidebar_scrollbar {
                let lay = app.layout();
                let total_h = app.entries.len() as f32 * app.s(54.0);
                let max_s = (total_h - lay.sidebar_list.h).max(0.0);
                let frac = ((y - lay.sidebar_list.y) / lay.sidebar_list.h).clamp(0.0, 1.0);
                app.sidebar_scroll = frac * max_s;
                app.sidebar_target = app.sidebar_scroll;
                app.needs_redraw = true;
                return LRESULT(0);
            }
            let dead = app.s(6.0);
            if let Some(a) = &mut app.autoscroll {
                a.cy = y;
                if (y - a.oy).abs() > dead {
                    a.moved = true;
                }
            }
            let hit = app.hit_test(x, y);
            if hit != app.hover {
                app.hover = hit;
                app.needs_redraw = true;
            }
            let cursor = match hit {
                Hit::Splitter => IDC_SIZEWE,
                Hit::FileRow(_) | Hit::OpenFolder | Hit::Parent => IDC_HAND,
                _ => IDC_ARROW,
            };
            if let Ok(c) = LoadCursorW(None, cursor) {
                SetCursor(Some(c));
            }
            // Track mouse leave for hover clearing.
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            app.hover = Hit::None;
            app.needs_redraw = true;
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_xy(lparam);
            app.mouse = (x, y);
            if app.autoscroll.is_some() {
                app.autoscroll = None;
                app.needs_redraw = true;
                return LRESULT(0);
            }
            let hit = app.hit_test(x, y);
            match hit {
                Hit::Splitter => {
                    app.dragging_splitter = true;
                    SetCapture(hwnd);
                }
                Hit::Scrollbar => {
                    app.dragging_scrollbar = true;
                    SetCapture(hwnd);
                }
                Hit::SidebarScrollbar => {
                    app.dragging_sidebar_scrollbar = true;
                    SetCapture(hwnd);
                }
                Hit::None | Hit::Sidebar => {
                    // Drag window by empty chrome (toolbar/sidebar gaps).
                    let lay = app.layout();
                    if lay.toolbar.contains(x, y) || y < app.s(14.0) {
                        let _ = ReleaseCapture();
                        SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(lparam));
                    }
                }
                Hit::Card => {
                    let _ = SetFocus(Some(hwnd));
                }
                _ => app.on_click(hit),
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if app.dragging_splitter {
                app.dragging_splitter = false;
                app.schedule_save();
            }
            app.dragging_scrollbar = false;
            app.dragging_sidebar_scrollbar = false;
            let _ = ReleaseCapture();
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = mouse_xy(lparam);
            let lay = app.layout();
            if lay.toolbar.contains(x, y) && app.hit_test(x, y) == Hit::None {
                app.on_click(Hit::MaxBtn);
            }
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            let (x, y) = mouse_xy(lparam);
            let lay = app.layout();
            if lay.card.contains(x, y) {
                if app.autoscroll.is_some() {
                    app.autoscroll = None;
                } else {
                    app.autoscroll = Some(Autoscroll {
                        oy: y,
                        cy: y,
                        sticky: false,
                        press: Instant::now(),
                        moved: false,
                    });
                    SetCapture(hwnd);
                }
                app.needs_redraw = true;
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            if let Some(a) = app.autoscroll {
                if !a.sticky {
                    if a.press.elapsed().as_millis() < 300 && !a.moved {
                        if let Some(a2) = &mut app.autoscroll {
                            a2.sticky = true;
                        }
                    } else {
                        app.autoscroll = None;
                        let _ = ReleaseCapture();
                    }
                }
                app.needs_redraw = true;
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as i16 as f32;
            let keys = (wparam.0 & 0xffff) as u32;
            let (sx, sy) = mouse_xy(lparam);
            let mut pt = POINT { x: sx as i32, y: sy as i32 };
            let _ = ScreenToClient(hwnd, &mut pt);
            let (x, y) = (pt.x as f32, pt.y as f32);
            let lay = app.layout();
            if keys & MK_CONTROL.0 != 0 {
                app.set_font(app.settings.font_size + if delta > 0.0 { 1.0 } else { -1.0 });
            } else if lay.sidebar.contains(x, y) {
                let total_h = app.entries.len() as f32 * app.s(54.0);
                let max_s = (total_h - lay.sidebar_list.h).max(0.0);
                app.sidebar_target =
                    (app.sidebar_target - delta / 120.0 * app.s(54.0) * 3.0).clamp(0.0, max_s);
                app.needs_redraw = true;
            } else {
                let line_h =
                    app.settings.font_size * app.scale * app.settings.line_spacing;
                app.scroll_by(-delta / 120.0 * line_h * 3.0);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            app.on_key(wparam.0 as u16, ctrl, shift);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn load_local_fonts(paths: &PortablePaths) {
    if let Ok(rd) = std::fs::read_dir(&paths.fonts) {
        for e in rd.flatten() {
            let p = e.path();
            let ext = p
                .extension()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if ["ttf", "ttc", "otf"].contains(&ext.as_str()) {
                unsafe {
                    let w = widez(&p.display().to_string());
                    AddFontResourceExW(PCWSTR(w.as_ptr()), FR_PRIVATE, None);
                }
            }
        }
    }
}

pub fn run() -> i32 {
    let paths = PortablePaths::from_exe();
    paths.ensure_dirs();
    load_local_fonts(&paths);
    let mut settings = Settings::load(&paths);
    // CLI arg: folder or txt file.
    let arg = std::env::args().nth(1).map(PathBuf::from);
    let (mut start_folder, mut start_file) = (PathBuf::new(), None);
    if let Some(a) = arg {
        if a.is_dir() {
            start_folder = a;
        } else if a.is_file() {
            start_folder = a.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            start_file = Some(a);
        }
    }
    if start_folder.as_os_str().is_empty() && !settings.last_folder.is_empty() {
        let lf = PathBuf::from(&settings.last_folder);
        if lf.is_dir() {
            start_folder = lf;
            if !settings.last_file.is_empty() {
                start_file = Some(PathBuf::from(&settings.last_file));
            }
        }
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = widez("glasstxtreader_main");
        let app_icon = LoadIconW(
            Some(instance.into()),
            PCWSTR(1usize as *const u16),
        )
        .unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            hIcon: app_icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            paths.log("RegisterClassW failed");
            return 1;
        }
        let (mut wx, mut wy, mut ww, mut wh) = (120, 80, 1280, 820);
        if let Some(r) = settings.win_rect {
            if r.w >= 600 && r.h >= 400 {
                // Clamp onto the nearest monitor work area.
                let rect = RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h };
                let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(monitor, &mut info).as_bool() {
                    let wa = info.rcWork;
                    ww = r.w.min(wa.right - wa.left);
                    wh = r.h.min(wa.bottom - wa.top);
                    wx = r.x.clamp(wa.left, (wa.right - ww).max(wa.left));
                    wy = r.y.clamp(wa.top, (wa.bottom - wh).max(wa.top));
                } else {
                    wx = r.x;
                    wy = r.y;
                    ww = r.w;
                    wh = r.h;
                }
            }
        }
        let title = widez(&format!("glasstxtreader build {BUILD}"));
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            wx,
            wy,
            ww,
            wh,
            None,
            None,
            Some(instance.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                paths.log(&format!("CreateWindowExW failed: {e}"));
                return 1;
            }
        };

        // D3D11 device + composition swap chain + DComp visual.
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let levels = [D3D_FEATURE_LEVEL_11_0];
        if D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .is_err()
        {
            paths.log("D3D11CreateDevice failed");
            return 1;
        }
        let device = device.unwrap();
        let _context = context.unwrap();
        let dxgi_device: IDXGIDevice = match device.cast() {
            Ok(d) => d,
            Err(_) => return 1,
        };
        let factory: IDXGIFactory2 = match dxgi_device
            .GetAdapter()
            .and_then(|a| a.GetParent::<IDXGIFactory2>())
        {
            Ok(f) => f,
            Err(_) => return 1,
        };
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let (init_w, init_h) = (
            (client.right - client.left).max(2) as u32,
            (client.bottom - client.top).max(2) as u32,
        );
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: init_w,
            Height: init_h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap_chain = match factory.CreateSwapChainForComposition(&device, &desc, None) {
            Ok(s) => s,
            Err(e) => {
                paths.log(&format!("CreateSwapChainForComposition failed: {e}"));
                return 1;
            }
        };
        let dcomp_device: IDCompositionDevice = match DCompositionCreateDevice(&dxgi_device) {
            Ok(d) => d,
            Err(e) => {
                paths.log(&format!("DCompositionCreateDevice failed: {e}"));
                return 1;
            }
        };
        let dcomp_target = match dcomp_device.CreateTargetForHwnd(hwnd, false) {
            Ok(t) => t,
            Err(_) => return 1,
        };
        let root_visual = match dcomp_device.CreateVisual() {
            Ok(v) => v,
            Err(_) => return 1,
        };
        let _ = root_visual.SetContent(&swap_chain);
        let _ = dcomp_target.SetRoot(&root_visual);
        let _ = dcomp_device.Commit();

        let d2d_factory: ID2D1Factory1 =
            match D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) {
                Ok(f) => f,
                Err(_) => return 1,
            };
        let d2d = match d2d_factory
            .CreateDevice(&dxgi_device)
            .and_then(|d| d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE))
        {
            Ok(c) => c,
            Err(_) => return 1,
        };
        let dwrite: IDWriteFactory = match DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) {
            Ok(f) => f,
            Err(_) => return 1,
        };

        // Cache the system font collection once; passing None made
        // DirectWrite re-resolve families (and reopen font files)
        // far more often than necessary.
        let mut font_collection: Option<IDWriteFontCollection> = None;
        let _ = dwrite.GetSystemFontCollection(&mut font_collection, false);
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi == 0 { 1.0 } else { (dpi as f32 / 96.0).clamp(0.5, 4.0) };

        // Search EDIT children (native IME / caret / selection).
        let edit_class = widez("EDIT");
        let mut search_edits = [HWND::default(); 6];
        let font = CreateFontW(
            -(14.0 * scale) as i32,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(widez("Microsoft YaHei UI").as_ptr()),
        );
        for i in 0..6 {
            let edit = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(edit_class.as_ptr()),
                PCWSTR::null(),
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                0,
                0,
                100,
                24,
                Some(hwnd),
                None,
                Some(instance.into()),
                None,
            )
            .unwrap_or_default();
            SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            let cue = widez(&format!("关键词 {}", i + 1));
            SendMessageW(
                edit,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(cue.as_ptr() as isize)),
            );
            let _ = SetWindowSubclass(edit, Some(edit_subclass), 1, 0);
            let _ = ShowWindow(edit, SW_HIDE);
            search_edits[i] = edit;
        }
        let edit_brush = CreateSolidBrush(COLORREF(0x00faf9f7));

        let mut search_enabled = [true; 6];
        for (i, v) in settings.search_enabled.iter().enumerate().take(6) {
            search_enabled[i] = *v;
        }

        let mut app = Box::new(App {
            hwnd,
            paths: paths.clone(),
            settings: std::mem::take(&mut settings),
            swap_chain,
            d2d,
            dwrite,
            _dcomp_target: dcomp_target,
            _root_visual: root_visual,
            _dcomp_device: dcomp_device,
            width: init_w as f32,
            height: init_h as f32,
            scale,
            needs_redraw: true,
            last_frame: Instant::now(),
            folder: PathBuf::new(),
            entries: Vec::new(),
            files: Vec::new(),
            current_index: None,
            current_path: PathBuf::new(),
            lines: Vec::new(),
            encoding_used: String::new(),
            char_prefix: vec![0],
            total_chars: 0,
            rows: Vec::new(),
            rows_width_key: 0,
            scroll_y: 0.0,
            scroll_target: 0.0,
            sidebar_scroll: 0.0,
            sidebar_target: 0.0,
            hover: Hit::None,
            mouse: (0.0, 0.0),
            dragging_splitter: false,
            dragging_scrollbar: false,
            dragging_sidebar_scrollbar: false,
            autoscroll: None,
            search_open: false,
            search_edits,
            search_enabled,
            terms: Vec::new(),
            matches: Vec::new(),
            match_index: -1,
            match_anchor: None,
            current_line_hits: HashMap::new(),
            current_match_line: None,
            search_handle: None,
            search_generation: 0,
            searching: false,
            search_progress: (0, 0),
            search_cache: HashMap::new(),
            edit_brush,
            formats_cache: None,
            sidebar_visible: true,
            search_collapsed: false,
            toast: None,
            font_collection,
            layout_cache: HashMap::new(),
            brush_cache: std::cell::RefCell::new(HashMap::new()),
            glass_brush_cache: std::cell::RefCell::new(HashMap::new()),
        });
        for i in 0..6 {
            if let Some(t) = app.settings.search_texts.get(i).cloned() {
                if !t.is_empty() {
                    app.set_edit_text(i, &t);
                }
            }
            let _ = EnableWindow(app.search_edits[i], app.search_enabled[i]);
        }
        if !start_folder.as_os_str().is_empty() {
            app.load_folder(start_folder, start_file);
        }
        let app_ptr = Box::into_raw(app);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        // Force WM_NCCALCSIZE now that the app exists.
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
        let maximized = (*app_ptr).settings.maximized;
        let _ = ShowWindow(hwnd, if maximized { SW_MAXIMIZE } else { SW_SHOW });
        let _ = UpdateWindow(hwnd);
        let _ = SetFocus(Some(hwnd));

        // Message loop: render on demand / while animating, else wait.
        let mut msg = MSG::default();
        loop {
            let app_ref = &mut *app_ptr;
            let animating = app_ref.toast.is_some()
                || (app_ref.scroll_target - app_ref.scroll_y).abs() > 0.05
                || (app_ref.sidebar_target - app_ref.sidebar_scroll).abs() > 0.05
                || app_ref.autoscroll.is_some()
                || app_ref.searching;
            if animating || app_ref.needs_redraw {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        let _ = Box::from_raw(app_ptr);
                        return msg.wParam.0 as i32;
                    }
                    if (*app_ptr).search_open && IsDialogMessageW(hwnd, &msg).as_bool() {
                        continue;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                (*app_ptr).frame_tick();
                if !animating {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            } else {
                let r = GetMessageW(&mut msg, None, 0, 0);
                if r.0 <= 0 {
                    let _ = Box::from_raw(app_ptr);
                    return msg.wParam.0 as i32;
                }
                if !((*app_ptr).search_open && IsDialogMessageW(hwnd, &msg).as_bool()) {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                (*app_ptr).frame_tick();
            }
        }
    }
}
