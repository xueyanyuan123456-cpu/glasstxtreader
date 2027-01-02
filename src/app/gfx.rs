//! D3D11/D2D/DirectWrite + DirectComposition. Layers are drawn offscreen
//! and copied to one swap chain per visual. Open/close motion is handed
//! to the system compositor (DWM), so it costs no CPU per frame.

use crate::glass::renderer::{Backdrop, GlassParams, GlassRenderer, Gpu, Layer, Pass};
use crate::glass::spring::{step_response, Rect};
use crate::settings::{Anim, Glass};
use crate::theme::Theme;
use std::cell::RefCell;
use std::collections::HashMap;
use windows::core::{w, Interface, Result, PCWSTR};
use windows::Win32::Foundation::{GENERIC_READ, HWND};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows_numerics::Vector2;

pub fn rgb(c: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((c >> 16) & 255) as f32 / 255.0,
        g: ((c >> 8) & 255) as f32 / 255.0,
        b: (c & 255) as f32 / 255.0,
        a,
    }
}
pub fn d2r(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }
}
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
pub fn widez(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Style {
    Ui,
    Small,
    Bold,
    Center,
    Title,
}

pub struct Surface {
    chain: IDXGISwapChain1,
    visual: IDCompositionVisual2,
    w: u32,
    h: u32,
    /// Last static position, so a redraw does not cancel a running slide.
    pos: std::cell::Cell<(f32, f32)>,
}

pub struct Comp {
    device: IDCompositionDesktopDevice,
    _target: IDCompositionTarget,
    root: IDCompositionVisual2,
}

pub struct Gfx {
    pub gpu: Gpu,
    pub fx: GlassRenderer,
    pub comp: Option<Comp>,
    pub dwrite: IDWriteFactory,
    fonts: RefCell<HashMap<(Style, u32), IDWriteTextFormat>>,
    body: RefCell<Option<(u32, IDWriteTextFormat)>>,
    brushes: RefCell<HashMap<[u32; 4], ID2D1SolidColorBrush>>,
    /// Shaped UI strings. Without this every frame repeats font fallback,
    /// which reopens the font files.
    layouts: RefCell<HashMap<(String, Style, u32, u32), IDWriteTextLayout>>,
    pub scale: f32,
    /// Rectangle clips kept alive: dropping the clip object after
    /// SetClip let the native-scroll body leak over panel headers.
    clips: RefCell<Vec<(usize, windows::Win32::Graphics::DirectComposition::IDCompositionRectangleClip)>>,
}

impl Gfx {
    /// `hwnd` None = offscreen (used by the CI screenshot mode).
    pub fn new(hwnd: Option<HWND>, scale: f32) -> Result<Self> {
        let gpu = Gpu::new()?;
        let fx = GlassRenderer::new(&gpu)?;
        let comp = match hwnd {
            Some(hwnd) => unsafe {
                let dxgi: IDXGIDevice = gpu.device.cast()?;
                let device: IDCompositionDesktopDevice = DCompositionCreateDevice2(&dxgi)?;
                let target = device.CreateTargetForHwnd(hwnd, true)?;
                let root = device.CreateVisual()?;
                target.SetRoot(&root)?;
                Some(Comp { device, _target: target, root })
            },
            None => None,
        };
        let dwrite = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        Ok(Self {
            gpu,
            fx,
            comp,
            dwrite,
            fonts: Default::default(),
            body: Default::default(),
            brushes: Default::default(),
            layouts: Default::default(),
            scale,
            clips: Default::default(),
        })
    }

    pub fn set_scale(&mut self, s: f32) {
        self.scale = s;
        self.fonts.borrow_mut().clear();
        self.layouts.borrow_mut().clear();
        *self.body.borrow_mut() = None;
    }

    fn make_format(&self, family: &str, size: f32, weight: DWRITE_FONT_WEIGHT) -> Result<IDWriteTextFormat> {
        let family = widez(family);
        unsafe {
            let f = self.dwrite.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-CN"),
            )?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            Ok(f)
        }
    }

    pub fn format(&self, style: Style) -> Option<IDWriteTextFormat> {
        let key = (style, self.scale.to_bits());
        if let Some(f) = self.fonts.borrow().get(&key) {
            return Some(f.clone());
        }
        let (size, weight) = match style {
            Style::Ui | Style::Center => (13.5, DWRITE_FONT_WEIGHT_NORMAL),
            Style::Small => (11.5, DWRITE_FONT_WEIGHT_NORMAL),
            Style::Bold => (13.5, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            Style::Title => (16.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
        };
        let f = self.make_format("Microsoft YaHei UI", size * self.scale, weight).ok()?;
        if style == Style::Center {
            let _ = unsafe { f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
        }
        self.fonts.borrow_mut().insert(key, f.clone());
        Some(f)
    }

    pub fn body_format(&self, px: f32) -> Option<IDWriteTextFormat> {
        if let Some((k, f)) = &*self.body.borrow() {
            if *k == px.to_bits() {
                return Some(f.clone());
            }
        }
        let f = self.make_format("NSimSun", px, DWRITE_FONT_WEIGHT_NORMAL).ok()?;
        let _ = unsafe { f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR) };
        *self.body.borrow_mut() = Some((px.to_bits(), f.clone()));
        Some(f)
    }

    pub fn brush(&self, c: D2D1_COLOR_F) -> Option<ID2D1SolidColorBrush> {
        let key = [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()];
        let mut map = self.brushes.borrow_mut();
        if let Some(b) = map.get(&key) {
            return Some(b.clone());
        }
        if map.len() > 512 {
            map.clear();
        }
        let b = unsafe { self.gpu.d2d.CreateSolidColorBrush(&c, None).ok()? };
        map.insert(key, b.clone());
        Some(b)
    }

    pub fn fill(&self, r: Rect, radius: f32, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            let rr = D2D1_ROUNDED_RECT { rect: d2r(r), radiusX: radius, radiusY: radius };
            unsafe { self.gpu.d2d.FillRoundedRectangle(&rr, &b) }
        }
    }
    pub fn stroke(&self, r: Rect, radius: f32, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            let r = Rect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0);
            let rr = D2D1_ROUNDED_RECT { rect: d2r(r), radiusX: radius, radiusY: radius };
            unsafe { self.gpu.d2d.DrawRoundedRectangle(&rr, &b, 1.0, None) }
        }
    }
    fn layout(&self, s: &str, style: Style, w: f32, h: f32) -> Option<IDWriteTextLayout> {
        let key = (s.to_string(), style, w.to_bits(), h.to_bits());
        if let Some(l) = self.layouts.borrow().get(&key) {
            return Some(l.clone());
        }
        let f = self.format(style)?;
        let l = unsafe { self.dwrite.CreateTextLayout(&wide(s), &f, w.max(0.0), h.max(0.0)).ok()? };
        let mut map = self.layouts.borrow_mut();
        if map.len() > 1500 {
            map.clear();
        }
        map.insert(key, l.clone());
        Some(l)
    }
    pub fn text(&self, s: &str, r: Rect, style: Style, c: D2D1_COLOR_F) {
        if let (Some(l), Some(b)) = (self.layout(s, style, r.w, r.h), self.brush(c)) {
            unsafe {
                self.gpu.d2d.DrawTextLayout(Vector2 { X: r.x, Y: r.y }, &l, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP)
            }
        }
    }
    pub fn text_width(&self, s: &str, style: Style) -> f32 {
        let Some(l) = self.layout(s, style, 100_000.0, 100.0) else { return 0.0 };
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = unsafe { l.GetMetrics(&mut m) };
        m.widthIncludingTrailingWhitespace
    }
    /// Five-point star as a path (no symbol font fallback).
    pub fn star(&self, cx: f32, cy: f32, r: f32, c: D2D1_COLOR_F, filled: bool, width: f32) {
        let Some(b) = self.brush(c) else { return };
        let dc = &self.gpu.d2d;
        let run = || -> Result<()> {
            unsafe {
                let factory: ID2D1Factory1 = dc.GetFactory()?.cast()?;
                let geo = factory.CreatePathGeometry()?;
                let sink = geo.Open()?;
                for i in 0..10 {
                    let rad = if i % 2 == 0 { r } else { r * 0.45 };
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    let pt = Vector2 { X: cx + rad * a.cos(), Y: cy + rad * a.sin() };
                    if i == 0 {
                        sink.BeginFigure(pt, D2D1_FIGURE_BEGIN_FILLED);
                    } else {
                        sink.AddLine(pt);
                    }
                }
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                sink.Close()?;
                if filled {
                    dc.FillGeometry(&geo, &b, None);
                } else {
                    dc.DrawGeometry(&geo, &b, width, None);
                }
                Ok(())
            }
        };
        let _ = run();
    }
    pub fn star_scaled(&self, cx: f32, cy: f32, r: f32, kx: f32, ky: f32, c: D2D1_COLOR_F, filled: bool, width: f32) {
        let Some(b) = self.brush(c) else { return };
        let dc = &self.gpu.d2d;
        let run = || -> Result<()> {
            unsafe {
                let factory: ID2D1Factory1 = dc.GetFactory()?.cast()?;
                let geo = factory.CreatePathGeometry()?;
                let sink = geo.Open()?;
                for i in 0..10 {
                    let rad = if i % 2 == 0 { r } else { r * 0.45 };
                    let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
                    let pt = Vector2 { X: cx + rad * kx * a.cos(), Y: cy + rad * ky * a.sin() };
                    if i == 0 { sink.BeginFigure(pt, D2D1_FIGURE_BEGIN_FILLED); } else { sink.AddLine(pt); }
                }
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                sink.Close()?;
                if filled { dc.FillGeometry(&geo, &b, None); } else { dc.DrawGeometry(&geo, &b, width, None); }
                Ok(())
            }
        };
        let _ = run();
    }
    pub fn ring(&self, cx: f32, cy: f32, r: f32, c: D2D1_COLOR_F, width: f32) {
        if let Some(b) = self.brush(c) {
            let e = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: r, radiusY: r };
            unsafe { self.gpu.d2d.DrawEllipse(&e, &b, width, None) }
        }
    }
    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: D2D1_COLOR_F) {
        if let Some(b) = self.brush(c) {
            unsafe {
                self.gpu.d2d.DrawLine(Vector2 { X: x0, Y: y0 }, Vector2 { X: x1, Y: y1 }, &b, width, None)
            }
        }
    }

    /// Decode an image with WIC, scaled down to at most 3840 px.
    pub fn load_image(&self, path: &std::path::Path) -> Result<ID2D1Bitmap1> {
        let name = widez(&path.display().to_string());
        unsafe {
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let decoder = wic.CreateDecoderFromFilename(
                PCWSTR(name.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )?;
            let frame = decoder.GetFrame(0)?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h)?;
            let k = (3840.0 / w.max(h).max(1) as f32).min(1.0);
            let scaler = wic.CreateBitmapScaler()?;
            scaler.Initialize(
                &frame,
                ((w as f32 * k) as u32).max(1),
                ((h as f32 * k) as u32).max(1),
                WICBitmapInterpolationModeFant,
            )?;
            let conv = wic.CreateFormatConverter()?;
            conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            self.gpu.d2d.CreateBitmapFromWicBitmap(&conv, None)
        }
    }

    /// Fill `layer` with `img`, cropped to cover it.
    pub fn cover(&self, layer: &Layer, img: &ID2D1Bitmap1) {
        let size = unsafe { img.GetSize() };
        let (w, h) = (layer.w as f32, layer.h as f32);
        let k = (w / size.width.max(1.0)).max(h / size.height.max(1.0));
        let (dw, dh) = (size.width * k, size.height * k);
        let dst = d2r(Rect::new((w - dw) / 2.0, (h - dh) / 2.0, dw, dh));
        self.over(layer, || unsafe {
            self.gpu.d2d.DrawBitmap(img, Some(&dst), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None)
        });
    }

    /// A clipping parent visual, stacked above everything added so far.
    pub fn container(&self) -> Option<IDCompositionVisual2> {
        let comp = self.comp.as_ref()?;
        unsafe {
            let v = comp.device.CreateVisual().ok()?;
            comp.root.AddVisual(&v, false, None).ok()?;
            Some(v)
        }
    }

    pub fn set_container(&self, v: &IDCompositionVisual2, r: Rect) {
        unsafe {
            let _ = v.SetOffsetX2(r.x);
            let _ = v.SetOffsetY2(r.y);
            // Rectangle clip object (player create_panel_clipped):
            // the square SetClip2 rect did not clip the tall
            // native-scroll child, so settings/search body content
            // leaked above the panel top while scrolling.
            let clipped = self.device2().and_then(|dev| {
                let clip = dev.CreateRectangleClip().ok()?;
                let _ = clip.SetLeft2(0.0);
                let _ = clip.SetTop2(0.0);
                let _ = clip.SetRight2(r.w);
                let _ = clip.SetBottom2(r.h);
                v.SetClip(&clip).ok()?;
                // Keep the clip alive per container (build 16):
                // the old push+drain dropped clips still referenced
                // by other containers once 64 notches had passed,
                // so their content leaked outside the pane (settings
                // body over the title). One slot per visual, replaced
                // in place, never drained.
                let key = v.as_raw() as usize;
                let mut clips = self.clips.borrow_mut();
                clips.retain(|(k, _)| *k != key);
                clips.push((key, clip));
                Some(())
            });
            if clipped.is_none() {
                let _ = v.SetClip2(&D2D_RECT_F { left: 0.0, top: 0.0, right: r.w, bottom: r.h });
            }
        }
    }

    fn device2(&self) -> Option<IDCompositionDevice2> {
        self.comp.as_ref()?.device.cast().ok()
    }

    pub fn commit(&self) {
        if let Some(d) = self.device2() {
            let _ = unsafe { d.Commit() };
        }
    }

    /// Spring curve from `from` to `to` as a compositor animation.
    fn spring(&self, from: f32, to: f32, response: f32, damping: f32) -> Result<IDCompositionAnimation> {
        let dev = self.device2().ok_or_else(windows::core::Error::empty)?;
        const N: usize = 48;
        let total = response * 2.0;
        let h = total / N as f32;
        let at = |i: usize| from + (to - from) * step_response(i as f32 * h, response, damping);
        unsafe {
            let anim = dev.CreateAnimation()?;
            for i in 0..N {
                anim.AddCubic((i as f32 * h) as f64, at(i), (at(i + 1) - at(i)) / h, 0.0, 0.0)?;
            }
            anim.End(total as f64, to)?;
            Ok(anim)
        }
    }

    /// Exponential ease with a given initial velocity, so retargeting
    /// mid-scroll does not jump speed: y = to + (from-to)e^-st + B t e^-st
    /// with B chosen so y'(0) = vel0. Exact slopes at every key.
    /// (QPC time of the next composed frame, seconds until then).
    pub fn next_frame(&self) -> Option<(i64, f64)> {
        let dev = self.device2()?;
        let st = unsafe { dev.GetFrameStatistics() }.ok()?;
        if st.timeFrequency <= 0 {
            return None;
        }
        let lead = (st.nextEstimatedFrameTime - st.currentTime) as f64 / st.timeFrequency as f64;
        (0.0..0.1).contains(&lead).then_some((st.nextEstimatedFrameTime, lead))
    }

    pub fn ease_y_v(&self, s: &Surface, from: f32, to: f32, vel0: f32, speed: f32, begin: Option<i64>) {
        let Some(dev) = self.device2() else { return };
        let total = 7.0 / speed;
        // Segment <= ~9ms so slow speeds (total 1.17s at speed 6)
        // do not overshoot between coarse cubic keys (build 9).
        let n = ((total / 0.009).ceil() as usize).clamp(32, 192);
        let h = total / n as f32;
        let b = vel0 - speed * (to - from);
        // Build 10: key values snapped to physical pixels. At low
        // speed the layer moves under a pixel per frame and a
        // fractional offset makes DWM resample the text every
        // frame, which reads as teleporting glyphs. Slopes come
        // from the snapped values so segments cannot overshoot.
        let vals: Vec<f32> = (0..=n).map(|i| {
            let t = i as f32 * h;
            (to + (from - to) * (-speed * t).exp() + b * t * (-speed * t).exp()).round()
        }).collect();
        let slope = |i: usize| {
            let lo = vals[i.saturating_sub(1)];
            let hi = vals[(i + 1).min(n)];
            let span = if i == 0 || i == n { h } else { 2.0 * h };
            (hi - lo) / span
        };
        let run = || -> Result<()> {
            unsafe {
                let anim = dev.CreateAnimation()?;
                if let Some(t) = begin {
                    anim.SetAbsoluteBeginTime(t)?;
                }
                for i in 0..n {
                    let (p0, p1, m0, m1) = (vals[i], vals[i + 1], slope(i), slope(i + 1));
                    let c2 = 3.0 * (p1 - p0) / (h * h) - (2.0 * m0 + m1) / h;
                    let c3 = 2.0 * (p0 - p1) / (h * h * h) + (m0 + m1) / (h * h);
                    anim.AddCubic((i as f32 * h) as f64, p0, m0, c2, c3)?;
                }
                anim.End(total as f64, to.round())?;
                s.visual.SetOffsetY(&anim)
            }
        };
        let _ = run();
    }

    /// Slide horizontally with a fade (folder push/pop). Call `commit` after.
    pub fn slide(&self, s: &Surface, x: (f32, f32), opacity: (f32, f32), a: &Anim) {
        let run = || -> Result<()> {
            unsafe {
                s.visual.SetOffsetX(&self.spring(x.0, x.1, a.duration, 0.95)?)?;
                s.visual.SetOffsetY2(0.0)?;
                s.visual.cast::<IDCompositionVisual3>()?.SetOpacity(&self.spring(opacity.0, opacity.1, a.duration, 1.0)?)
            }
        };
        let _ = run();
    }

    /// Scale about the surface centre (button press / release).
    pub fn scale_to(&self, s: &Surface, from: f32, to: f32, response: f32, damping: f32) {
        let Some(dev) = self.device2() else { return };
        let run = || -> Result<()> {
            unsafe {
                let t = dev.CreateScaleTransform()?;
                t.SetCenterX2(s.w as f32 / 2.0)?;
                t.SetCenterY2(s.h as f32 / 2.0)?;
                t.SetScaleX(&self.spring(from, to, response, damping)?)?;
                t.SetScaleY(&self.spring(from, to, response, damping)?)?;
                s.visual.SetTransform(&t)?;
                dev.Commit()
            }
        };
        let _ = run();
    }

    /// Piecewise cubic (Catmull-Rom) through (seconds, value) keys.
    /// Copied from GlassView-Player build-new 114 glass.rs keyframes().
    fn keyframes(&self, keys: &[(f32, f32)]) -> Result<IDCompositionAnimation> {
        let dev = self.device2().ok_or_else(windows::core::Error::empty)?;
        let anim = unsafe { dev.CreateAnimation()? };
        let slope = |i: usize| -> f32 {
            if i == 0 || i + 1 >= keys.len() { return 0.0; }
            let (a, b, c) = (keys[i - 1], keys[i], keys[i + 1]);
            if a.1 == b.1 || b.1 == c.1 { 0.0 } else { (c.1 - a.1) / (c.0 - a.0) }
        };
        for i in 0..keys.len().saturating_sub(1) {
            let (t0, v0) = keys[i];
            let (t1, v1) = keys[i + 1];
            let h = t1 - t0;
            if h <= 0.0 { continue; }
            let delta = (v1 - v0) / h;
            let (m0, m1) = if keys.len() == 2 { (delta, delta) } else { (slope(i), slope(i + 1)) };
            let quad = (3.0 * delta - 2.0 * m0 - m1) / h;
            let cubic = (m0 + m1 - 2.0 * delta) / (h * h);
            unsafe { anim.AddCubic(t0 as f64, v0, m0, quad, cubic)?; }
        }
        let last = keys.last().copied().unwrap_or((0.0, 0.0));
        unsafe { anim.End(last.0 as f64, last.1)?; }
        Ok(anim)
    }

    /// Keyframed non-uniform scale about (cx, cy); caller commits once
    /// with the matching opacity/offset keys (player animate_scale_xy).
    pub fn keys_scale_xy(&self, s: &Surface, cx: f32, cy: f32, kx: &[(f32, f32)], ky: &[(f32, f32)]) {
        let Some(dev) = self.device2() else { return };
        let run = || -> Result<()> {
            unsafe {
                let t = dev.CreateScaleTransform()?;
                t.SetCenterX2(cx)?;
                t.SetCenterY2(cy)?;
                t.SetScaleX(&self.keyframes(kx)?)?;
                t.SetScaleY(&self.keyframes(ky)?)?;
                s.visual.SetTransform(&t)
            }
        };
        let _ = run();
    }

    pub fn keys_scale(&self, s: &Surface, cx: f32, cy: f32, keys: &[(f32, f32)]) {
        self.keys_scale_xy(s, cx, cy, keys, keys);
    }

    pub fn keys_opacity(&self, s: &Surface, keys: &[(f32, f32)]) {
        let run = || -> Result<()> {
            unsafe { s.visual.cast::<IDCompositionVisual3>()?.SetOpacity(&self.keyframes(keys)?) }
        };
        let _ = run();
    }

    pub fn keys_offset_x(&self, s: &Surface, keys: &[(f32, f32)]) {
        let run = || -> Result<()> { unsafe { s.visual.SetOffsetX(&self.keyframes(keys)?) } };
        let _ = run();
    }

    pub fn keys_offset_y(&self, s: &Surface, keys: &[(f32, f32)]) {
        let run = || -> Result<()> { unsafe { s.visual.SetOffsetY(&self.keyframes(keys)?) } };
        let _ = run();
    }

    /// Static offset/opacity/transform reset for one star layer.
    pub fn layer_reset(&self, s: &Surface, x: f32, y: f32, opacity: f32) {
        s.pos.set((x, y));
        unsafe {
            let _ = s.visual.SetOffsetX2(x);
            let _ = s.visual.SetOffsetY2(y);
            let _ = s.visual.SetTransform(None::<&IDCompositionTransform>);
            if let Ok(v3) = s.visual.cast::<IDCompositionVisual3>() {
                let _ = v3.SetOpacity2(opacity);
            }
        }
    }

    /// Favorite button container show/hide: spring scale + opacity +
    /// rise on the parent visual, children keep their own animations.
    pub fn fav_box_animate(&self, v: &IDCompositionVisual2, x: f32, y: f32, cx: f32, cy: f32, show: bool, rise: f32, a: &Anim) {
        let Some(dev) = self.device2() else { return };
        let run = || -> Result<()> {
            unsafe {
                v.SetOffsetX2(x)?;
                if !a.enabled {
                    v.SetOffsetY2(y)?;
                    v.SetTransform(None::<&IDCompositionTransform>)?;
                    v.cast::<IDCompositionVisual3>()?.SetOpacity2(if show { 1.0 } else { 0.0 })?;
                    return dev.Commit();
                }
                let (s0, s1, o0, o1, y0) = if show {
                    (0.55, 1.0, 0.0, 1.0, y + rise)
                } else {
                    (1.0, 0.55, 1.0, 0.0, y)
                };
                let y1 = if show { y } else { y + rise };
                v.SetOffsetY(&self.spring(y0, y1, a.duration, a.damping)?)?;
                let t = dev.CreateScaleTransform()?;
                t.SetCenterX2(cx)?;
                t.SetCenterY2(cy)?;
                t.SetScaleX(&self.spring(s0, s1, a.duration, a.damping)?)?;
                t.SetScaleY(&self.spring(s0, s1, a.duration, a.damping)?)?;
                v.SetTransform(&t)?;
                v.cast::<IDCompositionVisual3>()?.SetOpacity(&self.spring(o0, o1, a.duration, 1.0)?)?;
                dev.Commit()
            }
        };
        let _ = run();
    }

    /// Static container placement staged without committing, so the
    /// caller can swap the child surface content first and land
    /// position + content + star layers in one commit (build 17:
    /// presenting the resting button while the box still sat at the
    /// morph region showed one misplaced frame on close).
    pub fn fav_box_set(&self, v: &IDCompositionVisual2, x: f32, y: f32, opacity: f32) {
        unsafe {
            let _ = v.SetOffsetX2(x);
            let _ = v.SetOffsetY2(y);
            let _ = v.SetTransform(None::<&IDCompositionTransform>);
            if let Ok(v3) = v.cast::<IDCompositionVisual3>() {
                let _ = v3.SetOpacity2(opacity);
            }
        }
    }

    /// Static container placement; clears any show/hide animation.
    pub fn fav_box_place(&self, v: &IDCompositionVisual2, x: f32, y: f32, opacity: f32) {
        self.fav_box_set(v, x, y, opacity);
        self.commit();
    }

    /// Static position and opacity without committing (for atomic swaps).
    pub fn set(&self, s: &Surface, x: f32, y: f32, opacity: f32) {
        s.pos.set((x, y));
        unsafe {
            let _ = s.visual.SetOffsetX2(x);
            let _ = s.visual.SetOffsetY2(y);
            if let Ok(v3) = s.visual.cast::<IDCompositionVisual3>() {
                let _ = v3.SetOpacity2(opacity);
            }
        }
    }

    pub fn set_opacity(&self, s: &Surface, opacity: f32) {
        unsafe {
            if let Ok(v3) = s.visual.cast::<IDCompositionVisual3>() {
                let _ = v3.SetOpacity2(opacity);
            }
        }
    }

    pub fn surface_in(&self, parent: &IDCompositionVisual2) -> Option<Surface> {
        let s = self.surface(2, 2)?;
        let comp = self.comp.as_ref()?;
        unsafe {
            comp.root.RemoveVisual(&s.visual).ok()?;
            parent.AddVisual(&s.visual, false, None).ok()?;
        }
        Some(s)
    }

    pub fn clip(&self, r: Rect) {
        unsafe { self.gpu.d2d.PushAxisAlignedClip(&d2r(r), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) }
    }
    pub fn unclip(&self) {
        unsafe { self.gpu.d2d.PopAxisAlignedClip() }
    }
    pub fn image(&self, layer: &Layer, x: f32, y: f32) {
        let r = D2D_RECT_F { left: x, top: y, right: x + layer.w as f32, bottom: y + layer.h as f32 };
        unsafe {
            self.gpu.d2d.DrawBitmap(
                &layer.bitmap,
                Some(&r),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            )
        }
    }

    /// Draw onto a layer without clearing it.
    pub fn over(&self, layer: &Layer, f: impl FnOnce()) {
        let dc = &self.gpu.d2d;
        unsafe {
            dc.SetTarget(&layer.bitmap);
            dc.BeginDraw();
            f();
            let _ = dc.EndDraw(None, None);
            dc.SetTarget(None::<&ID2D1Image>);
        }
    }
    /// Clear to transparent, then draw.
    pub fn paint(&self, layer: &Layer, f: impl FnOnce()) {
        let _ = self.gpu.paint(layer, |_| {
            f();
            Ok(())
        });
    }

    /// Wallpaper: gradient plus soft colour blobs (static, drawn once).
    pub fn wallpaper(&self, layer: &Layer, t: &Theme) {
        let (w, h) = (layer.w as f32, layer.h as f32);
        let dc = &self.gpu.d2d;
        let stops = |a: D2D1_COLOR_F, b: D2D1_COLOR_F| unsafe {
            dc.CreateGradientStopCollection(
                &[D2D1_GRADIENT_STOP { position: 0.0, color: a }, D2D1_GRADIENT_STOP { position: 1.0, color: b }],
                D2D1_COLOR_SPACE_SRGB,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_BUFFER_PRECISION_8BPC_UNORM,
                D2D1_EXTEND_MODE_CLAMP,
                D2D1_COLOR_INTERPOLATION_MODE_STRAIGHT,
            )
        };
        self.paint(layer, || unsafe {
            let all = D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h };
            if let Ok(s) = stops(rgb(t.bg[0], 1.0), rgb(t.bg[1], 1.0)) {
                let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 { X: 0.0, Y: 0.0 },
                    endPoint: Vector2 { X: w * 0.4, Y: h },
                };
                if let Ok(b) = dc.CreateLinearGradientBrush(&p, None, &s) {
                    dc.FillRectangle(&all, &b);
                }
            }
            // x, y, radius (fractions of the window)
            let spots = [(0.06, 0.10, 0.34), (0.30, 0.95, 0.42), (0.92, 0.06, 0.30), (0.78, 0.82, 0.36)];
            for (i, (x, y, r)) in spots.into_iter().enumerate() {
                let c = t.blobs[i];
                if let Ok(s) = stops(rgb(c, 0.85), rgb(c, 0.0)) {
                    let rad = r * w.max(h);
                    let p = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                        center: Vector2 { X: x * w, Y: y * h },
                        gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
                        radiusX: rad,
                        radiusY: rad,
                    };
                    if let Ok(b) = dc.CreateRadialGradientBrush(&p, None, &s) {
                        dc.FillRectangle(&all, &b);
                    }
                }
            }
        });
    }

    fn glass_params(&self, rect: Rect, radius: f32, g: &Glass, t: &Theme, floating: bool, frame: (f32, f32)) -> GlassParams {
        // Floating panels sit over body text: more film so their
        // labels stay readable. Frost has no floor: floating and
        // resting glass both follow the slider exactly (0 = the
        // blurred layer does not participate at all).
        let opacity = if floating { (g.opacity + 0.30).min(0.92) } else { g.opacity };
        let frost = g.frost;
        let tint = if t.dark { [0.10, 0.11, 0.15, opacity] } else { [1.0, 1.0, 1.0, opacity] };
        GlassParams {
            client: rect.array(),
            shape: [0.0, 0.0, rect.w, rect.h],
            frame_radius_unit: [frame.0, frame.1, radius, self.scale],
            look: [if t.dark { 0.35 } else { 0.0 }, frost, g.refraction, g.dispersion],
            tint,
            extra: [g.vibrancy, g.rim, g.lens, g.edge_dim],
        }
    }

    /// Resting liquid glass for `rect` (window px) into `layer`.
    #[allow(clippy::too_many_arguments)]
    pub fn glass(&self, layer: &Layer, backdrop: &Backdrop, rect: Rect, radius: f32, g: &Glass, t: &Theme, floating: bool, frame: (f32, f32)) {
        let p = self.glass_params(rect, radius * self.scale, g, t, floating, frame);
        let _ = self.fx.draw(&self.gpu, &layer.tex, backdrop, &p, Pass::Rest);
    }

    pub fn surface(&self, w: u32, h: u32) -> Option<Surface> {
        let comp = self.comp.as_ref()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w.max(2),
            Height: h.max(2),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        unsafe {
            let dxgi: IDXGIDevice = self.gpu.device.cast().ok()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter().ok()?.GetParent().ok()?;
            let chain = factory.CreateSwapChainForComposition(&self.gpu.device, &desc, None).ok()?;
            let visual = comp.device.CreateVisual().ok()?;
            visual.SetContent(&chain).ok()?;
            // insertabove = FALSE with no reference puts it on top.
            comp.root.AddVisual(&visual, false, None).ok()?;
            Some(Surface { chain, visual, w: desc.Width, h: desc.Height, pos: Default::default() })
        }
    }

    /// Copy a finished layer to its visual. False = device lost.
    pub fn present(&self, s: &mut Surface, layer: &Layer) -> bool {
        unsafe {
            if s.w != layer.w || s.h != layer.h {
                self.gpu.context.ClearState();
                if s.chain.ResizeBuffers(2, layer.w, layer.h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0)).is_err() {
                    return false;
                }
                (s.w, s.h) = (layer.w, layer.h);
            }
            let Ok(back) = s.chain.GetBuffer::<ID3D11Texture2D>(0) else { return false };
            self.gpu.context.CopyResource(&back, &layer.tex);
            s.chain.Present(0, DXGI_PRESENT(0)).is_ok()
        }
    }

    /// Show at (x, y): spring rise + grow + fade, all run by DWM.
    pub fn animate_in(&self, s: &Surface, x: f32, y: f32, a: &Anim) {
        let Some(comp) = &self.comp else { return };
        s.pos.set((x, y));
        let run = || -> Result<()> {
            unsafe {
                let dev: IDCompositionDevice2 = comp.device.cast()?;
                let v3: IDCompositionVisual3 = s.visual.cast()?;
                s.visual.SetOffsetX2(x)?;
                if !a.enabled {
                    s.visual.SetOffsetY2(y)?;
                    s.visual.SetTransform(None::<&IDCompositionTransform>)?;
                    v3.SetOpacity2(1.0)?;
                    return dev.Commit();
                }
                let total = a.duration * 2.0;
                let curve = |from: f32, to: f32| -> Result<IDCompositionAnimation> {
                    let anim = dev.CreateAnimation()?;
                    const N: usize = 40;
                    let h = total / N as f32;
                    let at = |i: usize| from + (to - from) * step_response(i as f32 * h, a.duration, a.damping);
                    for i in 0..N {
                        // Linear pieces: 40 keys are far finer than a frame needs.
                        anim.AddCubic((i as f32 * h) as f64, at(i), (at(i + 1) - at(i)) / h, 0.0, 0.0)?;
                    }
                    anim.End(total as f64, to)?;
                    Ok(anim)
                };
                s.visual.SetOffsetY(&curve(y + 22.0 * self.scale, y)?)?;
                let scale = dev.CreateScaleTransform()?;
                scale.SetCenterX2(s.w as f32 / 2.0)?;
                scale.SetCenterY2(0.0)?;
                scale.SetScaleX(&curve(0.94, 1.0)?)?;
                scale.SetScaleY(&curve(0.94, 1.0)?)?;
                s.visual.SetTransform(&scale)?;
                v3.SetOpacity(&curve(0.0, 1.0)?)?;
                dev.Commit()
            }
        };
        let _ = run();
    }

    /// Keyframed opacity (seconds, value), linear between keys.
    pub fn fade(&self, s: &Surface, keys: &[(f32, f32)]) {
        let Some(comp) = &self.comp else { return };
        let run = || -> Result<()> {
            unsafe {
                let dev: IDCompositionDevice2 = comp.device.cast()?;
                let anim = dev.CreateAnimation()?;
                for k in keys.windows(2) {
                    let h = (k[1].0 - k[0].0).max(0.001);
                    anim.AddCubic(k[0].0 as f64, k[0].1, (k[1].1 - k[0].1) / h, 0.0, 0.0)?;
                }
                if let Some(&(t, v)) = keys.last() {
                    anim.End(t as f64, v)?;
                }
                s.visual.cast::<IDCompositionVisual3>()?.SetOpacity(&anim)?;
                dev.Commit()
            }
        };
        let _ = run();
    }

    /// Follow a layout change without touching opacity or transforms.
    pub fn move_to(&self, s: &Surface, x: f32, y: f32) {
        let Some(comp) = &self.comp else { return };
        if s.pos.replace((x, y)) == (x, y) {
            return;
        }
        unsafe {
            if let Ok(dev) = comp.device.cast::<IDCompositionDevice2>() {
                let _ = s.visual.SetOffsetX2(x);
                let _ = s.visual.SetOffsetY2(y);
                let _ = dev.Commit();
            }
        }
    }

    /// Jump to a position and opacity with no animation.
    pub fn place(&self, s: &Surface, x: f32, y: f32, opacity: f32) {
        let Some(comp) = &self.comp else { return };
        s.pos.set((x, y));
        unsafe {
            let _ = s.visual.SetOffsetX2(x);
            let _ = s.visual.SetOffsetY2(y);
            let _ = s.visual.SetTransform(None::<&IDCompositionTransform>);
            if let Ok(v3) = s.visual.cast::<IDCompositionVisual3>() {
                let _ = v3.SetOpacity2(opacity);
            }
            if let Ok(dev) = comp.device.cast::<IDCompositionDevice2>() {
                let _ = dev.Commit();
            }
        }
    }
}
