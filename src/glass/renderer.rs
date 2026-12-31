//! D3D11 + Direct2D: layers, blurred backdrop, glass passes.
use std::mem::{size_of, ManuallyDrop};
use windows::core::{s, Error, Interface, Result, PCSTR};
use windows::Win32::Foundation::{E_FAIL, HMODULE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct GlassParams {
    pub client: [f32; 4],
    pub shape: [f32; 4],
    pub frame_radius_unit: [f32; 4],
    /// darkness, frost, refraction, dispersion. Good default: [0.38, 0.6, 1.0, 0.2]
    pub look: [f32; 4],
    pub tint: [f32; 4],
    /// vibrancy, rim light, lens band (px at 100% DPI), unused
    pub extra: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MorphParams {
    pub pop_box: [f32; 4],
    pub src_box: [f32; 4],
    pub radii_field: [f32; 4],
    pub content_look: [f32; 4],
    pub content_size: [f32; 4],
    pub fade: [f32; 4],
}

/// A texture usable by both Direct2D (draw) and the shader (sample).
#[derive(Clone)]
pub struct Layer {
    pub tex: ID3D11Texture2D,
    pub srv: ID3D11ShaderResourceView,
    pub bitmap: ID2D1Bitmap1,
    pub w: u32,
    pub h: u32,
}

pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub d2d: ID2D1DeviceContext,
}

impl Gpu {
    pub fn new() -> Result<Self> {
        unsafe {
            let (mut device, mut context) = (None, None);
            let mut made = Err(Error::from_hresult(E_FAIL));
            for kind in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
                made = D3D11CreateDevice(None, kind, HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION,
                    Some(&mut device), None, Some(&mut context));
                if made.is_ok() {
                    break;
                }
            }
            made?;
            let device: ID3D11Device = device.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            let context = context.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dxgi: IDXGIDevice = device.cast()?;
            let d2d = factory.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            // ClearType needs an opaque target; layers are transparent.
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(Self { device, context, d2d })
        }
    }

    pub fn layer(&self, w: u32, h: u32) -> Result<Layer> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w.max(2), Height: h.max(2), MipLevels: 1, ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0, MiscFlags: 0,
        };
        unsafe {
            let mut tex = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut tex))?;
            let tex = tex.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            let mut srv = None;
            self.device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0, dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                colorContext: ManuallyDrop::new(None),
            };
            let surface: IDXGISurface = tex.cast()?;
            let bitmap = self.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            Ok(Layer { tex, srv: srv.ok_or_else(|| Error::from_hresult(E_FAIL))?, bitmap, w: desc.Width, h: desc.Height })
        }
    }

    /// Clear to transparent and draw with Direct2D (physical pixels).
    pub fn paint(&self, layer: &Layer, f: impl FnOnce(&ID2D1DeviceContext) -> Result<()>) -> Result<()> {
        unsafe {
            self.d2d.SetTarget(&layer.bitmap);
            self.d2d.BeginDraw();
            self.d2d.Clear(None);
            let drawn = f(&self.d2d);
            let ended = self.d2d.EndDraw(None, None);
            self.d2d.SetTarget(None::<&ID2D1Image>);
            drawn.and(ended)
        }
    }
}

/// What the glass refracts. It can only be content YOU render
/// (not the desktop or other windows).
pub struct Backdrop {
    pub sharp: Layer,
    pub blurred: Layer,
    scratch: Layer,
}

impl Backdrop {
    /// Native resolution by default (sharp and blurred both match
    /// the source, so text behind glass stays sharp). Performance
    /// mode samples both layers at 50% of source height.
    pub fn new(gpu: &Gpu, src_w: u32, src_h: u32, performance: bool) -> Result<Self> {
        let sh = if performance { (src_h / 2).max(2) } else { src_h.max(2) };
        let qh = sh;
        let width = |h: u32| (src_w as u64 * h as u64 / src_h.max(1) as u64) as u32;
        Ok(Self {
            sharp: gpu.layer(width(sh), sh)?,
            blurred: gpu.layer(width(qh), qh)?,
            scratch: gpu.layer(width(qh), qh)?,
        })
    }

    /// Call whenever the content behind the glass changes. `src` must
    /// not be bound as a D3D render target at this moment.
    pub fn update(&self, gpu: &Gpu, src: &ID2D1Bitmap1, blur: f32) -> Result<()> {
        let shrink = |layer: &Layer| gpu.paint(layer, |dc| unsafe {
            let r = D2D_RECT_F { left: 0.0, top: 0.0, right: layer.w as f32, bottom: layer.h as f32 };
            dc.DrawBitmap(src, Some(&r), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None);
            Ok(())
        });
        shrink(&self.sharp)?;
        shrink(&self.scratch)?;
        gpu.paint(&self.blurred, |dc| unsafe {
            let fx = dc.CreateEffect(&CLSID_D2D1GaussianBlur)?;
            fx.SetInput(0, &self.scratch.bitmap, true);
            // Sigma scales with the blurred layer height, so the
            // visual blur radius is the same at native resolution
            // and in performance mode (half height, half sigma).
            let sigma = blur.clamp(0.1, 30.0) * self.blurred.h as f32 / 270.0;
            fx.SetValue(D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT, &sigma.to_ne_bytes())?;
            fx.SetValue(D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM, &D2D1_BORDER_MODE_HARD.0.to_ne_bytes())?;
            dc.DrawImage(&fx.GetOutput()?, None, None,
                D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
            Ok(())
        })
    }
}

const HLSL: &str = include_str!("glass.hlsl");

fn compile(entry: PCSTR, target: PCSTR) -> Result<Vec<u8>> {
    unsafe {
        let (mut code, mut errors): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
        let r = D3DCompile(HLSL.as_ptr() as *const _, HLSL.len(), None, None, None,
            entry, target, 0, 0, &mut code, Some(&mut errors));
        if let Err(e) = r {
            let msg = errors.map(|b| String::from_utf8_lossy(std::slice::from_raw_parts(
                b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned()).unwrap_or_default();
            return Err(Error::new(e.code(), msg));
        }
        let b = code.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        Ok(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec())
    }
}

pub struct GlassRenderer {
    vs: ID3D11VertexShader,
    rest: ID3D11PixelShader,
    morph: ID3D11PixelShader,
    cb_glass: ID3D11Buffer,
    cb_morph: ID3D11Buffer,
    sampler: ID3D11SamplerState,
}

pub enum Pass<'a> {
    Rest,
    Morph { params: &'a MorphParams, content: &'a Layer, icon: &'a Layer },
}

impl GlassRenderer {
    pub fn new(gpu: &Gpu) -> Result<Self> {
        let d = &gpu.device;
        let fail = || Error::from_hresult(E_FAIL);
        unsafe {
            let (mut vs, mut rest, mut morph) = (None, None, None);
            d.CreateVertexShader(&compile(s!("VSMain"), s!("vs_4_0"))?, None, Some(&mut vs))?;
            d.CreatePixelShader(&compile(s!("PSMain"), s!("ps_4_0"))?, None, Some(&mut rest))?;
            d.CreatePixelShader(&compile(s!("PSMorph"), s!("ps_4_0"))?, None, Some(&mut morph))?;
            let cb = |size: usize| -> Result<ID3D11Buffer> {
                let desc = D3D11_BUFFER_DESC { ByteWidth: size as u32, Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
                let mut b = None;
                d.CreateBuffer(&desc, None, Some(&mut b))?;
                b.ok_or_else(fail)
            };
            let desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP, ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX, ..Default::default() };
            let mut sampler = None;
            d.CreateSamplerState(&desc, Some(&mut sampler))?;
            Ok(Self {
                vs: vs.ok_or_else(fail)?, rest: rest.ok_or_else(fail)?, morph: morph.ok_or_else(fail)?,
                cb_glass: cb(size_of::<GlassParams>())?, cb_morph: cb(size_of::<MorphParams>())?,
                sampler: sampler.ok_or_else(fail)?,
            })
        }
    }

    /// Render into a texture (usually a swap chain back buffer). Overwrites it.
    /// Note: this calls ClearState() on the immediate context.
    pub fn draw(&self, gpu: &Gpu, target: &ID3D11Texture2D, backdrop: &Backdrop,
                glass: &GlassParams, pass: Pass) -> Result<()> {
        let c = &gpu.context;
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            target.GetDesc(&mut desc);
            let mut rtv = None;
            gpu.device.CreateRenderTargetView(target, None, Some(&mut rtv))?;
            c.ClearState();
            c.OMSetRenderTargets(Some(&[rtv]), None);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0,
                Width: desc.Width as f32, Height: desc.Height as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vs, None);
            c.UpdateSubresource(&self.cb_glass, 0, None, glass as *const _ as *const _, 0, 0);
            let mut views = [Some(backdrop.blurred.srv.clone()), Some(backdrop.sharp.srv.clone()), None, None];
            match pass {
                Pass::Rest => c.PSSetShader(&self.rest, None),
                Pass::Morph { params, content, icon } => {
                    c.UpdateSubresource(&self.cb_morph, 0, None, params as *const _ as *const _, 0, 0);
                    views[2] = Some(content.srv.clone());
                    views[3] = Some(icon.srv.clone());
                    c.PSSetShader(&self.morph, None);
                }
            }
            c.PSSetConstantBuffers(0, Some(&[Some(self.cb_glass.clone()), Some(self.cb_morph.clone())]));
            c.PSSetShaderResources(0, Some(&views));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.Draw(3, 0);
            c.ClearState();
        }
        Ok(())
    }
}
