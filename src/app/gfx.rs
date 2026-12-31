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
use windows::Win32::Foundation::HWND;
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
    pub scale: f32,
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
            scale,
        })
    }

    pub fn set_scale(&mut self, s: f32) {
        self.scale = s;
        self.fonts.borrow_mut().clear();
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
    pub fn text(&self, s: &str, r: Rect, style: Style, c: D2D1_COLOR_F) {
        if let (Some(f), Some(b)) = (self.format(style), self.brush(c)) {
            unsafe {
                self.gpu.d2d.DrawText(
                    &wide(s),
                    &f,
                    &d2r(r),
                    &b,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                )
            }
        }
    }
    pub fn text_width(&self, s: &str, style: Style) -> f32 {
        let Some(f) = self.format(style) else { return 0.0 };
        unsafe {
            let Ok(l) = self.dwrite.CreateTextLayout(&wide(s), &f, 100_000.0, 100.0) else { return 0.0 };
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = l.GetMetrics(&mut m);
            m.widthIncludingTrailingWhitespace
        }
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
        // Floating panels sit over body text: more film and frost so
        // their labels stay readable.
        let opacity = if floating { (g.opacity + 0.30).min(0.92) } else { g.opacity };
        let frost = if floating { 1.0 } else { g.frost };
        let tint = if t.dark { [0.10, 0.11, 0.15, opacity] } else { [1.0, 1.0, 1.0, opacity] };
        GlassParams {
            client: rect.array(),
            shape: [0.0, 0.0, rect.w, rect.h],
            frame_radius_unit: [frame.0, frame.1, radius, self.scale],
            look: [if t.dark { 0.35 } else { 0.0 }, frost, g.refraction, g.dispersion],
            tint,
            extra: [g.vibrancy, g.rim, g.lens, 0.0],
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
