//! Rendering: chrome (cached glass) -> scene -> floating glass overlays.

use super::gfx::{rgb, wide, Style};
use super::view::{Kind, Panel, Widget, ROW_H};
use super::{App, Id, Layers, Menu, MenuKind};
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
            wall: g.layer(w, h)?,
            wall_back: Backdrop::new(g, w, h)?,
            chrome: g.layer(w, h)?,
            scene: g.layer(w, h)?,
            scene_back: Backdrop::new(g, w, h)?,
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
        if self.width < 2.0 || self.height < 2.0 {
            return;
        }
        let overlays = self.dirty_search || self.dirty_settings;
        if !self.dirty_main && !overlays && !self.dirty_chrome {
            return;
        }
        let stale = self.layers.as_ref().is_none_or(|l| l.scene.w != self.width as u32 || l.scene.h != self.height as u32);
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
            self.draw_widget(w);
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
        if max > 0.0 {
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
            if current {
                gfx.fill(r, radius, rgb(t.accent, 0.22));
                gfx.stroke(r, radius, rgb(t.accent, 0.55));
            } else if self.hover == Id::FileRow(i) {
                gfx.fill(r, radius, rgb(t.ink, 0.09));
            } else if e.is_dir {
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
        if max > 0.0 {
            let th = (list.h * list.h / (max + list.h)).max(self.s(32.0));
            let ty = list.y + (list.h - th) * (self.list_scroll / max).clamp(0.0, 1.0);
            gfx.fill(Rect::new(list.x + list.w - self.s(5.0), ty, self.s(4.0), th), self.s(2.0), rgb(t.ink, 0.3));
        }
    }

    pub fn draw_widget(&self, w: &Widget) {
        let gfx = &self.gfx;
        let t = self.theme();
        let r = w.r;
        let hover = w.id != Id::Nothing && self.hover == w.id;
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
        let focused = self.focus == Some(i);
        let radius = self.s(10.0);
        gfx.fill(r, radius, rgb(t.card, if self.search_enabled[i] { 0.96 } else { 0.5 }));
        gfx.stroke(r, radius, if focused { rgb(t.accent, 1.0) } else { rgb(t.ink, 0.18) });
        let inner = Rect::new(r.x + self.s(8.0), r.y, r.w - self.s(16.0), r.h);
        let before: String = f.chars[..f.caret].iter().collect::<String>() + if focused { &self.composing } else { "" };
        let after: String = f.chars[f.caret..].iter().collect();
        if before.is_empty() && after.is_empty() && !focused {
            gfx.text(&format!("关键词 {}", i + 1), inner, Style::Ui, rgb(t.ink, 0.4));
            return;
        }
        let caret = gfx.text_width(&before, Style::Ui);
        let off = (caret - inner.w + self.s(4.0)).max(0.0);
        gfx.clip(inner);
        if f.all && focused {
            gfx.fill(Rect::new(inner.x - off, r.y + self.s(8.0), caret, r.h - self.s(16.0)), 2.0, rgb(t.accent, 0.3));
        }
        let ink = rgb(t.ink, if self.search_enabled[i] { 1.0 } else { 0.45 });
        gfx.text(&(before.clone() + &after), Rect::new(inner.x - off, inner.y, inner.w + off + self.s(2000.0), inner.h), Style::Ui, ink);
        if focused {
            if !self.composing.is_empty() {
                let w = gfx.text_width(&self.composing, Style::Ui);
                gfx.fill(Rect::new(inner.x - off + caret - w, r.y + r.h - self.s(9.0), w, self.s(1.0)), 0.0, rgb(t.accent, 1.0));
            }
            gfx.fill(Rect::new(inner.x - off + caret, r.y + self.s(9.0), self.s(1.5), r.h - self.s(18.0)), 0.0, rgb(t.accent, 1.0));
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
        self.gfx.over(&layer, || {
            let top = p.body.y;
            for w in p.widgets.iter().filter(|w| w.r.y + w.r.h <= top) {
                self.draw_widget(w);
            }
            self.gfx.clip(p.body);
            for w in p.widgets.iter().filter(|w| w.r.y + w.r.h > top) {
                self.draw_widget(w);
            }
            self.gfx.unclip();
            if p.max_scroll > 0.0 {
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
        let Some(layer) = self.panel_layer(&p) else { return };
        let slot = if settings { &mut self.settings_surface } else { &mut self.search_surface };
        if let Some(s) = slot {
            self.device_lost |= !self.gfx.present(s, &layer);
            if animate.is_some() {
                self.gfx.animate_in(s, p.rect.x, p.rect.y, &self.settings.anim);
            } else if self.drag == super::Drag::None {
                // Keep position in step with the window without restarting
                // an animation that may still be running.
                self.gfx.move_to(s, p.rect.x, p.rect.y);
            }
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
        let r = Rect::new(card.x + (card.w - w) / 2.0, card.y + card.h / 2.0 - self.s(24.0), w, self.s(48.0));
        let layer = self.gfx.gpu.layer(r.w as u32, r.h as u32).ok()?;
        let g = self.settings.glass;
        self.gfx.glass(&layer, &l.scene_back, r, 16.0, &g, self.theme(), true, (self.width, self.height));
        self.gfx.over(&layer, || self.gfx.text(text, Rect::new(0.0, 0.0, r.w, r.h), Style::Center, rgb(self.theme().ink, 1.0)));
        Some((layer, r))
    }

    /// Filename flash on folder-search file switches: never takes input,
    /// and its whole lifetime is one compositor animation.
    pub fn draw_toast(&mut self) {
        let Some(text) = self.toast.clone() else { return };
        let Some((layer, r)) = self.toast_layer(&text) else { return };
        if let Some(s) = &mut self.toast_surface {
            self.device_lost |= !self.gfx.present(s, &layer);
            self.gfx.place(s, r.x, r.y, 0.0);
            self.gfx.fade(s, &[(0.0, 0.0), (0.06, 1.0), (0.45, 1.0), (0.6, 0.0)]);
        }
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
            self.draw_widget(&local);
        });
    }

    pub fn paint_menu_content(&self) {
        let Some(menu) = &self.menu else { return };
        let t = self.theme();
        let items = self.menu_items(menu.kind);
        self.gfx.paint(&menu.content, || {
            for (i, (name, on)) in items.iter().enumerate() {
                let r = Rect::new(self.s(8.0), self.s(8.0) + i as f32 * self.s(32.0), menu.rect.w - self.s(16.0), self.s(30.0));
                if self.hover == Id::MenuItem(i) {
                    self.gfx.fill(r, self.s(9.0), rgb(t.accent, 0.22));
                }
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
        let l = self.layers.as_ref()?;
        let (reg, t) = (menu.region, self.theme());
        let local = |r: Rect| Rect::new(r.x - reg.x, r.y - reg.y, r.w, r.h);
        let f = menu.motion.frame(&Geometry {
            target: local(menu.rect),
            pivot: local(menu.anchor),
            has_source: true,
            target_radius: self.s(self.settings.glass.radius.min(20.0)),
            scale: self.scale,
        });
        let g = self.settings.glass;
        let opacity = (g.opacity + 0.30).min(0.92);
        let glass = GlassParams {
            client: reg.array(),
            shape: [0.0; 4],
            frame_radius_unit: [self.width, self.height, f.popup_radius, self.scale],
            look: [if t.dark { 0.35 } else { 0.0 }, 1.0, g.refraction, g.dispersion],
            tint: if t.dark { [0.10, 0.11, 0.15, opacity] } else { [1.0, 1.0, 1.0, opacity] },
            extra: [g.vibrancy, g.rim, g.lens, 0.0],
        };
        let morph = MorphParams {
            pop_box: f.popup.array(),
            src_box: f.source.array(),
            radii_field: [f.popup_radius, f.source_radius, f.field, f.lens],
            content_look: [f.opacity, f.content_blur, f.lens_blur, f.popup_scale],
            content_size: [menu.content.w as f32, menu.content.h as f32, menu.icon.w as f32, menu.icon.h as f32],
            fade: [f.alpha, 0.0, 0.0, 0.0],
        };
        let layer = self.cached_layer(2, reg.w, reg.h)?;
        self.gfx
            .fx
            .draw(&self.gfx.gpu, &layer.tex, &l.scene_back, &glass, Pass::Morph { params: &morph, content: &menu.content, icon: &menu.icon })
            .ok()?;
        Some(layer)
    }

    pub fn present_menu(&mut self) {
        let Some(layer) = self.menu_layer() else { return };
        if let Some(s) = &mut self.menu_surface {
            self.device_lost |= !self.gfx.present(s, &layer);
        }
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
