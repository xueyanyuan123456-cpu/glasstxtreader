//! Layout. Every clickable thing is produced here once and used by both
//! drawing and hit testing, so the two can never disagree.

use super::{App, Id, MenuKind};
use crate::glass::spring::Rect;
use crate::theme::THEMES;

pub enum Kind {
    Pill(String, bool),
    Label(String, super::gfx::Style),
    Slider(String, String, f32),
    Field(usize),
    Swatch(usize),
}

pub struct Widget {
    pub id: Id,
    pub r: Rect,
    pub kind: Kind,
}

fn pill(id: Id, r: Rect, label: impl Into<String>, active: bool) -> Widget {
    Widget { id, r, kind: Kind::Pill(label.into(), active) }
}
fn label(r: Rect, s: impl Into<String>, style: super::gfx::Style) -> Widget {
    Widget { id: Id::Nothing, r, kind: Kind::Label(s.into(), style) }
}

pub struct Main {
    pub sidebar: Option<Rect>,
    pub splitter: Option<Rect>,
    pub toolbar: Rect,
    pub card: Rect,
    /// Text area inside the card (above the status line).
    pub view: Rect,
    pub list: Rect,
    pub widgets: Vec<Widget>,
}

pub struct Panel {
    /// Window px.
    pub rect: Rect,
    /// Panel-local px, scroll already applied.
    pub widgets: Vec<Widget>,
    /// Scrollable area (panel-local); widgets above it stay fixed.
    pub body: Rect,
    pub max_scroll: f32,
    /// Fixed header widget count; body widgets scrolled into the
    /// header zone must never be drawn as header (build 16 root
    /// cause of settings title leak).
    pub head: usize,
}

pub const ROW_H: f32 = 52.0;

impl App {
    pub fn s(&self, v: f32) -> f32 {
        v * self.scale
    }

    pub fn main_layout(&self) -> Main {
        use super::gfx::Style;
        let (w, h) = (self.width, self.height);
        let gap = self.s(12.0);
        let narrow = w < self.s(780.0);
        let show = if narrow {
            self.narrow_sidebar || (self.folder.as_os_str().is_empty() && self.folder_loading.is_none())
        } else {
            self.sidebar_visible
        };
        let side_w = if narrow {
            self.s(240.0).min(w * 0.42)
        } else {
            (self.settings.side_w * self.scale).max(self.s(210.0)).min(w * 0.4)
        };
        let sidebar = show.then(|| Rect::new(gap, gap, side_w, (h - gap * 2.0).max(1.0)));
        let splitter = show.then(|| Rect::new(gap + side_w, gap, gap, (h - gap * 2.0).max(1.0)));
        let x = if show { gap * 2.0 + side_w } else { gap };
        let tw = (w - x - gap).max(self.s(200.0));
        let mut widgets = Vec::new();

        // Toolbar: groups flow left to right and wrap; nothing overlaps.
        let bh = self.s(32.0);
        let pad = self.s(10.0);
        let sp = self.s(6.0);
        let win = [(Id::Min, "─"), (Id::Max, "□"), (Id::Close, "✕")];
        let win_left = x + tw - pad - 3.0 * bh - 2.0 * sp;
        for (i, (id, g)) in win.into_iter().enumerate() {
            widgets.push(pill(id, Rect::new(win_left + i as f32 * (bh + sp), gap + pad, bh, bh), g, false));
        }
        let (mut cx, mut cy) = (x + pad, gap + pad);
        let mut row = 0;
        // (width, parts: (id, offset, width, label, active))
        type Part = (Id, f32, f32, String, bool);
        let st = &self.settings;
        let single = |id: Id, wd: f32, t: &str, on: bool| (wd, vec![(id, 0.0, wd, t.to_string(), on)]);
        let stepper = |minus: Id, plus: Id, t: String| {
            (130.0, vec![(minus, 0.0, 30.0, "−".into(), false), (Id::Nothing, 32.0, 66.0, t, false), (plus, 100.0, 30.0, "＋".into(), false)])
        };
        let groups: Vec<(f32, Vec<Part>)> = vec![
            single(Id::Sidebar, 34.0, "☰", show),
            stepper(Id::FontMinus, Id::FontPlus, format!("字号 {}", st.font_size as i32)),
            stepper(Id::SpaceMinus, Id::SpacePlus, format!("行距 {:.1}", st.line_spacing)),
            single(Id::Reflow, 76.0, "智能重排", st.reflow),
            single(Id::EncodingMenu, 104.0, &format!("编码 {}", self.encoding_label()), st.encoding != "auto"),
            single(Id::ThemeMenu, 88.0, crate::theme::by_id(&st.page_theme).name, false),
            single(Id::SearchToggle, 64.0, "搜索", self.search_open),
            single(Id::SettingsToggle, 64.0, "设置", self.settings_open),
        ];
        for (gw, parts) in groups {
            let gw = self.s(gw);
            let limit = if row == 0 { win_left - sp } else { x + tw - pad };
            if cx + gw > limit && cx > x + pad {
                row += 1;
                cx = x + pad;
                cy += bh + sp;
            }
            for (id, off, wd, t, on) in parts {
                let r = Rect::new(cx + self.s(off), cy, self.s(wd), bh);
                widgets.push(if id == Id::Nothing { label(r, t, Style::Center) } else { pill(id, r, t, on) });
            }
            cx += gw + sp * 1.5;
        }
        let toolbar = Rect::new(x, gap, tw, cy + bh + pad - gap);
        let top = toolbar.y + toolbar.h + gap;
        let card = Rect::new(x, top, tw, (h - top - gap).max(self.s(60.0)));
        let status = self.s(30.0);
        let view = Rect::new(card.x, card.y + self.s(4.0), card.w, (card.h - status - self.s(4.0)).max(1.0));

        let mut list = Rect::default();
        if let Some(sb) = sidebar {
            let (ix, iw) = (sb.x + pad, sb.w - pad * 2.0);
            widgets.push(pill(Id::OpenFolder, Rect::new(ix, sb.y + pad, iw, bh), "打开文件夹", false));
            let y = sb.y + pad + bh + sp;
            let half = (iw - sp) / 2.0;
            widgets.push(pill(Id::Parent, Rect::new(ix, y, half, bh), "↑ 上级", false));
            let arrow = if st.sort_desc { "↓" } else { "↑" };
            widgets.push(pill(Id::SortMenu, Rect::new(ix + half + sp, y, half, bh), format!("{} {arrow}", self.sort_label()), false));
            let y = y + bh + sp;
            widgets.push(label(Rect::new(ix + sp, y, iw - sp, self.s(20.0)), self.folder_summary(), Style::Small));
            let y = y + self.s(24.0);
            list = Rect::new(ix, y, iw, (sb.y + sb.h - pad - y).max(1.0));
        }
        // Whole pixels, so floating copies line up exactly with the originals.
        for w in &mut widgets {
            w.r = Rect::new(w.r.x.round(), w.r.y.round(), w.r.w.round(), w.r.h.round());
        }
        let snap = |r: Rect| Rect::new(r.x.round(), r.y.round(), r.w.floor(), r.h.floor());
        let (view, list) = (snap(view), snap(list));
        Main { sidebar, splitter, toolbar, card, view, list, widgets }
    }

    pub fn search_panel(&self) -> Panel {
        self.search_panel_at(self.search_scroll)
    }

    pub fn search_panel_at(&self, scroll: f32) -> Panel {
        use super::gfx::Style;
        let m = self.s(12.0);
        let card = self.main_layout().card;
        let w = self.s(460.0).min(self.width - m * 2.0);
        let pad = self.s(14.0);
        let sp = self.s(8.0);
        let bh = self.s(32.0);
        let inner = w - pad * 2.0;
        let cols = if inner >= self.s(340.0) { 2 } else { 1 };
        let n = self.settings.search_fields;
        let fw = (inner - sp * (cols - 1) as f32) / cols as f32;
        let mut fixed = vec![
            label(Rect::new(pad, pad, self.s(60.0), bh), "搜索", Style::Title),
            pill(Id::FieldMinus, Rect::new(pad + self.s(60.0), pad, bh, bh), "−", false),
            label(Rect::new(pad + self.s(94.0), pad, self.s(44.0), bh), format!("{n} / 20"), Style::Center),
            pill(Id::FieldPlus, Rect::new(pad + self.s(140.0), pad, bh, bh), "＋", false),
            pill(Id::SearchCollapse, Rect::new(w - pad - bh * 2.0 - sp, pad, bh, bh), "—", false),
            pill(Id::SearchClose, Rect::new(w - pad - bh, pad, bh, bh), "✕", false),
        ];
        let head = pad + bh + sp;
        let mut body = Vec::new();
        let mut y = head;
        let scope = if self.settings.search_all_files { "范围：当前文件夹内全部 TXT" } else { "范围：仅当前文件" };
        body.push(pill(Id::Scope, Rect::new(pad, y, inner, bh), scope, self.settings.search_all_files));
        y += bh + sp;
        for i in 0..n {
            let x = pad + (i % cols) as f32 * (fw + sp);
            let fy = y + (i / cols) as f32 * (self.s(36.0) + sp);
            let toggle = self.s(46.0);
            body.push(Widget { id: Id::Field(i), r: Rect::new(x, fy, fw - toggle - self.s(4.0), self.s(36.0)), kind: Kind::Field(i) });
            let on = self.search_enabled[i];
            body.push(pill(Id::FieldToggle(i), Rect::new(x + fw - toggle, fy, toggle, self.s(36.0)), if on { "屏蔽" } else { "启用" }, !on));
        }
        y += n.div_ceil(cols) as f32 * (self.s(36.0) + sp);
        let third = self.s(76.0);
        body.push(pill(Id::Prev, Rect::new(pad, y, third, bh), "← 上一个", false));
        body.push(pill(Id::Next, Rect::new(pad + third + sp, y, third, bh), "下一个 →", false));
        y += bh + sp;
        for (text, style) in self.search_status() {
            body.push(label(Rect::new(pad, y, inner, self.s(22.0)), text, style));
            y += self.s(22.0);
        }
        let content = y + pad;
        let ph = content.min(self.height - m * 2.0);
        // Dragged position (logical px) wins; default is card top-right.
        let (dx, dy) = if self.settings.search_x >= 0.0 {
            (self.settings.search_x * self.scale, self.settings.search_y * self.scale)
        } else {
            (card.x + card.w - w - m, card.y + m)
        };
        let x = dx.clamp(m.min((self.width - w).max(0.0)), (self.width - w - m).max(m.min((self.width - w).max(0.0))));
        let py = dy.clamp(m.min((self.height - ph).max(0.0)), (self.height - ph - m).max(m.min((self.height - ph).max(0.0))));
        let max_scroll = (content - ph).max(0.0);
        let off = scroll.min(max_scroll);
        for wg in &mut body {
            wg.r.y -= off;
        }
        fixed.extend(body);
        let head_n = 6;
        Panel { rect: Rect::new(x, py, w, ph), widgets: fixed, body: Rect::new(0.0, head, w, ph - head - self.s(4.0)), max_scroll, head: head_n }
    }

    pub fn settings_panel(&self) -> Panel {
        self.settings_panel_at(self.settings_scroll)
    }

    pub fn settings_panel_at(&self, scroll: f32) -> Panel {
        use super::gfx::Style;
        let m = self.s(12.0);
        let w = self.s(420.0).min(self.width - m * 2.0);
        let pad = self.s(16.0);
        let sp = self.s(8.0);
        let bh = self.s(32.0);
        let inner = w - pad * 2.0;
        let mut fixed = vec![
            label(Rect::new(pad, pad, self.s(120.0), bh), "设置", Style::Title),
            pill(Id::SettingsToggle, Rect::new(w - pad - bh, pad, bh, bh), "✕", false),
        ];
        let head = pad + bh + sp;
        let mut body = Vec::new();
        let mut y = head;
        let section = |body: &mut Vec<Widget>, y: &mut f32, t: &str| {
            body.push(label(Rect::new(pad, *y, inner, self.s(26.0)), t, Style::Bold));
            *y += self.s(30.0);
        };
        section(&mut body, &mut y, "主题");
        let cols = 4;
        let tw = (inner - sp * 3.0) / cols as f32;
        for i in 0..THEMES.len() {
            let r = Rect::new(pad + (i % cols) as f32 * (tw + sp), y + (i / cols) as f32 * (self.s(48.0) + sp), tw, self.s(48.0));
            body.push(Widget { id: Id::Theme(i), r, kind: Kind::Swatch(i) });
        }
        y += THEMES.len().div_ceil(cols) as f32 * (self.s(48.0) + sp);
        let slider = |body: &mut Vec<Widget>, y: &mut f32, i: usize| {
            let info = self.slider(i);
            let frac = (info.value - info.min) / (info.max - info.min);
            body.push(Widget { id: Id::Slider(i), r: Rect::new(pad, *y, inner, self.s(34.0)), kind: Kind::Slider(info.label.into(), info.text, frac.clamp(0.0, 1.0)) });
            *y += self.s(36.0);
        };
        section(&mut body, &mut y, "背景图片");
        let has = !self.settings.background.is_empty();
        let half = (inner - sp) / 2.0;
        body.push(pill(Id::PickBackground, Rect::new(pad, y, half, bh), "导入图片…", false));
        body.push(pill(Id::ClearBackground, Rect::new(pad + half + sp, y, half, bh), if has { "移除图片" } else { "当前：主题背景" }, false));
        y += bh + sp;
        slider(&mut body, &mut y, 13);
        section(&mut body, &mut y, "液态玻璃");
        let perf = self.settings.performance_mode;
        body.push(pill(Id::PerfToggle, Rect::new(pad, y, inner, bh), if perf { "性能模式：开（半分辨率采样）" } else { "性能模式：关（原生分辨率）" }, perf));
        y += bh + sp;
        for i in 0..9 {
            slider(&mut body, &mut y, i);
        }
        slider(&mut body, &mut y, 16);
        section(&mut body, &mut y, "动画");
        let a = self.settings.anim;
        let half = (inner - sp) / 2.0;
        body.push(pill(Id::AnimToggle, Rect::new(pad, y, half, bh), if a.enabled { "动画：开" } else { "动画：关" }, a.enabled));
        body.push(pill(Id::MorphToggle, Rect::new(pad + half + sp, y, half, bh), if a.morph_menu { "菜单液态形变：开" } else { "菜单液态形变：关" }, a.morph_menu));
        y += bh + sp;
        for i in 9..12 {
            slider(&mut body, &mut y, i);
        }
        slider(&mut body, &mut y, 15);
        section(&mut body, &mut y, "阅读与搜索");
        slider(&mut body, &mut y, 12);
        let threads = match self.settings.search_threads {
            0 => "搜索线程：自动（机械盘 1 个）".to_string(),
            n => format!("搜索线程：{n}"),
        };
        body.push(pill(Id::Threads, Rect::new(pad, y, inner, bh), threads, false));
        y += bh + sp;
        section(&mut body, &mut y, "收藏按钮");
        slider(&mut body, &mut y, 14);
        let dot = self.settings.fav_pin_dot;
        body.push(pill(Id::PinDotToggle, Rect::new(pad, y, inner, bh), if dot { "固定蓝点：开" } else { "固定蓝点：关" }, dot));
        y += bh + sp;
        body.push(pill(Id::ResetLook, Rect::new(pad, y, inner, bh), "恢复玻璃与动画默认值", false));
        y += bh;
        let content = y + pad;
        // Below the toolbar, so the window buttons stay reachable.
        let top = self.main_layout().card.y;
        let ph = content.min(self.height - top - m);
        let max_scroll = (content - ph).max(0.0);
        let off = scroll.min(max_scroll);
        for wg in &mut body {
            wg.r.y -= off;
        }
        fixed.extend(body);
        let rect = Rect::new(self.width - w - m, top, w, ph);
        Panel { rect, widgets: fixed, body: Rect::new(0.0, head, w, ph - head - self.s(4.0)), max_scroll, head: 2 }
    }

    /// Favorite button rect (window px), clamped inside the window.
    pub fn fav_rect(&self) -> Rect {
        let d = self.s(self.settings.fav_size);
        let m = self.s(20.0);
        let (dx, dy) = if self.settings.fav_x >= 0.0 {
            (self.settings.fav_x * self.scale, self.settings.fav_y * self.scale)
        } else {
            (self.width - d - m, self.height - d - m)
        };
        Rect::new(
            dx.clamp(self.s(8.0), (self.width - d - self.s(8.0)).max(self.s(8.0))),
            dy.clamp(self.s(8.0), (self.height - d - self.s(8.0)).max(self.s(8.0))),
            d,
            d,
        )
    }

    /// Favorites entry pill at the sidebar bottom (window px).
    pub fn fav_entry_rect(&self) -> Option<Rect> {
        let sb = self.main_layout().sidebar?;
        let pad = self.s(10.0);
        let h = self.s(40.0);
        Some(Rect::new(sb.x + pad, sb.y + sb.h - pad - h, sb.w - pad * 2.0, h))
    }

    /// Hover zone that reveals the favorites entry.
    pub fn fav_entry_zone(&self) -> Option<Rect> {
        let sb = self.main_layout().sidebar?;
        let h = self.s(64.0);
        Some(Rect::new(sb.x, sb.y + sb.h - h, sb.w, h))
    }

    /// Popup rect for a menu, kept inside the window.
    pub fn menu_rect(&self, kind: MenuKind, anchor: Rect) -> Rect {
        let n = self.menu_items(kind).len() as f32;
        let m = self.s(8.0);
        let w = self.s(180.0);
        let h = (n * self.s(32.0) + self.s(16.0)).min(self.height - m * 2.0);
        let x = anchor.x.min(self.width - w - m).max(m);
        let mut y = anchor.y + anchor.h + self.s(6.0);
        if y + h > self.height - m {
            y = (self.height - h - m).max(m);
        }
        Rect::new(x, y, w, h)
    }
}
