//! Motion that DWM runs for us: button press, folder push/pop and wheel
//! scrolling. The app renders each picture once; no per-frame redraw.

use super::gfx::{Surface, Style};
use super::{App, Id};
use crate::glass::renderer::Layer;
use crate::glass::spring::Rect;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::DirectComposition::IDCompositionVisual2;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

pub const TIMER_PRESS: usize = 5;
pub const TIMER_NAV: usize = 6;
pub const TIMER_SCROLL: usize = 7;
pub const TIMER_FAV: usize = 8;

#[derive(Clone, Copy, PartialEq)]
pub enum Pane {
    Page,
    List,
    Search,
    Settings,
}

/// One compositor-run favorite-button animation, consumed by draw_fav.
#[derive(Clone, Copy, PartialEq)]
pub enum FavMotion {
    Show,
    Hide,
    /// Star/pin bubble pulse; true = expanding (favorite/pin on).
    Pulse(bool),
}

/// Favorites list morphing out of the sidebar-bottom entry (neck).
pub struct FavPanel {
    pub motion: crate::glass::spring::Motion,
    pub region: Rect,
    pub target: Rect,
    pub pivot: Rect,
    pub content: Layer,
    pub icon: Layer,
}

pub struct NativeScroll {
    pane: Pane,
    from: f32,
    to: f32,
    start: std::time::Instant,
    speed: f32,
    /// Anything that changes the picture ends the hand-off.
    key: u64,
    /// Which surface of the pair is showing.
    front: usize,
}

pub struct Nav {
    back: bool,
    running: bool,
}

pub struct Press {
    pub id: Id,
    pub released: bool,
}

/// Clip containers and their swap chains.
#[derive(Default)]
pub struct Panes {
    pub page_box: Option<IDCompositionVisual2>,
    pub page: [Option<Surface>; 2],
    pub list_box: Option<IDCompositionVisual2>,
    pub list: [Option<Surface>; 2],
    pub search_box: Option<IDCompositionVisual2>,
    pub search: [Option<Surface>; 2],
    pub settings_box: Option<IDCompositionVisual2>,
    pub settings: [Option<Surface>; 2],
}

/// Imported wallpaper: (file name, decoded bitmap).
pub type Wallpaper = Option<(String, Option<ID2D1Bitmap1>)>;

impl App {
    fn native_ok(&self) -> bool {
        self.gfx.comp.is_some() && self.settings.anim.enabled
    }

    /// The widget a floating visual is currently standing in for.
    pub fn hidden(&self, id: Id) -> bool {
        id != Id::Nothing
            && (self.press.as_ref().is_some_and(|p| p.id == id) || self.menu.as_ref().is_some_and(|m| m.anchor_id == id))
    }

    // ------------------------------------------------------ press
    /// Button picture with a margin so the spring overshoot is not cut.
    fn press_layer(&self, id: Id) -> Option<(Layer, Rect)> {
        let m = 4.0;
        let w = self.main_layout().widgets.into_iter().find(|w| w.id == id)?;
        let out = Rect::new(w.r.x - m, w.r.y - m, w.r.w + m * 2.0, w.r.h + m * 2.0);
        let layer = self.gfx.gpu.layer(out.w as u32, out.h as u32).ok()?;
        let local = super::view::Widget { id: w.id, r: Rect::new(m, m, w.r.w, w.r.h), kind: w.kind };
        self.gfx.paint(&layer, || self.draw_widget(&local));
        Some((layer, out))
    }

    /// Redraw the floating copy (labels change on click).
    pub fn refresh_press(&mut self) {
        let Some(id) = self.press.as_ref().map(|p| p.id) else { return };
        match self.press_layer(id) {
            Some((layer, r)) => {
                if let Some(s) = &mut self.press_surface {
                    self.device_lost |= !self.gfx.present(s, &layer);
                    self.gfx.move_to(s, r.x, r.y);
                }
            }
            None => self.end_press(),
        }
    }

    pub fn start_press(&mut self, id: Id) {
        self.end_press();
        self.press = Some(Press { id, released: false });
        if !self.native_ok() {
            return;
        }
        let Some((layer, r)) = self.press_layer(id) else { return };
        if let Some(s) = &mut self.press_surface {
            self.device_lost |= !self.gfx.present(s, &layer);
            let _ = unsafe { DwmFlush() };
            self.gfx.place(s, r.x, r.y, 1.0);
            self.gfx.scale_to(s, 1.0, 0.86, 0.18, 0.9);
        }
        self.redraw();
    }

    /// Let go: bounce back to full size, then hand back to the main layer.
    pub fn release_press(&mut self) {
        let native = self.native_ok();
        let Some(p) = &mut self.press else { return };
        p.released = true;
        if let (true, Some(s)) = (native, &self.press_surface) {
            self.gfx.scale_to(s, 0.86, 1.0, 0.3, 0.5);
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_PRESS, 600, None);
            }
        } else {
            self.end_press();
        }
    }

    pub fn end_press(&mut self) {
        if self.press.take().is_none() {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_PRESS);
        }
        // Show the real button first, then drop the copy on top of it.
        self.redraw();
        self.render();
        if let Some(s) = &self.press_surface {
            let _ = unsafe { DwmFlush() };
            self.gfx.place(s, 0.0, 0.0, 0.0);
        }
    }

    // ------------------------------------------------------ list / page pictures
    fn list_layer(&self, list: Rect, scroll: f32, height: f32) -> Option<Layer> {
        let layer = self.gfx.gpu.layer(list.w as u32, height as u32).ok()?;
        self.gfx.paint(&layer, || self.draw_rows(Rect::new(0.0, 0.0, list.w, height), scroll));
        Some(layer)
    }

    fn page_layer(&self, view: Rect, scroll: f32, height: f32) -> Option<Layer> {
        let layer = self.gfx.gpu.layer(view.w as u32, height as u32).ok()?;
        self.gfx.paint(&layer, || self.draw_text_rows(Rect::new(0.0, 0.0, view.w, height), self.column().0 - view.x, scroll));
        Some(layer)
    }

    // ------------------------------------------------------ folder push / pop
    /// Freeze the old list on screen until the new folder has been read.
    pub fn begin_nav(&mut self, back: bool) {
        self.end_scroll();
        self.end_nav();
        let list = self.main_layout().list;
        if !self.native_ok() || self.entries.is_empty() || list.w < 2.0 {
            return;
        }
        let Some(layer) = self.list_layer(list, self.list_scroll, list.h) else { return };
        let Some(boxv) = self.panes.list_box.clone() else { return };
        self.gfx.set_container(&boxv, list);
        if let [Some(a), Some(b)] = &mut self.panes.list {
            self.device_lost |= !self.gfx.present(a, &layer);
            let _ = unsafe { DwmFlush() };
            self.panes_hidden[Pane::List as usize] = false;
            self.gfx.set(a, 0.0, 0.0, 1.0);
            self.gfx.set(b, 0.0, 0.0, 0.0);
            self.gfx.commit();
            self.nav = Some(Nav { back, running: false });
            self.redraw();
        }
    }

    pub fn run_nav(&mut self) {
        let Some(nav) = &self.nav else { return };
        let back = nav.back;
        let list = self.main_layout().list;
        let Some(layer) = self.list_layer(list, self.list_scroll, list.h) else { return self.end_nav() };
        let a = self.settings.anim;
        if let [Some(old), Some(new)] = &mut self.panes.list {
            self.device_lost |= !self.gfx.present(new, &layer);
            let _ = unsafe { DwmFlush() };
            let w = list.w;
            // Deeper: new slides in from the right. Back: the reverse.
            let (new_from, old_to) = if back { (-0.35 * w, w) } else { (w, -0.35 * w) };
            self.gfx.slide(new, (new_from, 0.0), (0.0, 1.0), &a);
            self.gfx.slide(old, (0.0, old_to), (1.0, 0.0), &a);
            self.gfx.commit();
        }
        if let Some(n) = &mut self.nav {
            n.running = true;
        }
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_NAV, (a.duration * 1700.0) as u32, None);
        }
    }

    pub fn end_nav(&mut self) {
        if self.nav.take().is_none() {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_NAV);
        }
        self.redraw();
        self.render();
        let _ = unsafe { DwmFlush() };
        for s in self.panes.list.iter().flatten() {
            self.gfx.set(s, 0.0, 0.0, 0.0);
        }
        self.panes_hidden[Pane::List as usize] = true;
        self.gfx.commit();
    }

    pub fn nav_running(&self) -> bool {
        self.nav.as_ref().is_some_and(|n| n.running)
    }

    // ------------------------------------------------------ native scroll
    fn scroll_key(&self, pane: Pane) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.width as u32, self.height as u32, &self.settings.page_theme).hash(&mut h);
        match pane {
            Pane::Page => (self.rows.len(), self.rows_key, self.match_line, &self.terms, &self.doc_path).hash(&mut h),
            Pane::List => (self.entries.len(), &self.folder, &self.current_path).hash(&mut h),
            Pane::Search => {
                (self.settings.search_fields, &self.terms, self.hits.total, self.focus).hash(&mut h);
                for f in &self.fields {
                    f.text().hash(&mut h);
                }
                self.search_enabled.hash(&mut h);
            }
            Pane::Settings => {
                let g = self.settings.glass;
                (g.opacity.to_bits(), g.blur.to_bits(), g.radius.to_bits(), self.settings.card_opacity.to_bits()).hash(&mut h);
            }
        }
        h.finish()
    }

    pub fn page_scrolling(&self) -> bool {
        self.nscroll.as_ref().is_some_and(|s| s.pane == Pane::Page)
    }
    pub fn list_scrolling(&self) -> bool {
        self.nscroll.as_ref().is_some_and(|s| s.pane == Pane::List)
    }
    pub fn panel_scrolling(&self, settings: bool) -> bool {
        self.nscroll.as_ref().is_some_and(|s| s.pane == if settings { Pane::Settings } else { Pane::Search })
    }

    /// Wheel scroll as one compositor animation. False = caller should
    /// scroll the ordinary way (an overlay needs the live picture, the
    /// jump is huge, or animations are off).
    pub fn wheel_native(&mut self, pane: Pane, delta: f32) -> bool {
        let overlay_block = match pane {
            Pane::Page | Pane::List => self.settings_open || self.search_open,
            Pane::Search => !self.search_open,
            Pane::Settings => !self.settings_open,
        };
        if !self.native_ok() || overlay_block || self.menu.is_some() || self.autoscroll.is_some() || self.nav.is_some() {
            return false;
        }
        let m = self.main_layout();
        let (view, max, current, boxv) = match pane {
            Pane::Page => (m.view, self.max_scroll(), self.scroll_y, self.panes.page_box.clone()),
            Pane::List => (m.list, self.list_max(), self.list_scroll, self.panes.list_box.clone()),
            Pane::Search => {
                let p = self.search_panel();
                (Rect::new(p.rect.x + p.body.x, p.rect.y + p.body.y, p.body.w, p.body.h), p.max_scroll, self.search_scroll, self.panes.search_box.clone())
            }
            Pane::Settings => {
                let p = self.settings_panel();
                (Rect::new(p.rect.x + p.body.x, p.rect.y + p.body.y, p.body.w, p.body.h), p.max_scroll, self.settings_scroll, self.panes.settings_box.clone())
            }
        };
        let Some(boxv) = boxv else { return false };
        if view.w < 2.0 || (pane == Pane::Page && self.rows.is_empty()) {
            return false;
        }
        if self.nscroll.as_ref().is_some_and(|s| s.pane != pane) {
            self.end_scroll();
        }
        // Where the picture is right now, and where it was heading.
        let (from, target, front) = match &self.nscroll {
            Some(s) => {
                let k = (-s.speed * s.start.elapsed().as_secs_f32()).exp();
                (s.to + (s.from - s.to) * k, s.to, s.front)
            }
            None => (current, current, 1),
        };
        let to = (target + delta).clamp(0.0, max);
        if (to - from).abs() < 0.5 {
            return true;
        }
        let top = from.min(to).floor();
        let height = (view.h + (to - from).abs()).ceil() + 2.0;
        if height > view.h * 5.0 {
            return false;
        }
        let layer = match pane {
            Pane::Page => self.page_layer(view, top, height),
            Pane::List => self.list_layer(view, top, height),
            Pane::Search => self.panel_body_layer(false, top, height),
            Pane::Settings => self.panel_body_layer(true, top, height),
        };
        let Some(layer) = layer else { return false };
        let speed = self.settings.anim.scroll_speed;
        let back = 1 - front;
        let pair = match pane {
            Pane::Page => &mut self.panes.page,
            Pane::List => &mut self.panes.list,
            Pane::Search => &mut self.panes.search,
            Pane::Settings => &mut self.panes.settings,
        };
        let [a, b] = pair;
        let (Some(a), Some(b)) = (a, b) else { return false };
        let (show, hide) = if back == 0 { (a, b) } else { (b, a) };
        self.device_lost |= !self.gfx.present(show, &layer);
        let _ = unsafe { DwmFlush() };
        self.gfx.set_container(&boxv, view);
        // One commit swaps the pictures, so no frame shows a mismatch.
        self.panes_hidden[pane as usize] = false;
        self.gfx.set(show, 0.0, top - from, 1.0);
        self.gfx.ease_y(show, top - from, top - to, speed);
        self.gfx.set_opacity(hide, 0.0);
        self.gfx.commit();
        match pane {
            Pane::Page => {
                self.scroll_y = to;
                self.scroll_target = to;
            }
            Pane::List => {
                self.list_scroll = to;
                self.list_target = to;
            }
            Pane::Search => self.search_scroll = to,
            Pane::Settings => self.settings_scroll = to,
        }
        let key = self.scroll_key(pane);
        self.nscroll = Some(NativeScroll { pane, from, to, start: std::time::Instant::now(), speed, key, front: back });
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_SCROLL, (7000.0 / speed) as u32 + 30, None);
        }
        self.redraw();
        true
    }

    /// Called before drawing: give up the hand-off if the picture changed.
    pub fn check_scroll(&mut self) {
        let stale = self.nscroll.as_ref().is_some_and(|s| {
            let now = match s.pane {
                Pane::Page => self.scroll_y,
                Pane::List => self.list_scroll,
                Pane::Search => self.search_scroll,
                Pane::Settings => self.settings_scroll,
            };
            let overlay = match s.pane {
                Pane::Page | Pane::List => self.search_open || self.settings_open,
                Pane::Search => !self.search_open,
                Pane::Settings => !self.settings_open,
            };
            now != s.to || self.scroll_key(s.pane) != s.key || overlay || self.menu.is_some()
        });
        if stale {
            self.end_scroll();
        }
    }

    pub fn end_scroll(&mut self) {
        let Some(s) = self.nscroll.take() else { return };
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_SCROLL);
        }
        self.redraw();
        self.render();
        let _ = unsafe { DwmFlush() };
        if s.pane == Pane::Search {
            self.dirty_search = self.search_open;
        }
        if s.pane == Pane::Settings {
            self.dirty_settings = self.settings_open;
        }
        let pair = match s.pane {
            Pane::Page => &self.panes.page,
            Pane::List => &self.panes.list,
            Pane::Search => &self.panes.search,
            Pane::Settings => &self.panes.settings,
        };
        for surface in pair.iter().flatten() {
            self.gfx.set_opacity(surface, 0.0);
        }
        self.panes_hidden[s.pane as usize] = true;
        self.gfx.commit();
    }

    /// Ghost guard: a scroll surface may only be visible while its pane
    /// is the active native scroll (or the list during folder nav).
    /// Any other path that left one up gets forced down here, so the
    /// page text is never drawn by two layers at once.
    pub fn hide_stale_scroll_surfaces(&mut self) {
        let active = self.nscroll.as_ref().map(|s| s.pane);
        let mut commit = false;
        for pane in [Pane::Page, Pane::List, Pane::Search, Pane::Settings] {
            let in_use = active == Some(pane) || (pane == Pane::List && self.nav.is_some());
            if in_use || self.panes_hidden[pane as usize] {
                continue;
            }
            let pair = match pane {
                Pane::Page => &self.panes.page,
                Pane::List => &self.panes.list,
                Pane::Search => &self.panes.search,
                Pane::Settings => &self.panes.settings,
            };
            for surface in pair.iter().flatten() {
                self.gfx.set_opacity(surface, 0.0);
            }
            self.panes_hidden[pane as usize] = true;
            commit = true;
        }
        if commit {
            self.gfx.commit();
        }
    }


    // ------------------------------------------------------ favorites
    pub fn fav_locked(&self) -> bool {
        self.fav_anim_until.is_some_and(|t| t > std::time::Instant::now())
    }

    pub fn fav_is_current(&self) -> bool {
        !self.current_path.as_os_str().is_empty() && self.favorites.contains(&self.current_path)
    }

    fn fav_want_visible(&self) -> bool {
        self.settings.fav_pinned
            || self.fav_hover
            || self.fav_locked()
            || matches!(self.drag, super::Drag::FavButton(..))
            || self.fav_last_active.elapsed().as_secs_f32() < self.settings.fav_hide_delay
    }

    /// Reconcile intended visibility; the animation itself is one
    /// DirectComposition spring started by draw_fav, never per-frame.
    pub fn fav_sync(&mut self) {
        let want = self.fav_want_visible();
        if want != self.fav_visible {
            self.fav_visible = want;
            self.fav_pending = Some(if want { FavMotion::Show } else { FavMotion::Hide });
            self.fav_lock();
            self.dirty_fav = true;
        }
        self.fav_schedule();
    }

    fn fav_lock(&mut self) {
        if self.settings.anim.enabled {
            let dur = (self.settings.anim.duration * 2.0).max(0.25);
            self.fav_anim_until = Some(std::time::Instant::now() + std::time::Duration::from_secs_f32(dur));
        } else {
            self.fav_anim_until = None;
        }
    }

    /// One timer covers the animation lock and the auto-hide deadline.
    fn fav_schedule(&mut self) {
        let now = std::time::Instant::now();
        let mut wake: Option<f32> = None;
        if let Some(t) = self.fav_anim_until {
            wake = Some((t - now).as_secs_f32().max(0.01));
        }
        if self.fav_visible && !self.settings.fav_pinned && !self.fav_hover {
            let left = self.settings.fav_hide_delay - self.fav_last_active.elapsed().as_secs_f32();
            wake = Some(wake.map_or(left.max(0.01), |w| w.min(left.max(0.01))));
        }
        match wake {
            Some(w) => unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_FAV, (w * 1000.0) as u32 + 10, None);
            },
            None => unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_FAV);
            },
        }
    }

    pub fn on_fav_timer(&mut self) {
        if !self.fav_locked() {
            self.fav_anim_until = None;
            if self.fav_ring {
                self.fav_ring = false;
                self.dirty_fav = true;
            }
        }
        self.fav_sync();
    }

    pub fn fav_entry_target(&self) -> f32 {
        if self.fav_open {
            return 1.0;
        }
        let (x, y) = self.mouse;
        let in_zone = self.fav_entry_zone().is_some_and(|r| r.contains(x, y));
        if in_zone && self.main_layout().sidebar.is_some() {
            1.0
        } else {
            0.0
        }
    }

    fn start_fav_pulse(&mut self, expanding: bool) {
        self.fav_visible = true;
        self.fav_ring = true;
        self.fav_pending = Some(FavMotion::Pulse(expanding));
        self.fav_lock();
        self.dirty_fav = true;
        self.fav_schedule();
    }

    pub fn toggle_favorite(&mut self) {
        if self.fav_locked() || self.current_path.as_os_str().is_empty() {
            return;
        }
        let on = self.favorites.toggle(&self.current_path.clone());
        let _ = self.favorites.save(&self.paths.favorites_file());
        self.fav_last_active = std::time::Instant::now();
        self.start_fav_pulse(on);
        self.redraw();
    }

    pub fn toggle_fav_pin(&mut self) {
        if self.fav_locked() {
            return;
        }
        self.settings.fav_pinned = !self.settings.fav_pinned;
        self.fav_last_active = std::time::Instant::now();
        self.start_fav_pulse(self.settings.fav_pinned);
        self.schedule_save();
        self.redraw();
    }

    pub fn fav_resize(&mut self, notches: f32) {
        if self.fav_locked() {
            return;
        }
        let v = (self.settings.fav_size + notches * 4.0).clamp(36.0, 96.0);
        if v != self.settings.fav_size {
            self.settings.fav_size = v;
            self.fav_last_active = std::time::Instant::now();
            self.dirty_fav = true;
            self.schedule_save();
            self.redraw();
        }
    }

    pub fn open_favorites(&mut self) {
        if self.fav_open {
            return;
        }
        let Some(sb) = self.main_layout().sidebar else { return };
        let Some(entry) = self.fav_entry_rect() else { return };
        self.end_scroll();
        self.fav_open = true;
        self.fav_scroll = 0.0;
        let m = self.s(24.0);
        let region = Rect::new((sb.x - m).max(0.0), (sb.y - m).max(0.0), sb.w + m * 2.0, sb.h + m * 2.0);
        let (Ok(content), Ok(icon)) = (
            self.gfx.gpu.layer(sb.w as u32, sb.h as u32),
            self.gfx.gpu.layer(entry.w as u32, entry.h as u32),
        ) else {
            return;
        };
        let a = self.settings.anim;
        let mut motion = crate::glass::spring::Motion::new(true, a.duration);
        motion.damping = a.damping;
        if !a.enabled || !a.morph_menu {
            motion.finish();
        }
        self.fav_panel = Some(FavPanel { motion, region, target: sb, pivot: entry, content, icon });
        self.paint_fav_icon();
        self.paint_fav_content();
        self.present_fav_panel();
        if let Some(s) = &self.fav_panel_surface {
            self.gfx.place(s, region.x, region.y, 1.0);
        }
        self.sync_ticker();
        self.redraw();
    }

    pub fn close_favorites(&mut self) {
        if !self.fav_open {
            return;
        }
        self.fav_open = false;
        // Return to the folder of the currently open file.
        if let Some(parent) = self.current_path.parent().map(|p| p.to_path_buf()) {
            if parent != self.folder && parent.is_dir() {
                let want = Some(self.current_path.clone());
                self.load_folder(parent, want);
            }
        }
        let a = self.settings.anim;
        match &mut self.fav_panel {
            Some(p) if a.enabled && a.morph_menu && p.motion.opening() => {
                p.motion.retarget(false);
                self.sync_ticker();
            }
            _ => self.drop_fav_panel(),
        }
        self.redraw();
    }

    pub fn drop_fav_panel(&mut self) {
        if self.fav_panel.take().is_some() {
            if let Some(s) = &self.fav_panel_surface {
                self.gfx.place(s, 0.0, 0.0, 0.0);
            }
            self.redraw();
        }
    }

    pub fn step_fav(&mut self, dt: f32) {
        let k = 1.0 - (-dt * 14.0).exp();
        let entry_t = self.fav_entry_target();
        if (entry_t - self.fav_entry).abs() > 0.003 {
            self.fav_entry += (entry_t - self.fav_entry) * k;
            self.redraw();
        } else if self.fav_entry != entry_t {
            self.fav_entry = entry_t;
            self.redraw();
        }
        let mut drop_panel = false;
        if let Some(p) = &mut self.fav_panel {
            if !p.motion.settled() {
                p.motion.advance(dt);
                if p.motion.settled() {
                    p.motion.finish();
                    drop_panel = !p.motion.opening();
                }
                self.present_fav_panel();
            }
        }
        if drop_panel {
            self.drop_fav_panel();
        }
    }

    // ------------------------------------------------------ wallpaper
    pub fn wallpaper_bitmap(&mut self) -> Option<ID2D1Bitmap1> {
        let name = self.settings.background.clone();
        if name.is_empty() {
            return None;
        }
        if self.wallpaper.as_ref().is_none_or(|w| w.0 != name) {
            let loaded = self.gfx.load_image(&self.paths.data.join(&name));
            if let Err(e) = &loaded {
                self.paths.log(&format!("background {name}: {e}"));
            }
            self.wallpaper = Some((name, loaded.ok()));
        }
        self.wallpaper.as_ref().and_then(|w| w.1.clone())
    }

    /// Copy the picture into data/ so it survives moving the original.
    pub fn import_background(&mut self, source: &std::path::Path) {
        let ext = source.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_else(|| "img".into());
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let name = format!("background-{stamp}.{ext}");
        let target = self.paths.data.join(&name);
        if let Err(e) = std::fs::copy(source, &target) {
            self.paths.log(&format!("import background: {e}"));
            return self.show_toast("无法复制图片".into());
        }
        if let Err(e) = self.gfx.load_image(&target) {
            self.paths.log(&format!("decode background: {e}"));
            let _ = std::fs::remove_file(&target);
            return self.show_toast("无法解码这张图片".into());
        }
        self.clear_background();
        self.settings.background = name;
        self.invalidate();
        self.schedule_save();
    }

    pub fn clear_background(&mut self) {
        let old = std::mem::take(&mut self.settings.background);
        // Only ever delete copies this function made.
        if old.starts_with("background-") {
            let _ = std::fs::remove_file(self.paths.data.join(old));
        }
        self.wallpaper = None;
        self.invalidate();
        self.schedule_save();
    }

    /// Icons drawn as lines: symbol glyphs would need a fallback font.
    pub fn draw_icon(&self, label: &str, r: Rect, color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F) {
        let (cx, cy, u) = (r.x + r.w / 2.0, r.y + r.h / 2.0, self.s(5.0));
        let w = self.s(1.4);
        let g = &self.gfx;
        match label {
            "☰" => {
                for dy in [-u * 0.8, 0.0, u * 0.8] {
                    g.line(cx - u * 1.1, cy + dy, cx + u * 1.1, cy + dy, w, color);
                }
            }
            "✕" => {
                g.line(cx - u, cy - u, cx + u, cy + u, w, color);
                g.line(cx - u, cy + u, cx + u, cy - u, w, color);
            }
            "─" | "—" => g.line(cx - u, cy, cx + u, cy, w, color),
            "□" => g.stroke(Rect::new(cx - u, cy - u, u * 2.0, u * 2.0), self.s(1.0), color),
            "✓" => {
                g.line(cx - u, cy, cx - u * 0.3, cy + u * 0.7, w, color);
                g.line(cx - u * 0.3, cy + u * 0.7, cx + u, cy - u * 0.7, w, color);
            }
            _ => g.text(label, r, Style::Center, color),
        }
    }
}
