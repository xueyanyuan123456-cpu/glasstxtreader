//! Rendering: chrome (cached glass) -> scene -> floating glass overlays.

use super::gfx::{rgb, wide, Style};
use super::view::{Kind, Panel, Widget, ROW_H};
use super::{App, FavState, Id, Layers, Menu, MenuKind};
use crate::glass::renderer::{Backdrop, GlassParams, MorphParams, Pass};
use crate::glass::spring::{Geometry, Motion, Rect};
use crate::theme::{self, Theme};
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows_numerics::Vector2;

impl App {
    fn theme(&self) -> &'static Theme {
        theme::by_id(&self.settings.page_theme)
    }

    fn make_layers(&self) -> Result<Layers> {
        let (w, h) = (self.width as u32, self.height as u32);
        let g = &self.gfx.gpu;
        Ok(Layers {
            performance: self.settings.performance_mode,
            wall: g.layer(w, h)?,
            wall_back: Backdrop::new(g, w, h, self.settings.performance_mode)?,
            chrome: g.layer(w, h)?,
            scene: g.layer(w, h)?,
            scene_back: Backdrop::new(g, w, h, self.settings.performance_mode)?,
        })
    }

    /// Wallpaper plus the resting glass panels. Rebuilt only when the
    /// layout, theme or glass settings change, so scrolling costs none
    /// of the glass shader.
    fn draw_chrome(&mut self, l: &Layers) {
        let t = self.theme();
        let g = self.settings.glass;
        self.gfx.wallpaper(&l.wall, t);
        if let Some(img) = self.wallpaper_bitmap() {
            self.gfx.cover(&l.wall, &img);
        }
        let t = self.theme();
        let _ = l.wall_back.update(&self.gfx.gpu, &l.wall.bitmap, g.blur);
        self.gfx.paint(&l.chrome, || self.gfx.image(&l.wall, 0.0, 0.0));
        let m = self.main_layout();
        let frame = (self.width, self.height);
        for r in m.sidebar.into_iter().chain(Some(m.toolbar)) {
            let Ok(panel) = self.gfx.gpu.layer(r.w as u32, r.h as u32) else { continue };
            self.gfx.glass(&panel, &l.wall_back, r, g.radius, &g, t, false, frame);
            self.gfx.over(&l.chrome, || self.gfx.image(&panel, r.x, r.y));
        }
        self.dirty_chrome = false;
    }

    fn after_page(&mut self) {
        self.refresh_press();
        if std::mem::take(&mut self.hide_menu) {
            // The real button is on screen again: drop the menu visual.
            if let Some(s) = &self.menu_surface {
                let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
                self.gfx.place(s, 0.0, 0.0, 0.0);
            }
        }
    }

    pub fn render(&mut self) {
        self.check_scroll();
        self.hide_stale_scroll_surfaces();
        if self.width < 2.0 || self.height < 2.0 {
            return;
        }
        let overlays = self.dirty_search || self.dirty_settings || self.dirty_fav_entry || self.dirty_fav_panel || self.dirty_menu;
        if !self.dirty_main && !overlays && !self.dirty_chrome && !self.dirty_fav {
            self.sync_hover_glass();
            self.sync_ime();
            return;
        }
        // Build 24: the hover block carries a copy of the widget under
        // it (text field included), so repaint it with the content.
        let content_changed = self.dirty_main || self.dirty_chrome || self.dirty_search || self.dirty_menu;
        let stale = self.layers.as_ref().is_none_or(|l| l.scene.w != self.width as u32 || l.scene.h != self.height as u32 || l.performance != self.settings.performance_mode);
        if stale {
            self.layers = self.make_layers().ok();
            self.dirty_chrome = true;
        }
        let Some(l) = self.layers.take() else {
            self.device_lost = true;
            return;
        };
        if self.dirty_chrome {
            self.draw_chrome(&l);
            self.dirty_main = true;
        }
        let mut page_drawn = false;
        if self.dirty_main {
            page_drawn = true;
            self.rebuild_rows();
            self.gfx.paint(&l.scene, || self.draw_scene(&l));
            let _ = l.scene_back.update(&self.gfx.gpu, &l.scene.bitmap, self.settings.glass.blur);
            if let Some(s) = &mut self.main_surface {
                self.device_lost |= !self.gfx.present(s, &l.scene);
            }
            // What lies behind the floating glass changed.
            self.dirty_search = self.search_open;
            self.dirty_settings = self.settings_open;
            self.dirty_fav = true;
            self.dirty_fav_entry = true;
            self.dirty_fav_panel = self.fav_panel.is_some();
            self.dirty_menu = self.menu.is_some();
            self.dirty_main = false;
        }
        self.layers = Some(l);
        // These need the layers back in place (they may render again).
        if std::mem::take(&mut page_drawn) {
            self.after_page();
        }
        if std::mem::take(&mut self.dirty_search) && self.search_open {
            self.show_panel(false, None);
        }
        if std::mem::take(&mut self.dirty_settings) && self.settings_open {
            self.show_panel(true, None);
        }
        // Panel/menu before the entry: a layout change may drop the
        // panel, and the entry must reappear in the same frame.
        if std::mem::take(&mut self.dirty_fav_panel) {
            self.refresh_fav_panel();
        }
        if std::mem::take(&mut self.dirty_menu) {
            self.refresh_menu();
        }
        if std::mem::take(&mut self.dirty_fav_entry) {
            self.draw_fav_entry_surface();
        }
        if std::mem::take(&mut self.dirty_fav) {
            self.draw_fav();
        }
        self.sync_hover_glass();
        if content_changed && self.hover_cur.is_some() && self.hover_to.is_some() {
            self.draw_hover_glass();
        }
        self.sync_sel();
        self.sync_ime();
    }

    /// Glass hover block target (window px, radius), or None.
    /// Covers sidebar rows, favorites rows/entry, search panel,
    /// menus and toolbar/sidebar buttons. Settings panel is
    /// excluded by design (flat hover stays there).
    fn hover_glass_target(&self) -> Option<(Rect, f32)> {
        if self.drag != super::Drag::None || self.press.is_some() || self.nscroll.is_some()
            || self.menu.as_ref().is_some_and(|m| !m.motion.settled())
            || self.fav_panel.as_ref().is_some_and(|p| !p.motion.settled())
        {
            return None;
        }
        let m = self.main_layout();
        match self.hover {
            Id::FileRow(i) => {
                if self.sidebar_fav() || m.sidebar.is_none() {
                    return None;
                }
                // Same-row merge: the selected glass marker owns the
                // current row, no hover feedback on top of it.
                if self.entries.get(i).is_some_and(|e| !e.is_dir && e.path == self.current_path) {
                    return None;
                }
                let r = Rect::new(m.list.x, m.list.y + i as f32 * self.s(ROW_H) - self.list_scroll + self.s(2.0),
                    m.list.w - self.s(8.0), self.s(ROW_H) - self.s(4.0));
                (r.y + r.h > m.list.y && r.y < m.list.y + m.list.h).then_some((r, self.s(12.0)))
            }
            Id::FavRow(i) => {
                if !self.fav_open() {
                    return None;
                }
                if self.favorites.list().get(i).is_some_and(|p| *p == self.current_path) {
                    return None;
                }
                let r = self.fav_row_rect(i);
                let list = self.fav_list_rect();
                (r.y + r.h > list.y && r.y < list.y + list.h).then_some((r, self.s(12.0)))
            }
            Id::FavEntry => {
                let r = self.fav_entry_rect()?;
                Some((r, self.s(self.settings.glass.radius.min(20.0))))
            }
            Id::MenuItem(i) => {
                let menu = self.menu.as_ref()?;
                let r = Rect::new(menu.rect.x + self.s(8.0),
                    menu.rect.y + self.s(8.0) + i as f32 * self.s(32.0),
                    menu.rect.w - self.s(16.0), self.s(30.0));
                Some((r, self.s(9.0)))
            }
            // Build 26: text fields get no hover block (it flashed
            // over the text every time the pointer entered).
            Id::Field(_) => None,
            id => {
                // Search panel widgets (settings excluded).
                if self.search_open {
                    let p = self.search_panel();
                    if let Some(w) = p.widgets.iter().find(|w| w.id == id && w.id != Id::Nothing) {
                        let r = Rect::new(p.rect.x + w.r.x, p.rect.y + w.r.y, w.r.w, w.r.h);
                        return Some((r, (r.h / 2.0).min(self.s(16.0))));
                    }
                }
                if self.settings_open && self.settings_panel().rect.contains(self.mouse.0, self.mouse.1) {
                    return None;
                }
                let w = m.widgets.iter().find(|w| w.id == id && w.id != Id::Nothing)?;
                Some((w.r, (w.r.h / 2.0).min(self.s(16.0))))
            }
        }
    }

    /// Player menu hover glass, true sampling (build 14): the
    /// block is ticker-driven and its glass layer is redrawn every
    /// vsync at the live rect, resampling the backdrop behind it
    /// (player moving-glass), never a baked sticker translated by
    /// keyframes. Only the small block layer repaints.
    pub fn sync_hover_glass(&mut self) {
        let target = self.hover_glass_target();
        let (to, radius) = match target {
            Some((r, rad)) => (Some(r), rad),
            None => (None, self.hover_radius),
        };
        // Discrete snap (build 15): the block sticks to the hovered
        // option; moving inside the same option never retargets it,
        // only switching options does.
        let id = to.map(|_| self.hover);
        if id == self.hover_id && to.is_some() {
            return;
        }
        if to == self.hover_to && (to.is_none() || radius == self.hover_radius) {
            self.hover_id = id;
            return;
        }
        // A block that is fading out keeps its label, instead of
        // turning into an empty slab over the button.
        if to.is_some() {
            self.hover_id = id;
        }
        self.hover_to = to;
        self.hover_radius = radius;
        if !self.settings.anim.enabled {
            self.hover_cur = to;
            self.hover_alpha = if to.is_some() { 1.0 } else { 0.0 };
            self.draw_hover_glass();
            return;
        }
        if self.hover_cur.is_none() {
            // First appearance: fade in at the target, no slide
            // from a stale position.
            self.hover_cur = to;
            self.hover_alpha = 0.0;
        }
        self.sync_ticker();
    }

    pub fn hover_moving(&self) -> bool {
        if !self.settings.anim.enabled {
            return false;
        }
        match (self.hover_cur, self.hover_to) {
            (Some(c), Some(t)) => {
                (c.x - t.x).abs() > 0.5 || (c.y - t.y).abs() > 0.5
                    || (c.w - t.w).abs() > 0.5 || (c.h - t.h).abs() > 0.5
                    || self.hover_alpha < 0.99
            }
            (Some(_), None) => self.hover_alpha > 0.01,
            _ => false,
        }
    }

    pub fn step_hover(&mut self, dt: f32) {
        if !self.hover_moving() {
            return;
        }
        // ~0.16s ease-out feel, retargetable every frame.
        let k = 1.0 - (-dt * 26.0).exp();
        match (self.hover_cur, self.hover_to) {
            (Some(c), Some(t)) => {
                let lerp = |a: f32, b: f32| a + (b - a) * k;
                // Snap x/size to the option instantly; only the row
                // switch (y) springs, so it never trails the mouse.
                let mut n = Rect::new(t.x, lerp(c.y, t.y), t.w, t.h);
                if (n.x - t.x).abs() <= 0.5 && (n.y - t.y).abs() <= 0.5
                    && (n.w - t.w).abs() <= 0.5 && (n.h - t.h).abs() <= 0.5 {
                    n = t;
                }
                self.hover_cur = Some(n);
                self.hover_alpha = (self.hover_alpha + (1.0 - self.hover_alpha) * k).min(1.0);
                if n == t && self.hover_alpha > 0.99 {
                    self.hover_alpha = 1.0;
                }
            }
            (Some(_), None) => {
                self.hover_alpha *= 1.0 - k;
                if self.hover_alpha <= 0.01 {
                    self.hover_alpha = 0.0;
                    self.hover_cur = None;
                }
            }
            _ => return,
        }
        self.draw_hover_glass();
    }

    fn draw_hover_glass(&mut self) {
        let (Some(r), true) = (self.hover_cur, self.hover_alpha > 0.0) else {
            if let Some(s) = &self.hover_surface {
                self.gfx.place(s, 0.0, 0.0, 0.0);
            }
            return;
        };
        let radius = self.hover_radius;
        let (w, h) = ((r.w as u32).max(2), (r.h as u32).max(2));
        if self.hover_layer.as_ref().is_none_or(|l| l.w != w || l.h != h) {
            self.hover_layer = self.gfx.gpu.layer(w, h).ok();
        }
        let (Some(layer), Some(l)) = (self.hover_layer.clone(), self.layers.as_ref()) else { return };
        let t = self.theme();
        // File/favorites rows: hover is demoted to a faint outline
        // (build 16) so it never competes with the selected glass
        // marker; the centre stays transparent, row text untouched.
        if matches!(self.hover_id, Some(Id::FileRow(_)) | Some(Id::FavRow(_))) {
            self.gfx.paint(&layer, || {
                self.gfx.fill(Rect::new(0.0, 0.0, r.w, r.h), radius, rgb(t.ink, 0.045));
                self.gfx.stroke(Rect::new(0.6, 0.6, r.w - 1.2, r.h - 1.2),
                    (radius - 0.6).max(0.0), rgb(t.ink, 0.18));
            });
            if let Some(s) = &mut self.hover_surface {
                self.device_lost |= !self.gfx.present(s, &layer);
                self.gfx.place(s, r.x, r.y, self.hover_alpha);
            }
            return;
        }
        let g = self.settings.glass;
        // Resample the backdrop at the live rect every frame. The
        // backdrop has no toolbar/menu text in it, so the hovered
        // content is redrawn above the glass in the same layer
        // (build 16): text always sits on top of the glass.
        self.gfx.glass(&layer, &l.scene_back, r, radius / self.scale, &g, t, true, (self.width, self.height));
        self.gfx.over(&layer, || {
            self.gfx.fill(Rect::new(0.0, 0.0, r.w, r.h), radius, rgb(0xFFFFFF, 0.02));
            self.gfx.stroke(Rect::new(0.6, 0.6, r.w - 1.2, r.h - 1.2),
                (radius - 0.6).max(0.0),
                rgb(0xFFFFFF, if t.dark { 0.55 } else { 0.85 }));
            match self.hover_id {
                Some(Id::MenuItem(i)) => {
                    if let Some(menu) = &self.menu {
                        let items = self.menu_items(menu.kind);
                        if let Some((name, on)) = items.get(i) {
                            if *on {
                                self.draw_icon("\u{2713}", Rect::new(self.s(8.0), 0.0, self.s(20.0), r.h), rgb(t.accent, 1.0));
                            }
                            self.gfx.text(name, Rect::new(self.s(32.0), 0.0, r.w - self.s(36.0), r.h), Style::Ui, rgb(t.ink, 1.0));
                        }
                    }
                }
                Some(Id::FavEntry) => {
                    self.gfx.star(self.s(22.0), r.h / 2.0, self.s(8.0), rgb(0xF5B301, 1.0), true, self.s(1.4));
                    self.gfx.text(
                        &format!("收藏夹 · {} 个", self.favorites.count()),
                        Rect::new(self.s(38.0), 0.0, r.w - self.s(48.0), r.h),
                        Style::Bold, rgb(t.ink, 0.95));
                }
                Some(id) => {
                    // Toolbar / search-panel widget content above glass.
                    let widget = if self.search_open {
                        let p = self.search_panel();
                        p.widgets.into_iter().find(|w| w.id == id)
                            .map(|w| Widget { id: w.id, r: Rect::new(p.rect.x + w.r.x - r.x, p.rect.y + w.r.y - r.y, w.r.w, w.r.h), kind: w.kind })
                    } else {
                        self.main_layout().widgets.into_iter().find(|w| w.id == id)
                            .map(|w| Widget { id: w.id, r: Rect::new(w.r.x - r.x, w.r.y - r.y, w.r.w, w.r.h), kind: w.kind })
                    };
                    if let Some(w) = widget {
                        self.draw_widget(&w, false);
                    }
                }
                None => {}
            }
        });
        if let Some(s) = &mut self.hover_surface {
            self.device_lost |= !self.gfx.present(s, &layer);
            self.gfx.place(s, r.x, r.y, self.hover_alpha);
        }
    }

    // ------------------------------------------------ selected marker
    /// Current-row rect for the glass marker (build 16), or None
    /// when there is no current row at all. Build 22: the rect is
    /// virtual — returned even when the row is off-page — so the
    /// spring always has a target and the marker slides in from
    /// the edge together with the animated list scroll instead of
    /// being cleared and teleporting. Visibility is an opacity
    /// question handled in draw_sel, not a target question.
    pub fn sel_target(&self) -> Option<Rect> {
        if self.sidebar_fav() {
            let p = self.fav_panel.as_ref()?;
            if !p.motion.settled() {
                return None;
            }
            let i = self.favorites.list().iter().position(|x| *x == self.current_path)?;
            return Some(self.fav_row_rect(i));
        }
        let m = self.main_layout();
        let list = m.list;
        if m.sidebar.is_none() {
            return None;
        }
        let i = self.entries.iter().position(|e| !e.is_dir && e.path == self.current_path)?;
        Some(Rect::new(list.x, list.y + i as f32 * self.s(ROW_H) - self.list_scroll + self.s(2.0),
            list.w - self.s(8.0), self.s(ROW_H) - self.s(4.0)))
    }

    /// List viewport the marker must stay inside; outside it the
    /// marker fades by overlap instead of painting over the
    /// toolbar or card while it travels off-page (build 22).
    fn sel_viewport(&self) -> Option<Rect> {
        if self.sidebar_fav() {
            return Some(self.fav_list_rect());
        }
        let m = self.main_layout();
        m.sidebar.map(|_| m.list)
    }

    pub fn sel_moving(&self) -> bool {
        match (self.sel_cur, self.sel_target()) {
            (Some(c), Some(t)) => (c.x - t.x).abs() > 0.5 || (c.y - t.y).abs() > 0.5
                || (c.w - t.w).abs() > 0.5 || (c.h - t.h).abs() > 0.5,
            _ => false,
        }
    }

    pub fn sync_sel(&mut self) {
        match self.sel_target() {
            None => {
                // No current row (or sidebar gone / favorites page
                // still morphing): hide, and drop the position only
                // when there is truly nothing to mark, so a morph
                // or a collapsed sidebar does not strand a stale
                // spring origin (build 22).
                if self.current_path.as_os_str().is_empty() || self.main_layout().sidebar.is_none() {
                    self.sel_cur = None;
                }
                if let Some(s) = &self.sel_surface {
                    self.gfx.place(s, 0.0, 0.0, 0.0);
                }
            }
            Some(t) => {
                if self.list_scrolling() {
                    // Native wheel scroll: the compositor moves the
                    // rows, list_scroll already holds the final
                    // offset. Track the row silently and stay
                    // hidden, so the marker neither doubles the
                    // row text nor slides after the scroll ends.
                    self.sel_cur = Some(t);
                    if let Some(s) = &self.sel_surface {
                        self.gfx.place(s, 0.0, 0.0, 0.0);
                    }
                } else if self.sel_cur.is_none() || !self.settings.anim.enabled {
                    self.sel_cur = Some(t);
                    self.draw_sel();
                } else if self.sel_moving() {
                    self.sync_ticker();
                    self.draw_sel();
                } else {
                    self.draw_sel();
                }
            }
        }
    }

    pub fn step_sel(&mut self, dt: f32) {
        let (Some(c), Some(t)) = (self.sel_cur, self.sel_target()) else { return };
        if !self.sel_moving() {
            return;
        }
        // Spring slide to the newly selected row (player current-row
        // marker), retargetable mid-flight.
        let k = 1.0 - (-dt * 16.0).exp();
        let lerp = |a: f32, b: f32| a + (b - a) * k;
        let mut n = Rect::new(lerp(c.x, t.x), lerp(c.y, t.y), lerp(c.w, t.w), lerp(c.h, t.h));
        if (n.y - t.y).abs() <= 0.5 && (n.x - t.x).abs() <= 0.5 {
            n = t;
        }
        self.sel_cur = Some(n);
        self.draw_sel();
    }

    fn draw_sel(&mut self) {
        let Some(r) = self.sel_cur else { return };
        let (w, h) = ((r.w as u32).max(2), (r.h as u32).max(2));
        if self.sel_layer.as_ref().is_none_or(|l| l.w != w || l.h != h) {
            self.sel_layer = self.gfx.gpu.layer(w, h).ok();
        }
        let (Some(layer), Some(l)) = (self.sel_layer.clone(), self.layers.as_ref()) else { return };
        let g = self.settings.glass;
        let t = self.theme();
        // Liquid glass, true backdrop sampling at the live rect,
        // parameters bound to settings.glass; row text redrawn
        // above the glass in the same layer.
        self.gfx.glass(&layer, &l.scene_back, r, self.s(12.0) / self.scale, &g, t, true, (self.width, self.height));
        self.gfx.over(&layer, || {
            self.gfx.stroke(Rect::new(0.6, 0.6, r.w - 1.2, r.h - 1.2), self.s(11.4),
                rgb(0xFFFFFF, if t.dark { 0.35 } else { 0.85 }));
            if self.sidebar_fav() {
                if let Some(path) = self.favorites.list().iter().find(|x| **x == self.current_path) {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
                    let parent = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                    self.gfx.star(self.s(16.0), r.h / 2.0, self.s(7.0), rgb(0xF5B301, 1.0), true, self.s(1.2));
                    self.gfx.text(&name, Rect::new(self.s(30.0), self.s(4.0), r.w - self.s(40.0), self.s(22.0)), Style::Bold, rgb(t.ink, 0.95));
                    self.gfx.text(&parent, Rect::new(self.s(30.0), self.s(26.0), r.w - self.s(40.0), self.s(18.0)), Style::Small, rgb(t.ink, 0.55));
                }
            } else if let Some(e) = self.entries.iter().find(|e| !e.is_dir && e.path == self.current_path) {
                let title = Rect::new(self.s(10.0), self.s(4.0), r.w - self.s(20.0), self.s(22.0));
                self.gfx.text(&e.name, title, Style::Bold, rgb(t.ink, 0.95));
                let sub = format!("{}  ·  {}", fmt_size(e.size), fmt_time(e.mtime));
                self.gfx.text(&sub, Rect::new(title.x, self.s(26.0), title.w, self.s(18.0)), Style::Small, rgb(t.ink, 0.55));
            }
        });
        // Fade by vertical overlap with the list viewport: fully
        // off-page the marker is invisible, crossing the edge it
        // slides in partial, inside it is opaque (build 22). The
        // position itself is never cleared, so the spring keeps
        // its origin across pages.
        let alpha = match self.sel_viewport() {
            Some(v) if r.h > 0.0 => {
                let overlap = (r.y + r.h).min(v.y + v.h) - r.y.max(v.y);
                (overlap / r.h).clamp(0.0, 1.0)
            }
            _ => 1.0,
        };
        if let Some(s) = &mut self.sel_surface {
            self.device_lost |= !self.gfx.present(s, &layer);
            self.gfx.place(s, r.x, r.y, alpha);
        }
    }

    fn draw_scene(&self, l: &Layers) {
        let gfx = &self.gfx;
        let t = self.theme();
        let m = self.main_layout();
        gfx.image(&l.chrome, 0.0, 0.0);
        let radius = self.s(self.settings.glass.radius);
        gfx.fill(m.card, radius, rgb(t.card, self.settings.card_opacity));
        gfx.stroke(m.card, radius, rgb(0xFFFFFF, if t.dark { 0.14 } else { 0.85 }));
        self.draw_document(m.view);
        self.draw_status(m.card);
        for w in m.widgets.iter().filter(|w| !self.hidden(w.id)) {
            self.draw_widget(w, false);
        }
        if m.sidebar.is_some() && self.nav.is_none() {
            self.draw_list(m.list);
        }
        if let Some(sp) = m.splitter {
            let h = self.s(if self.hover == Id::Splitter { 80.0 } else { 40.0 });
            gfx.fill(Rect::new(sp.x + sp.w / 2.0 - self.s(2.0), self.height / 2.0 - h / 2.0, self.s(4.0), h), self.s(2.0), rgb(t.ink, 0.22));
        }
    }

    fn draw_status(&self, card: Rect) {
        let t = self.theme();
        let r = Rect::new(card.x + self.s(16.0), card.y + card.h - self.s(30.0), card.w - self.s(32.0), self.s(26.0));
        let mut text = if self.doc_loading {
            "正在加载…".to_string()
        } else if self.doc_path.as_os_str().is_empty() {
            String::new()
        } else {
            format!("{} 字 · 已读 {}% · {}", self.doc.total(), self.progress() as i32, self.doc.encoding)
        };
        if let Some(j) = &self.job {
            if !self.search_open {
                text += &format!(" · 后台搜索 {}/{}", j.done.load(std::sync::atomic::Ordering::Relaxed), j.total);
            }
        }
        self.gfx.text(&text, r, Style::Small, rgb(t.ink, 0.6));
        let tw = self.s(120.0);
        if r.w > self.s(420.0) && !text.is_empty() {
            let track = Rect::new(r.x + r.w - tw, r.y + r.h / 2.0 - self.s(2.0), tw, self.s(4.0));
            self.gfx.fill(track, self.s(2.0), rgb(t.ink, 0.12));
            self.gfx.fill(Rect::new(track.x, track.y, tw * self.progress() / 100.0, track.h), self.s(2.0), rgb(t.accent, 0.9));
        }
    }

    fn draw_document(&self, view: Rect) {
        let gfx = &self.gfx;
        let t = self.theme();
        if self.rows.is_empty() {
            let msg = if self.doc_loading {
                "正在加载…"
            } else if self.folder_loading.is_some() {
                "正在读取文件夹…"
            } else if self.folder.as_os_str().is_empty() {
                "点击左侧「打开文件夹」开始阅读"
            } else {
                "该文件夹中没有 txt 文件"
            };
            gfx.text(msg, view, Style::Center, rgb(t.ink, 0.55));
            return;
        }
        if !self.page_scrolling() {
            self.draw_text_rows(view, self.column().0, self.scroll_y);
        }
        let max = self.max_scroll();
        if max > 0.0 && !self.page_scrolling() {
            let track = view.h - self.s(12.0);
            let th = (track * view.h / (max + view.h)).max(self.s(36.0));
            let ty = view.y + self.s(6.0) + (track - th) * (self.scroll_y / max).clamp(0.0, 1.0);
            gfx.fill(Rect::new(view.x + view.w - self.s(10.0), ty, self.s(5.0), th), self.s(2.5), rgb(t.ink, 0.28));
        }
        if let Some(a) = self.autoscroll {
            let r = Rect::new(a.x - self.s(15.0), a.y - self.s(15.0), self.s(30.0), self.s(30.0));
            gfx.fill(r, self.s(15.0), rgb(t.card, 0.9));
            gfx.stroke(r, self.s(15.0), rgb(t.accent, 1.0));
            gfx.line(a.x, a.y - self.s(7.0), a.x, a.y + self.s(7.0), self.s(1.5), rgb(t.ink, 0.9));
            for d in [-1.0, 1.0] {
                let tip = a.y + d * self.s(8.0);
                gfx.line(a.x - self.s(4.0), tip - d * self.s(4.0), a.x, tip, self.s(1.5), rgb(t.ink, 0.9));
                gfx.line(a.x + self.s(4.0), tip - d * self.s(4.0), a.x, tip, self.s(1.5), rgb(t.ink, 0.9));
            }
        }
    }

    /// Visible text rows for `scroll` inside `view` (window or layer px).
    pub fn draw_text_rows(&self, view: Rect, x: f32, scroll: f32) {
        let gfx = &self.gfx;
        let t = self.theme();
        let Some(format) = gfx.body_format(self.font_px()) else { return };
        let Some(ink) = gfx.brush(rgb(t.ink, 1.0)) else { return };
        let w = self.column().1;
        let (rh, font) = (self.row_h(), self.font_px());
        let lead = (rh - font * 1.15) / 2.0;
        let first = (((scroll - self.s(16.0)) / rh).floor().max(0.0) as usize).saturating_sub(1);
        let last = (first + (view.h / rh) as usize + 4).min(self.rows.len());
        gfx.clip(view);
        for ri in first..last {
            let row = self.rows[ri];
            let y = (view.y + self.s(16.0) + ri as f32 * rh - scroll);
            if self.match_line == Some(row.line) {
                gfx.fill(Rect::new(x - self.s(8.0), y, w + self.s(16.0), rh), self.s(6.0), rgb(t.accent, 0.18));
            }
            if row.start == row.end {
                continue;
            }
            let seg: String = self.doc.lines[row.line].chars().skip(row.start).take(row.end - row.start).collect();
            let text = wide(&seg);
            // SAFETY: plain DirectWrite/D2D calls on live objects.
            unsafe {
                let cached = self.layout_cache.borrow().get(&(row.line, row.start)).cloned();
                let layout = match cached {
                    Some(l) => l,
                    None => {
                        let Ok(l) = gfx.dwrite.CreateTextLayout(&text, &format, w * 2.0, rh * 2.0) else { continue };
                        let mut cache = self.layout_cache.borrow_mut();
                        if cache.len() > 4000 {
                            cache.clear();
                        }
                        cache.insert((row.line, row.start), l.clone());
                        l
                    }
                };
                if let Some(ranges) = self.highlights.get(&row.line) {
                    for &(a, b) in ranges {
                        let (a, b) = (a.max(row.start), b.min(row.end));
                        if a >= b {
                            continue;
                        }
                        let u16_at = |n: usize| seg.chars().take(n - row.start).map(char::len_utf16).sum::<usize>() as u32;
                        let mut hit = [DWRITE_HIT_TEST_METRICS::default(); 4];
                        let mut n = 0;
                        let (from, to) = (u16_at(a), u16_at(b));
                        if layout.HitTestTextRange(from, to - from, 0.0, 0.0, Some(&mut hit), &mut n).is_ok() {
                            for h in hit.iter().take(n.min(4) as usize) {
                                let color = if t.dark { rgb(0xC79100, 0.55) } else { rgb(0xFFD64A, 0.85) };
                                gfx.fill(Rect::new(x + h.left, y + lead, h.width, font * 1.15), self.s(3.0), color);
                            }
                        }
                    }
                }
                gfx.gpu.d2d.DrawTextLayout(Vector2 { X: x, Y: y + lead }, &layout, &ink, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT | D2D1_DRAW_TEXT_OPTIONS_NO_SNAP);
            }
        }
        gfx.unclip();
    }

    /// Virtualised: only visible rows are drawn.
    pub fn draw_rows(&self, list: Rect, scroll: f32) {
        let gfx = &self.gfx;
        let t = self.theme();
        let rh = self.s(ROW_H);
        gfx.clip(list);
        let first = (scroll / rh).max(0.0) as usize;
        let last = (first + (list.h / rh) as usize + 2).min(self.entries.len());
        for i in first..last {
            let e = &self.entries[i];
            let r = Rect::new(list.x, list.y + i as f32 * rh - scroll + self.s(2.0), list.w - self.s(8.0), rh - self.s(4.0));
            let current = !e.is_dir && e.path == self.current_path;
            let radius = self.s(12.0);
            if e.is_dir {
                gfx.fill(r, radius, rgb(t.ink, 0.045));
            }
            let title = Rect::new(r.x + self.s(10.0), r.y + self.s(4.0), r.w - self.s(20.0), self.s(22.0));
            gfx.text(&e.name, title, if current || e.is_dir { Style::Bold } else { Style::Ui }, rgb(t.ink, 0.95));
            let sub = if e.is_dir {
                "文件夹 ›".to_string()
            } else {
                format!("{}  ·  {}", fmt_size(e.size), fmt_time(e.mtime))
            };
            gfx.text(&sub, Rect::new(title.x, r.y + self.s(26.0), title.w, self.s(18.0)), Style::Small, rgb(t.ink, 0.55));
        }
        gfx.unclip();
    }

    fn draw_list(&self, list: Rect) {
        let gfx = &self.gfx;
        let t = self.theme();
        if !self.list_scrolling() {
            self.draw_rows(list, self.list_scroll);
        }
        let max = self.list_max();
        if max > 0.0 && !self.list_scrolling() {
            let th = (list.h * list.h / (max + list.h)).max(self.s(32.0));
            let ty = list.y + (list.h - th) * (self.list_scroll / max).clamp(0.0, 1.0);
            gfx.fill(Rect::new(list.x + list.w - self.s(5.0), ty, self.s(4.0), th), self.s(2.0), rgb(t.ink, 0.3));
        }
    }

    /// `flat_hover`: settings panel keeps its flat hover fill;
    /// everywhere else the glass hover block owns hover (build 13).
    pub fn draw_widget(&self, w: &Widget, flat_hover: bool) {
        let gfx = &self.gfx;
        let t = self.theme();
        let r = w.r;
        let hover = flat_hover && w.id != Id::Nothing && self.hover == w.id;
        match &w.kind {
            Kind::Pill(label, active) => {
                let radius = r.h.min(self.s(36.0)) / 2.0;
                if *active {
                    gfx.fill(r, radius, rgb(t.accent, if hover { 0.95 } else { 0.85 }));
                } else {
                    let base = if t.dark { 0.09 } else { 0.42 };
                    gfx.fill(r, radius, rgb(0xFFFFFF, if hover { base + 0.25 } else { base }));
                }
                gfx.stroke(r, radius, rgb(0xFFFFFF, if t.dark { 0.18 } else { 0.8 }));
                self.draw_icon(label, r, if *active { rgb(0xFFFFFF, 1.0) } else { rgb(t.ink, 0.95) });
            }
            Kind::Label(s, style) => gfx.text(s, r, *style, rgb(t.ink, if *style == Style::Small { 0.62 } else { 0.92 })),
            Kind::Slider(label, value, frac) => {
                gfx.text(label, Rect::new(r.x, r.y, r.w * 0.36, r.h), Style::Ui, rgb(t.ink, 0.9));
                let track = slider_track(r);
                let line = Rect::new(track.x, r.y + r.h / 2.0 - self.s(2.0), track.w, self.s(4.0));
                gfx.fill(line, self.s(2.0), rgb(t.ink, 0.15));
                gfx.fill(Rect::new(line.x, line.y, line.w * frac, line.h), self.s(2.0), rgb(t.accent, 0.95));
                let knob = Rect::new(line.x + line.w * frac - self.s(8.0), r.y + r.h / 2.0 - self.s(8.0), self.s(16.0), self.s(16.0));
                gfx.fill(knob, self.s(8.0), rgb(0xFFFFFF, 1.0));
                gfx.stroke(knob, self.s(8.0), rgb(t.accent, 0.8));
                gfx.text(value, Rect::new(r.x + r.w * 0.86, r.y, r.w * 0.14, r.h), Style::Small, rgb(t.ink, 0.75));
            }
            Kind::Field(i) => self.draw_field(*i, r),
            Kind::Swatch(i) => {
                let th = &theme::THEMES[*i];
                let radius = self.s(12.0);
                gfx.fill(r, radius, rgb(th.bg[1], 1.0));
                gfx.fill(Rect::new(r.x + self.s(6.0), r.y + self.s(6.0), r.w * 0.34, r.h * 0.3), self.s(6.0), rgb(th.blobs[0], 1.0));
                gfx.fill(Rect::new(r.x + r.w * 0.55, r.y + self.s(6.0), r.w * 0.34, r.h * 0.3), self.s(6.0), rgb(th.blobs[1], 1.0));
                gfx.text(th.name, Rect::new(r.x, r.y + r.h * 0.45, r.w, r.h * 0.5), Style::Center, rgb(th.ink, 1.0));
                let on = th.id == self.settings.page_theme;
                gfx.stroke(r, radius, if on || hover { rgb(t.accent, 1.0) } else { rgb(t.ink, 0.15) });
                if on {
                    gfx.stroke(Rect::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0), radius, rgb(t.accent, 1.0));
                }
            }
        }
    }

    fn draw_field(&self, i: usize, r: Rect) {
        let gfx = &self.gfx;
        let t = self.theme();
        let f = &self.fields[i];
        let focused = self.focus == Some(i) && self.search_enabled[i];
        let radius = self.s(10.0);
        gfx.fill(r, radius, rgb(t.card, if self.search_enabled[i] { 0.96 } else { 0.5 }));
        gfx.stroke(r, radius, if focused { rgb(t.accent, 1.0) } else { rgb(t.ink, 0.18) });
        let inner = Rect::new(r.x + self.s(8.0), r.y, r.w - self.s(16.0), r.h);
        let composing = if focused { self.composing.as_str() } else { "" };
        if f.chars.is_empty() && composing.is_empty() {
            // Placeholder stays while focused (build 23), caret
            // blinks over it.
            gfx.text(&format!("关键词 {}", i + 1), inner, Style::Ui, rgb(t.ink, 0.4));
            if focused && f.caret_visible() {
                gfx.fill(Rect::new(inner.x, r.y + self.s(9.0), self.s(1.5), r.h - self.s(18.0)), 0.0, rgb(t.accent, 1.0));
            }
            f.scroll.set(0.0);
            return;
        }
        let width_of = |a: usize, b: usize| -> f32 {
            let txt: String = f.chars[a.min(f.chars.len())..b.min(f.chars.len())].iter().collect();
            gfx.text_width(&txt, Style::Ui)
        };
        // Build 24: while composing, the selection is what the result
        // will replace, so it is not shown next to the pinyin.
        let (sel_lo, sel_hi) = f.selection();
        let (caret, tail) = if composing.is_empty() {
            let c = f.caret.min(f.chars.len());
            (c, c)
        } else {
            (sel_lo, sel_hi)
        };
        let caret_x = width_of(0, caret);
        let comp_w = gfx.text_width(composing, Style::Ui);
        let comp_caret_w = if composing.is_empty() {
            0.0
        } else {
            let units: Vec<u16> = composing.encode_utf16().take(self.composing_cursor).collect();
            gfx.text_width(&String::from_utf16_lossy(&units), Style::Ui)
        };
        // Horizontal scroll follows caret + composition; Home
        // (caret 0) scrolls back to the start.
        let mut off = f.scroll.get();
        if caret_x + comp_w - off > inner.w - self.s(4.0) {
            off = caret_x + comp_w - inner.w + self.s(4.0);
        }
        if caret_x - off < 0.0 {
            off = caret_x;
        }
        off = off.max(0.0);
        f.scroll.set(off);
        gfx.clip(inner);
        let (lo, hi) = if f.all && focused { (0, f.chars.len()) } else { f.selection() };
        if focused && lo != hi && composing.is_empty() {
            // Selection width is the selected text only; the
            // composition string is not part of it.
            let x0 = inner.x - off + width_of(0, lo);
            let w = width_of(lo, hi);
            gfx.fill(Rect::new(x0, r.y + self.s(8.0), w, r.h - self.s(16.0)), 2.0, rgb(t.accent, 0.3));
        }
        let ink = rgb(t.ink, if self.search_enabled[i] { 1.0 } else { 0.45 });
        let before: String = f.chars[..caret].iter().collect();
        let after: String = f.chars[tail..].iter().collect();
        let shown = format!("{before}{composing}{after}");
        gfx.text(&shown, Rect::new(inner.x - off, inner.y, inner.w + off + self.s(2000.0), inner.h), Style::Ui, ink);
        if focused {
            if !composing.is_empty() {
                gfx.fill(Rect::new(inner.x - off + caret_x, r.y + r.h - self.s(9.0), comp_w, self.s(1.0)), 0.0, rgb(t.accent, 1.0));
            }
            if (lo == hi || !composing.is_empty()) && f.caret_visible() {
                gfx.fill(Rect::new(inner.x - off + caret_x + comp_caret_w, r.y + self.s(9.0), self.s(1.5), r.h - self.s(18.0)), 0.0, rgb(t.accent, 1.0));
            }
        }
        gfx.unclip();
    }

    fn cached_layer(&self, slot: usize, w: f32, h: f32) -> Option<crate::glass::renderer::Layer> {
        let (w, h) = ((w as u32).max(2), (h as u32).max(2));
        let mut cache = self.panel_cache.borrow_mut();
        if cache[slot].as_ref().is_none_or(|l| l.w != w || l.h != h) {
            cache[slot] = self.gfx.gpu.layer(w, h).ok();
        }
        cache[slot].clone()
    }

    /// Glass panel + widgets into an offscreen layer.
    pub fn panel_layer(&self, p: &Panel) -> Option<crate::glass::renderer::Layer> {
        let l = self.layers.as_ref()?;
        let layer = self.cached_layer(self.settings_open as usize, p.rect.w, p.rect.h)?;
        let g = self.settings.glass;
        self.gfx.glass(&layer, &l.scene_back, p.rect, g.radius, &g, self.theme(), true, (self.width, self.height));
        let scrolling = self.panel_scrolling(self.settings_open);
        self.gfx.over(&layer, || {
            let top = p.body.y;
            // Head widgets live only on the header surface (build
            // 22); drawing them here too doubled the title text
            // once the opaque header backing came off.
            if !scrolling {
                self.gfx.clip(p.body);
                for w in p.widgets.iter().skip(p.head).filter(|w| w.r.y + w.r.h > top) {
                    self.draw_widget(w, self.settings_open);
                }
                self.gfx.unclip();
            }
            if p.max_scroll > 0.0 && !scrolling {
                let th = p.body.h * p.body.h / (p.body.h + p.max_scroll);
                let off = self.panel_offset(p);
                let y = p.body.y + (p.body.h - th) * off / p.max_scroll;
                self.gfx.fill(Rect::new(p.rect.w - self.s(7.0), y, self.s(4.0), th), self.s(2.0), rgb(self.theme().ink, 0.3));
            }
        });
        Some(layer)
    }

    fn panel_offset(&self, p: &Panel) -> f32 {
        let s = if self.settings_open { self.settings_scroll } else { self.search_scroll };
        s.min(p.max_scroll)
    }

    fn show_panel(&mut self, settings: bool, animate: Option<()>) {
        let p = if settings { self.settings_panel() } else { self.search_panel() };
        self.present_panel_header(settings, &p);
        let Some(layer) = self.panel_layer(&p) else { return };
        let slot = if settings { &mut self.settings_surface } else { &mut self.search_surface };
        if let Some(s) = slot {
            self.device_lost |= !self.gfx.present(s, &layer);
            if animate.is_some() {
                self.gfx.animate_in(s, p.rect.x, p.rect.y, &self.settings.anim);
            } else if self.drag == super::Drag::None || matches!(self.drag, super::Drag::SearchPanel(..)) {
                // Keep position in step with the window without restarting
                // an animation that may still be running.
                self.gfx.move_to(s, p.rect.x, p.rect.y);
            }
        }
    }

    /// Header strip (title + close) on its own surface stacked
    /// above the native-scroll container, so scrolling body
    /// content can never paint over the title (build 14).
    /// Build 22: no opaque backing and no second glass pass. The
    /// pierce-through root cause was body widgets counted as
    /// header by position, fixed by the fixed head count
    /// (build 16/17), and the scroll container clips to the body
    /// rect, so body rows cannot enter the strip. The panel
    /// surface underneath already paints the one glass material
    /// (settings.glass) across the whole panel including this
    /// strip; this layer only carries the head widgets on
    /// transparency, so the top reads as the same glass as the
    /// rest instead of a white slab.
    pub fn panel_header_layer(&self, settings: bool, p: &Panel) -> Option<crate::glass::renderer::Layer> {
        let hh = p.body.y.max(2.0);
        let layer = self.gfx.gpu.layer(p.rect.w as u32, hh as u32).ok()?;
        self.gfx.paint(&layer, || {
            for w in p.widgets.iter().take(p.head) {
                self.draw_widget(w, settings);
            }
        });
        Some(layer)
    }

    pub fn present_panel_header(&mut self, settings: bool, p: &Panel) {
        let Some(layer) = self.panel_header_layer(settings, p) else { return };
        let slot = if settings { &mut self.settings_header_surface } else { &mut self.search_header_surface };
        if let Some(s) = slot {
            self.device_lost |= !self.gfx.present(s, &layer);
            self.gfx.place(s, p.rect.x, p.rect.y, 1.0);
        }
    }

    pub fn show_search_surface(&mut self) {
        self.render();
        self.show_panel(false, Some(()));
    }
    pub fn show_settings_surface(&mut self) {
        self.render();
        self.show_panel(true, Some(()));
    }

    pub fn toast_layer(&self, text: &str) -> Option<(crate::glass::renderer::Layer, Rect)> {
        let l = self.layers.as_ref()?;
        let card = self.main_layout().card;
        let w = (self.gfx.text_width(text, Style::Center) + self.s(48.0)).min(card.w - self.s(24.0));
        let r = Rect::new(card.x + (card.w - w) / 2.0, card.y + self.s(14.0), w, self.s(48.0));
        let layer = self.gfx.gpu.layer(r.w as u32, r.h as u32).ok()?;
        let g = self.settings.glass;
        self.gfx.glass(&layer, &l.scene_back, r, 16.0, &g, self.theme(), true, (self.width, self.height));
        self.gfx.over(&layer, || self.gfx.text(text, Rect::new(0.0, 0.0, r.w, r.h), Style::Center, rgb(self.theme().ink, 1.0)));
        Some((layer, r))
    }

    /// Filename capsule on file switches, player-style: glass
    /// pill slides down from the card top on a spring, holds,
    /// then slides back up fading out. One compositor animation;
    /// a rapid re-switch retargets from the current position and
    /// alpha instead of restarting (no flash). Never takes input
    /// and never moves the file list (no centering).
    pub fn draw_toast(&mut self) {
        let Some(text) = self.toast.clone() else { return };
        let Some((layer, r)) = self.toast_layer(&text) else { return };
        let a = self.settings.anim;
        let rise = self.s(20.0);
        // Current offset/alpha of a running toast, if any.
        let (cur_y, cur_a) = match self.toast_anim {
            Some((start, from_y, rest_y)) => {
                let t = start.elapsed().as_secs_f32();
                let y = super::motion::eval_keys(
                    &[(0.0, from_y), (0.30, rest_y), (0.92, rest_y), (1.18, rest_y - rise)], t);
                let al = super::motion::eval_keys(
                    &[(0.0, 0.0), (0.16, 1.0), (0.92, 1.0), (1.18, 0.0)], t);
                (y, al)
            }
            None => (r.y - rise, 0.0),
        };
        if let Some(s) = &mut self.toast_surface {
            self.device_lost |= !self.gfx.present(s, &layer);
            if !a.enabled {
                self.gfx.place(s, r.x, r.y, 1.0);
                self.gfx.fade(s, &[(0.0, 1.0), (0.9, 1.0), (1.05, 0.0)]);
            } else {
                self.gfx.set(s, r.x, cur_y, cur_a);
                self.gfx.keys_offset_y(s, &[
                    (0.0, cur_y), (0.30, r.y), (0.92, r.y), (1.18, r.y - rise),
                ]);
                self.gfx.keys_opacity(s, &[
                    (0.0, cur_a), (0.16, 1.0), (0.92, 1.0), (1.18, 0.0),
                ]);
                self.gfx.commit();
            }
        }
        self.toast_anim = Some((std::time::Instant::now(), cur_y, r.y));
    }


    // ------------------------------------------------------ favorites
    /// Body-only picture for native panel scrolling (transparent, the
    /// glass panel surface underneath provides the backdrop).
    pub fn panel_body_layer(&self, settings: bool, top: f32, height: f32) -> Option<crate::glass::renderer::Layer> {
        let p = if settings { self.settings_panel_at(0.0) } else { self.search_panel_at(0.0) };
        let layer = self.gfx.gpu.layer(p.body.w as u32, height as u32).ok()?;
        self.gfx.paint(&layer, || {
            self.gfx.clip(Rect::new(0.0, 0.0, p.body.w, height));
            // Body widgets by fixed header count (build 17), same as
            // panel_layer: position filtering let scrolled body rows
            // count as header content and paint over the title.
            for w in p.widgets.iter().skip(p.head) {
                let local = Widget {
                    id: w.id,
                    r: Rect::new(w.r.x - p.body.x, w.r.y - p.body.y - top, w.r.w, w.r.h),
                    kind: match &w.kind {
                        Kind::Pill(s, a) => Kind::Pill(s.clone(), *a),
                        Kind::Label(s, st) => Kind::Label(s.clone(), *st),
                        Kind::Slider(a, b, f) => Kind::Slider(a.clone(), b.clone(), *f),
                        Kind::Field(i) => Kind::Field(*i),
                        Kind::Swatch(i) => Kind::Swatch(*i),
                    },
                };
                self.draw_widget(&local, settings);
            }
            self.gfx.unclip();
        });
        Some(layer)
    }

    /// Resting favorites entry: the same liquid-glass shader, backdrop
    /// sampling and settings.glass parameters as the morph panel, so
    /// the open/close hand-off frame does not change material and the
    /// text behind stays visible through it.
    pub fn fav_entry_layer(&self) -> Option<(crate::glass::renderer::Layer, Rect)> {
        // Hidden while open AND while the closing morph is still
        // shrinking into it; drop_fav_panel reveals it aligned.
        if self.sidebar_fav()
            || self.fav_panel.as_ref().is_some_and(|p| !p.from_button)
            || self.fav_entry <= 0.003
        {
            return None;
        }
        let r = self.fav_entry_rect()?;
        let l = self.layers.as_ref()?;
        let layer = self.cached_layer(6, r.w, r.h)?;
        let g = self.settings.glass;
        let t = self.theme();
        let radius = self.s(g.radius.min(20.0));
        let opacity = (g.opacity + 0.30).min(0.92);
        let glass = GlassParams {
            client: r.array(),
            shape: [0.0, 0.0, r.w, r.h],
            frame_radius_unit: [self.width, self.height, radius, self.scale],
            look: [if t.dark { 0.35 } else { 0.0 }, g.frost, g.refraction, g.dispersion],
            tint: if t.dark { [0.10, 0.11, 0.15, opacity] } else { [1.0, 1.0, 1.0, opacity] },
            extra: [g.vibrancy, g.rim, g.lens, g.edge_dim],
        };
        let _ = self.gfx.fx.draw(&self.gfx.gpu, &layer.tex, &l.scene_back, &glass, Pass::Rest);
        self.gfx.over(&layer, || {
            self.gfx.star(self.s(22.0), r.h / 2.0, self.s(8.0), rgb(0xF5B301, 1.0), true, self.s(1.4));
            self.gfx.text(
                &format!("收藏夹 · {} 个", self.favorites.count()),
                Rect::new(self.s(38.0), 0.0, r.w - self.s(48.0), r.h),
                Style::Bold,
                rgb(t.ink, 0.95),
            );
        });
        Some((layer, r))
    }

    pub fn draw_fav_entry_surface(&mut self) {
        let a = self.fav_entry.clamp(0.0, 1.0);
        match self.fav_entry_layer() {
            Some((layer, r)) => {
                let y = r.y + (1.0 - a) * self.s(18.0);
                if let Some(s) = &mut self.fav_entry_surface {
                    self.device_lost |= !self.gfx.present(s, &layer);
                    self.gfx.place(s, r.x, y, a);
                }
            }
            None => {
                if let Some(s) = &self.fav_entry_surface {
                    self.gfx.place(s, 0.0, 0.0, 0.0);
                }
            }
        }
    }

    /// Fixed region of the one favorite glass (build 19): union of
    /// the button and its beside page plus margin, clamped to the
    /// window. The swapchain is always this size at rest, during
    /// the morph and at landing, so nothing ever ResizeBuffers at
    /// a hand-off (build 17 close misalignment root cause).
    pub fn fav_region(&self) -> Rect {
        let btn = self.fav_rect();
        let target = self.fav_button_target();
        let m = self.s(24.0);
        let x0 = (target.x.min(btn.x) - m).max(0.0).floor();
        let y0 = (target.y.min(btn.y) - m).max(0.0).floor();
        let x1 = ((target.x + target.w).max(btn.x + btn.w) + m).min(self.width).ceil();
        let y1 = ((target.y + target.h).max(btn.y + btn.h) + m).min(self.height).ceil();
        Rect::new(x0, y0, (x1 - x0).max(2.0), (y1 - y0).max(2.0))
    }

    /// Star glyphs drawn into the same layer as the glass (build
    /// 19: one set of stars, evaluated from the anim keys per
    /// vsync; no resident star surfaces, no second set to swap).
    fn draw_fav_stars(&self, cx: f32, cy: f32) {
        let btn = self.fav_rect();
        let radius = btn.w * (11.5 / 46.0);
        let t = self.theme();
        match &self.fav_anim {
            Some(a) => {
                let e = a.start.elapsed().as_secs_f32().min(a.dur);
                let k = &a.keys;
                let ev = super::motion::eval_keys;
                let on_op = ev(&k.on_op, e);
                if on_op > 0.003 {
                    self.gfx.star_scaled(cx + ev(&k.on_dx, e), cy + ev(&k.on_dy, e), radius,
                        ev(&k.on_kx, e), ev(&k.on_ky, e), rgb(0xF5B301, on_op), true, self.s(1.6));
                }
                let off_op = ev(&k.off_op, e);
                if off_op > 0.003 {
                    self.gfx.star_scaled(cx + ev(&k.off_dx, e), cy + ev(&k.off_dy, e), radius,
                        ev(&k.off_kx, e), ev(&k.off_ky, e), rgb(t.ink, 0.85 * off_op), false, self.s(1.8));
                }
                let ring_op = ev(&k.ring_op, e);
                if ring_op > 0.003 {
                    let r = radius * 1.75 * ev(&k.ring_k, e);
                    self.gfx.ring(cx, cy, r, rgb(0xF5B301, 0.95 * ring_op), radius * 0.16);
                    for i in 0..8 {
                        let a2 = i as f32 * std::f32::consts::FRAC_PI_4 + 0.39;
                        let dr = radius * 0.15;
                        self.gfx.fill(Rect::new(cx + a2.cos() * radius * 2.3 * ev(&k.ring_k, e) - dr,
                            cy + a2.sin() * radius * 2.3 * ev(&k.ring_k, e) - dr, dr * 2.0, dr * 2.0),
                            dr, rgb(0xF5B301, 0.95 * ring_op));
                    }
                }
            }
            None => {
                if self.fav_is_current() {
                    self.gfx.star(cx, cy, radius, rgb(0xF5B301, 1.0), true, self.s(1.6));
                } else {
                    self.gfx.star(cx, cy, radius, rgb(t.ink, 0.85), false, self.s(1.8));
                }
            }
        }
    }

    fn fav_glass_op(&self) -> f32 {
        match &self.fav_anim {
            Some(a) => super::motion::eval_keys(&a.keys.glass_op, a.start.elapsed().as_secs_f32().min(a.dur)),
            None => 1.0,
        }
    }

    /// The one favorite glass at rest: circle + hover + pin dot +
    /// star, all in the fixed region layer; rest transparent.
    pub fn fav_layer(&self) -> Option<(crate::glass::renderer::Layer, Rect)> {
        let l = self.layers.as_ref()?;
        let btn = self.fav_rect();
        let region = self.fav_region();
        let layer = self.cached_layer(3, region.w, region.h)?;
        let g = self.settings.glass;
        let t = self.theme();
        let shape = Rect::new(btn.x - region.x, btn.y - region.y, btn.w, btn.h);
        let opacity = (g.opacity + 0.30).min(0.92) * self.fav_glass_op();
        let glass = GlassParams {
            client: region.array(),
            shape: shape.array(),
            frame_radius_unit: [self.width, self.height, btn.w / 2.0, self.scale],
            look: [if t.dark { 0.35 } else { 0.0 }, g.frost, g.refraction, g.dispersion],
            tint: if t.dark { [0.10, 0.11, 0.15, opacity] } else { [1.0, 1.0, 1.0, opacity] },
            extra: [g.vibrancy, g.rim, g.lens, g.edge_dim],
        };
        let _ = self.gfx.fx.draw(&self.gfx.gpu, &layer.tex, &l.scene_back, &glass, Pass::Rest);
        let (cx, cy) = (shape.x + btn.w / 2.0, shape.y + btn.h / 2.0);
        self.gfx.over(&layer, || {
            if self.fav_hover {
                self.gfx.fill(shape, btn.w / 2.0, rgb(0xFFFFFF, 0.10));
            }
            if self.settings.fav_pinned && self.settings.fav_pin_dot {
                let pr = self.s(3.5);
                self.gfx.fill(Rect::new(cx + btn.w * 0.30, cy - btn.w * 0.42, pr * 2.0, pr * 2.0), pr, rgb(t.accent, 1.0));
            }
            self.draw_fav_stars(cx, cy);
        });
        Some((layer, region))
    }

    /// Glass bubble at radius `r` in the same fixed region layer.
    pub fn fav_bubble_layer(&self, r: f32) -> Option<(crate::glass::renderer::Layer, Rect)> {
        let l = self.layers.as_ref()?;
        let btn = self.fav_rect();
        let region = self.fav_region();
        let layer = self.cached_layer(5, region.w, region.h)?;
        let g = self.settings.glass;
        let t = self.theme();
        let (cx, cy) = (btn.x - region.x + btn.w / 2.0, btn.y - region.y + btn.h / 2.0);
        if r > 1.0 {
            let shape = Rect::new(cx - r, cy - r, r * 2.0, r * 2.0);
            let opacity = (g.opacity + 0.30).min(0.92) * self.fav_glass_op();
            let glass = GlassParams {
                client: region.array(),
                shape: shape.array(),
                frame_radius_unit: [self.width, self.height, r, self.scale],
                look: [if t.dark { 0.35 } else { 0.0 }, g.frost, g.refraction, g.dispersion],
                tint: if t.dark { [0.10, 0.11, 0.15, opacity] } else { [1.0, 1.0, 1.0, opacity] },
                extra: [g.vibrancy, g.rim, g.lens, g.edge_dim],
            };
            let _ = self.gfx.fx.draw(&self.gfx.gpu, &layer.tex, &l.scene_back, &glass, Pass::Rest);
            self.gfx.over(&layer, || {
                if self.fav_hover {
                    self.gfx.fill(shape, r, rgb(0xFFFFFF, 0.10));
                }
                if self.settings.fav_pinned && self.settings.fav_pin_dot {
                    let pr = self.s(3.5);
                    self.gfx.fill(Rect::new(cx + btn.w * 0.30, cy - btn.w * 0.42, pr * 2.0, pr * 2.0), pr, rgb(t.accent, 1.0));
                }
                self.draw_fav_stars(cx, cy);
            });
        } else {
            self.gfx.paint(&layer, || {
                if self.settings.fav_pinned && self.settings.fav_pin_dot {
                    let pr = self.s(3.5);
                    self.gfx.fill(Rect::new(cx + btn.w * 0.30, cy - btn.w * 0.42, pr * 2.0, pr * 2.0), pr, rgb(t.accent, 1.0));
                }
                self.draw_fav_stars(cx, cy);
            });
        }
        Some((layer, region))
    }

    pub fn draw_fav(&mut self) {
        // Build 19 pure native: one glass, one fixed-region surface.
        // While the button page exists the same surface shows the
        // morph; nothing repaints it as a button, nothing swaps.
        if self.fav_panel.as_ref().is_some_and(|p| p.from_button) {
            self.fav_pending = None;
            return;
        }
        let pending = self.fav_pending.take();
        if !self.fav_visible && pending.is_none() && self.fav_anim.is_none() {
            if let Some(v) = &self.fav_box {
                self.gfx.fav_box_place(v, 0.0, 0.0, 0.0);
            }
            return;
        }
        if self.fav_anim.is_none() {
            self.fav_bubble_r = 0.0;
        }
        let bubbling = self.fav_anim.as_ref().is_some_and(|a| a.bubble)
            || (self.fav_anim.is_some() && self.fav_bubble_r > 0.0);
        if bubbling {
            return; // bubble ticks own the layer
        }
        let Some((layer, region)) = self.fav_layer() else { return };
        let btn = self.fav_rect();
        let (cx, cy) = (btn.x - region.x + btn.w / 2.0, btn.y - region.y + btn.h / 2.0);
        let a = self.settings.anim;
        let rise = self.s(14.0);
        let locked = self.fav_locked();
        let visible = self.fav_visible;
        if let Some(s) = &mut self.fav_surface {
            self.gfx.set(s, 0.0, 0.0, 1.0);
            self.device_lost |= !self.gfx.present(s, &layer);
        }
        if let Some(v) = &self.fav_box {
            match pending {
                Some(super::motion::FavMotion::Show) => {
                    self.gfx.fav_box_animate(v, region.x, region.y, cx, cy, true, rise, &a);
                }
                Some(super::motion::FavMotion::Hide) => {
                    self.gfx.fav_box_animate(v, region.x, region.y, cx, cy, false, rise, &a);
                }
                None => {
                    if !locked {
                        self.gfx.fav_box_place(v, region.x, region.y, if visible { 1.0 } else { 0.0 });
                    }
                }
            }
        }
    }

    /// Favorites page rect grown from the button (build 15,
    /// native single layer): the page contains the button's own
    /// spot, so the one glass morphs button -> page in place.
    /// No beside-page, no yield, no second layer to overlap.
    pub fn fav_button_target(&self) -> Rect {
        // Build 16: page lands BESIDE the button, toward the window
        // interior; the button's own spot is vacated, never covered.
        let btn = self.fav_rect();
        let m = self.s(12.0);
        let gap = self.s(14.0);
        let w = self.s(380.0).min((self.width - m * 2.0).max(self.s(200.0)));
        let h = self.s(540.0).min((self.height - m * 2.0).max(self.s(240.0)));
        let x = if btn.x + btn.w / 2.0 > self.width / 2.0 {
            btn.x - gap - w
        } else {
            btn.x + btn.w + gap
        };
        let y = btn.y + btn.h / 2.0 - h / 2.0;
        let x = x.clamp(m.min((self.width - w).max(0.0)), (self.width - w - m).max(m.min((self.width - w).max(0.0))));
        let y = y.clamp(m.min((self.height - h).max(0.0)), (self.height - h - m).max(m.min((self.height - h).max(0.0))));
        Rect::new(x.round(), y.round(), w.round(), h.round())
    }

    pub fn paint_fav_icon(&self) {
        // Content only, no baked background: the morph shader supplies
        // the same glass as the resting entry, so the last closing
        // frame and the static entry are the same material.
        let Some(panel) = &self.fav_panel else { return };
        let e = panel.pivot;
        if panel.from_button {
            // The button itself: gold star (fav state), no text.
            let on = self.fav_is_current();
            self.gfx.paint(&panel.icon, || {
                let t = self.theme();
                let c = e.w / 2.0;
                if on {
                    self.gfx.star(c, c, e.w * (11.5 / 46.0), rgb(0xF5B301, 1.0), true, self.s(1.6));
                } else {
                    self.gfx.star(c, c, e.w * (11.5 / 46.0), rgb(t.ink, 0.85), false, self.s(1.8));
                }
            });
            return;
        }
        self.gfx.paint(&panel.icon, || {
            let t = self.theme();
            let r = Rect::new(0.0, 0.0, e.w, e.h);
            self.gfx.star(self.s(22.0), r.h / 2.0, self.s(8.0), rgb(0xF5B301, 1.0), true, self.s(1.4));
            self.gfx.text(
                &format!("收藏夹 · {} 个", self.favorites.count()),
                Rect::new(self.s(38.0), 0.0, r.w - self.s(48.0), r.h),
                Style::Bold,
                rgb(t.ink, 0.95),
            );
        });
    }

    /// Favorites list content (no glass; the morph shader adds it).
    pub fn paint_fav_content(&self) {
        let Some(panel) = &self.fav_panel else { return };
        let t = self.theme();
        let (w, h) = (panel.target.w, panel.target.h);
        let pad = self.s(10.0);
        self.gfx.paint(&panel.content, || {
            self.gfx.text("收藏夹", Rect::new(pad + self.s(4.0), pad, w - pad * 2.0, self.s(28.0)), Style::Title, rgb(t.ink, 0.95));
            self.gfx.text(
                &format!("{} 个收藏 · 点条目打开", self.favorites.count()),
                Rect::new(pad + self.s(4.0), pad + self.s(28.0), w - pad * 2.0, self.s(20.0)),
                Style::Small,
                rgb(t.ink, 0.6),
            );
            let list = self.fav_list_rect();
            self.gfx.clip(Rect::new(0.0, list.y - panel.target.y, w, list.h));
            if self.favorites.count() == 0 {
                self.gfx.text("还没有收藏，点右下角星星收藏当前文件", Rect::new(pad, list.y - panel.target.y, w - pad * 2.0, self.s(40.0)), Style::Center, rgb(t.ink, 0.55));
            }
            for (i, path) in self.favorites.list().iter().enumerate() {
                let r = self.fav_row_rect(i);
                let local = Rect::new(r.x - panel.target.x, r.y - panel.target.y, r.w, r.h);
                if local.y + local.h < list.y - panel.target.y || local.y > list.y - panel.target.y + list.h {
                    continue;
                }
                let current = *path == self.current_path;
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
                self.gfx.star(local.x + self.s(16.0), local.y + local.h / 2.0, self.s(7.0), rgb(0xF5B301, 1.0), true, self.s(1.2));
                self.gfx.text(&name, Rect::new(local.x + self.s(30.0), local.y + self.s(4.0), local.w - self.s(40.0), self.s(22.0)), if current { Style::Bold } else { Style::Ui }, rgb(t.ink, 0.95));
                let parent = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                self.gfx.text(&parent, Rect::new(local.x + self.s(30.0), local.y + self.s(26.0), local.w - self.s(40.0), self.s(18.0)), Style::Small, rgb(t.ink, 0.55));
            }
            self.gfx.unclip();
            // Entry stays fixed at the bottom while favorites are
            // open; omitted while closing so it never doubles.
            if self.sidebar_fav() && !panel.from_button {
                if let Some(e) = self.fav_entry_rect() {
                let local = Rect::new(e.x - panel.target.x, e.y - panel.target.y, e.w, e.h);
                let radius = self.s(self.settings.glass.radius).min(local.h / 2.0);
                self.gfx.fill(local, radius, rgb(t.accent, 0.85));
                self.gfx.star(local.x + self.s(22.0), local.y + local.h / 2.0, self.s(8.0), rgb(0xFFFFFF, 1.0), true, self.s(1.4));
                    self.gfx.text("收藏夹 · 再点关闭", Rect::new(local.x + self.s(38.0), local.y, local.w - self.s(48.0), local.h), Style::Bold, rgb(0xFFFFFF, 1.0));
                }
            }
            let _ = h;
        });
    }

    pub fn fav_list_rect(&self) -> Rect {
        let (sb, from_button) = match &self.fav_panel {
            Some(p) => (p.target, p.from_button),
            None => (self.main_layout().sidebar.unwrap_or_default(), false),
        };
        let pad = self.s(10.0);
        let top = sb.y + pad + self.s(52.0);
        // Sidebar page reserves the fixed entry at the bottom;
        // the button page uses the full height.
        let bottom = sb.y + sb.h - pad - if from_button { 0.0 } else { self.s(48.0) };
        Rect::new(sb.x + pad, top, sb.w - pad * 2.0, (bottom - top).max(1.0))
    }

    pub fn fav_row_rect(&self, i: usize) -> Rect {
        let list = self.fav_list_rect();
        Rect::new(list.x, list.y + i as f32 * self.s(ROW_H) - self.fav_scroll + self.s(2.0), list.w - self.s(8.0), self.s(ROW_H) - self.s(4.0))
    }

    pub fn fav_max_scroll(&self) -> f32 {
        (self.favorites.count() as f32 * self.s(ROW_H) - self.fav_list_rect().h).max(0.0)
    }

    /// One morph frame (neck), shared by menus and the favorites panel.
    pub fn morph_layer(
        &self,
        region: Rect,
        target: Rect,
        pivot: Rect,
        motion: &Motion,
        content: &crate::glass::renderer::Layer,
        icon: &crate::glass::renderer::Layer,
        slot: usize,
        source_radius: Option<f32>,
    ) -> Option<crate::glass::renderer::Layer> {
        self.morph_layer_geo(region, target, pivot, motion, content, icon, slot, source_radius, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn morph_layer_geo(
        &self,
        region: Rect,
        target: Rect,
        pivot: Rect,
        motion: &Motion,
        content: &crate::glass::renderer::Layer,
        icon: &crate::glass::renderer::Layer,
        slot: usize,
        source_radius: Option<f32>,
        beside: bool,
    ) -> Option<crate::glass::renderer::Layer> {
        let l = self.layers.as_ref()?;
        let local = |r: Rect| Rect::new(r.x - region.x, r.y - region.y, r.w, r.h);
        let geo = Geometry {
            target: local(target),
            pivot: local(pivot),
            has_source: true,
            target_radius: self.s(self.settings.glass.radius.min(20.0)),
            source_radius,
            scale: self.scale,
        };
        let f = if beside { motion.frame_beside(&geo) } else { motion.frame(&geo) };
        let g = self.settings.glass;
        let t = self.theme();
        let opacity = (g.opacity + 0.30).min(0.92);
        let glass = GlassParams {
            client: region.array(),
            shape: [0.0; 4],
            frame_radius_unit: [self.width, self.height, f.popup_radius, self.scale],
            look: [if t.dark { 0.35 } else { 0.0 }, g.frost, g.refraction, g.dispersion],
            tint: if t.dark { [0.10, 0.11, 0.15, opacity] } else { [1.0, 1.0, 1.0, opacity] },
            extra: [g.vibrancy, g.rim, g.lens, g.edge_dim],
        };
        let morph = MorphParams {
            pop_box: f.popup.array(),
            src_box: f.source.array(),
            radii_field: [f.popup_radius, f.source_radius, f.field, f.lens],
            content_look: [f.opacity, f.content_blur, f.lens_blur, f.popup_scale],
            content_size: [content.w as f32, content.h as f32, icon.w as f32, icon.h as f32],
            fade: [f.alpha, 0.0, 0.0, 0.0],
        };
        let layer = self.cached_layer(slot, region.w, region.h)?;
        self.gfx
            .fx
            .draw(&self.gfx.gpu, &layer.tex, &l.scene_back, &glass, Pass::Morph { params: &morph, content, icon })
            .ok()?;
        Some(layer)
    }

    pub fn fav_panel_layer(&self) -> Option<crate::glass::renderer::Layer> {
        let p = self.fav_panel.as_ref()?;
        let src_r = if p.from_button { p.pivot.w / 2.0 } else { self.s(self.settings.glass.radius.min(20.0)) };
        self.morph_layer_geo(p.region, p.target, p.pivot, &p.motion, &p.content, &p.icon, 4, Some(src_r), p.from_button)
    }

    pub fn present_fav_panel(&mut self) {
        let Some(layer) = self.fav_panel_layer() else { return };
        let from_button = self.fav_panel.as_ref().is_some_and(|p| p.from_button);
        if from_button {
            // Build 19: same fixed-region surface as the resting
            // button; box already sits at region, size never changes.
            let region = self.fav_panel.as_ref().map(|p| p.region).unwrap_or_default();
            if let Some(v) = &self.fav_box {
                self.gfx.fav_box_set(v, region.x, region.y, 1.0);
            }
            if let Some(s) = &mut self.fav_surface {
                self.gfx.set(s, 0.0, 0.0, 1.0);
                self.device_lost |= !self.gfx.present(s, &layer);
            }
            self.gfx.commit();
            return;
        }
        if let Some(s) = &mut self.fav_panel_surface {
            self.device_lost |= !self.gfx.present(s, &layer);
        }
    }

    /// Dirty-channel refresh for the favorites panel: content, count,
    /// current row and glass follow theme/settings/file changes, and
    /// the geometry follows layout. Sidebar gone = panel closes, so
    /// there is always a way out (Esc also closes it).
    pub fn refresh_fav_panel(&mut self) {
        if self.fav_panel.is_none() {
            return;
        }
        let from_button = self.fav_panel.as_ref().is_some_and(|p| p.from_button);
        let (sb, entry) = if from_button {
            (self.fav_button_target(), self.fav_rect())
        } else {
            let (Some(sb), Some(entry)) = (self.main_layout().sidebar, self.fav_entry_rect()) else {
                self.fav_state = FavState::Closed;
                self.drop_fav_panel();
                return;
            };
            (sb, entry)
        };
        let stale = self.fav_panel.as_ref().is_some_and(|p| {
            p.target != sb || p.pivot != entry || p.content.w != sb.w as u32 || p.content.h != sb.h as u32
                || p.icon.w != entry.w as u32 || p.icon.h != entry.h as u32
        });
        if stale {
            let closing = self.fav_panel.as_ref().is_some_and(|p| !p.motion.opening() && !p.motion.settled());
            if closing {
                // Layout changed mid-close: land now instead of
                // shrinking into a stale anchor.
                self.drop_fav_panel();
                return;
            }
            let (Ok(content), Ok(icon)) = (
                self.gfx.gpu.layer(sb.w as u32, sb.h as u32),
                self.gfx.gpu.layer(entry.w as u32, entry.h as u32),
            ) else {
                self.fav_state = FavState::Closed;
                self.drop_fav_panel();
                return;
            };
            let m = self.s(24.0);
            let region = if from_button {
                self.fav_region()
            } else {
                Rect::new((sb.x - m).max(0.0), (sb.y - m).max(0.0), sb.w + m * 2.0, sb.h + m * 2.0)
            };
            if let Some(p) = &mut self.fav_panel {
                if !p.motion.settled() {
                    p.motion.finish();
                }
                p.region = region;
                p.target = sb;
                p.pivot = entry;
                p.content = content;
                p.icon = icon;
            }
            self.fav_scroll = self.fav_scroll.clamp(0.0, self.fav_max_scroll());
            if from_button {
                if let Some(v) = &self.fav_box {
                    self.gfx.fav_box_place(v, region.x, region.y, 1.0);
                }
            } else if let Some(s) = &self.fav_panel_surface {
                self.gfx.place(s, region.x, region.y, 1.0);
            }
        }
        self.paint_fav_icon();
        self.paint_fav_content();
        self.present_fav_panel();
    }

    // ------------------------------------------------------ menus
    pub fn open_menu(&mut self, kind: MenuKind, anchor_id: Id) {
        self.end_press();
        self.end_scroll();
        let Some(anchor) = self.main_layout().widgets.iter().find(|w| w.id == anchor_id).map(|w| w.r) else { return };
        let rect = self.menu_rect(kind, anchor);
        let m = self.s(48.0);
        let x0 = (rect.x.min(anchor.x) - m).max(0.0).floor();
        let y0 = (rect.y.min(anchor.y) - m).max(0.0).floor();
        let x1 = ((rect.x + rect.w).max(anchor.x + anchor.w) + m).min(self.width).ceil();
        let y1 = ((rect.y + rect.h).max(anchor.y + anchor.h) + m).min(self.height).ceil();
        let (Ok(content), Ok(icon)) = (
            self.gfx.gpu.layer(rect.w as u32, rect.h as u32),
            self.gfx.gpu.layer(anchor.w as u32, anchor.h as u32),
        ) else {
            return;
        };
        let a = self.settings.anim;
        let mut motion = Motion::new(true, a.duration);
        motion.damping = a.damping;
        let morph = a.enabled && a.morph_menu;
        if !morph {
            motion.finish();
        }
        self.menu = Some(Menu { kind, anchor, anchor_id, rect, motion, region: Rect::new(x0, y0, x1 - x0, y1 - y0), content, icon });
        self.paint_menu_icon();
        self.paint_menu_content();
        self.present_menu();
        if let Some(s) = &self.menu_surface {
            let r = self.menu.as_ref().map(|m| m.region).unwrap_or_default();
            if morph {
                self.gfx.place(s, r.x, r.y, 1.0);
            } else {
                self.gfx.animate_in(s, r.x, r.y, &a);
            }
        }
        self.redraw();
    }

    /// An exact picture of the anchor button, wallpaper under it included,
    /// so the first and last morph frames match the page pixel for pixel.
    pub fn paint_menu_icon(&self) {
        let (Some(menu), Some(l)) = (&self.menu, &self.layers) else { return };
        let Some(w) = self.main_layout().widgets.into_iter().find(|w| w.id == menu.anchor_id) else { return };
        let a = menu.anchor;
        let local = Widget { id: Id::Nothing, r: Rect::new(0.0, 0.0, a.w, a.h), kind: w.kind };
        self.gfx.paint(&menu.icon, || {
            self.gfx.image(&l.chrome, -a.x, -a.y);
            self.draw_widget(&local, false);
        });
    }

    pub fn paint_menu_content(&self) {
        let Some(menu) = &self.menu else { return };
        let t = self.theme();
        let items = self.menu_items(menu.kind);
        self.gfx.paint(&menu.content, || {
            for (i, (name, on)) in items.iter().enumerate() {
                let r = Rect::new(self.s(8.0), self.s(8.0) + i as f32 * self.s(32.0), menu.rect.w - self.s(16.0), self.s(30.0));
                if *on {
                    self.draw_icon("✓", Rect::new(r.x + self.s(8.0), r.y, self.s(20.0), r.h), rgb(t.accent, 1.0));
                }
                self.gfx.text(name, Rect::new(r.x + self.s(32.0), r.y, r.w - self.s(36.0), r.h), Style::Ui, rgb(t.ink, 1.0));
            }
        });
    }

    /// One frame of the menu: spring values from the CPU (a few floats),
    /// every pixel from the GPU shader.
    pub fn menu_layer(&self) -> Option<crate::glass::renderer::Layer> {
        let menu = self.menu.as_ref()?;
        self.morph_layer(menu.region, menu.rect, menu.anchor, &menu.motion, &menu.content, &menu.icon, 2, None)
    }

    pub fn present_menu(&mut self) {
        let Some(layer) = self.menu_layer() else { return };
        if let Some(s) = &mut self.menu_surface {
            self.device_lost |= !self.gfx.present(s, &layer);
        }
    }

    /// Dirty-channel refresh for the menu: text, check marks, anchor
    /// label and glass follow theme/font/layout changes, including
    /// during the closing morph (no new/old mix).
    pub fn refresh_menu(&mut self) {
        let Some((kind, anchor_id)) = self.menu.as_ref().map(|m| (m.kind, m.anchor_id)) else { return };
        let Some(anchor) = self.main_layout().widgets.iter().find(|w| w.id == anchor_id).map(|w| w.r) else {
            self.drop_menu();
            return;
        };
        let rect = self.menu_rect(kind, anchor);
        let stale = self.menu.as_ref().is_some_and(|m| {
            m.anchor != anchor || m.rect != rect || m.content.w != rect.w as u32 || m.content.h != rect.h as u32
                || m.icon.w != anchor.w as u32 || m.icon.h != anchor.h as u32
        });
        if stale {
            let (Ok(content), Ok(icon)) = (
                self.gfx.gpu.layer(rect.w as u32, rect.h as u32),
                self.gfx.gpu.layer(anchor.w as u32, anchor.h as u32),
            ) else {
                self.drop_menu();
                return;
            };
            let m = self.s(48.0);
            let x0 = (rect.x.min(anchor.x) - m).max(0.0).floor();
            let y0 = (rect.y.min(anchor.y) - m).max(0.0).floor();
            let x1 = ((rect.x + rect.w).max(anchor.x + anchor.w) + m).min(self.width).ceil();
            let y1 = ((rect.y + rect.h).max(anchor.y + anchor.h) + m).min(self.height).ceil();
            let region = Rect::new(x0, y0, x1 - x0, y1 - y0);
            if let Some(menu) = &mut self.menu {
                menu.anchor = anchor;
                menu.rect = rect;
                menu.region = region;
                menu.content = content;
                menu.icon = icon;
            }
            if let Some(s) = &self.menu_surface {
                self.gfx.place(s, region.x, region.y, 1.0);
            }
        }
        self.paint_menu_icon();
        self.paint_menu_content();
        self.present_menu();
    }

    pub fn close_menu(&mut self) {
        let Some(menu) = &mut self.menu else { return };
        let a = self.settings.anim;
        if a.enabled && a.morph_menu && menu.motion.opening() {
            menu.motion.retarget(false);
        } else if !a.enabled || !a.morph_menu {
            self.drop_menu();
        }
    }

    pub fn drop_menu(&mut self) {
        if self.menu.take().is_some() {
            self.hide_menu = true;
            self.dirty_main = true;
        }
    }

    pub fn step_menu(&mut self, dt: f32) {
        let Some(menu) = &mut self.menu else { return };
        if menu.motion.settled() {
            return;
        }
        menu.motion.advance(dt);
        let done = menu.motion.settled();
        if done {
            menu.motion.finish();
        }
        let closing = !menu.motion.opening();
        self.present_menu();
        if done && closing {
            self.drop_menu();
        }
    }
}

pub fn slider_track(r: Rect) -> Rect {
    Rect::new(r.x + r.w * 0.38, r.y, r.w * 0.45, r.h)
}

fn fmt_size(b: u64) -> String {
    if b < 1024 {
        format!("{b} B")
    } else if b < 1 << 20 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else {
        format!("{:.2} MB", b as f64 / (1 << 20) as f64)
    }
}

/// Local time, computed only for the rows on screen.
fn fmt_time(t: Option<std::time::SystemTime>) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let Some(d) = t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) else { return String::new() };
    let ticks = (d.as_secs() + 11_644_473_600) * 10_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            return String::new();
        }
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute)
}
