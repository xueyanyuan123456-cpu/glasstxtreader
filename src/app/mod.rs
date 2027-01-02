//! glasstxtreader build 4. UI thread only draws and reacts; folder
//! listing, file loading and search run on worker threads.

mod draw;
mod field;
pub mod gfx;
mod input;
mod motion;
mod shot;
mod view;

use crate::glass::renderer::{Backdrop, Layer};
use crate::glass::spring::{Motion, Rect};
use crate::loader::{self, Document, Entry};
use crate::search::{self, Hits, Job};
use crate::settings::{Anim, Glass, PortablePaths, Settings};
use field::Field;
use gfx::{Gfx, Surface};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const BUILD: u32 = 26;
pub const WM_APP_MSG: u32 = WM_APP + 1;
pub const WM_APP_TICK: u32 = WM_APP + 2;
pub const TIMER_SAVE: usize = 1;
pub const TIMER_SEARCH: usize = 2;
pub const TIMER_PROGRESS: usize = 3;
pub const TIMER_TOAST: usize = 4;

/// Favorites state (build 20): the sidebar page replaces the file
/// list, the button page is a floating overlay beside the button
/// while the file list stays. One bool for both made the button
/// page suppress the left hover, selected marker and entry.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FavState {
    Closed,
    Sidebar,
    Button,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Id {
    Nothing,
    Panel,
    Sidebar,
    FontMinus,
    FontPlus,
    SpaceMinus,
    SpacePlus,
    Reflow,
    EncodingMenu,
    ThemeMenu,
    SortMenu,
    SearchToggle,
    SettingsToggle,
    Min,
    Max,
    Close,
    OpenFolder,
    Parent,
    FileRow(usize),
    Splitter,
    Scrollbar,
    ListScrollbar,
    Card,
    FieldMinus,
    FieldPlus,
    SearchCollapse,
    SearchClose,
    Scope,
    Field(usize),
    FieldToggle(usize),
    Prev,
    Next,
    Theme(usize),
    Slider(usize),
    AnimToggle,
    MorphToggle,
    PerfToggle,
    PinDotToggle,
    Threads,
    ResetLook,
    PickBackground,
    ClearBackground,
    MenuItem(usize),
    FavButton,
    FavEntry,
    FavRow(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    Sort,
    Encoding,
    Theme,
}

pub struct Menu {
    pub kind: MenuKind,
    pub anchor: Rect,
    pub anchor_id: Id,
    pub rect: Rect,
    pub motion: Motion,
    /// Morph region in window px (popup + button + margin).
    pub region: Rect,
    pub content: Layer,
    pub icon: Layer,
}

/// Work that must run outside the window-state borrow because it pumps
/// or sends messages.
pub enum Action {
    Minimize,
    ToggleMax,
    Close,
    DragWindow,
    PickFolder,
    PickImage,
}

enum Msg {
    Folder { seq: u64, folder: PathBuf, want: Option<PathBuf>, result: Result<Vec<Entry>, String> },
    Doc { seq: u64, doc: Document },
    SearchNews,
}

struct DocRequest {
    seq: u64,
    path: PathBuf,
    encoding: String,
    reflow: bool,
}

#[derive(Default, Clone, Copy)]
pub struct Want {
    pub line: Option<usize>,
    pub center: bool,
    /// Non-blank character offset (survives re-wrapping).
    pub chars: Option<usize>,
}

#[derive(Clone, Copy)]
pub struct Row {
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Copy)]
pub struct Autoscroll {
    pub x: f32,
    pub y: f32,
    pub cy: f32,
    pub sticky: bool,
    pub press: Instant,
    pub moved: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Drag {
    None,
    Splitter,
    Scrollbar,
    ListScrollbar,
    Slider(usize),
    /// Grab offset inside the favorite button + whether it moved.
    FavButton(f32, f32, bool),
    /// Grab offset inside the search panel header.
    SearchPanel(f32, f32),
}

pub struct SliderInfo {
    pub label: &'static str,
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub text: String,
}

pub struct Ticker {
    running: Arc<std::sync::atomic::AtomicBool>,
    pending: Arc<std::sync::atomic::AtomicBool>,
}
impl Ticker {
    /// One message per composed frame (DwmFlush), only while moving.
    fn start(hwnd: HWND) -> Self {
        use std::sync::atomic::AtomicBool;
        let running = Arc::new(AtomicBool::new(true));
        let pending = Arc::new(AtomicBool::new(false));
        let (r, p, h) = (running.clone(), pending.clone(), hwnd.0 as usize);
        std::thread::spawn(move || {
            while r.load(Ordering::Acquire) {
                if unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }.is_err() {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                if !p.swap(true, Ordering::AcqRel) {
                    post(h, WM_APP_TICK);
                }
            }
        });
        Self { running, pending }
    }
}
impl Drop for Ticker {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
    }
}

fn post(hwnd: usize, msg: u32) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
    }
}

pub struct Layers {
    /// Backdrop sampling mode these layers were built with.
    pub performance: bool,
    pub wall: Layer,
    pub wall_back: Backdrop,
    pub chrome: Layer,
    pub scene: Layer,
    pub scene_back: Backdrop,
}

pub struct App {
    pub hwnd: HWND,
    pub paths: PortablePaths,
    pub settings: Settings,
    pub gfx: Gfx,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    // surfaces and cached layers
    pub layers: Option<Layers>,
    pub main_surface: Option<Surface>,
    pub search_surface: Option<Surface>,
    pub settings_surface: Option<Surface>,
    pub menu_surface: Option<Surface>,
    pub toast_surface: Option<Surface>,
    /// Liquid-glass hover block (player menu hover), one layer.
    pub hover_surface: Option<Surface>,
    pub hover_to: Option<crate::glass::spring::Rect>,
    pub hover_id: Option<Id>,
    /// Current hover block rect/radius/alpha, ticker-driven so the
    /// glass resamples the backdrop at its live position (build 14).
    pub hover_cur: Option<crate::glass::spring::Rect>,
    pub hover_radius: f32,
    pub hover_alpha: f32,
    pub hover_layer: Option<Layer>,
    /// Selected-row liquid-glass marker (build 16): one surface,
    /// spring-slides to the current file row on switch.
    pub sel_surface: Option<Surface>,
    pub sel_cur: Option<crate::glass::spring::Rect>,
    pub sel_layer: Option<Layer>,
    /// Panel header strips above the native-scroll containers:
    /// scrolling body content can never paint over the title.
    pub search_header_surface: Option<Surface>,
    pub settings_header_surface: Option<Surface>,
    pub fav_surface: Option<Surface>,
    /// Parent visual of the favorite button + its three star layers;
    /// show/hide animates this, star/pin animates the children.
    pub fav_box: Option<windows::Win32::Graphics::DirectComposition::IDCompositionVisual2>,
    /// Player-style transition layers: 0 yellow star, 1 white, 2 ring/bubble.
    pub fav_star_surfaces: [Option<Surface>; 3],
    pub fav_panel_surface: Option<Surface>,
    /// Favorites entry pill: resting liquid glass, same shader as the
    /// morph so the hand-off frame does not change material.
    pub fav_entry_surface: Option<Surface>,
    /// Native-scroll thumb, animated by DWM with the scroll layer.
    pub thumb_surface: Option<Surface>,
    /// Thumb content key (w, h, ink): presented only on change.
    pub thumb_key: (u32, u32, u32),
    pub dirty_fav: bool,
    pub dirty_fav_entry: bool,
    pub dirty_fav_panel: bool,
    pub dirty_menu: bool,
    pub dirty_chrome: bool,
    pub dirty_main: bool,
    pub dirty_search: bool,
    pub dirty_settings: bool,
    pub device_lost: bool,
    // workers
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    doc_tx: mpsc::Sender<DocRequest>,
    // folder
    pub folder: PathBuf,
    pub entries: Vec<Entry>,
    pub files: Vec<usize>,
    pub paths_list: Arc<Vec<PathBuf>>,
    pub current_index: Option<usize>,
    pub current_path: PathBuf,
    folder_seq: u64,
    pub folder_loading: Option<Arc<AtomicUsize>>,
    // document
    pub doc: Document,
    pub doc_path: PathBuf,
    doc_seq: u64,
    pub doc_loading: bool,
    want: Want,
    pub rows: Vec<Row>,
    rows_key: (u32, u32, usize),
    pub layout_cache: std::cell::RefCell<HashMap<(usize, usize), windows::Win32::Graphics::DirectWrite::IDWriteTextLayout>>,
    // compositor motion
    pub press: Option<motion::Press>,
    pub press_surface: Option<Surface>,
    pub panes: motion::Panes,
    pub nav: Option<motion::Nav>,
    pub nscroll: Option<motion::NativeScroll>,
    pub wallpaper: motion::Wallpaper,
    pub hide_menu: bool,
    pub highlights: HashMap<usize, Vec<(usize, usize)>>,
    // scrolling
    pub scroll_y: f32,
    pub scroll_target: f32,
    pub list_scroll: f32,
    pub list_target: f32,
    pub ticker: Option<Ticker>,
    last_frame: Instant,
    // input
    pub hover: Id,
    pub mouse: (f32, f32),
    pub drag: Drag,
    pub autoscroll: Option<Autoscroll>,
    pub focus: Option<usize>,
    pub composing: String,
    /// IME cursor inside `composing`, in UTF-16 units.
    pub composing_cursor: usize,
    /// Whether the window currently has an input context.
    ime_on: bool,
    pub surrogate: u16,
    pub sidebar_visible: bool,
    pub narrow_sidebar: bool,
    // search
    pub search_open: bool,
    pub search_collapsed: bool,
    pub search_scroll: f32,
    pub fields: Vec<Field>,
    pub search_enabled: Vec<bool>,
    pub terms: Vec<String>,
    pub hits: Hits,
    pub match_line: Option<usize>,
    pub job: Option<Arc<Job>>,
    jumped: bool,
    truncated: bool,
    hdd: Option<(PathBuf, bool)>,
    // overlays
    pub settings_open: bool,
    pub settings_scroll: f32,
    pub menu: Option<Menu>,
    pub toast: Option<String>,
    /// Running toast slide (start, from_y, rest_y) for retargets.
    pub toast_anim: Option<(std::time::Instant, f32, f32)>,
    // favorites
    pub favorites: crate::favorites::FavoritesStore,
    /// Intended visibility; DComp runs the show/hide animation.
    pub fav_visible: bool,
    pub fav_anim_until: Option<Instant>,
    pub fav_pending: Option<motion::FavMotion>,
    /// Running star/pin transition (player 114), if any.
    pub fav_anim: Option<motion::FavAnim>,
    /// Live bubble radius of the resident glass layer (0 = resting).
    pub fav_bubble_r: f32,
    pub fav_bubble_from: f32,
    /// Star layer content key (side, theme): redrawn only on change.
    pub fav_star_key: (u32, u32),
    /// Scroll surfaces already forced hidden (ghost guard), per pane.
    pub panes_hidden: [bool; 4],
    /// Mouse inside the wake sense zone (button + 24pt): visibility only.
    pub fav_wake: bool,
    /// Wake already spent for this stay in the zone: after a hide
    /// the ring must be left and re-entered to wake again (build 9).
    pub fav_wake_spent: bool,
    /// Mouse actually on the button body: highlight only.
    pub fav_hover: bool,
    pub fav_last_active: Instant,
    pub fav_state: FavState,
    pub fav_entry: f32,
    pub fav_panel: Option<motion::FavPanel>,
    pub fav_scroll: f32,
    /// Reused overlay textures: search, settings, menu.
    pub panel_cache: std::cell::RefCell<[Option<Layer>; 7]>,
}

impl App {
    pub fn new(hwnd: HWND, paths: PortablePaths, settings: Settings, gfx: Gfx, width: f32, height: f32) -> Self {
        let (tx, rx) = mpsc::channel::<Msg>();
        // One document worker: when requests pile up (Enter held down on
        // a slow disk) only the newest is read.
        let (doc_tx, doc_rx) = mpsc::channel::<DocRequest>();
        let (out, h) = (tx.clone(), hwnd.0 as usize);
        std::thread::spawn(move || {
            while let Ok(mut req) = doc_rx.recv() {
                while let Ok(newer) = doc_rx.try_recv() {
                    req = newer;
                }
                let doc = loader::read_document(&req.path, &req.encoding, req.reflow);
                if out.send(Msg::Doc { seq: req.seq, doc }).is_err() {
                    break;
                }
                post(h, WM_APP_MSG);
            }
        });
        let mut fields: Vec<Field> = (0..20).map(|_| Field::default()).collect();
        for (f, t) in fields.iter_mut().zip(&settings.search_texts) {
            f.set(t);
        }
        let mut search_enabled = vec![true; 20];
        for (e, v) in search_enabled.iter_mut().zip(&settings.search_enabled) {
            *e = *v;
        }
        let favorites = crate::favorites::FavoritesStore::load(&paths.favorites_file());
        let scale = gfx.scale;
        Self {
            hwnd,
            paths,
            settings,
            gfx,
            width,
            height,
            scale,
            layers: None,
            main_surface: None,
            search_surface: None,
            settings_surface: None,
            menu_surface: None,
            toast_surface: None,
            hover_surface: None,
            hover_to: None,
            hover_id: None,
            hover_cur: None,
            hover_radius: 0.0,
            hover_alpha: 0.0,
            hover_layer: None,
            sel_surface: None,
            sel_cur: None,
            sel_layer: None,
            search_header_surface: None,
            settings_header_surface: None,
            fav_surface: None,
            fav_box: None,
            fav_star_surfaces: [None, None, None],
            fav_panel_surface: None,
            fav_entry_surface: None,
            thumb_surface: None,
            thumb_key: (0, 0, 0),
            dirty_fav: true,
            dirty_fav_entry: true,
            dirty_fav_panel: false,
            dirty_menu: false,
            dirty_chrome: true,
            dirty_main: true,
            dirty_search: false,
            dirty_settings: false,
            device_lost: false,
            tx,
            rx,
            doc_tx,
            folder: PathBuf::new(),
            entries: Vec::new(),
            files: Vec::new(),
            paths_list: Arc::new(Vec::new()),
            current_index: None,
            current_path: PathBuf::new(),
            folder_seq: 0,
            folder_loading: None,
            doc: Document::from_lines(Vec::new(), String::new()),
            doc_path: PathBuf::new(),
            doc_seq: 0,
            doc_loading: false,
            want: Want::default(),
            rows: Vec::new(),
            rows_key: (0, 0, 0),
            layout_cache: Default::default(),
            press: None,
            press_surface: None,
            panes: Default::default(),
            nav: None,
            nscroll: None,
            wallpaper: None,
            hide_menu: false,
            highlights: HashMap::new(),
            scroll_y: 0.0,
            scroll_target: 0.0,
            list_scroll: 0.0,
            list_target: 0.0,
            ticker: None,
            last_frame: Instant::now(),
            hover: Id::Nothing,
            mouse: (0.0, 0.0),
            drag: Drag::None,
            autoscroll: None,
            focus: None,
            composing: String::new(),
            composing_cursor: 0,
            ime_on: true,
            surrogate: 0,
            sidebar_visible: true,
            narrow_sidebar: false,
            search_open: false,
            search_collapsed: false,
            search_scroll: 0.0,
            fields,
            search_enabled,
            terms: Vec::new(),
            hits: Hits::default(),
            match_line: None,
            job: None,
            jumped: true,
            truncated: false,
            panel_cache: Default::default(),
            hdd: None,
            settings_open: false,
            settings_scroll: 0.0,
            menu: None,
            toast: None,
            toast_anim: None,
            favorites,
            fav_visible: true,
            fav_anim_until: None,
            fav_pending: None,
            fav_anim: None,
            fav_bubble_r: 0.0,
            fav_bubble_from: 0.0,
            fav_star_key: (0, 0),
            panes_hidden: [true; 4],
            fav_wake: false,
            fav_wake_spent: false,
            fav_hover: false,
            fav_last_active: Instant::now(),
            fav_state: FavState::Closed,
            fav_entry: 0.0,
            fav_panel: None,
            fav_scroll: 0.0,
        }
    }

    /// Any favorites page open (either kind).
    pub fn fav_open(&self) -> bool {
        self.fav_state != FavState::Closed
    }

    /// Sidebar favorites mode: the page replaces the file list.
    pub fn sidebar_fav(&self) -> bool {
        self.fav_state == FavState::Sidebar
    }

    /// Button favorites page: floating overlay, file list stays.
    pub fn button_fav(&self) -> bool {
        self.fav_state == FavState::Button
    }

    /// Layout changed: everything is redrawn.
    pub fn invalidate(&mut self) {
        self.dirty_chrome = true;
        self.dirty_main = true;
        self.dirty_search = self.search_open;
        self.dirty_settings = self.settings_open;
        // Floating glass layers are part of the same cascade: layout,
        // theme or glass changes must not leave them stale.
        self.dirty_fav = true;
        self.dirty_fav_entry = true;
        self.dirty_fav_panel = self.fav_panel.is_some();
        self.dirty_menu = self.menu.is_some();
    }

    pub fn redraw(&mut self) {
        self.dirty_main = true;
    }

    fn timer(&self, id: usize, ms: u32) {
        unsafe {
            let _ = SetTimer(Some(self.hwnd), id, ms, None);
        }
    }

    pub fn schedule_save(&self) {
        self.timer(TIMER_SAVE, 800);
    }

    // ------------------------------------------------------ folder
    pub fn load_folder(&mut self, folder: PathBuf, want: Option<PathBuf>) {
        self.save_line_pos();
        self.cancel_search();
        if !self.folder.as_os_str().is_empty() && folder != self.folder {
            self.begin_nav(self.folder.starts_with(&folder));
        }
        self.folder_seq += 1;
        self.doc_seq += 1; // drop any in-flight document
        self.folder = folder.clone();
        self.entries.clear();
        self.files.clear();
        self.paths_list = Arc::new(Vec::new());
        self.current_index = None;
        self.current_path = PathBuf::new();
        self.clear_document();
        self.list_scroll = 0.0;
        self.list_target = 0.0;
        let count = Arc::new(AtomicUsize::new(0));
        self.folder_loading = Some(count.clone());
        let (tx, h, seq) = (self.tx.clone(), self.hwnd.0 as usize, self.folder_seq);
        let (key, desc) = (self.settings.sort_key.clone(), self.settings.sort_desc);
        std::thread::spawn(move || {
            let result = loader::read_folder(&folder, &count)
                .map(|mut v| {
                    loader::sort_entries(&mut v, &key, desc);
                    v
                })
                .map_err(|e| e.to_string());
            if tx.send(Msg::Folder { seq, folder, want, result }).is_ok() {
                post(h, WM_APP_MSG);
            }
        });
        self.timer(TIMER_PROGRESS, 120);
        self.redraw();
    }

    fn index_files(&mut self) {
        self.files = (0..self.entries.len()).filter(|&i| !self.entries[i].is_dir).collect();
        self.paths_list = Arc::new(self.files.iter().map(|&i| self.entries[i].path.clone()).collect());
        self.current_index = if self.current_path.as_os_str().is_empty() {
            None
        } else {
            self.paths_list.iter().position(|p| *p == self.current_path)
        };
    }

    pub fn resort(&mut self) {
        loader::sort_entries(&mut self.entries, &self.settings.sort_key, self.settings.sort_desc);
        self.index_files();
        self.ensure_list_visible();
        if self.search_open || self.search_collapsed {
            self.run_search();
        }
        self.schedule_save();
        self.redraw();
    }

    /// Drain worker results.
    pub fn on_worker_message(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Folder { seq, folder, want, result } if seq == self.folder_seq => {
                    self.folder_loading = None;
                    match result {
                        Ok(entries) => self.entries = entries,
                        Err(e) => self.paths.log(&format!("read_dir {}: {e}", folder.display())),
                    }
                    self.index_files();
                    self.dirty_fav_panel = self.fav_panel.is_some();
                    if !self.files.is_empty() {
                        let idx = want.and_then(|w| self.paths_list.iter().position(|p| *p == w)).unwrap_or(0);
                        self.open_file(idx, Want::default());
                    }
                    if self.search_open || self.search_collapsed {
                        self.run_search();
                    }
                    self.schedule_save();
                    self.redraw();
                    self.run_nav();
                }
                Msg::Doc { seq, doc } if seq == self.doc_seq => self.document_ready(doc),
                // Everything in between is collected by the 100 ms timer, so
                // results can never flood out mouse and keyboard input.
                Msg::SearchNews => {
                    if !self.jumped || self.job.as_ref().is_some_and(|j| j.finished()) {
                        self.collect_hits();
                    }
                }
                _ => {}
            }
        }
    }

    // ------------------------------------------------------ document
    fn clear_document(&mut self) {
        self.doc = Document::from_lines(Vec::new(), String::new());
        self.doc_path = PathBuf::new();
        self.doc_loading = false;
        self.rows.clear();
        self.layout_cache.get_mut().clear();
        self.highlights.clear();
        self.match_line = None;
        self.scroll_y = 0.0;
        self.scroll_target = 0.0;
    }

    fn position_key(&self, path: &std::path::Path) -> String {
        format!("{}{}", path.display(), if self.settings.reflow { "|r" } else { "" })
    }

    pub fn save_line_pos(&mut self) {
        // Only a fully loaded document has a meaningful position.
        if self.settings.remember_position && !self.doc_path.as_os_str().is_empty() && !self.doc_loading {
            let key = self.position_key(&self.doc_path);
            let line = self.top_line();
            self.settings.last_lines.insert(key, line);
        }
    }

    pub fn open_file(&mut self, idx: usize, want: Want) {
        let Some(path) = self.paths_list.get(idx).cloned() else { return };
        self.save_line_pos();
        // Build 14: every file switch shows the capsule (click,
        // prev/next, favorites, search jump); same file and the
        // initial auto-open do not.
        if path != self.current_path && !self.current_path.as_os_str().is_empty() {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.show_toast(name);
        }
        self.current_index = Some(idx);
        self.current_path = path.clone();
        self.match_line = want.center.then_some(want.line).flatten();
        self.want = want;
        self.doc_seq += 1;
        self.doc_loading = true;
        let _ = self.doc_tx.send(DocRequest {
            seq: self.doc_seq,
            path,
            encoding: self.settings.encoding.clone(),
            reflow: self.settings.reflow,
        });
        self.ensure_list_visible();
        self.dirty_fav_panel = self.fav_panel.is_some();
        self.schedule_save();
        self.redraw();
    }

    /// Re-read the open file (encoding or reflow changed).
    pub fn reload(&mut self) {
        if let Some(i) = self.current_index {
            let line = self.top_line();
            self.doc_path = PathBuf::new(); // position already captured
            self.open_file(i, Want { line: Some(line), center: false, chars: None });
        }
    }

    fn document_ready(&mut self, doc: Document) {
        self.doc = doc;
        self.doc_path = self.current_path.clone();
        self.doc_loading = false;
        self.layout_cache.get_mut().clear();
        self.rows_key = (0, 0, 0);
        self.rebuild_rows();
        let by_chars = self.want.chars.map(|c| self.doc.prefix.partition_point(|&p| p <= c).saturating_sub(1));
        let line = self.want.line.or(by_chars).unwrap_or_else(|| {
            if self.settings.remember_position {
                self.settings.last_lines.get(&self.position_key(&self.doc_path)).copied().unwrap_or(0)
            } else {
                0
            }
        });
        self.scroll_to_line(line, self.want.center, true);
        self.update_highlights();
        if !self.settings.search_all_files && (self.search_open || self.search_collapsed) {
            self.run_search();
        }
        self.update_title();
        self.dirty_search = self.search_open;
        self.redraw();
    }

    fn update_title(&self) {
        let name = self.doc_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let title = gfx::widez(&format!("glasstxtreader build {BUILD} — {name}"));
        unsafe {
            let _ = SetWindowTextW(self.hwnd, windows::core::PCWSTR(title.as_ptr()));
        }
    }

    pub fn font_px(&self) -> f32 {
        self.settings.font_size * self.scale
    }
    pub fn row_h(&self) -> f32 {
        (self.font_px() * self.settings.line_spacing).round()
    }
    /// (x, width) of the reading column inside the card.
    pub fn column(&self) -> (f32, f32) {
        let view = self.main_layout().view;
        let pad = self.s(36.0).min(view.w * 0.07);
        let mut w = view.w - pad * 2.0;
        if self.settings.text_width >= 1.0 {
            w = w.min(self.settings.text_width * self.font_px());
        }
        (view.x + (view.w - w) / 2.0, w.max(self.s(60.0)))
    }
    pub fn view_h(&self) -> f32 {
        self.main_layout().view.h
    }
    pub fn max_scroll(&self) -> f32 {
        (self.rows.len() as f32 * self.row_h() + self.s(40.0) - self.view_h()).max(0.0)
    }
    pub fn top_line(&self) -> usize {
        let row = ((self.scroll_y - self.s(16.0)).max(0.0) / self.row_h().max(1.0)).ceil() as usize;
        self.rows.get(row.min(self.rows.len().saturating_sub(1))).map_or(0, |r| r.line)
    }
    pub fn progress(&self) -> f32 {
        let max = self.max_scroll();
        if self.doc.total() == 0 {
            0.0
        } else if max > 0.0 && self.scroll_target >= max - 1.0 {
            100.0
        } else {
            self.doc.prefix.get(self.top_line()).copied().unwrap_or(0) as f32 * 100.0 / self.doc.total() as f32
        }
    }

    pub fn rebuild_rows(&mut self) {
        let width = self.column().1;
        let font = self.font_px();
        let key = (width.to_bits(), font.to_bits(), self.doc.lines.len());
        if key == self.rows_key {
            return;
        }
        let anchor = (!self.rows.is_empty()).then(|| self.top_line());
        self.rows_key = key;
        self.layout_cache.get_mut().clear();
        let mut rows = Vec::with_capacity(self.doc.lines.len());
        for (n, line) in self.doc.lines.iter().enumerate() {
            wrap_line(n, line, font, width, &mut rows);
        }
        self.rows = rows;
        if let Some(line) = anchor {
            self.scroll_to_line(line, false, true);
        }
    }

    pub fn scroll_to_line(&mut self, line: usize, center: bool, jump: bool) {
        let row = self.rows.partition_point(|r| r.line < line).min(self.rows.len().saturating_sub(1));
        let mut y = row as f32 * self.row_h() + if row == 0 { 0.0 } else { self.s(16.0) };
        if center {
            y -= self.view_h() * 0.42;
        }
        self.scroll_target = y.clamp(0.0, self.max_scroll());
        if jump || !self.settings.anim.enabled {
            self.scroll_y = self.scroll_target;
        }
        self.redraw();
    }

    pub fn scroll_by(&mut self, dy: f32) {
        self.scroll_target = (self.scroll_target + dy).clamp(0.0, self.max_scroll());
        if !self.settings.anim.enabled {
            self.scroll_y = self.scroll_target;
        }
        self.redraw();
    }

    pub fn list_max(&self) -> f32 {
        let list = self.main_layout().list;
        (self.entries.len() as f32 * self.s(view::ROW_H) - list.h).max(0.0)
    }

    pub fn ensure_list_visible(&mut self) {
        let Some(&entry) = self.current_index.and_then(|c| self.files.get(c)) else { return };
        let h = self.main_layout().list.h;
        let row = self.s(view::ROW_H);
        let y = entry as f32 * row;
        if y < self.list_target {
            self.list_target = y;
        } else if y + row > self.list_target + h {
            self.list_target = y + row - h;
        }
        self.list_target = self.list_target.clamp(0.0, self.list_max());
        // Build 22: do not snap the list to the revealed row. The
        // ticker eases list_scroll to list_target while the
        // selection marker springs to its virtual row rect, so a
        // cross-page switch reads as one motion — rows slide and
        // the glass marker rides in from the edge — instead of
        // the list jumping under a stationary marker. Animations
        // off keeps the old instant reveal.
        if self.settings.anim.enabled {
            if (self.list_target - self.list_scroll).abs() > 0.3 {
                self.sync_ticker();
            }
        } else {
            self.list_scroll = self.list_target;
        }
    }

    pub fn step_file(&mut self, d: isize) {
        if self.files.is_empty() {
            return;
        }
        let next = self.current_index.map_or(0, |i| i as isize + d);
        if next >= 0 && (next as usize) < self.files.len() {
            self.open_file(next as usize, Want::default());
        }
    }

    pub fn show_toast(&mut self, text: String) {
        self.toast = Some(text);
        self.draw_toast();
        self.timer(TIMER_TOAST, 1250);
    }

    // ------------------------------------------------------ search
    pub fn cancel_search(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel();
        }
        self.hits.clear();
        self.match_line = None;
        self.truncated = false;
    }

    pub fn run_search(&mut self) {
        self.cancel_search();
        self.terms.clear();
        for i in 0..self.settings.search_fields {
            let t = self.fields[i].text().trim().to_string();
            if self.search_enabled[i] && !t.is_empty() && !self.terms.contains(&t) {
                self.terms.push(t);
            }
        }
        self.update_highlights();
        self.jumped = self.terms.is_empty();
        self.dirty_search = self.search_open;
        self.redraw();
        if self.terms.is_empty() {
            return;
        }
        if !self.settings.search_all_files {
            if let Some(cur) = self.current_index.filter(|_| !self.doc_loading) {
                let mut lines: Vec<u32> = self.highlights.keys().map(|&l| l as u32).collect();
                lines.sort_unstable();
                self.hits.insert(cur as u32, lines);
                self.jump_first();
            }
            return;
        }
        let hdd = self.settings.search_threads == 0 && self.is_hdd();
        let workers = match self.settings.search_threads {
            0 if hdd => 1,
            0 => std::thread::available_parallelism().map_or(4, |n| n.get()).min(8),
            n => n,
        };
        let (tx, h) = (self.tx.clone(), self.hwnd.0 as usize);
        let tx = std::sync::Mutex::new(tx);
        self.job = Some(search::start(
            self.paths_list.clone(),
            self.current_index.unwrap_or(0),
            self.terms.clone(),
            self.settings.encoding.clone(),
            self.settings.reflow,
            workers,
            move || {
                if let Ok(tx) = tx.lock() {
                    let _ = tx.send(Msg::SearchNews);
                    post(h, WM_APP_MSG);
                }
            },
        ));
        self.timer(TIMER_PROGRESS, 120);
    }

    pub fn collect_hits(&mut self) {
        let Some(job) = self.job.clone() else { return };
        let finished = job.finished();
        for (file, lines) in job.take() {
            self.hits.insert(file, lines);
        }
        if !self.jumped && self.hits.total > 0 && !self.doc_loading {
            self.jump_first();
        }
        if finished {
            self.truncated = job.truncated();
            self.job = None;
            self.dirty_main = true;
        }
        self.dirty_search = self.search_open;
        // The reading page only shows hit state; progress lives in the panel.
    }

    fn jump_first(&mut self) {
        if self.hits.total == 0 {
            return;
        }
        self.jumped = true;
        let cur = self.current_index.unwrap_or(0) as u32;
        let top = self.top_line();
        if let Some((f, l)) = self.hits.step(cur, top.checked_sub(1), true) {
            self.go_to(f as usize, l);
        }
    }

    fn go_to(&mut self, file: usize, line: usize) {
        if Some(file) != self.current_index {
            self.open_file(file, Want { line: Some(line), center: true, chars: None });
        } else if self.doc_loading {
            self.want = Want { line: Some(line), center: true, chars: None };
            self.match_line = Some(line);
        } else {
            self.match_line = Some(line);
            self.scroll_to_line(line, true, false);
        }
        self.dirty_search = self.search_open;
    }

    pub fn go_match(&mut self, forward: bool) {
        let cur = self.current_index.unwrap_or(0) as u32;
        if let Some((f, l)) = self.hits.step(cur, self.match_line, forward) {
            self.jumped = true;
            self.go_to(f as usize, l);
        }
    }

    pub fn update_highlights(&mut self) {
        self.highlights.clear();
        if !self.terms.is_empty() {
            for (i, line) in self.doc.lines.iter().enumerate() {
                if !crate::textlogic::line_matches(line, &self.terms) {
                    continue;
                }
                let r = crate::textlogic::find_ranges(line, &self.terms);
                if !r.is_empty() {
                    self.highlights.insert(i, r);
                }
            }
        }
        self.redraw();
    }

    fn is_hdd(&mut self) -> bool {
        if let Some((p, v)) = &self.hdd {
            if *p == self.folder {
                return *v;
            }
        }
        let v = has_seek_penalty(&self.folder);
        self.hdd = Some((self.folder.clone(), v));
        v
    }

    pub fn search_status(&self) -> Vec<(String, gfx::Style)> {
        use gfx::Style::{Small, Ui};
        let mut out = Vec::new();
        if let Some(j) = &self.job {
            let done = j.done.load(Ordering::Relaxed);
            out.push((format!("正在搜索… {done}/{} 个文件（{} 线程），已找到 {} 处", j.total, j.workers, self.hits.total), Ui));
        } else if !self.terms.is_empty() {
            let cur = self.current_index.unwrap_or(0) as u32;
            out.push((
                match (self.hits.total, self.match_line) {
                    (0, _) => "无结果".to_string(),
                    (t, Some(l)) => format!("{} / {t} 处", self.hits.ordinal(cur, l)),
                    (t, None) => format!("共 {t} 处"),
                },
                Ui,
            ));
        }
        if !self.terms.is_empty() && self.settings.search_all_files {
            let cur = self.current_index.unwrap_or(0) as u32;
            let (count, pos) = self.hits.in_file(cur, self.match_line);
            out.push((
                match (count, pos) {
                    (0, _) => "当前文件：未检测到目标字段".to_string(),
                    (c, 0) => format!("当前文件：含 {c} 处 · 尚未定位"),
                    (c, p) => format!("当前文件：含 {c} 处 · 目前第 {p} 处"),
                },
                Ui,
            ));
        }
        if self.truncated {
            out.push(("命中超过 50 万处，已停止；请缩小关键词范围。".into(), Small));
        }
        out.push(("← → 切换命中 · Enter 下一个文件 · Esc 收起".into(), Small));
        out
    }

    // ------------------------------------------------------ labels
    pub fn folder_summary(&self) -> String {
        if let Some(n) = &self.folder_loading {
            return format!("正在读取文件夹… {} 项", n.load(Ordering::Relaxed));
        }
        if self.folder.as_os_str().is_empty() {
            return "尚未打开文件夹".into();
        }
        let name = self.folder.file_name().map_or_else(|| self.folder.display().to_string(), |n| n.to_string_lossy().into_owned());
        format!("{name} · {} 夹 / {} txt", self.entries.len() - self.files.len(), self.files.len())
    }

    pub fn sort_label(&self) -> &'static str {
        match self.settings.sort_key.as_str() {
            "modified" => "修改时间",
            "created" => "创建时间",
            "size" => "文件大小",
            _ => "文件名",
        }
    }

    pub fn encoding_label(&self) -> &'static str {
        ENCODINGS.iter().find(|e| e.0 == self.settings.encoding).map_or("自动", |e| e.1)
    }

    pub fn menu_items(&self, kind: MenuKind) -> Vec<(String, bool)> {
        match kind {
            MenuKind::Sort => {
                let k = &self.settings.sort_key;
                let mut v: Vec<(String, bool)> = SORTS.iter().map(|s| (s.1.to_string(), s.0 == k)).collect();
                v.push(("升序".into(), !self.settings.sort_desc));
                v.push(("降序".into(), self.settings.sort_desc));
                v
            }
            MenuKind::Encoding => ENCODINGS.iter().map(|e| (e.1.to_string(), e.0 == self.settings.encoding)).collect(),
            MenuKind::Theme => crate::theme::THEMES.iter().map(|t| (t.name.to_string(), t.id == self.settings.page_theme)).collect(),
        }
    }

    pub fn menu_pick(&mut self, kind: MenuKind, i: usize) {
        match kind {
            MenuKind::Sort => {
                match SORTS.get(i) {
                    Some(s) => self.settings.sort_key = s.0.into(),
                    None => self.settings.sort_desc = i == SORTS.len() + 1,
                }
                self.resort();
            }
            MenuKind::Encoding => {
                if let Some(e) = ENCODINGS.get(i) {
                    self.save_line_pos();
                    self.settings.encoding = e.0.into();
                    self.reload();
                    if self.search_open || self.search_collapsed {
                        self.run_search();
                    }
                }
            }
            MenuKind::Theme => self.set_theme(i),
        }
        self.schedule_save();
        self.invalidate();
    }

    pub fn set_theme(&mut self, i: usize) {
        if let Some(t) = crate::theme::THEMES.get(i) {
            self.settings.page_theme = t.id.into();
            self.invalidate();
            self.schedule_save();
        }
    }

    // ------------------------------------------------------ sliders
    pub fn slider(&self, i: usize) -> SliderInfo {
        let g = &self.settings.glass;
        let a = &self.settings.anim;
        let (label, value, min, max, step) = match i {
            0 => ("不透明度", g.opacity, 0.0, 0.95, 0.01),
            1 => ("磨砂", g.frost, 0.0, 1.0, 0.02),
            2 => ("模糊半径", g.blur, 0.5, 12.0, 0.5),
            3 => ("折射", g.refraction, 0.0, 2.5, 0.05),
            4 => ("色散", g.dispersion, 0.0, 1.0, 0.05),
            5 => ("鲜艳度", g.vibrancy, 0.8, 2.2, 0.05),
            6 => ("边缘高光", g.rim, 0.0, 2.0, 0.05),
            7 => ("透镜宽度", g.lens, 4.0, 80.0, 2.0),
            8 => ("圆角", g.radius, 0.0, 40.0, 1.0),
            9 => ("弹簧时长 秒", a.duration, 0.1, 0.8, 0.01),
            10 => ("阻尼(越小越弹)", a.damping, 0.4, 1.0, 0.01),
            11 => ("滚动跟手速度", a.scroll_speed, 6.0, 60.0, 1.0),
            13 => ("正文卡片不透明度", self.settings.card_opacity, 0.3, 1.0, 0.02),
            14 => ("收藏按钮消隐延迟 秒", self.settings.fav_hide_delay, 0.01, 5.0, 0.01),
            15 => ("滚动距离 行/格", a.scroll_lines, 1.0, 10.0, 0.5),
            16 => ("边缘压暗", g.edge_dim, 0.0, 0.3, 0.01),
            _ => ("正文宽度(字)", self.settings.text_width, 0.0, 90.0, 2.0),
        };
        let text = if i == 15 {
            format!("{value:.1}")
        } else if i == 12 && value < 1.0 {
            "不限".to_string()
        } else if step >= 1.0 {
            format!("{value:.0}")
        } else {
            format!("{value:.2}")
        };
        SliderInfo { label, value, min, max, step, text }
    }

    pub fn set_slider(&mut self, i: usize, frac: f32) {
        let s = self.slider(i);
        let v = ((s.min + frac.clamp(0.0, 1.0) * (s.max - s.min)) / s.step).round() * s.step;
        let v = v.clamp(s.min, s.max);
        if (v - s.value).abs() < s.step * 0.5 {
            return;
        }
        let g = &mut self.settings.glass;
        let a = &mut self.settings.anim;
        match i {
            0 => g.opacity = v,
            1 => g.frost = v,
            2 => g.blur = v,
            3 => g.refraction = v,
            4 => g.dispersion = v,
            5 => g.vibrancy = v,
            6 => g.rim = v,
            7 => g.lens = v,
            8 => g.radius = v,
            9 => a.duration = v,
            10 => a.damping = v,
            11 => a.scroll_speed = v,
            13 => self.settings.card_opacity = v,
            14 => self.settings.fav_hide_delay = v,
            15 => a.scroll_lines = v,
            16 => g.edge_dim = v,
            _ => {
                self.settings.text_width = v;
                self.rebuild_rows();
            }
        }
        if i < 9 || i == 13 || i == 16 {
            self.invalidate();
        } else {
            self.dirty_settings = true;
            self.redraw();
        }
        self.schedule_save();
    }

    pub fn reset_look(&mut self) {
        self.settings.glass = Glass::default();
        self.settings.anim = Anim::default();
        self.invalidate();
        self.schedule_save();
    }

    // ------------------------------------------------------ overlays
    pub fn open_search(&mut self) {
        let restoring = self.search_collapsed;
        self.close_settings();
        self.search_open = true;
        self.search_collapsed = false;
        self.focus = Some(0);
        self.fields[0].all = !self.fields[0].chars.is_empty();
        if !restoring {
            self.run_search();
        }
        self.dirty_search = true;
        self.redraw();
        self.show_search_surface();
    }

    /// Hide but keep terms, hits and highlights.
    pub fn collapse_search(&mut self) {
        if let Some(s) = &self.search_header_surface {
            self.gfx.place(s, 0.0, 0.0, 0.0);
        }
        if !self.search_open {
            return;
        }
        self.search_open = false;
        self.search_collapsed = true;
        self.focus = None;
        self.composing.clear();
        if let Some(s) = &self.search_surface {
            self.gfx.fade(s, &[(0.0, 1.0), (0.14, 0.0)]);
        }
        self.schedule_save();
        self.redraw();
    }

    pub fn close_search(&mut self) {
        self.collapse_search();
        self.search_collapsed = false;
        self.cancel_search();
        self.terms.clear();
        self.highlights.clear();
        self.redraw();
    }

    pub fn open_settings(&mut self) {
        self.collapse_search();
        self.settings_open = true;
        self.dirty_settings = true;
        self.redraw();
        self.show_settings_surface();
    }

    pub fn close_settings(&mut self) {
        if !self.settings_open {
            return;
        }
        self.settings_open = false;
        if let Some(s) = &self.settings_header_surface {
            self.gfx.place(s, 0.0, 0.0, 0.0);
        }
        if let Some(s) = &self.settings_surface {
            self.gfx.fade(s, &[(0.0, 1.0), (0.14, 0.0)]);
        }
        self.redraw();
    }

    // ------------------------------------------------------ animation
    fn animating(&self) -> bool {
        (self.scroll_target - self.scroll_y).abs() > 0.3
            || (self.list_target - self.list_scroll).abs() > 0.3
            || self.autoscroll.is_some()
            || self.menu.as_ref().is_some_and(|m| !m.motion.settled())
            || self.fav_panel.as_ref().is_some_and(|p| !p.motion.settled())
            || self.fav_anim.is_some()
            || (self.fav_anim.is_some() && self.fav_bubble_r > 0.0)
            || (self.fav_entry_target() - self.fav_entry).abs() > 0.003
            || self.hover_moving()
            || self.sel_moving()
    }

    /// Run the frame ticker only while something is moving.
    pub fn sync_ticker(&mut self) {
        match (self.animating(), self.ticker.is_some()) {
            (true, false) => {
                self.last_frame = Instant::now();
                self.ticker = Some(Ticker::start(self.hwnd));
            }
            (false, true) => self.ticker = None,
            _ => {}
        }
    }

    pub fn tick(&mut self) {
        let Some(t) = &self.ticker else { return };
        t.pending.store(false, Ordering::Release);
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().clamp(0.001, 0.05);
        self.last_frame = now;
        let k = 1.0 - (-dt * self.settings.anim.scroll_speed).exp();
        for (cur, target) in [(&mut self.scroll_y, self.scroll_target), (&mut self.list_scroll, self.list_target)] {
            if (target - *cur).abs() > 0.3 {
                *cur += (target - *cur) * k;
                self.dirty_main = true;
            } else if *cur != target {
                *cur = target;
                self.dirty_main = true;
            }
        }
        if let Some(a) = self.autoscroll {
            let d = a.cy - a.y;
            let dead = self.s(10.0);
            if d.abs() > dead {
                let v = ((d.abs() - dead) * 0.04).powf(1.15) * 60.0;
                self.scroll_y = (self.scroll_y + d.signum() * v * dt).clamp(0.0, self.max_scroll());
                self.scroll_target = self.scroll_y;
                self.dirty_main = true;
            }
        }
        self.step_menu(dt);
        self.step_fav(dt);
        self.step_hover(dt);
        self.step_sel(dt);
    }
}

pub const SORTS: [(&str, &str); 4] = [("name", "文件名(自然)"), ("modified", "修改时间"), ("created", "创建时间"), ("size", "文件大小")];
pub const ENCODINGS: [(&str, &str); 8] = [
    ("auto", "自动"),
    ("utf-8", "UTF-8"),
    ("gb18030", "GB18030"),
    ("big5", "Big5"),
    ("shift-jis", "Shift-JIS"),
    ("euc-kr", "EUC-KR"),
    ("utf-16", "UTF-16"),
    ("windows-1252", "cp1252"),
];

fn char_width(ch: char, font: f32) -> f32 {
    match ch {
        '\t' => font * 2.0,
        ' ' => font * 0.5,
        c if (c as u32) < 0x1100 => font * if c.is_ascii_uppercase() || matches!(c, 'm' | 'w') { 0.72 } else { 0.52 },
        _ => font,
    }
}

/// Split one logical line into display rows by estimated width.
fn wrap_line(n: usize, line: &str, font: f32, width: f32, rows: &mut Vec<Row>) {
    let chars: Vec<char> = line.chars().collect();
    let (mut start, mut w) = (0usize, 0f32);
    let mut brk: Option<usize> = None;
    for (i, &ch) in chars.iter().enumerate() {
        let cw = char_width(ch, font);
        if w + cw > width && i > start {
            let cut = match brk {
                Some(b) if b > start && i - b < 24 => b,
                _ => i,
            };
            rows.push(Row { line: n, start, end: cut });
            start = cut;
            w = chars[start..i].iter().map(|&c| char_width(c, font)).sum();
            brk = None;
        }
        w += cw;
        if ch == ' ' || "，。！？；：、,.!?;:".contains(ch) {
            brk = Some(i + 1);
        }
    }
    rows.push(Row { line: n, start, end: chars.len() });
}

/// True for rotational disks. Parallel reads make those slower.
fn has_seek_penalty(folder: &std::path::Path) -> bool {
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Ioctl::*;
    use windows::Win32::System::IO::DeviceIoControl;
    let Some(std::path::Component::Prefix(p)) = folder.components().next() else { return false };
    let drive = match p.kind() {
        std::path::Prefix::Disk(d) | std::path::Prefix::VerbatimDisk(d) => d as char,
        _ => return false,
    };
    let name = gfx::widez(&format!("\\\\.\\{drive}:"));
    unsafe {
        let Ok(h) = CreateFileW(
            windows::core::PCWSTR(name.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        ) else {
            return false;
        };
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceSeekPenaltyProperty,
            QueryType: PropertyStandardQuery,
            ..Default::default()
        };
        let mut out = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
        let mut got = 0u32;
        let ok = DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const _),
            std::mem::size_of_val(&query) as u32,
            Some(&mut out as *mut _ as *mut _),
            std::mem::size_of_val(&out) as u32,
            Some(&mut got),
            None,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(h);
        ok && out.IncursSeekPenalty
    }
}

pub use input::run;
