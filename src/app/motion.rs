//! Motion that DWM runs for us: button press, folder push/pop and wheel
//! scrolling. The app renders each picture once; no per-frame redraw.

use super::gfx::{Surface, Style};
use super::{App, FavState, Id};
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
/// build-new 114 (src/app_native.rs start_star_anim / start_pin_anim),
/// but on resident layers: the button IS these layers at rest, so
/// there is no finish hand-off. Keys are kept so a re-click can
/// retarget from the current channel values (player build-new 91:
/// click stays live during the animation).
pub struct FavAnim {
    pub start: std::time::Instant,
    pub dur: f32,
    /// Unfavorite glass bubble: glass layer redrawn per vsync.
    pub bubble: bool,
    pub keys: FavKeys,
}

/// Every animated channel of the resident button layers.
#[derive(Clone)]
pub struct FavKeys {
    pub on_kx: Vec<(f32, f32)>, pub on_ky: Vec<(f32, f32)>,
    pub on_op: Vec<(f32, f32)>, pub on_dx: Vec<(f32, f32)>, pub on_dy: Vec<(f32, f32)>,
    pub off_kx: Vec<(f32, f32)>, pub off_ky: Vec<(f32, f32)>,
    pub off_op: Vec<(f32, f32)>, pub off_dx: Vec<(f32, f32)>, pub off_dy: Vec<(f32, f32)>,
    pub ring_k: Vec<(f32, f32)>, pub ring_op: Vec<(f32, f32)>,
    pub glass_op: Vec<(f32, f32)>,
}

pub fn eval_keys(keys: &[(f32, f32)], t: f32) -> f32 {
    if keys.is_empty() { return 0.0; }
    if t <= keys[0].0 { return keys[0].1; }
    for w in keys.windows(2) {
        if t <= w[1].0 {
            let h = (w[1].0 - w[0].0).max(1e-6);
            return w[0].1 + (w[1].1 - w[0].1) * (t - w[0].0) / h;
        }
    }
    keys[keys.len() - 1].1
}

/// Retarget: start exactly at the current value, converge onto the
/// target curve (player keyframes) with a short exponential blend.
pub fn blend_keys(cur: f32, target: &[(f32, f32)], dur: f32) -> Vec<(f32, f32)> {
    let base = eval_keys(target, 0.0);
    let mut times: Vec<f32> = vec![0.0, 0.04, 0.09, 0.16, 0.26];
    times.extend(target.iter().map(|k| k.0));
    times.push(dur);
    times.retain(|t| *t <= dur + 1e-6);
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    times.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    times.iter().map(|&t| {
        let v = if t >= dur { eval_keys(target, dur) }
            else { eval_keys(target, t) + (cur - base) * (-t / 0.12).exp() };
        (t, v)
    }).collect()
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
    /// True: morphed out of the favorite button (right-click);
    /// false: out of the sidebar-bottom entry.
    pub from_button: bool,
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
    /// Initial velocity (px/s) for velocity-continuous retargeting.
    vel0: f32,
    /// Anything that changes the picture ends the hand-off.
    key: u64,
    /// Which surface of the pair is showing.
    front: usize,
    /// Cached tall layer: content range [layer_top, layer_top+layer_h]
    /// already presented on the front surface; reused while the
    /// scroll target stays inside it (no redraw/present per notch).
    layer_top: f32,
    layer_h: f32,
    view: Rect,
}

impl NativeScroll {
    /// Position and velocity of the ease curve right now.
    fn pos_vel(&self) -> (f32, f32) {
        self.pos_vel_at(self.start.elapsed().as_secs_f32())
    }

    fn pos_vel_at(&self, t: f32) -> (f32, f32) {
        let s = self.speed;
        let e = (-s * t).exp();
        let b = self.vel0 - s * (self.to - self.from);
        let pos = self.to + (self.from - self.to) * e + b * t * e;
        let vel = -s * (self.from - self.to) * e + b * e * (1.0 - s * t);
        (pos, vel)
    }
}

/// Initial velocity a retarget may carry. Against the new direction
/// it is dropped, and above speed * distance a critically damped
/// curve overshoots and comes back.
fn safe_velocity(vel: f32, from: f32, to: f32, speed: f32) -> f32 {
    let dist = to - from;
    if vel * dist <= 0.0 {
        0.0
    } else {
        vel.signum() * vel.abs().min(speed * dist.abs())
    }
}

#[cfg(test)]
mod tests {
    use super::safe_velocity;

    #[test]
    fn retarget_never_rolls_back() {
        for speed in [6.0f32, 18.0, 60.0] {
            for vel in [-9000.0f32, -100.0, 0.0, 100.0, 9000.0] {
                for (from, to) in [(0.0f32, 100.0f32), (500.0, 400.0), (0.0, 3.0)] {
                    let b = safe_velocity(vel, from, to, speed) - speed * (to - from);
                    let mut last = from;
                    for i in 1..=2000 {
                        let t = i as f32 * 0.001;
                        let e = (-speed * t).exp();
                        let pos = to + (from - to) * e + b * t * e;
                        assert!((pos - last) * (to - from) >= -0.01, "{speed} {vel} {from} {to}");
                        last = pos;
                    }
                }
            }
        }
    }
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
        self.gfx.paint(&layer, || self.draw_widget(&local, false));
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
        let speed = self.settings.anim.scroll_speed;
        let key = self.scroll_key(pane);
        // Where the picture is right now, its velocity, and its target.
        let (mut from, mut vel, target) = match &self.nscroll {
            Some(s) => {
                let (pos, vel) = s.pos_vel();
                (pos, vel, s.to)
            }
            None => (current, 0.0, current),
        };
        // Whole pixels: the hand-back to the main scene then lands on
        // the same grid as the last animated frame.
        let to = (target + delta).clamp(0.0, max).round().min(max.floor().max(0.0));
        if (to - from).abs() < 0.5 && self.nscroll.is_some() {
            return true;
        }
        if (to - target).abs() < 0.5 && self.nscroll.is_none() {
            return true; // at the edge; nothing to do
        }
        // Tall cached layer: cover the view plus three views above
        // and below (build 10, was two in build 9), so slow long
        // scrolls stay inside the cache instead of swapping layers
        // mid-flight; a swap is the visible teleport at low speed.
        let layer_h = (view.h * 5.0).min(max + view.h).max(view.h);
        // One screen behind, the rest ahead in the scroll direction.
        let behind = if to >= from { view.h } else { (layer_h - view.h * 2.0 - (from - to)).max(view.h) };
        let want_top = (to.min(from) - behind).clamp(0.0, (max + view.h - layer_h).max(0.0));
        let reuse = self.nscroll.as_ref().is_some_and(|s| {
            s.key == key && s.view == view
                && to >= s.layer_top && to + view.h <= s.layer_top + s.layer_h
                && from >= s.layer_top && from + view.h <= s.layer_top + s.layer_h
        });
        // Clip/offset re-asserted every notch, reuse included:
        // a stale container must never let body content paint
        // outside the pane (settings theme cards over the title).
        self.gfx.set_container(&boxv, view);
        // Header strip re-presented on top every panel notch
        // (build 16), so scrolling content can never cover it.
        match pane {
            Pane::Settings => { let p = self.settings_panel(); self.present_panel_header(true, &p); }
            Pane::Search => { let p = self.search_panel(); self.present_panel_header(false, &p); }
            _ => {}
        }
        let first = self.nscroll.is_none();
        let (front, layer_top, layer_h) = if reuse {
            let s = self.nscroll.as_ref().unwrap();
            (s.front, s.layer_top, s.layer_h)
        } else {
            let top = want_top.floor();
            let height = layer_h.ceil() + 2.0;
            if height > view.h * 5.0 + 4.0 || to.min(from) < top || to.max(from) + view.h > top + height {
                return false;
            }
            let layer = match pane {
                Pane::Page => self.page_layer(view, top, height),
                Pane::List => self.list_layer(view, top, height),
                Pane::Search => self.panel_body_layer(false, top, height),
                Pane::Settings => self.panel_body_layer(true, top, height),
            };
            let Some(layer) = layer else { return false };
            let back = 1 - self.nscroll.as_ref().map_or(1, |s| s.front);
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
            // Pixel-aligned swap offset (build 10): the incoming
            // layer lands exactly on the outgoing picture's grid.
            self.gfx.set(show, 0.0, (top - from).round(), 1.0);
            self.gfx.set_opacity(hide, 0.0);
            (back, top, height)
        };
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
        if first {
            // Only the first notch redraws the main scene (without
            // this pane's text/thumb). Done before the clock is read,
            // so a slow redraw cannot make the ease start in the past.
            self.nscroll = Some(NativeScroll {
                pane, from, to: from, start: std::time::Instant::now(), speed,
                vel0: 0.0, key, front, layer_top, layer_h, view,
            });
            if let Some(s) = &mut self.nscroll {
                s.to = to;
            }
            self.redraw();
            self.render();
        }
        // Build 26: the new curve begins at the next composed frame,
        // and starts where the old one will be at that same frame.
        // Sampling "now" stepped the picture back by up to a frame of
        // travel on every notch.
        let frame = self.gfx.next_frame();
        let begin = frame.map(|f| f.0);
        let start = std::time::Instant::now() + std::time::Duration::from_secs_f64(frame.map_or(0.0, |f| f.1));
        if !first {
            if let Some(s) = &self.nscroll {
                let (pos, v) = s.pos_vel_at(start.saturating_duration_since(s.start).as_secs_f32());
                from = pos;
                vel = v;
            }
        }
        let vel = safe_velocity(vel, from, to, speed);
        // Offset space: layer_top - pos, so velocity flips sign.
        {
            let pair = match pane {
                Pane::Page => &self.panes.page,
                Pane::List => &self.panes.list,
                Pane::Search => &self.panes.search,
                Pane::Settings => &self.panes.settings,
            };
            if let Some(show) = &pair[front] {
                self.gfx.ease_y_v(show, layer_top - from, layer_top - to, -vel, speed, begin);
            }
        }
        self.nscroll = Some(NativeScroll {
            pane, from, to, start, speed,
            vel0: vel, key, front, layer_top, layer_h, view,
        });
        self.show_thumb(pane, view, max, from, to, vel, speed, begin);
        self.gfx.commit();
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_SCROLL, (7000.0 / speed) as u32 + 30, None);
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
    fn show_thumb(&mut self, pane: Pane, view: Rect, max: f32, from: f32, to: f32, vel: f32, speed: f32, begin: Option<i64>) {
        let (Some((x, w, th, y_from)), Some((_, _, _, y_to))) =
            (self.thumb_geom(pane, view, max, from), self.thumb_geom(pane, view, max, to))
        else {
            return;
        };
        let ink = crate::theme::by_id(&self.settings.page_theme).ink;
        let key = (w as u32, th as u32, ink);
        if key != self.thumb_key {
            self.thumb_key = key;
            let Some(layer) = self.gfx.gpu.layer(w as u32, th as u32).ok() else { return };
            self.gfx.paint(&layer, || {
                self.gfx.fill(Rect::new(0.0, 0.0, w, th), w / 2.0, super::gfx::rgb(ink, 0.3));
            });
            if let Some(s) = &mut self.thumb_surface {
                self.device_lost |= !self.gfx.present(s, &layer);
            }
        }
        // Thumb velocity mirrors scroll velocity through the track.
        let travel = (y_to - y_from).abs();
        let dist = (to - from).abs().max(1.0);
        let thumb_vel = vel * travel / dist;
        if let Some(s) = &self.thumb_surface {
            self.gfx.set(s, x, y_from.round(), 1.0);
            self.gfx.ease_y_v(s, y_from, y_to, thumb_vel, speed, begin);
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
        // Build 9: the padded wake zone only wakes a hidden button;
        // holding is the button body alone, so leaving the body
        // starts the hide delay at once. The show-animation lock no
        // longer blocks hiding: hide interrupts show.
        self.settings.fav_pinned
            || self.fav_open()
            || self.fav_hover
            || (!self.fav_visible && self.fav_wake && !self.fav_wake_spent)
            || matches!(self.drag, super::Drag::FavButton(..))
            || self.fav_last_active.elapsed().as_secs_f32() < self.settings.fav_hide_delay
    }

    /// Reconcile intended visibility; the animation itself is one
    /// DirectComposition spring started by draw_fav, never per-frame.
    pub fn fav_sync(&mut self) {
        let want = self.fav_want_visible();
        if want != self.fav_visible {
            if !want && self.fav_wake {
                self.fav_wake_spent = true;
            }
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
            wake = Some((t - now).as_secs_f32());
        }
        if self.fav_visible && !self.settings.fav_pinned && !self.fav_hover {
            let left = self.settings.fav_hide_delay - self.fav_last_active.elapsed().as_secs_f32();
            wake = Some(wake.map_or(left, |w| w.min(left)));
        }
        match wake {
            Some(w) => unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_FAV, ((w * 1000.0).ceil() as u32).max(1), None);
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

    /// Animation end: the resident layers already sit at their final
    /// values (keyframe End holds), so finishing only clears state.
    /// No layer is hidden, nothing is redrawn, no hand-off frame.
    pub fn finish_fav_anim(&mut self) {
        self.fav_anim = None;
        if self.fav_bubble_r > 0.0 {
            // Same glass layer redrawn at resting radius/params.
            self.fav_bubble_r = 0.0;
            self.dirty_fav = true;
        }
        self.fav_schedule();
    }

    /// Current channel values, for retargeting an interrupted anim.
    fn fav_current(&self) -> FavKeys {
        let rest = |op: f32| vec![(0.0, op)];
        let one = vec![(0.0, 1.0)];
        let zero = vec![(0.0, 0.0)];
        match &self.fav_anim {
            Some(a) => {
                let t = a.start.elapsed().as_secs_f32().min(a.dur);
                let k = &a.keys;
                let at = |keys: &Vec<(f32, f32)>| vec![(0.0, eval_keys(keys, t))];
                FavKeys {
                    on_kx: at(&k.on_kx), on_ky: at(&k.on_ky), on_op: at(&k.on_op),
                    on_dx: at(&k.on_dx), on_dy: at(&k.on_dy),
                    off_kx: at(&k.off_kx), off_ky: at(&k.off_ky), off_op: at(&k.off_op),
                    off_dx: at(&k.off_dx), off_dy: at(&k.off_dy),
                    ring_k: at(&k.ring_k), ring_op: at(&k.ring_op),
                    glass_op: at(&k.glass_op),
                }
            }
            None => {
                let on = self.fav_is_current();
                FavKeys {
                    on_kx: one.clone(), on_ky: one.clone(), on_op: rest(if on { 1.0 } else { 0.0 }),
                    on_dx: zero.clone(), on_dy: zero.clone(),
                    off_kx: one.clone(), off_ky: one.clone(), off_op: rest(if on { 0.0 } else { 1.0 }),
                    off_dx: zero.clone(), off_dy: zero.clone(),
                    ring_k: one, ring_op: zero.clone(), glass_op: rest(1.0),
                }
            }
        }
    }

    /// Store blended keys; the one glass layer redraws per vsync
    /// evaluating them (build 19, no star surfaces to keyframe).
    fn fav_apply(&mut self, keys: FavKeys, dur: f32, bubble: bool) {
        if self.fav_anim.as_ref().is_some_and(|a| a.bubble) && !bubble {
            self.fav_bubble_from = self.fav_bubble_r;
        }
        if bubble {
            self.fav_bubble_r = 0.0;
        }
        self.fav_anim = Some(FavAnim { start: std::time::Instant::now(), dur, bubble, keys });
        self.fav_lock(dur);
        self.dirty_fav = true;
        self.fav_schedule();
        self.sync_ticker();
    }

    pub fn fav_entry_target(&self) -> f32 {
        // Open or closing: entry stays fully formed so the morph's
        // last frame lands pixel-aligned on the static entry.
        if self.fav_panel.as_ref().is_some_and(|p| !p.from_button) {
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

    /// Player start_star_anim on resident layers; re-click retargets
    /// from current values instead of waiting (player build-new 91).
    pub fn start_star_anim(&mut self, favorited: bool) {
        self.fav_visible = true;
        if !self.settings.anim.enabled {
            self.fav_anim = None;
            self.fav_anim_until = None;
            self.dirty_fav = true;
            self.fav_schedule();
            return;
        }
        let cur = self.fav_current();
        let at = |k: &Vec<(f32, f32)>| k[0].1;
        let dur = if favorited { STAR_SECONDS } else { BUBBLE_S };
        let wobble: Vec<(f32, f32)> = KEY_WOBBLE_X.iter().map(|&(t, v)| (t, v * self.scale)).collect();
        let zero: Vec<(f32, f32)> = vec![(0.0, 0.0), (dur, 0.0)];
        let keys = if favorited {
            let on_k = spring_keys(0.2, 1.0, STAR_DELAY, STAR_RESPONSE, STAR_DAMPING, STAR_S);
            FavKeys {
                on_kx: blend_keys(at(&cur.on_kx), &on_k, dur),
                on_ky: blend_keys(at(&cur.on_ky), &on_k, dur),
                on_op: blend_keys(at(&cur.on_op), KEY_FAV_ON_FADE, dur),
                on_dx: blend_keys(at(&cur.on_dx), &zero, dur),
                on_dy: blend_keys(at(&cur.on_dy), &zero, dur),
                off_kx: blend_keys(at(&cur.off_kx), KEY_FAV_OFF_SCALE, dur),
                off_ky: blend_keys(at(&cur.off_ky), KEY_FAV_OFF_SCALE, dur),
                off_op: blend_keys(at(&cur.off_op), KEY_FAV_OFF_FADE, dur),
                off_dx: blend_keys(at(&cur.off_dx), &zero, dur),
                off_dy: blend_keys(at(&cur.off_dy), &zero, dur),
                ring_k: blend_keys(at(&cur.ring_k), &spring_keys(0.3, 1.0, 0.08, 0.34, 1.0, 0.42), dur),
                ring_op: blend_keys(at(&cur.ring_op), KEY_RING_FADE, dur),
                glass_op: blend_keys(at(&cur.glass_op), &[(0.0, 1.0), (dur, 1.0)], dur),
            }
        } else {
            let off_k = spring_keys(0.35, 1.0, 0.70, 0.38, 0.52, 0.42);
            FavKeys {
                on_kx: blend_keys(at(&cur.on_kx), KEY_WOBBLE_SCALE, dur),
                on_ky: blend_keys(at(&cur.on_ky), KEY_WOBBLE_SCALE, dur),
                on_op: blend_keys(at(&cur.on_op), KEY_YELLOW_FADE, dur),
                on_dx: blend_keys(at(&cur.on_dx), &wobble, dur),
                on_dy: blend_keys(at(&cur.on_dy), &zero, dur),
                off_kx: blend_keys(at(&cur.off_kx), &off_k, dur),
                off_ky: blend_keys(at(&cur.off_ky), &off_k, dur),
                off_op: blend_keys(at(&cur.off_op), KEY_WHITE_FADE, dur),
                off_dx: blend_keys(at(&cur.off_dx), &zero, dur),
                off_dy: blend_keys(at(&cur.off_dy), &zero, dur),
                ring_k: blend_keys(at(&cur.ring_k), &[(0.0, 1.0), (dur, 1.0)], dur),
                ring_op: blend_keys(at(&cur.ring_op), &zero, dur),
                glass_op: blend_keys(at(&cur.glass_op), KEY_BUBBLE_OPACITY, dur),
            }
        };
        // Glass layer content: full circle now; bubble ticks shrink it.
        self.dirty_fav = true;
        self.fav_apply(keys, dur, !favorited);
    }

    /// Player start_pin_anim; star layer only, retargetable by click.
    pub fn start_pin_anim(&mut self, pinned: bool) {
        self.fav_visible = true;
        if !self.settings.anim.enabled {
            self.fav_anim = None;
            self.fav_anim_until = None;
            self.dirty_fav = true;
            self.fav_schedule();
            return;
        }
        let cur = self.fav_current();
        let at = |k: &Vec<(f32, f32)>| k[0].1;
        let dur = PIN_DUR;
        let kind_on = self.fav_is_current();
        let (kx, ky, dx, dy): (&[(f32, f32)], &[(f32, f32)], Vec<(f32, f32)>, Vec<(f32, f32)>) = if pinned {
            (KEY_PIN_ON_KX, KEY_PIN_ON_KY, vec![(0.0, 0.0), (0.58, 0.0)],
             KEY_PIN_ON_DY.iter().map(|&(t, v)| (t, v * self.scale)).collect())
        } else {
            (KEY_PIN_OFF_KX, KEY_PIN_OFF_KY,
             KEY_PIN_OFF_DX.iter().map(|&(t, v)| (t, v * self.scale)).collect(),
             KEY_PIN_OFF_DY.iter().map(|&(t, v)| (t, v * self.scale)).collect())
        };
        let zero: Vec<(f32, f32)> = vec![(0.0, 0.0), (dur, 0.0)];
        let one: Vec<(f32, f32)> = vec![(0.0, 1.0), (dur, 1.0)];
        let star = |cur_kx: &Vec<(f32, f32)>, cur_ky: &Vec<(f32, f32)>,
                    cur_op: &Vec<(f32, f32)>, cur_dx: &Vec<(f32, f32)>, cur_dy: &Vec<(f32, f32)>, active: bool| {
            if active {
                (blend_keys(at(cur_kx), kx, dur), blend_keys(at(cur_ky), ky, dur),
                 blend_keys(at(cur_op), &one, dur), blend_keys(at(cur_dx), &dx, dur),
                 blend_keys(at(cur_dy), &dy, dur))
            } else {
                (blend_keys(at(cur_kx), &one, dur), blend_keys(at(cur_ky), &one, dur),
                 blend_keys(at(cur_op), &zero, dur), blend_keys(at(cur_dx), &zero, dur),
                 blend_keys(at(cur_dy), &zero, dur))
            }
        };
        let (on_kx, on_ky, on_op, on_dx, on_dy) =
            star(&cur.on_kx, &cur.on_ky, &cur.on_op, &cur.on_dx, &cur.on_dy, kind_on);
        let (off_kx, off_ky, off_op, off_dx, off_dy) =
            star(&cur.off_kx, &cur.off_ky, &cur.off_op, &cur.off_dx, &cur.off_dy, !kind_on);
        let keys = FavKeys {
            on_kx, on_ky, on_op, on_dx, on_dy,
            off_kx, off_ky, off_op, off_dx, off_dy,
            ring_k: blend_keys(at(&cur.ring_k), &one, dur),
            ring_op: blend_keys(at(&cur.ring_op), &zero, dur),
            glass_op: blend_keys(at(&cur.glass_op), &one, dur),
        };
        self.dirty_fav = true;
        self.fav_apply(keys, dur, false);
    }

    /// One vsync of the unfavorite glass bubble: the resident glass
    /// layer itself grows past the ring then springs back to exactly
    /// the resting radius, refraction recomputed live. Interrupting
    /// into favorite/pin springs the radius back to full instead.
    pub fn tick_glass_bubble(&mut self) {
        let Some(a) = &self.fav_anim else { return };
        let btn = self.fav_rect();
        let full_r = btn.w / 2.0;
        let elapsed = a.start.elapsed().as_secs_f32();
        let r = if a.bubble {
            let radius = btn.w * (11.5 / 46.0);
            if elapsed < BUBBLE_PHASE {
                let t = (elapsed / BUBBLE_PHASE).clamp(0.0, 1.0);
                let ease = 1.0 - (1.0 - t).powi(3);
                radius * BUBBLE_START + (full_r * BUBBLE_GROW - radius * BUBBLE_START) * ease
            } else {
                let e = crate::glass::spring::step_response(elapsed - BUBBLE_PHASE, BUBBLE_RESPONSE, BUBBLE_DAMPING);
                full_r * BUBBLE_GROW + (full_r - full_r * BUBBLE_GROW) * e
            }
        } else if self.fav_bubble_r > 0.0 && (self.fav_bubble_r - full_r).abs() > 0.25 {
            // Interrupted bubble: spring radius back to resting.
            let e = crate::glass::spring::step_response(elapsed, BUBBLE_RESPONSE, BUBBLE_DAMPING);
            self.fav_bubble_from + (full_r - self.fav_bubble_from) * e
        } else {
            return;
        };
        self.fav_bubble_r = r;
        if let Some((layer, _region)) = self.fav_bubble_layer(r) {
            if let Some(surf) = &mut self.fav_surface {
                self.device_lost |= !self.gfx.present(surf, &layer);
            }
        }
    }

    pub fn toggle_favorite(&mut self) {
        // Player build-new 91: click stays live during the animation
        // and retargets it; only drag/wheel/middle-click are locked.
        if self.current_path.as_os_str().is_empty() {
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
        if self.fav_open() {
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
        self.fav_state = FavState::Sidebar;
        self.dirty_fav_entry = true;
        self.fav_panel = Some(FavPanel { from_button: false, motion, region, target: sb, pivot: entry, content, icon });
        self.paint_fav_icon();
        self.paint_fav_content();
        self.present_fav_panel();
        if let Some(s) = &self.fav_panel_surface {
            self.gfx.place(s, region.x, region.y, 1.0);
        }
        self.sync_ticker();
        self.redraw();
    }

    /// Right-click on the favorite button: the same neck morph
    /// and favorites page, grown out of the button itself.
    pub fn open_favorites_button(&mut self) {
        if self.fav_open() {
            return;
        }
        let btn = self.fav_rect();
        let target = self.fav_button_target();
        self.end_scroll();
        self.fav_scroll = 0.0;
        let region = self.fav_region();
        let (Ok(content), Ok(icon)) = (
            self.gfx.gpu.layer(target.w as u32, target.h as u32),
            self.gfx.gpu.layer(btn.w as u32, btn.h as u32),
        ) else {
            return;
        };
        let a = self.settings.anim;
        let mut motion = crate::glass::spring::Motion::new(true, a.duration);
        motion.damping = a.damping;
        if !a.enabled || !a.morph_menu {
            motion.finish();
        }
        self.fav_state = FavState::Button;
        self.fav_panel = Some(FavPanel { from_button: true, motion, region, target, pivot: btn, content, icon });
        // True single layer (build 16): the button's own glass
        // surface morphs into the page beside the button; no
        // second surface takes over, nothing hides/restores.
        self.paint_fav_icon();
        self.paint_fav_content();
        self.present_fav_panel();
        self.sync_ticker();
        self.redraw();
    }

    pub fn close_favorites(&mut self) {
        if !self.fav_open() {
            return;
        }
        self.fav_state = FavState::Closed;
        // Native single layer: the page morphs back into the
        // button; resident layers return only at drop (landed).
        // Return to the folder of the currently open file
        // (sidebar entry only; the button page is an overlay).
        if self.fav_panel.as_ref().is_none_or(|p| !p.from_button) {
        if let Some(parent) = self.current_path.parent().map(|p| p.to_path_buf()) {
            if parent != self.folder && parent.is_dir() {
                let want = Some(self.current_path.clone());
                self.load_folder(parent, want);
            }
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
        let from_button = self.fav_panel.as_ref().is_some_and(|p| p.from_button);
        if self.fav_panel.take().is_some() {
            if from_button && !self.fav_open() {
                // Morph landed back on the button (build 17): repaint
                // the resting button synchronously in this same turn
                // instead of dirty-flagging it for the next render,
                // which left one frame with the box still parked at
                // the morph region. draw_fav stages box + stars,
                // swaps content, commits once. dirty_fav stays set
                // so the following render re-asserts the same state.
                self.dirty_fav = true;
                self.draw_fav();
            } else if let Some(s) = &self.fav_panel_surface {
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
        if self.fav_anim.as_ref().is_some_and(|a| !a.bubble) && self.fav_bubble_r <= 0.0 {
            self.dirty_fav = true;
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
