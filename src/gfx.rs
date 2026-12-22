//! GPU drawing: D3D11 -> DXGI composition swapchain -> Direct2D, shown through DirectComposition.
//! All coordinates are DIPs, so everything stays sharp at any display scale.
use std::cell::Cell;
use std::collections::HashMap;
use windows::core::{w, Interface, Result, HSTRING};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use crate::shell::Icon;
use windows_numerics::{Matrix3x2, Vector2};

pub type Rect = D2D_RECT_F;
pub type Color = D2D1_COLOR_F;

pub const fn rect(left: f32, top: f32, right: f32, bottom: f32) -> Rect {
    Rect { left, top, right, bottom }
}
pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
    Color { r, g, b, a }
}

#[derive(Clone, Copy)]
pub enum Font {
    Label,
    /// Menu rows: left-aligned.
    Menu,
    /// The menu's title (the app's name): small and semibold, left-aligned.
    MenuTitle,
    /// The menu's Close button and the unread badges: semibold, centred.
    Button,
}

pub struct Gfx {
    swapchain: IDXGISwapChain1,
    dc: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    dwrite: IDWriteFactory,
    label: IDWriteTextFormat,
    menu: IDWriteTextFormat,
    menu_title: IDWriteTextFormat,
    button: IDWriteTextFormat,
    icons: HashMap<String, ID2D1Bitmap1>,
    scaled: Cell<bool>, // set_transform is scaling
    pub dpi: f32,
}

impl Gfx {
    pub fn new(hwnd: HWND, w: u32, h: u32, dpi: f32) -> Result<Self> {
        unsafe {
            let mut d3d = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None)?;
            let dxgi: IDXGIDevice = d3d.unwrap().cast()?;
            // Queue at most one frame, so what we draw reaches the screen together with the blur window's moves.
            if let Ok(d1) = dxgi.cast::<IDXGIDevice1>() {
                let _ = d1.SetMaximumFrameLatency(1);
            }

            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w.max(1),
                Height: h.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swapchain = factory.CreateSwapChainForComposition(&dxgi, &desc, None)?;

            let d2f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dc = d2f.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE); // ClearType needs an opaque target
            let brush = dc.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 1.0), None)?;

            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetContent(&swapchain)?;
            target.SetRoot(&visual)?;
            dcomp.Commit()?;

            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let label = text_format(&dwrite, "Segoe UI", 13.0, DWRITE_FONT_WEIGHT_NORMAL, true)?;
            let menu = text_format(&dwrite, "Segoe UI", 13.5, DWRITE_FONT_WEIGHT_NORMAL, false)?;
            let menu_title = text_format(&dwrite, "Segoe UI", 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?;
            let button = text_format(&dwrite, "Segoe UI", 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true)?;

            Ok(Self { swapchain, dc, brush, dcomp, _target: target, _visual: visual, dwrite, label, menu, menu_title, button, icons: HashMap::new(), scaled: Cell::new(false), dpi })
        }
    }

    pub fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        unsafe {
            self.dc.SetTarget(None);
            self.swapchain.ResizeBuffers(0, w.max(1), h.max(1), DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))
        }
    }

    /// Uploads an icon once; it's scaled down on the GPU every frame with a high-quality filter.
    pub fn ensure_icon(&mut self, key: &str, ic: &Icon) -> Result<()> {
        if self.icons.contains_key(key) {
            return Ok(());
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let size = D2D_SIZE_U { width: ic.w, height: ic.h };
        let bmp = unsafe { self.dc.CreateBitmap(size, Some(ic.bgra.as_ptr() as *const _), ic.w * 4, &props)? };
        self.icons.insert(key.to_string(), bmp);
        Ok(())
    }

    pub fn begin(&self) -> Result<()> {
        unsafe {
            let surface: IDXGISurface = self.swapchain.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: self.dpi,
                dpiY: self.dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = self.dc.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            self.dc.SetTarget(&bmp);
            self.dc.SetDpi(self.dpi, self.dpi);
            self.dc.BeginDraw();
            self.dc.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
        }
        Ok(())
    }

    /// Finishes the frame. Present(1) waits for the next refresh, which paces the animation.
    pub fn end(&self) -> Result<()> {
        unsafe {
            self.dc.EndDraw(None, None)?;
            self.dc.SetTarget(None);
            self.swapchain.Present(1, DXGI_PRESENT(0)).ok()?;
            self.dcomp.Commit()
        }
    }

    /// Scales what's drawn next by `z` and moves its origin to (x, y), in DIPs. (1, 0, 0) turns it off.
    pub fn set_transform(&self, z: f32, x: f32, y: f32) {
        unsafe { self.dc.SetTransform(&Matrix3x2 { M11: z, M12: 0.0, M21: 0.0, M22: z, M31: x, M32: y }) };
        self.scaled.set(z != 1.0);
    }

    fn color(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c) };
        &self.brush
    }

    pub fn fill_round(&self, r: Rect, radius: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
        unsafe { self.dc.FillRoundedRectangle(&rr, self.color(c)) };
    }

    pub fn stroke_round(&self, r: Rect, radius: f32, c: Color, width: f32) {
        let rr = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
        unsafe { self.dc.DrawRoundedRectangle(&rr, self.color(c), width, None) };
    }

    /// A gradient from `from` to `to` (DIPs) through `stops` (position 0..1, color).
    fn gradient(&self, from: (f32, f32), to: (f32, f32), stops: &[(f32, Color)]) -> Option<ID2D1LinearGradientBrush> {
        let stops: Vec<D2D1_GRADIENT_STOP> = stops.iter().map(|&(position, color)| D2D1_GRADIENT_STOP { position, color }).collect();
        unsafe {
            let rt: &ID2D1RenderTarget = &self.dc; // the device context has its own 6-argument version
            let coll = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: from.0, Y: from.1 }, endPoint: Vector2 { X: to.0, Y: to.1 } };
            self.dc.CreateLinearGradientBrush(&props, None, &coll).ok()
        }
    }

    /// Fills a rounded rectangle with a gradient running from `from` to `to`.
    pub fn fill_round_gradient(&self, r: Rect, radius: f32, from: (f32, f32), to: (f32, f32), stops: &[(f32, Color)]) {
        let rr = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
        if let Some(b) = self.gradient(from, to, stops) {
            unsafe { self.dc.FillRoundedRectangle(&rr, &b) };
        }
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: Color, width: f32) {
        unsafe { self.dc.DrawLine(Vector2 { X: x0, Y: y0 }, Vector2 { X: x1, Y: y1 }, self.color(c), width, None) };
    }

    /// Fills a closed polygon, optionally outlined (used for the charging bolt).
    pub fn polygon(&self, pts: &[(f32, f32)], fill: Color, outline: Option<(Color, f32)>) {
        if pts.len() < 3 {
            return;
        }
        unsafe {
            let Ok(geo) = self.dc.GetFactory().and_then(|f| f.CreatePathGeometry()) else { return };
            let Ok(sink) = geo.Open() else { return };
            let v = |(x, y): (f32, f32)| Vector2 { X: x, Y: y };
            sink.BeginFigure(v(pts[0]), D2D1_FIGURE_BEGIN_FILLED);
            for &p in &pts[1..] {
                sink.AddLine(v(p));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_err() {
                return;
            }
            if let Some((c, w)) = outline {
                self.dc.DrawGeometry(&geo, self.color(c), w, None);
            }
            self.dc.FillGeometry(&geo, self.color(fill), None);
        }
    }

    pub fn icon(&self, key: &str, r: Rect, opacity: f32) {
        if let Some(b) = self.icons.get(key) {
            unsafe { self.dc.DrawBitmap(b, Some(&r), opacity, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) };
        }
    }

    fn format(&self, f: Font) -> &IDWriteTextFormat {
        match f {
            Font::Label => &self.label,
            Font::Menu => &self.menu,
            Font::MenuTitle => &self.menu_title,
            Font::Button => &self.button,
        }
    }

    /// Draws text in `r`, centred vertically; across, as the font says (centred or left).
    pub fn text(&self, s: &str, r: Rect, f: Font, c: Color) {
        let wide: Vec<u16> = s.encode_utf16().collect();
        // Snapping to whole pixels makes text wobble while it grows and shrinks.
        let opts = if self.scaled.get() { D2D1_DRAW_TEXT_OPTIONS_NO_SNAP } else { D2D1_DRAW_TEXT_OPTIONS_NONE };
        unsafe { self.dc.DrawText(&wide, self.format(f), &r, self.color(c), opts, DWRITE_MEASURING_MODE_NATURAL) };
    }

    pub fn text_width(&self, s: &str, f: Font) -> f32 {
        let wide: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&wide, self.format(f), 4096.0, 256.0) else { return 0.0 };
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            m.widthIncludingTrailingWhitespace
        }
    }
}

fn text_format(f: &IDWriteFactory, family: &str, size: f32, weight: DWRITE_FONT_WEIGHT, centred: bool) -> Result<IDWriteTextFormat> {
    unsafe {
        let tf = f.CreateTextFormat(&HSTRING::from(family), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
        tf.SetTextAlignment(if centred { DWRITE_TEXT_ALIGNMENT_CENTER } else { DWRITE_TEXT_ALIGNMENT_LEADING })?;
        tf.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        tf.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(tf)
    }
}
