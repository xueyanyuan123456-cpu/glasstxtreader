//! Window, messages, mouse, keyboard and IME.

use super::gfx::{widez, Gfx};
use super::view::ROW_H;
use super::*;
use crate::settings::WinRect;
use std::cell::RefCell;
use std::path::Path;
use windows::core::{Result, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::Ime::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;

const CF_UNICODE: u32 = 13;
const WM_MOUSELEAVE_: u32 = 0x02A3;
const TIMER_CARET: usize = 9;

thread_local!(pub static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// Run `f` on the app, then render if anything changed. Returns None if
/// the app is already borrowed (a nested message from a system call).
pub fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| {
        let mut a = a.try_borrow_mut().ok()?;
        let app = a.as_mut()?;
        let r = f(app);
        app.render();
        app.sync_ticker();
        if app.device_lost {
            app.recover();
        }
        Some(r)
    })
}

impl App {
    fn recover(&mut self) {
        self.device_lost = false;
        self.paths.log("graphics device lost, recreating");
        // Every floating state tied to the old device goes: no blank
        // panel left intercepting clicks, no stale lock or toast.
        self.menu = None;
        self.hide_menu = false;
        self.fav_panel = None;
        self.fav_state = FavState::Closed;
        self.toast = None;
        self.panes_hidden = [true; 4];
        self.fav_anim_until = None;
        self.fav_pending = None;
        self.dirty_fav_panel = false;
        self.dirty_menu = false;
        self.layers = None;
        for s in [&mut self.main_surface, &mut self.search_surface, &mut self.settings_surface, &mut self.menu_surface, &mut self.toast_surface, &mut self.fav_surface, &mut self.fav_panel_surface, &mut self.fav_entry_surface, &mut self.thumb_surface, &mut self.hover_surface, &mut self.sel_surface, &mut self.search_header_surface, &mut self.settings_header_surface] {
            *s = None;
        }
        self.fav_box = None;
        self.fav_star_surfaces = [None, None, None];
        self.fav_anim = None;
        self.fav_bubble_r = 0.0;
        self.fav_star_key = (0, 0);
        self.fav_visible = self.settings.fav_pinned || self.fav_hover
            || self.fav_last_active.elapsed().as_secs_f32() < self.settings.fav_hide_delay;
        self.press = None;
        self.press_surface = None;
        self.nav = None;
        self.nscroll = None;
        self.panes = Default::default();
        self.wallpaper = None; // bitmaps belong to the old device
        self.panel_cache = Default::default();
        self.gfx.comp = None; // one composition target per window
        match Gfx::new(Some(self.hwnd), self.scale) {
            Ok(g) => {
                self.gfx = g;
                self.create_surfaces();
                self.layout_cache.get_mut().clear();
                self.invalidate();
                self.render();
            }
            Err(e) => self.paths.log(&format!("recreate failed: {e}")),
        }
    }

    fn create_surfaces(&mut self) {
        // Creation order is stacking order.
        self.main_surface = self.gfx.surface(self.width as u32, self.height as u32);
        self.panes.page_box = self.gfx.container();
        if let Some(b) = &self.panes.page_box {
            self.panes.page = [self.gfx.surface_in(b), self.gfx.surface_in(b)];
        }
        self.panes.list_box = self.gfx.container();
        if let Some(b) = &self.panes.list_box {
            self.panes.list = [self.gfx.surface_in(b), self.gfx.surface_in(b)];
        }
        self.press_surface = self.gfx.surface(2, 2);
        // Favorite button: ONE fixed-region glass surface (build
        // 19); star and page live in the same layer, no overlay.
        self.fav_box = self.gfx.container();
        if let Some(b) = &self.fav_box {
            self.fav_surface = self.gfx.surface_in(b);
        }
        self.fav_entry_surface = self.gfx.surface(2, 2);
        self.fav_panel_surface = self.gfx.surface(2, 2);
        // Selected-row glass marker above list/panel, below panels
        // and hover (build 16).
        self.sel_surface = self.gfx.surface(2, 2);
        self.sel_cur = None;
        self.sel_layer = None;
        self.search_surface = self.gfx.surface(2, 2);
        self.panes.search_box = self.gfx.container();
        if let Some(b) = &self.panes.search_box {
            self.panes.search = [self.gfx.surface_in(b), self.gfx.surface_in(b)];
        }
        self.settings_surface = self.gfx.surface(2, 2);
        self.panes.settings_box = self.gfx.container();
        if let Some(b) = &self.panes.settings_box {
            self.panes.settings = [self.gfx.surface_in(b), self.gfx.surface_in(b)];
        }
        self.search_header_surface = self.gfx.surface(2, 2);
        self.settings_header_surface = self.gfx.surface(2, 2);
        self.thumb_surface = self.gfx.surface(2, 2);
        self.menu_surface = self.gfx.surface(2, 2);
        self.toast_surface = self.gfx.surface(2, 2);
        self.hover_surface = self.gfx.surface(2, 2);
        self.hover_to = None;
        self.hover_id = None;
        self.hover_cur = None;
        self.hover_alpha = 0.0;
        self.hover_layer = None;
        self.dirty_fav = true;
        self.dirty_fav_entry = true;
        self.fav_sync();
    }

    pub fn save_all(&mut self) {
        self.save_line_pos();
        unsafe {
            let mut r = RECT::default();
            let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32;
            if style & WS_MINIMIZE.0 == 0 && GetWindowRect(self.hwnd, &mut r).is_ok() {
                self.settings.maximized = style & WS_MAXIMIZE.0 != 0;
                if !self.settings.maximized {
                    self.settings.win_rect = Some(WinRect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top });
                }
            }
        }
        if !self.folder.as_os_str().is_empty() {
            self.settings.last_folder = self.folder.display().to_string();
        }
        if !self.current_path.as_os_str().is_empty() {
            self.settings.last_file = self.current_path.display().to_string();
        }
        self.settings.search_texts = self.fields.iter().map(|f| f.text()).collect();
        self.settings.search_enabled = self.search_enabled.clone();
        self.settings.save(&self.paths);
    }

    fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        self.end_press();
        self.end_nav();
        self.end_scroll();
        (self.width, self.height) = (w as f32, h as f32);
        self.menu = None;
        if let Some(s) = &self.menu_surface {
            self.gfx.place(s, 0.0, 0.0, 0.0);
        }
        self.layers = None;
        self.list_target = self.list_target.clamp(0.0, self.list_max());
        self.list_scroll = self.list_target;
        self.fav_scroll = self.fav_scroll.clamp(0.0, self.fav_max_scroll());
        // A resize/restore during show/hide (or a star transition)
        // cancels it: the button is placed statically at the new
        // geometry instead of being stranded by the lock.
        self.fav_anim_until = None;
        self.fav_pending = None;
        self.fav_anim = None;
        self.fav_bubble_r = 0.0;
        self.fav_star_key = (0, 0);
        self.dirty_fav = true;
        self.invalidate();
    }

    fn hit_test(&self, x: f32, y: f32) -> Id {
        if let Some(m) = self.menu.as_ref().filter(|m| m.motion.opening()) {
            if !m.rect.contains(x, y) {
                return Id::Nothing;
            }
            let i = ((y - m.rect.y - self.s(8.0)) / self.s(32.0)).floor();
            return if i >= 0.0 && (i as usize) < self.menu_items(m.kind).len() { Id::MenuItem(i as usize) } else { Id::Panel };
        }
        for (open, panel) in [(self.settings_open, true), (self.search_open, false)] {
            if !open {
                continue;
            }
            let p = if panel { self.settings_panel() } else { self.search_panel() };
            if p.rect.contains(x, y) {
                let (lx, ly) = (x - p.rect.x, y - p.rect.y);
                return p
                    .widgets
                    .iter()
                    .find(|w| {
                        // Scrolled-away widgets are not clickable.
                        let in_body = w.r.y + w.r.h > p.body.y;
                        w.id != Id::Nothing && w.r.contains(lx, ly) && (!in_body || p.body.contains(lx, ly))
                    })
                    .map_or(Id::Panel, |w| w.id);
            }
        }
        if self.fav_visible && self.fav_rect().contains(x, y) {
            return Id::FavButton;
        }
        if self.fav_open() {
            // Sidebar page: the fixed entry at its bottom closes it.
            // Button page: the page wins where it overlaps, the
            // sidebar entry stays live everywhere else (build 20).
            if self.sidebar_fav() {
                if let Some(e) = self.fav_entry_rect() {
                    if e.contains(x, y) {
                        return Id::FavEntry;
                    }
                }
            }
            let list = self.fav_list_rect();
            if list.contains(x, y) {
                let i = ((y - list.y + self.fav_scroll) / self.s(ROW_H)).floor();
                return if i >= 0.0 && (i as usize) < self.favorites.count() { Id::FavRow(i as usize) } else { Id::Panel };
            }
            let target = self.fav_panel.as_ref().map(|p| p.target);
            if target.is_some_and(|t| t.contains(x, y)) {
                return Id::Panel;
            }
            if self.button_fav() && self.fav_entry > 0.5 {
                if let Some(e) = self.fav_entry_rect() {
                    if e.contains(x, y) {
                        return Id::FavEntry;
                    }
                }
            }
        } else if self.fav_entry > 0.5 {
            if let Some(e) = self.fav_entry_rect() {
                if e.contains(x, y) {
                    return Id::FavEntry;
                }
            }
        }
        let m = self.main_layout();
        if let Some(w) = m.widgets.iter().find(|w| w.id != Id::Nothing && w.r.contains(x, y)) {
            return w.id;
        }
        if m.splitter.is_some_and(|r| r.contains(x, y)) {
            return Id::Splitter;
        }
        if m.sidebar.is_some() && m.list.contains(x, y) {
            if x > m.list.x + m.list.w - self.s(8.0) && self.list_max() > 0.0 {
                return Id::ListScrollbar;
            }
            let i = ((y - m.list.y + self.list_scroll) / self.s(ROW_H)).floor() as usize;
            return if i < self.entries.len() { Id::FileRow(i) } else { Id::Nothing };
        }
        if m.view.contains(x, y) {
            return if x > m.view.x + m.view.w - self.s(14.0) { Id::Scrollbar } else { Id::Card };
        }
        Id::Nothing
    }

    fn set_font(&mut self, v: f32) {
        let v = v.round().clamp(10.0, 96.0);
        if v != self.settings.font_size {
            self.settings.font_size = v;
            self.rebuild_rows();
            self.invalidate();
            self.schedule_save();
        }
    }

    fn set_spacing(&mut self, v: f32) {
        let line = self.top_line();
        self.settings.line_spacing = ((v * 10.0).round() / 10.0).clamp(1.0, 3.0);
        self.scroll_to_line(line, false, true);
        self.invalidate();
        self.schedule_save();
    }

    fn click(&mut self, id: Id) -> Option<Action> {
        match id {
            Id::OpenFolder => return Some(Action::PickFolder),
            Id::Min => return Some(Action::Minimize),
            Id::Max => return Some(Action::ToggleMax),
            Id::Close => return Some(Action::Close),
            Id::Parent => {
                if let Some(p) = self.folder.parent().map(Path::to_path_buf) {
                    self.load_folder(p, None);
                }
            }
            Id::FontMinus => self.set_font(self.settings.font_size - 1.0),
            Id::FontPlus => self.set_font(self.settings.font_size + 1.0),
            Id::SpaceMinus => self.set_spacing(self.settings.line_spacing - 0.1),
            Id::SpacePlus => self.set_spacing(self.settings.line_spacing + 0.1),
            Id::Reflow => {
                self.save_line_pos();
                let chars = self.doc.prefix.get(self.top_line()).copied();
                self.settings.reflow = !self.settings.reflow;
                self.doc_path = PathBuf::new();
                if let Some(i) = self.current_index {
                    self.open_file(i, Want { line: None, center: false, chars });
                }
                if self.search_open || self.search_collapsed {
                    self.run_search();
                }
                self.invalidate();
            }
            Id::Sidebar => {
                if self.width < self.s(780.0) {
                    self.narrow_sidebar = !self.narrow_sidebar;
                } else {
                    self.sidebar_visible = !self.sidebar_visible;
                }
                self.invalidate();
            }
            Id::EncodingMenu | Id::SortMenu | Id::ThemeMenu => {
                let kind = match id {
                    Id::EncodingMenu => MenuKind::Encoding,
                    Id::SortMenu => MenuKind::Sort,
                    _ => MenuKind::Theme,
                };
                self.hover = Id::Nothing;
                self.open_menu(kind, id);
            }
            Id::SearchToggle => {
                if self.search_open {
                    self.collapse_search();
                } else {
                    self.open_search();
                }
                self.invalidate();
            }
            Id::SearchCollapse => {
                self.collapse_search();
                self.invalidate();
            }
            Id::SearchClose => {
                self.close_search();
                self.invalidate();
            }
            Id::SettingsToggle => {
                if self.settings_open {
                    self.close_settings();
                } else {
                    self.open_settings();
                }
                self.invalidate();
            }
            Id::FileRow(i) => {
                if let Some(e) = self.entries.get(i) {
                    let (dir, path) = (e.is_dir, e.path.clone());
                    if dir {
                        self.load_folder(path, None);
                    } else if let Some(f) = self.files.iter().position(|&ei| ei == i) {
                        self.open_file(f, Want::default());
                        if self.search_open && !self.settings.search_all_files {
                            self.cancel_search(); // re-run when the file arrives
                        }
                    }
                }
            }
            Id::FieldMinus | Id::FieldPlus => {
                let n = self.settings.search_fields;
                self.settings.search_fields = if id == Id::FieldPlus { (n + 1).min(20) } else { n.saturating_sub(1).max(1) };
                self.focus = self.focus.filter(|&f| f < self.settings.search_fields);
                self.run_search();
                self.schedule_save();
            }
            Id::Field(i) => {
                // Build 23: a shielded (disabled) field does not
                // take focus at all.
                if self.search_enabled[i] {
                    self.focus = Some(i);
                    self.composing.clear();
                    self.fields[i].sync_from_all();
                    self.fields[i].reset_blink();
                    self.arm_caret_timer();
                    self.dirty_search = true;
                }
            }
            Id::FieldToggle(i) => {
                self.search_enabled[i] = !self.search_enabled[i];
                if !self.search_enabled[i] && self.focus == Some(i) {
                    self.focus = None;
                    self.composing.clear();
                }
                self.run_search();
                self.schedule_save();
            }
            Id::Scope => {
                self.settings.search_all_files = !self.settings.search_all_files;
                self.run_search();
                self.schedule_save();
            }
            Id::Prev => self.go_match(false),
            Id::Next => self.go_match(true),
            Id::Theme(i) => self.set_theme(i),
            Id::AnimToggle => {
                self.settings.anim.enabled = !self.settings.anim.enabled;
                self.dirty_settings = true;
                self.schedule_save();
            }
            Id::PinDotToggle => {
                self.settings.fav_pin_dot = !self.settings.fav_pin_dot;
                self.dirty_settings = true;
                self.dirty_fav = true;
                self.schedule_save();
            }
            Id::PerfToggle => {
                self.settings.performance_mode = !self.settings.performance_mode;
                // render() sees the mode mismatch and rebuilds the
                // backdrop layers at the new sampling resolution.
                self.invalidate();
                self.schedule_save();
            }
            Id::MorphToggle => {
                self.settings.anim.morph_menu = !self.settings.anim.morph_menu;
                self.dirty_settings = true;
                self.schedule_save();
            }
            Id::Threads => {
                self.settings.search_threads = match self.settings.search_threads {
                    0 => 1,
                    1 => 2,
                    2 => 4,
                    4 => 8,
                    _ => 0,
                };
                self.dirty_settings = true;
                self.schedule_save();
            }
            Id::ResetLook => self.reset_look(),
            Id::FavEntry => {
                if self.sidebar_fav() {
                    self.close_favorites();
                } else {
                    if self.button_fav() {
                        // Entry clicked while the button page floats:
                        // drop it at once, sidebar page takes over.
                        self.fav_state = FavState::Closed;
                        self.drop_fav_panel();
                    }
                    self.open_favorites();
                }
            }
            Id::FavRow(i) => {
                if let Some(path) = self.favorites.list().get(i).cloned() {
                    if let Some(parent) = path.parent().map(Path::to_path_buf) {
                        if parent == self.folder {
                            if let Some(f) = self.paths_list.iter().position(|p| *p == path) {
                                self.open_file(f, Want::default());
                            }
                        } else {
                            self.load_folder(parent, Some(path));
                        }
                    }
                    self.dirty_fav_panel = self.fav_panel.is_some();
                }
            }
            Id::PickBackground => return Some(Action::PickImage),
            Id::ClearBackground => self.clear_background(),
            _ => {}
        }
        None
    }

    pub(crate) fn mouse_down(&mut self, x: f32, y: f32) -> Option<Action> {
        self.mouse = (x, y);
        if self.nav_running() {
            self.end_nav();
        }
        if self.autoscroll.take().is_some() {
            self.redraw();
            return None;
        }
        let id = self.hit_test(x, y);
        if let Some(menu) = self.menu.as_ref().filter(|m| m.motion.opening()) {
            let kind = menu.kind;
            self.close_menu();
            if let Id::MenuItem(i) = id {
                // Label/colours/checks refresh through the dirty
                // channel in the render right after this handler.
                self.menu_pick(kind, i);
                self.dirty_menu = self.menu.is_some();
            }
            return None;
        }
        // Build 21: with the button page open, clicking the
        // button's own spot closes the page like blank space;
        // it must not toggle the favorite. hit_test already
        // gives the button spot priority over the page rect.
        if self.button_fav()
            && (id == Id::FavButton
                || !self.fav_panel.as_ref().is_some_and(|p| p.target.contains(x, y)))
        {
            self.close_favorites();
            return None;
        }
        if id == Id::FavButton {
            // Click stays live during star/pin animation (retarget);
            // drag movement is locked in drag_to instead.
            let r = self.fav_rect();
            self.fav_hover = true;
            self.fav_wake = true;
            self.dirty_fav = true;
            self.drag = Drag::FavButton(x - r.x, y - r.y, false);
            self.fav_last_active = Instant::now();
            unsafe {
                SetCapture(self.hwnd);
            }
            return None;
        }
        if self.search_open && id == Id::Panel {
            let p = self.search_panel();
            if y < p.rect.y + p.body.y {
                self.drag = Drag::SearchPanel(x - p.rect.x, y - p.rect.y);
                unsafe {
                    SetCapture(self.hwnd);
                }
                return None;
            }
        }
        if self.settings_open && !self.settings_panel().rect.contains(x, y) && id != Id::SettingsToggle && id != Id::Close {
            self.close_settings();
            return None;
        }
        if let Id::Field(i) = id {
            if self.search_enabled[i] {
                self.field_mouse_down(i, x, y);
            }
            return None;
        }
        // Plain buttons act on release, after the press animation.
        let button = self.main_layout().widgets.iter().any(|w| w.id == id && w.r.contains(x, y))
            && !(self.settings_open && self.settings_panel().rect.contains(x, y))
            && !(self.search_open && self.search_panel().rect.contains(x, y));
        if button {
            self.end_scroll();
            self.start_press(id);
            unsafe {
                SetCapture(self.hwnd);
            }
            return None;
        }
        self.end_scroll();
        match id {
            Id::Splitter => self.drag = Drag::Splitter,
            Id::Scrollbar => self.drag = Drag::Scrollbar,
            Id::ListScrollbar => self.drag = Drag::ListScrollbar,
            Id::Slider(i) => self.drag = Drag::Slider(i),
            Id::Card => {
                // Left-click on the reading blank closes search,
                // keeping terms and hits (same as collapse).
                if self.search_open {
                    self.collapse_search();
                    return None;
                }
                if self.focus.take().is_some() {
                    self.composing.clear();
                    self.dirty_search = true;
                }
                return None;
            }
            Id::Nothing => {
                let t = self.main_layout().toolbar;
                return (t.contains(x, y) || y < self.s(14.0)).then_some(Action::DragWindow);
            }
            id => return self.click(id),
        }
        unsafe {
            SetCapture(self.hwnd);
        }
        self.drag_to(x, y);
        None
    }

    pub(crate) fn mouse_up(&mut self) -> Option<Action> {
        for f in self.fields.iter_mut() {
            f.selecting = false;
        }
        if let Drag::FavButton(_, _, moved) = self.drag {
            self.drag = Drag::None;
            self.fav_hover = self.fav_rect().contains(self.mouse.0, self.mouse.1);
            self.fav_last_active = Instant::now();
            if moved {
                self.schedule_save();
            } else if self.fav_rect().contains(self.mouse.0, self.mouse.1) {
                self.toggle_favorite();
            }
            self.dirty_fav = true;
            self.redraw();
            return None;
        }
        if self.drag != Drag::None {
            self.drag = Drag::None;
            self.schedule_save();
            self.invalidate();
        }
        let id = self.press.as_ref().filter(|p| !p.released).map(|p| p.id)?;
        if self.hit_test(self.mouse.0, self.mouse.1) != id {
            self.release_press(); // dragged off: cancel
            return None;
        }
        // Menus take the button over themselves; others bounce back.
        if matches!(id, Id::EncodingMenu | Id::SortMenu | Id::ThemeMenu | Id::Min | Id::Max | Id::Close | Id::OpenFolder) {
            self.end_press();
            self.click(id)
        } else {
            let action = self.click(id);
            self.release_press();
            action
        }
    }

    fn cursor(&self) {
        let cursor = match self.hover {
            Id::Splitter => IDC_SIZEWE,
            Id::Field(_) => IDC_IBEAM,
            Id::Nothing | Id::Card | Id::Panel => IDC_ARROW,
            _ => IDC_HAND,
        };
        unsafe {
            if let Ok(c) = LoadCursorW(None, cursor) {
                SetCursor(Some(c));
            }
        }
    }

    fn drag_to(&mut self, x: f32, y: f32) {
        let m = self.main_layout();
        match self.drag {
            Drag::Splitter => {
                self.settings.side_w = ((x - self.s(12.0)) / self.scale).clamp(210.0, 700.0);
                self.invalidate();
            }
            Drag::Scrollbar => {
                let frac = ((y - m.view.y) / m.view.h.max(1.0)).clamp(0.0, 1.0);
                self.scroll_y = frac * self.max_scroll();
                self.scroll_target = self.scroll_y;
                self.redraw();
            }
            Drag::ListScrollbar => {
                let frac = ((y - m.list.y) / m.list.h.max(1.0)).clamp(0.0, 1.0);
                self.list_scroll = frac * self.list_max();
                self.list_target = self.list_scroll;
                self.redraw();
            }
            Drag::Slider(i) => {
                let p = self.settings_panel();
                if let Some(w) = p.widgets.iter().find(|w| w.id == Id::Slider(i)) {
                    let track = draw::slider_track(w.r);
                    self.set_slider(i, (x - p.rect.x - track.x) / track.w);
                }
            }
            Drag::FavButton(dx, dy, moved0) => {
                if self.fav_locked() {
                    return; // drag locked during animation; click still counts
                }
                let r = self.fav_rect();
                let (nx, ny) = (x - dx, y - dy);
                let moved = moved0 || (nx - r.x).abs() > self.s(4.0) || (ny - r.y).abs() > self.s(4.0);
                self.drag = Drag::FavButton(dx, dy, moved);
                if moved {
                    self.settings.fav_x = nx / self.scale;
                    self.settings.fav_y = ny / self.scale;
                    self.fav_last_active = Instant::now();
                    self.dirty_fav = true;
                    self.redraw();
                }
            }
            Drag::SearchPanel(dx, dy) => {
                self.settings.search_x = (x - dx) / self.scale;
                self.settings.search_y = (y - dy) / self.scale;
                self.dirty_search = true;
                self.redraw();
            }
            Drag::None => {}
        }
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        if let Some(i) = self.focus.filter(|&i| self.fields[i].selecting) {
            let pos = self.field_pos_at(i, x);
            self.fields[i].move_to(pos, true);
            self.dirty_search = true;
            self.redraw();
            return;
        }
        if self.drag != Drag::None {
            self.drag_to(x, y);
            return;
        }
        if let Some(a) = &mut self.autoscroll {
            a.cy = y;
            if (y - a.y).abs() > 6.0 * self.scale {
                a.moved = true;
            }
        }
        // Wake sense zone (button + 24pt, independent of visibility)
        // only drives show/hide; the highlight follows the button
        // body alone, and either change redraws the button layer.
        let zone = self.fav_rect();
        let pad = self.s(24.0);
        let wake = x >= zone.x - pad && x <= zone.x + zone.w + pad && y >= zone.y - pad && y <= zone.y + zone.h + pad;
        let hover = zone.contains(x, y);
        if hover != self.fav_hover {
            self.fav_hover = hover;
            self.dirty_fav = true;
            // Leaving the body starts the hide delay now; the padded
            // zone around it no longer holds the button (build 9).
            self.fav_last_active = Instant::now();
            self.fav_sync();
        } else if hover {
            self.fav_last_active = Instant::now();
        }
        if wake != self.fav_wake {
            self.fav_wake = wake;
            if !wake {
                self.fav_wake_spent = false;
            }
            if wake && !self.fav_visible {
                self.fav_last_active = Instant::now();
                self.fav_sync();
            }
        }
        if (self.fav_entry_target() - self.fav_entry).abs() > 0.003 {
            self.sync_ticker();
        }
        let id = self.hit_test(x, y);
        if id != self.hover {
            self.hover = id;
            self.dirty_fav_entry = true;
            if self.fav_panel.is_some() {
                self.dirty_fav_panel = true;
            }
            if self.menu.is_some() {
                self.dirty_menu = true;
            } else if self.settings_open {
                self.dirty_settings = true;
                self.redraw();
            } else {
                self.dirty_search = self.search_open;
                self.redraw();
            }
        }
        self.cursor();
    }

    fn wheel(&mut self, x: f32, y: f32, delta: f32, ctrl: bool) {
        let notches = delta / 120.0;
        let lines = self.settings.anim.scroll_lines;
        let step = notches * self.s(60.0) * (lines / 3.0);
        if self.fav_visible && self.fav_rect().contains(x, y) {
            self.fav_resize(notches);
        } else if self.settings_open && self.settings_panel().rect.contains(x, y) {
            let p = self.settings_panel();
            let body = crate::glass::spring::Rect::new(p.rect.x + p.body.x, p.rect.y + p.body.y, p.body.w, p.body.h);
            if !body.contains(x, y) || !self.wheel_native(motion::Pane::Settings, -step) {
                self.settings_scroll = (self.settings_scroll - step).clamp(0.0, p.max_scroll);
                self.dirty_settings = true;
            }
        } else if self.search_open && self.search_panel().rect.contains(x, y) {
            let p = self.search_panel();
            let body = crate::glass::spring::Rect::new(p.rect.x + p.body.x, p.rect.y + p.body.y, p.body.w, p.body.h);
            if !body.contains(x, y) || !self.wheel_native(motion::Pane::Search, -step) {
                self.search_scroll = (self.search_scroll - step).clamp(0.0, p.max_scroll);
                self.dirty_search = true;
            }
        } else if self.fav_open() && self.fav_panel.as_ref().is_some_and(|p| p.target.contains(x, y)) {
            self.fav_scroll = (self.fav_scroll - step).clamp(0.0, self.fav_max_scroll());
            self.dirty_fav_panel = self.fav_panel.is_some();
        } else if ctrl {
            self.set_font(self.settings.font_size + notches.signum());
        } else if self.main_layout().sidebar.is_some_and(|r| r.contains(x, y)) {
            let delta = -notches * self.s(ROW_H) * lines;
            if !self.wheel_native(motion::Pane::List, delta) {
                self.list_target = (self.list_target + delta).clamp(0.0, self.list_max());
                if !self.settings.anim.enabled {
                    self.list_scroll = self.list_target;
                }
                self.redraw();
            }
        } else {
            let delta = -notches * self.row_h() * lines;
            if !self.wheel_native(motion::Pane::Page, delta) {
                self.scroll_by(delta);
            }
        }
    }

    fn key(&mut self, vk: u16, ctrl: bool, shift: bool) {
        self.end_scroll();
        let v = VIRTUAL_KEY(vk);
        if ctrl && v == VK_F {
            if self.search_open {
                self.focus = Some(0);
                self.dirty_search = true;
            } else {
                self.open_search();
                self.invalidate();
            }
            return;
        }
        if v == VK_ESCAPE {
            if self.menu.is_some() {
                self.close_menu();
            } else if self.settings_open {
                self.close_settings();
            } else if self.search_open {
                self.collapse_search();
            } else if self.fav_open() {
                self.close_favorites();
            } else {
                self.autoscroll = None;
            }
            self.invalidate();
            return;
        }
        if v == VK_RETURN {
            self.step_file(if shift { -1 } else { 1 });
            return;
        }
        if let Some(i) = self.focus.filter(|&i| self.search_open && self.search_enabled[i]) {
            let n = self.settings.search_fields;
            let mut edited = false;
            self.fields[i].sync_from_all();
            match v {
                VK_LEFT => self.fields[i].move_left(shift, ctrl),
                VK_RIGHT => self.fields[i].move_right(shift, ctrl),
                VK_HOME => self.fields[i].move_to(0, shift),
                VK_END => self.fields[i].move_to(usize::MAX, shift),
                VK_DELETE if ctrl => {
                    self.fields[i].delete_word_fwd();
                    edited = true;
                }
                VK_DELETE => {
                    self.fields[i].delete();
                    edited = true;
                }
                VK_BACK if ctrl => {
                    self.fields[i].delete_word_back();
                    edited = true;
                }
                VK_TAB => {
                    // Skip shielded fields.
                    let step = if shift { n - 1 } else { 1 };
                    let mut next = i;
                    for _ in 0..n {
                        next = (next + step) % n;
                        if self.search_enabled[next] {
                            break;
                        }
                    }
                    self.focus = Some(next);
                    self.composing.clear();
                    self.fields[next].reset_blink();
                }
                VK_A if ctrl => self.fields[i].select_all(),
                VK_C if ctrl => {
                    let t = self.fields[i].selected_text();
                    if !t.is_empty() {
                        set_clipboard(self.hwnd, &t);
                    }
                }
                VK_X if ctrl => {
                    let t = self.fields[i].selected_text();
                    if !t.is_empty() {
                        set_clipboard(self.hwnd, &t);
                        self.fields[i].delete();
                        edited = true;
                    }
                }
                VK_V if ctrl => {
                    if let Some(t) = get_clipboard(self.hwnd) {
                        self.fields[i].insert(&t);
                        edited = true;
                    }
                }
                VK_Z if ctrl && shift => edited = self.fields[i].redo(),
                VK_Z if ctrl => edited = self.fields[i].undo(),
                VK_Y if ctrl => edited = self.fields[i].redo(),
                _ => {}
            }
            self.arm_caret_timer();
            self.dirty_search = true;
            if edited {
                self.edited();
            }
            return;
        }
        match v {
            VK_LEFT => self.go_match(false),
            VK_RIGHT => self.go_match(true),
            VK_UP => self.scroll_by(-self.row_h() * 2.0),
            VK_DOWN => self.scroll_by(self.row_h() * 2.0),
            VK_PRIOR => self.scroll_by(-self.view_h() * 0.9),
            VK_NEXT | VK_SPACE => self.scroll_by(self.view_h() * 0.9),
            VK_HOME => self.scroll_by(-f32::MAX),
            VK_END => self.scroll_by(f32::MAX),
            _ => {}
        }
    }

    fn edited(&mut self) {
        self.dirty_search = true;
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_SEARCH, 300, None);
        }
    }

    fn char_input(&mut self, unit: u16) {
        let Some(i) = self.focus.filter(|&i| self.search_open && self.search_enabled[i]) else { return };
        self.fields[i].sync_from_all();
        if (0xD800..0xDC00).contains(&unit) {
            self.surrogate = unit;
            return;
        }
        let units = if (0xDC00..0xE000).contains(&unit) { vec![std::mem::take(&mut self.surrogate), unit] } else { vec![unit] };
        match unit {
            8 => self.fields[i].backspace(),
            0..=31 | 127 => return,
            _ => self.fields[i].insert(&String::from_utf16_lossy(&units)),
        }
        self.edited();
    }

    fn arm_caret_timer(&mut self) {
        if self.focus.is_some() && self.search_open {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_CARET, 530, None);
            }
        }
    }

    /// Char index nearest to window x inside field i, by glyph
    /// widths, honouring the horizontal scroll draw_field set.
    fn field_pos_at(&self, i: usize, x: f32) -> usize {
        let p = self.search_panel();
        let Some(w) = p.widgets.iter().find(|w| w.id == Id::Field(i)) else {
            return self.fields[i].caret;
        };
        let f = &self.fields[i];
        let local = x - (p.rect.x + w.r.x + self.s(8.0)) + f.scroll.get();
        if local <= 0.0 {
            return 0;
        }
        let mut acc = 0.0f32;
        for (idx, c) in f.chars.iter().enumerate() {
            let cw = self.gfx.text_width(&c.to_string(), gfx::Style::Ui);
            if local < acc + cw / 2.0 {
                return idx;
            }
            acc += cw;
        }
        f.chars.len()
    }

    fn field_mouse_down(&mut self, i: usize, x: f32, _y: f32) {
        self.focus = Some(i);
        self.composing.clear();
        self.fields[i].sync_from_all();
        let pos = self.field_pos_at(i, x);
        let now = Instant::now();
        let near = self.s(6.0);
        let f = &mut self.fields[i];
        let again = f.last_click.is_some_and(|(t, lx)| {
            now.duration_since(t).as_millis() < 400 && (x - lx).abs() < near
        });
        f.click_count = if again { f.click_count % 3 + 1 } else { 1 };
        f.last_click = Some((now, x));
        match f.click_count {
            2 => {
                let (lo, hi) = f.word_range_at(pos);
                f.anchor = lo;
                f.caret = hi;
            }
            3 => f.select_all(),
            _ => {
                f.move_to(pos, false);
                f.selecting = true;
            }
        }
        f.reset_blink();
        self.arm_caret_timer();
        self.dirty_search = true;
        unsafe {
            SetCapture(self.hwnd);
        }
    }

    /// Build 24: with a Chinese IME on, Space and letters typed over
    /// the reading page were swallowed into a composition nobody
    /// could see. Keep the input context only while a field is focused.
    pub(crate) fn sync_ime(&mut self) {
        let want = self.search_open && self.focus.is_some_and(|i| self.search_enabled[i]);
        if want == self.ime_on {
            return;
        }
        self.ime_on = want;
        unsafe {
            if want {
                let _ = ImmAssociateContextEx(self.hwnd, HIMC::default(), IACE_DEFAULT);
                self.place_ime();
            } else {
                let himc = ImmGetContext(self.hwnd);
                if !himc.is_invalid() {
                    let _ = ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
                    let _ = ImmReleaseContext(self.hwnd, himc);
                }
                let _ = ImmAssociateContext(self.hwnd, HIMC::default());
                self.composing.clear();
            }
        }
    }

    /// Put the IME candidate window at the caret.
    fn place_ime(&self) {
        let Some(i) = self.focus.filter(|_| self.search_open) else { return };
        let p = self.search_panel();
        let Some(w) = p.widgets.iter().find(|w| w.id == Id::Field(i)) else { return };
        let f = &self.fields[i];
        let at = if self.composing.is_empty() { f.caret.min(f.chars.len()) } else { f.selection().0 };
        let before: String = f.chars[..at].iter().collect();
        let x = (self.gfx.text_width(&before, gfx::Style::Ui) - f.scroll.get() + self.s(8.0))
            .clamp(self.s(8.0), (w.r.w - self.s(8.0)).max(self.s(8.0)));
        let pt = POINT { x: (p.rect.x + w.r.x + x) as i32, y: (p.rect.y + w.r.y + w.r.h) as i32 };
        unsafe {
            let himc = ImmGetContext(self.hwnd);
            let form = COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: pt, rcArea: RECT::default() };
            let _ = ImmSetCompositionWindow(himc, &form);
            let cand = CANDIDATEFORM { dwIndex: 0, dwStyle: CFS_CANDIDATEPOS, ptCurrentPos: pt, rcArea: RECT::default() };
            let _ = ImmSetCandidateWindow(himc, &cand);
            let _ = ImmReleaseContext(self.hwnd, himc);
        }
    }

    fn on_timer(&mut self, id: usize) {
        let kill = |h| unsafe {
            let _ = KillTimer(Some(h), id);
        };
        match id {
            TIMER_SAVE => {
                kill(self.hwnd);
                self.save_all();
            }
            TIMER_SEARCH => {
                kill(self.hwnd);
                if self.search_open {
                    self.run_search();
                    self.schedule_save();
                }
            }
            TIMER_PROGRESS => {
                if self.job.is_none() && self.folder_loading.is_none() {
                    kill(self.hwnd);
                }
                self.collect_hits();
                if self.folder_loading.is_some() || !self.search_open {
                    self.redraw();
                } else {
                    // Only the panel changes: leave the page alone.
                    self.dirty_search = true;
                }
            }
            motion::TIMER_PRESS => self.end_press(),
            motion::TIMER_NAV => self.end_nav(),
            motion::TIMER_SCROLL => self.end_scroll(),
            motion::TIMER_FAV => self.on_fav_timer(),
            TIMER_CARET => {
                if self.focus.is_some() && self.search_open {
                    self.dirty_search = true;
                } else {
                    kill(self.hwnd);
                }
            }
            TIMER_TOAST => {
                kill(self.hwnd);
                self.toast = None;
            }
            _ => {}
        }
    }
}

fn get_clipboard(hwnd: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let text = GetClipboardData(CF_UNICODE).ok().and_then(|h| {
            let mem = HGLOBAL(h.0);
            let p = GlobalLock(mem) as *const u16;
            if p.is_null() {
                return None;
            }
            let max = GlobalSize(mem) / 2;
            let mut n = 0;
            while n < max && *p.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(mem);
            Some(s)
        });
        let _ = CloseClipboard();
        text
    }
}

fn set_clipboard(hwnd: HWND, s: &str) {
    let w = widez(s);
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
            let p = GlobalLock(mem) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                let _ = GlobalUnlock(mem);
                let _ = SetClipboardData(CF_UNICODE, Some(HANDLE(mem.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

fn pick_folder(hwnd: HWND, initial: &Path) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        // Keep the shell from adding the folder to "recent items".
        dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT).ok()?;
        if initial.is_dir() {
            let w = widez(&initial.display().to_string());
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(w.as_ptr()), None) {
                let _ = dialog.SetFolder(&item);
            }
        }
        dialog.Show(Some(hwnd)).ok()?;
        let item = dialog.GetResult().ok()?;
        let p: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

fn pick_image(hwnd: HWND) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog.SetOptions(options | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_DONTADDTORECENT).ok()?;
        let (name, spec) = (widez("图片"), widez("*.jpg;*.jpeg;*.png;*.bmp;*.webp;*.gif;*.tif;*.tiff"));
        dialog
            .SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }])
            .ok()?;
        dialog.Show(Some(hwnd)).ok()?;
        let p: PWSTR = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// Runs outside the app borrow: these calls pump or send messages.
fn act(hwnd: HWND, a: Action) {
    unsafe {
        match a {
            Action::Minimize => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            Action::ToggleMax => {
                let max = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_MAXIMIZE.0 != 0;
                let _ = ShowWindow(hwnd, if max { SW_RESTORE } else { SW_MAXIMIZE });
            }
            Action::Close => {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            Action::DragWindow => {
                let _ = ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
            }
            Action::PickImage => {
                if let Some(image) = pick_image(hwnd) {
                    with(|a| a.import_background(&image));
                }
            }
            Action::PickFolder => {
                let Some(cur) = with(|a| a.folder.clone()) else { return };
                if let Some(folder) = pick_folder(hwnd, &cur) {
                    with(|a| a.load_folder(folder, None));
                }
            }
        }
    }
}

fn frame_thickness(hwnd: HWND) -> (i32, i32) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        (GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + pad, GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + pad)
    }
}

fn nc_hit_test(hwnd: HWND, lp: LPARAM) -> LRESULT {
    unsafe {
        let mut r = RECT::default();
        if GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_MAXIMIZE.0 != 0 || GetWindowRect(hwnd, &mut r).is_err() {
            return LRESULT(HTCLIENT as isize);
        }
        let (x, y) = xy(lp);
        let (x, y) = (x as i32 - r.left, y as i32 - r.top);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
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

fn xy(lp: LPARAM) -> (f32, f32) {
    ((lp.0 & 0xffff) as i16 as f32, ((lp.0 >> 16) & 0xffff) as i16 as f32)
}

pub unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ctrl = || GetKeyState(VK_CONTROL.0 as i32) < 0;
    let shift = || GetKeyState(VK_SHIFT.0 as i32) < 0;
    match msg {
        WM_NCCALCSIZE if wp.0 != 0 => {
            // Borderless; when maximized keep inside the work area.
            if GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_MAXIMIZE.0 != 0 {
                let p = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
                let (fx, fy) = frame_thickness(hwnd);
                p.rgrc[0].left += fx;
                p.rgrc[0].top += fy;
                p.rgrc[0].right -= fx;
                p.rgrc[0].bottom -= fy;
            }
        }
        WM_NCHITTEST => return nc_hit_test(hwnd, lp),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            with(|a| a.redraw());
        }
        WM_SIZE => {
            with(|a| a.resize((lp.0 & 0xffff) as u32, ((lp.0 >> 16) & 0xffff) as u32));
        }
        WM_DPICHANGED => {
            with(|a| {
                a.scale = ((wp.0 & 0xffff) as f32 / 96.0).clamp(0.5, 4.0);
                a.gfx.set_scale(a.scale);
                a.layout_cache.get_mut().clear();
                a.fav_anim_until = None;
                a.fav_pending = None;
                a.fav_anim = None;
                a.fav_bubble_r = 0.0;
                a.fav_star_key = (0, 0);
                a.invalidate();
            });
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lp.0 as *mut MINMAXINFO);
            let s = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
            info.ptMinTrackSize = POINT { x: (640.0 * s) as i32, y: (440.0 * s) as i32 };
        }
        WM_TIMER => {
            with(|a| a.on_timer(wp.0));
        }
        WM_APP_MSG => {
            with(|a| a.on_worker_message());
        }
        WM_APP_TICK => {
            with(|a| a.tick());
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            with(|a| a.mouse_move(x, y));
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut t);
        }
        WM_MOUSELEAVE_ => {
            with(|a| {
                a.hover = Id::Nothing;
                a.fav_hover = false;
                a.fav_wake = false;
                a.fav_last_active = std::time::Instant::now();
                a.dirty_fav = true;
                a.dirty_fav_entry = true;
                a.dirty_fav_panel = a.fav_panel.is_some();
                a.dirty_menu = a.menu.is_some();
                a.fav_sync();
                a.sync_ticker();
                a.dirty_search = a.search_open;
                a.dirty_settings = a.settings_open;
                a.redraw();
            });
        }
        WM_RBUTTONDOWN => {
            let (x, y) = xy(lp);
            with(|a| {
                // Right-click the favorite button: neck-morph
                // favorites page out of the button; again (or
                // outside) closes it back into the button.
                if a.fav_visible && a.fav_rect().contains(x, y) {
                    if a.button_fav() {
                        a.close_favorites();
                    } else if !a.fav_open() {
                        a.open_favorites_button();
                    }
                    return;
                }
                if a.button_fav() && a.fav_panel.as_ref().is_some_and(|p| !p.target.contains(x, y)) {
                    a.close_favorites();
                    return;
                }
                let m = a.main_layout();
                let on_panel = (a.search_open && a.search_panel().rect.contains(x, y))
                    || (a.settings_open && a.settings_panel().rect.contains(x, y));
                if m.view.contains(x, y) && !on_panel && a.menu.is_none() {
                    a.end_scroll();
                    a.open_search();
                }
            });
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy(lp);
            if let Some(Some(a)) = with(|a| a.mouse_down(x, y)) {
                act(hwnd, a);
            }
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = xy(lp);
            let toolbar = with(|a| a.main_layout().toolbar.contains(x, y) && a.hit_test(x, y) == Id::Nothing);
            if toolbar == Some(true) {
                act(hwnd, Action::ToggleMax);
            } else if let Some(Some(a)) = with(|a| a.mouse_down(x, y)) {
                act(hwnd, a);
            }
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lp);
            let action = with(|a| {
                a.mouse = (x, y);
                a.mouse_up()
            });
            let _ = ReleaseCapture();
            if let Some(Some(a)) = action {
                act(hwnd, a);
            }
        }
        // Without this the class arrow is restored on every mouse move and
        // fights with our hand cursor (visible flicker).
        WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
            if with(|a| a.cursor()).is_none() {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            return LRESULT(1);
        }
        WM_MBUTTONDOWN => {
            let (x, y) = xy(lp);
            with(|a| {
                if a.fav_visible && a.fav_rect().contains(x, y) {
                    a.toggle_fav_pin();
                    return;
                }
                a.end_scroll();
                if a.autoscroll.take().is_none() && a.main_layout().view.contains(x, y) {
                    a.autoscroll = Some(Autoscroll { x, y, cy: y, sticky: false, press: Instant::now(), moved: false });
                    SetCapture(hwnd);
                }
                a.redraw();
            });
        }
        WM_MBUTTONUP => {
            with(|a| {
                if let Some(s) = &mut a.autoscroll {
                    if !s.sticky {
                        if s.press.elapsed().as_millis() < 300 && !s.moved {
                            s.sticky = true;
                        } else {
                            a.autoscroll = None;
                        }
                        a.redraw();
                    }
                }
            });
            let _ = ReleaseCapture();
        }
        WM_MOUSEWHEEL => {
            let mut delta = ((wp.0 >> 16) & 0xffff) as i16 as f32;
            // Coalesce queued wheel notches into one retarget.
            unsafe {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, Some(hwnd), WM_MOUSEWHEEL, WM_MOUSEWHEEL, PM_REMOVE).as_bool() {
                    delta += ((m.wParam.0 >> 16) & 0xffff) as i16 as f32;
                }
            }
            let (sx, sy) = xy(lp);
            let mut pt = POINT { x: sx as i32, y: sy as i32 };
            let _ = ScreenToClient(hwnd, &mut pt);
            let c = ctrl();
            with(|a| a.wheel(pt.x as f32, pt.y as f32, delta, c));
        }
        WM_KEYDOWN => {
            let (c, s) = (ctrl(), shift());
            with(|a| a.key(wp.0 as u16, c, s));
        }
        WM_CHAR => {
            with(|a| a.char_input(wp.0 as u16));
        }
        // We draw the composition string ourselves.
        WM_IME_SETCONTEXT => return DefWindowProcW(hwnd, msg, wp, LPARAM(lp.0 & !(0x8000_0000u32 as isize))),
        WM_IME_STARTCOMPOSITION => {
            with(|a| a.place_ime());
            return LRESULT(0);
        }
        WM_IME_COMPOSITION => {
            // Build 23: take over composition entirely. The old
            // path read GCS_COMPSTR then handed the message to
            // DefWindowProc with GCS_COMPSTR stripped; on the
            // user's machine the composition string never showed
            // while typing. Now: result string is inserted by us,
            // composition string is drawn by draw_field, and the
            // message never reaches DefWindowProc (which would
            // also emit WM_CHAR and double-insert).
            let himc = ImmGetContext(hwnd);
            let read = |what| -> String {
                let mut buf = [0u16; 256];
                let n = ImmGetCompositionStringW(himc, what, Some(buf.as_mut_ptr() as *mut _), 512);
                String::from_utf16_lossy(&buf[..(n.max(0) as usize / 2).min(256)])
            };
            let result = if lp.0 as u32 & GCS_RESULTSTR.0 != 0 { read(GCS_RESULTSTR) } else { String::new() };
            let comp = if lp.0 as u32 & GCS_COMPSTR.0 != 0 { read(GCS_COMPSTR) } else { String::new() };
            let cursor = ImmGetCompositionStringW(himc, GCS_CURSORPOS, None, 0).max(0) as usize & 0xffff;
            let _ = ImmReleaseContext(hwnd, himc);
            with(|a| {
                a.composing_cursor = cursor;
                if !result.is_empty() {
                    if let Some(i) = a.focus.filter(|&i| a.search_open && a.search_enabled[i]) {
                        a.fields[i].sync_from_all();
                        a.fields[i].insert(&result);
                        a.edited();
                    }
                }
                a.composing = comp;
                a.dirty_search = true;
                a.place_ime();
            });
            return LRESULT(0);
        }
        WM_IME_ENDCOMPOSITION => {
            with(|a| {
                a.composing.clear();
                a.dirty_search = true;
            });
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        // Shutdown / sign-out never sends WM_CLOSE.
        WM_ENDSESSION if wp.0 != 0 => {
            with(|a| a.save_all());
        }
        WM_CLOSE => {
            with(|a| a.save_all());
            let _ = DestroyWindow(hwnd);
        }
        WM_DESTROY => PostQuitMessage(0),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

fn load_local_fonts(paths: &PortablePaths) {
    let Ok(rd) = std::fs::read_dir(&paths.fonts) else { return };
    for p in rd.flatten().map(|e| e.path()) {
        let ext = p.extension().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ["ttf", "ttc", "otf"].contains(&ext.as_str()) {
            let w = widez(&p.display().to_string());
            unsafe {
                AddFontResourceExW(PCWSTR(w.as_ptr()), FR_PRIVATE, None);
            }
        }
    }
}

unsafe fn create_window(settings: &Settings) -> Result<HWND> {
    let instance: HINSTANCE = GetModuleHandleW(None)?.into();
    let class = widez("glasstxtreader_main");
    let wc = WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(wnd_proc),
        hInstance: instance,
        hIcon: LoadIconW(Some(instance), PCWSTR(1usize as *const u16)).unwrap_or_default(),
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        lpszClassName: PCWSTR(class.as_ptr()),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let (mut x, mut y, mut w, mut h) = (120, 80, 1280, 820);
    if let Some(r) = settings.win_rect.filter(|r| r.w >= 600 && r.h >= 400) {
        // Pull back onto the nearest monitor.
        let rect = RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h };
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() {
            let wa = info.rcWork;
            w = r.w.min(wa.right - wa.left);
            h = r.h.min(wa.bottom - wa.top);
            x = r.x.clamp(wa.left, (wa.right - w).max(wa.left));
            y = r.y.clamp(wa.top, (wa.bottom - h).max(wa.top));
        }
    }
    let title = widez(&format!("glasstxtreader build {}", super::BUILD));
    CreateWindowExW(
        WS_EX_NOREDIRECTIONBITMAP,
        PCWSTR(class.as_ptr()),
        PCWSTR(title.as_ptr()),
        WS_OVERLAPPEDWINDOW,
        x,
        y,
        w,
        h,
        None,
        None,
        Some(instance),
        None,
    )
}

pub fn run() -> i32 {
    let paths = PortablePaths::from_exe();
    paths.ensure_dirs();
    load_local_fonts(&paths);
    let settings = Settings::load(&paths);
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if args.first().is_some_and(|a| a.as_os_str() == "--shot") {
            return shot::run(paths, settings, &args[1..]);
        }
        let (mut folder, mut file) = (PathBuf::new(), None);
        match args.first() {
            Some(a) if a.is_dir() => folder = a.clone(),
            Some(a) if a.is_file() => {
                folder = a.parent().map(Path::to_path_buf).unwrap_or_default();
                file = Some(a.clone());
            }
            _ => {
                if Path::new(&settings.last_folder).is_dir() {
                    folder = PathBuf::from(&settings.last_folder);
                    file = (!settings.last_file.is_empty()).then(|| PathBuf::from(&settings.last_file));
                }
            }
        }
        let maximized = settings.maximized;
        let hwnd = match create_window(&settings) {
            Ok(h) => h,
            Err(e) => {
                paths.log(&format!("CreateWindowExW failed: {e}"));
                return 1;
            }
        };
        let scale = (GetDpiForWindow(hwnd).max(96) as f32 / 96.0).clamp(0.5, 4.0);
        let gfx = match Gfx::new(Some(hwnd), scale) {
            Ok(g) => g,
            Err(e) => {
                paths.log(&format!("graphics init failed: {e}"));
                return 1;
            }
        };
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let mut app = App::new(hwnd, paths, settings, gfx, client.right.max(2) as f32, client.bottom.max(2) as f32);
        app.create_surfaces();
        APP.with(|a| *a.borrow_mut() = Some(app));
        // Recompute the frame now that the window is fully set up.
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
        let _ = ShowWindow(hwnd, if maximized { SW_MAXIMIZE } else { SW_SHOW });
        if !folder.as_os_str().is_empty() {
            with(|a| a.load_folder(folder, file));
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        APP.with(|a| a.borrow_mut().take());
        msg.wParam.0 as i32
    }
}
