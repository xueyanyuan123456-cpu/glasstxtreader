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

/// Favorite-button container show/hide, consumed by draw_fav.
#[derive(Clone, Copy, PartialEq)]
pub enum FavMotion {
    Show,
    Hide,
}

/// Running favorite star/pin transition, copied from GlassView-Player
/// build-new 114 (src/app_native.rs start_star_anim / start_pin_anim).
pub struct FavAnim {
    pub start: std::time::Instant,
    pub dur: f32,
    /// Unfavorite glass bubble: redrawn per vsync (tick_glass_bubble).
    pub bubble: bool,
}

// Player tuning.rs defaults, verbatim (anim_star_* / anim_bubble_* / key_*).
pub const STAR_DELAY: f32 = 0.06;
pub const STAR_RESPONSE: f32 = 0.42;
pub const STAR_DAMPING: f32 = 0.48;
pub const STAR_S: f32 = 0.65;
pub const STAR_SECONDS: f32 = 1.25;
pub const BUBBLE_S: f32 = 1.15;
pub const BUBBLE_GROW: f32 = 1.18;
pub const BUBBLE_START: f32 = 0.05;
pub const BUBBLE_RESPONSE: f32 = 0.38;
pub const BUBBLE_DAMPING: f32 = 0.55;
pub const BUBBLE_PHASE: f32 = 0.55;
pub const PIN_DUR: f32 = 0.65;
pub const KEY_BUBBLE_OPACITY: &[(f32, f32)] = &[(0.0, 0.0), (0.08, 0.80), (0.95, 0.80), (1.15, 1.0)];
pub const KEY_WOBBLE_SCALE: &[(f32, f32)] = &[(0.0, 1.0), (0.18, 1.06), (0.36, 0.97), (0.54, 1.05), (0.72, 0.92), (0.92, 0.70)];
pub const KEY_WOBBLE_X: &[(f32, f32)] = &[(0.0, 0.0), (0.16, -2.0), (0.32, 2.0), (0.48, -1.5), (0.64, 1.0), (0.80, 0.0)];
pub const KEY_YELLOW_FADE: &[(f32, f32)] = &[(0.0, 1.0), (0.45, 1.0), (0.92, 0.0)];
pub const KEY_WHITE_FADE: &[(f32, f32)] = &[(0.0, 0.0), (0.70, 0.0), (0.78, 1.0)];
pub const KEY_FAV_ON_FADE: &[(f32, f32)] = &[(0.0, 0.0), (0.06, 0.0), (0.12, 1.0)];
pub const KEY_FAV_OFF_SCALE: &[(f32, f32)] = &[(0.0, 1.0), (0.10, 0.2)];
pub const KEY_FAV_OFF_FADE: &[(f32, f32)] = &[(0.0, 1.0), (0.10, 0.0)];
pub const KEY_RING_FADE: &[(f32, f32)] = &[(0.0, 0.0), (0.08, 0.0), (0.10, 1.0), (0.28, 0.8), (0.52, 0.0)];
pub const KEY_PIN_ON_KX: &[(f32, f32)] = &[(0.0, 1.0), (0.12, 1.18), (0.24, 0.92), (0.34, 1.06), (0.46, 0.99), (0.58, 1.0)];
pub const KEY_PIN_ON_KY: &[(f32, f32)] = &[(0.0, 1.0), (0.12, 0.76), (0.22, 1.24), (0.32, 0.93), (0.43, 1.04), (0.55, 1.0)];
pub const KEY_PIN_ON_DY: &[(f32, f32)] = &[(0.0, 0.0), (0.12, 3.0), (0.22, -8.0), (0.32, 2.0), (0.43, -1.0), (0.55, 0.0)];
pub const KEY_PIN_OFF_KX: &[(f32, f32)] = &[(0.0, 1.0), (0.14, 1.07), (0.30, 0.97), (0.46, 1.02), (0.60, 1.0)];
pub const KEY_PIN_OFF_KY: &[(f32, f32)] = &[(0.0, 1.0), (0.14, 0.94), (0.30, 1.05), (0.46, 0.99), (0.60, 1.0)];
pub const KEY_PIN_OFF_DX: &[(f32, f32)] = &[(0.0, 0.0), (0.10, -4.0), (0.22, 4.0), (0.34, -2.5), (0.46, 1.2), (0.58, 0.0)];
pub const KEY_PIN_OFF_DY: &[(f32, f32)] = &[(0.0, 0.0), (0.16, -4.0), (0.34, 1.5), (0.50, 0.0)];

/// Spring samples (time, value) from `from` to `to` after `delay`.
/// Copied from player app_native.rs spring_keys().
pub fn spring_keys(from: f32, to: f32, delay: f32, response: f32, damping: f32, dur: f32) -> Vec<(f32, f32)> {
    const N: usize = 24;
    let mut keys = Vec::with_capacity(N + 2);
    if delay > 0.0 {
        keys.push((0.0, from));
    }
    for i in 0..=N {
        let t = dur * i as f32 / N as f32;
        let e = if i == N { 1.0 } else { crate::glass::spring::step_response(t, response, damping) };
        keys.push((delay + t, from + (to - from) * e));
    }
    keys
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
        self.gfx.set_container(&boxv, view);
        self.panes_hidden[pane as usize] = false;
        self.gfx.set(show, 0.0, top - from, 1.0);
        self.gfx.ease_y(show, top - from, top - to, speed);
        self.gfx.set_opacity(hide, 0.0);
        // State first, then redraw the main scene without this pane's
        // text/thumb, and only then commit the native layer visible:
        // both reach DWM for the same composition, so no frame ever
        // shows the text twice (or the thumb already at its target).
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
        self.show_thumb(pane, view, max, from, to, speed);
        self.redraw();
        self.render();
        self.gfx.commit();
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_SCROLL, (7000.0 / speed) as u32 + 30, None);
        }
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
        if s.pane == Pane::Search {
            self.dirty_search = self.search_open;
        }
        if s.pane == Pane::Settings {
            self.dirty_settings = self.settings_open;
        }
        // Queue the native hide first (uncommitted), then redraw the
        // main scene taking text/thumb back: whichever commit flushes
        // first, both changes land in the same composition, so there
        // is no guaranteed double-drawn frame.
        let pair = match s.pane {
            Pane::Page => &self.panes.page,
            Pane::List => &self.panes.list,
            Pane::Search => &self.panes.search,
            Pane::Settings => &self.panes.settings,
        };
        for surface in pair.iter().flatten() {
            self.gfx.set_opacity(surface, 0.0);
        }
        if let Some(t) = &self.thumb_surface {
            self.gfx.set_opacity(t, 0.0);
        }
        self.panes_hidden[s.pane as usize] = true;
        self.redraw();
        self.render();
        self.gfx.commit();
    }

    /// Scrollbar thumb geometry for a pane at scroll position `pos`:
    /// (x, width, height, thumb y). Mirrors the static thumbs in
    /// draw.rs so the hand-off does not jump.
    fn thumb_geom(&self, pane: Pane, view: Rect, max: f32, pos: f32) -> Option<(f32, f32, f32, f32)> {
        if max <= 0.0 {
            return None;
        }
        let frac = (pos / max).clamp(0.0, 1.0);
        let (x, w, th, y0, travel) = match pane {
            Pane::Page => {
                let track = view.h - self.s(12.0);
                let th = (track * view.h / (max + view.h)).max(self.s(36.0));
                (view.x + view.w - self.s(10.0), self.s(5.0), th, view.y + self.s(6.0), track - th)
            }
            Pane::List => {
                let th = (view.h * view.h / (max + view.h)).max(self.s(32.0));
                (view.x + view.w - self.s(5.0), self.s(4.0), th, view.y, view.h - th)
            }
            Pane::Search | Pane::Settings => {
                let th = view.h * view.h / (view.h + max);
                (view.x + view.w - self.s(7.0), self.s(4.0), th, view.y, view.h - th)
            }
        };
        Some((x, w, th, y0 + travel * frac))
    }

    /// Thumb as its own compositor layer, eased with the same curve
    /// and speed as the scroll layer. Caller commits.
    fn show_thumb(&mut self, pane: Pane, view: Rect, max: f32, from: f32, to: f32, speed: f32) {
        let (Some((x, w, th, y_from)), Some((_, _, _, y_to))) =
            (self.thumb_geom(pane, view, max, from), self.thumb_geom(pane, view, max, to))
        else {
            return;
        };
        let Some(layer) = self.gfx.gpu.layer(w as u32, th as u32).ok() else { return };
        let ink = crate::theme::by_id(&self.settings.page_theme).ink;
        self.gfx.paint(&layer, || {
            self.gfx.fill(Rect::new(0.0, 0.0, w, th), w / 2.0, super::gfx::rgb(ink, 0.3));
        });
        if let Some(s) = &mut self.thumb_surface {
            self.device_lost |= !self.gfx.present(s, &layer);
            self.gfx.set(s, x, y_from, 1.0);
            self.gfx.ease_y(s, y_from, y_to, speed);
        }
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
            || self.fav_wake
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
            self.fav_lock((self.settings.anim.duration * 2.0).max(0.25));
            self.dirty_fav = true;
        }
        self.fav_schedule();
    }

    fn fav_lock(&mut self, dur: f32) {
        if self.settings.anim.enabled {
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
        if self.fav_visible && !self.settings.fav_pinned && !self.fav_wake {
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
            if self.fav_anim_until.take().is_some() {
                // Lock expired: always re-place once, so a resize/DPI
                // change during the animation cannot strand the
                // button at a stale position.
                self.dirty_fav = true;
            }
            if self.fav_anim.is_some() {
                self.finish_fav_anim();
            }
        }
        self.fav_sync();
    }

    /// Hand the glyph back to the button surface (player
    /// finish_star_anim): hide the three layers BEFORE presenting the
    /// button, same commit, so no frame double-stacks star + ring.
    pub fn finish_fav_anim(&mut self) {
        self.fav_anim = None;
        for surf in self.fav_star_surfaces.iter().flatten() {
            self.gfx.layer_reset(surf, 0.0, 0.0, 0.0);
        }
        self.dirty_fav = true;
        self.redraw();
    }

    pub fn fav_entry_target(&self) -> f32 {
        // Open or closing: entry stays fully formed so the morph's
        // last frame lands pixel-aligned on the static entry.
        if self.fav_open || self.fav_panel.is_some() {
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

    /// Player start_star_anim: yellow/white/ring layers drawn once,
    /// compositor keyframes do all motion. Favorite = yellow pop +
    /// ring burst; unfavorite = glass bubble + wobble + white spring.
    pub fn start_star_anim(&mut self, favorited: bool) {
        self.fav_visible = true;
        if !self.settings.anim.enabled {
            self.dirty_fav = true;
            self.fav_schedule();
            return;
        }
        let btn = self.fav_rect();
        let side = (btn.w * 2.0).round().max(2.0);
        let c = side / 2.0;
        // Draw the three layers once (player draw_star_layer).
        for kind in 0..3 {
            if let Some(layer) = self.fav_star_layer(kind, side) {
                if let Some(surf) = &mut self.fav_star_surfaces[kind] {
                    self.device_lost |= !self.gfx.present(surf, &layer);
                }
            }
        }
        let [on, off, ring] = &self.fav_star_surfaces;
        if let (Some(on), Some(off), Some(ring)) = (on, off, ring) {
            for surf in [on, off, ring] {
                self.gfx.layer_reset(surf, 0.0, 0.0, 1.0);
            }
            if favorited {
                self.gfx.keys_scale(on, c, c, &spring_keys(0.2, 1.0, STAR_DELAY, STAR_RESPONSE, STAR_DAMPING, STAR_S));
                self.gfx.keys_opacity(on, KEY_FAV_ON_FADE);
                self.gfx.keys_scale(off, c, c, KEY_FAV_OFF_SCALE);
                self.gfx.keys_opacity(off, KEY_FAV_OFF_FADE);
                self.gfx.keys_scale(ring, c, c, &spring_keys(0.3, 1.0, 0.08, 0.34, 1.0, 0.42));
                self.gfx.keys_opacity(ring, KEY_RING_FADE);
            } else {
                // Bubble replaces the ring; radius recomputed per vsync
                // in tick_glass_bubble, opacity keys run on DWM.
                self.gfx.keys_opacity(ring, KEY_BUBBLE_OPACITY);
                self.gfx.keys_scale(on, c, c, KEY_WOBBLE_SCALE);
                self.gfx.keys_opacity(on, KEY_YELLOW_FADE);
                let wobble: Vec<(f32, f32)> = KEY_WOBBLE_X.iter().map(|&(t, v)| (t, v * self.scale)).collect();
                self.gfx.keys_offset_x(on, &wobble);
                self.gfx.keys_scale(off, c, c, &spring_keys(0.35, 1.0, 0.70, 0.38, 0.52, 0.42));
                self.gfx.keys_opacity(off, KEY_WHITE_FADE);
            }
        }
        let dur = if favorited { STAR_SECONDS } else { BUBBLE_S };
        self.fav_anim = Some(FavAnim { start: std::time::Instant::now(), dur, bubble: !favorited });
        self.fav_lock(dur);
        // Button surface drops its star (and circle, for the bubble).
        self.dirty_fav = true;
        self.gfx.commit();
        self.fav_schedule();
        self.sync_ticker();
    }

    /// Player start_pin_anim: pin = squash/stretch/slam, unpin =
    /// side-to-side wiggle with a small lift. Star layer only.
    pub fn start_pin_anim(&mut self, pinned: bool) {
        self.fav_visible = true;
        if !self.settings.anim.enabled {
            self.dirty_fav = true;
            self.fav_schedule();
            return;
        }
        let btn = self.fav_rect();
        let side = (btn.w * 2.0).round().max(2.0);
        let c = side / 2.0;
        let kind = if self.fav_is_current() { 0 } else { 1 };
        for k in 0..3 {
            if let Some(layer) = self.fav_star_layer(k, side) {
                if let Some(surf) = &mut self.fav_star_surfaces[k] {
                    self.device_lost |= !self.gfx.present(surf, &layer);
                }
            }
            if let Some(surf) = &self.fav_star_surfaces[k] {
                self.gfx.layer_reset(surf, 0.0, 0.0, if k == kind { 1.0 } else { 0.0 });
            }
        }
        if let Some(star) = &self.fav_star_surfaces[kind] {
            let (kx, ky, dx, dy) = if pinned {
                (KEY_PIN_ON_KX, KEY_PIN_ON_KY, &[(0.0, 0.0), (0.58, 0.0)][..], KEY_PIN_ON_DY)
            } else {
                (KEY_PIN_OFF_KX, KEY_PIN_OFF_KY, KEY_PIN_OFF_DX, KEY_PIN_OFF_DY)
            };
            self.gfx.keys_scale_xy(star, c, c, kx, ky);
            let dx: Vec<(f32, f32)> = dx.iter().map(|&(t, v)| (t, v * self.scale)).collect();
            let dy: Vec<(f32, f32)> = dy.iter().map(|&(t, v)| (t, v * self.scale)).collect();
            self.gfx.keys_offset_x(star, &dx);
            self.gfx.keys_offset_y(star, &dy);
        }
        self.fav_anim = Some(FavAnim { start: std::time::Instant::now(), dur: PIN_DUR, bubble: false });
        self.fav_lock(PIN_DUR);
        self.dirty_fav = true;
        self.gfx.commit();
        self.fav_schedule();
    }

    /// One vsync of the unfavorite glass bubble (player
    /// tick_glass_bubble): ease-out growth past the ring, then spring
    /// shrink back to exactly ring size; refraction recomputed live.
    pub fn tick_glass_bubble(&mut self) {
        let Some(a) = &self.fav_anim else { return };
        if !a.bubble {
            return;
        }
        let btn = self.fav_rect();
        let side = (btn.w * 2.0).round().max(2.0);
        let radius = btn.w * (11.5 / 46.0);
        let ring_r = ((btn.w - 2.0) / 2.0).max(1.0);
        let elapsed = a.start.elapsed().as_secs_f32();
        let r = if elapsed < BUBBLE_PHASE {
            let t = (elapsed / BUBBLE_PHASE).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - t).powi(3);
            radius * BUBBLE_START + (ring_r * BUBBLE_GROW - radius * BUBBLE_START) * ease
        } else {
            let e = crate::glass::spring::step_response(elapsed - BUBBLE_PHASE, BUBBLE_RESPONSE, BUBBLE_DAMPING);
            ring_r * BUBBLE_GROW + (ring_r - ring_r * BUBBLE_GROW) * e
        };
        if let Some(layer) = self.fav_bubble_layer(side, r) {
            if let Some(surf) = &mut self.fav_star_surfaces[2] {
                self.device_lost |= !self.gfx.present(surf, &layer);
            }
        }
    }

    pub fn toggle_favorite(&mut self) {
        if self.fav_locked() || self.current_path.as_os_str().is_empty() {
            return;
        }
        let on = self.favorites.toggle(&self.current_path.clone());
        let _ = self.favorites.save(&self.paths.favorites_file());
        self.dirty_fav_panel = self.fav_panel.is_some();
        self.dirty_fav_entry = true;
        self.fav_last_active = std::time::Instant::now();
        self.start_star_anim(on);
        self.redraw();
    }

    pub fn toggle_fav_pin(&mut self) {
        if self.fav_locked() {
            return;
        }
        self.settings.fav_pinned = !self.settings.fav_pinned;
        self.fav_last_active = std::time::Instant::now();
        self.start_pin_anim(self.settings.fav_pinned);
        self.schedule_save();
        self.redraw();
    }

    pub fn fav_resize(&mut self, notches: f32) {
        if self.fav_locked() {
            return;
        }
        let v = (self.settings.fav_size + notches * 4.0).clamp(36.0, 160.0);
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
        self.fav_open = true;
        self.dirty_fav_entry = true;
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
        if a.enabled && a.morph_menu && self.fav_panel.as_ref().is_some_and(|p| p.motion.opening()) {
            // Repaint without the in-panel entry copy: during the
            // shrink the morph icon alone becomes the entry, and the
            // static entry only appears once the panel is dropped.
            self.paint_fav_content();
            if let Some(p) = &mut self.fav_panel {
                p.motion.retarget(false);
            }
            self.sync_ticker();
        } else {
            self.drop_fav_panel();
        }
        self.redraw();
    }

    pub fn drop_fav_panel(&mut self) {
        if self.fav_panel.take().is_some() {
            if let Some(s) = &self.fav_panel_surface {
                self.gfx.place(s, 0.0, 0.0, 0.0);
            }
            self.dirty_fav_entry = true;
            self.redraw();
        }
    }

    pub fn step_fav(&mut self, dt: f32) {
        let k = 1.0 - (-dt * 14.0).exp();
        let entry_t = self.fav_entry_target();
        if (entry_t - self.fav_entry).abs() > 0.003 {
            self.fav_entry += (entry_t - self.fav_entry) * k;
            self.dirty_fav_entry = true;
        } else if self.fav_entry != entry_t {
            self.fav_entry = entry_t;
            self.dirty_fav_entry = true;
        }
        self.tick_glass_bubble();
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
