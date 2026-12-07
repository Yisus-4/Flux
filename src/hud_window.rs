use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr;

use windows::core::{w, Error, Result};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::config::DesktopMode;
use crate::metrics::{format_memory_mb, format_rate, format_uptime, SystemMetrics};

/// Logical Y coordinate where the clickable footer search bar begins (in DIPs).
pub const FOOTER_HIT_TOP_DIP: f32 = 386.0;

/// Reusable 32-bit premultiplied BGRA DIB surface for flicker-free layered rendering.
pub struct LayeredSurface {
    pub mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    pub width_px: i32,
    pub height_px: i32,
}

impl LayeredSurface {
    pub fn new(width_px: i32, height_px: i32) -> Result<Self> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        unsafe {
            let mem_dc = CreateCompatibleDC(HDC::default());
            if mem_dc.0.is_null() {
                return Err(Error::from_win32());
            }

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // Top-down BGRA DIB.
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut bits: *mut c_void = ptr::null_mut();
            let bitmap = match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bmp) if !bmp.0.is_null() => bmp,
                Ok(_) => {
                    let _ = DeleteDC(mem_dc);
                    return Err(Error::from_win32());
                }
                Err(err) => {
                    let _ = DeleteDC(mem_dc);
                    return Err(err);
                }
            };
            let old_obj = SelectObject(mem_dc, HGDIOBJ(bitmap.0));
            Ok(Self {
                mem_dc,
                bitmap,
                old_obj,
                width_px: w,
                height_px: h,
            })
        }
    }

    pub fn ensure_size(&mut self, width_px: i32, height_px: i32) -> Result<()> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        if self.width_px == w && self.height_px == h {
            return Ok(());
        }
        *self = Self::new(w, h)?;
        Ok(())
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.0.is_null() {
                if !self.old_obj.0.is_null() {
                    SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.bitmap.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                }
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

pub struct HudRenderState<'a> {
    pub metrics: &'a SystemMetrics,
    pub mode: DesktopMode,
    pub locked: bool,
    pub opacity: u8,
    pub logical_width: f32,
    pub logical_height: f32,
    pub hotkey_label: &'a str,
    pub status_banner: Option<&'a str>,
}

pub struct HudRenderer {
    d2d_factory: ID2D1Factory,
    #[allow(dead_code)]
    dwrite_factory: IDWriteFactory,
    dc_target: ID2D1DCRenderTarget,
    surface: Option<LayeredSurface>,

    // Cached typography formats.
    fmt_brand: IDWriteTextFormat,
    fmt_clock: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    fmt_label: IDWriteTextFormat,
    fmt_metric_lg: IDWriteTextFormat,
    fmt_metric_md: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_mono_sm: IDWriteTextFormat,
    fmt_mono_sm_right: IDWriteTextFormat,
    fmt_tiny: IDWriteTextFormat,
    fmt_tiny_right: IDWriteTextFormat,

    // Cached palette brushes (bound to dc_target).
    br_card_bg: ID2D1SolidColorBrush,
    br_sub_bg: ID2D1SolidColorBrush,
    br_footer_bg: ID2D1SolidColorBrush,
    br_border: ID2D1SolidColorBrush,
    br_cyan: ID2D1SolidColorBrush,
    br_cyan_dim: ID2D1SolidColorBrush,
    br_cyan_fill: ID2D1SolidColorBrush,
    br_cyan_soft: ID2D1SolidColorBrush,
    br_emerald: ID2D1SolidColorBrush,
    br_amber: ID2D1SolidColorBrush,
    br_rose: ID2D1SolidColorBrush,
    br_text_primary: ID2D1SolidColorBrush,
    br_text_muted: ID2D1SolidColorBrush,
    br_text_subtle: ID2D1SolidColorBrush,
    br_track: ID2D1SolidColorBrush,
}

impl HudRenderer {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let dc_target = d2d_factory.CreateDCRenderTarget(&props)?;
            dc_target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

            let fmt_brand = create_text_format(
                &dwrite_factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_BOLD,
                11.5,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_clock = create_text_format(
                &dwrite_factory,
                w!("Consolas"),
                DWRITE_FONT_WEIGHT_BOLD,
                20.0,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_badge = create_text_format(
                &dwrite_factory,
                w!("Consolas"),
                DWRITE_FONT_WEIGHT_BOLD,
                9.5,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_label = create_text_format(
                &dwrite_factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                9.5,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            )?;
            let fmt_metric_lg = create_text_format(
                &dwrite_factory,
                w!("Consolas"),
                DWRITE_FONT_WEIGHT_BOLD,
                26.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_metric_md = create_text_format(
                &dwrite_factory,
                w!("Consolas"),
                DWRITE_FONT_WEIGHT_BOLD,
                13.5,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            )?;
            let fmt_body = create_text_format(
                &dwrite_factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_NORMAL,
                11.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_mono_sm = create_text_format(
                &dwrite_factory,
                w!("Consolas"),
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                11.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_mono_sm_right = create_text_format(
                &dwrite_factory,
                w!("Consolas"),
                DWRITE_FONT_WEIGHT_NORMAL,
                10.5,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_tiny = create_text_format(
                &dwrite_factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_NORMAL,
                9.5,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_tiny_right = create_text_format(
                &dwrite_factory,
                w!("Consolas"),
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                9.5,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;

            let br_card_bg = dc_target.CreateSolidColorBrush(&rgba(15, 17, 23, 0.88), None)?;
            let br_sub_bg = dc_target.CreateSolidColorBrush(&rgba(22, 27, 38, 0.78), None)?;
            let br_footer_bg = dc_target.CreateSolidColorBrush(&rgba(19, 26, 38, 0.90), None)?;
            let br_border = dc_target.CreateSolidColorBrush(&rgba(30, 41, 59, 0.95), None)?;
            let br_cyan = dc_target.CreateSolidColorBrush(&rgba(34, 211, 238, 1.0), None)?;
            let br_cyan_dim = dc_target.CreateSolidColorBrush(&rgba(34, 211, 238, 0.42), None)?;
            let br_cyan_fill = dc_target.CreateSolidColorBrush(&rgba(34, 211, 238, 0.16), None)?;
            let br_cyan_soft = dc_target.CreateSolidColorBrush(&rgba(103, 232, 249, 0.92), None)?;
            let br_emerald = dc_target.CreateSolidColorBrush(&rgba(52, 211, 153, 0.95), None)?;
            let br_amber = dc_target.CreateSolidColorBrush(&rgba(245, 158, 11, 0.95), None)?;
            let br_rose = dc_target.CreateSolidColorBrush(&rgba(244, 63, 94, 0.95), None)?;
            let br_text_primary =
                dc_target.CreateSolidColorBrush(&rgba(248, 250, 252, 1.0), None)?;
            let br_text_muted = dc_target.CreateSolidColorBrush(&rgba(148, 163, 184, 1.0), None)?;
            let br_text_subtle = dc_target.CreateSolidColorBrush(&rgba(100, 116, 139, 1.0), None)?;
            let br_track = dc_target.CreateSolidColorBrush(&rgba(30, 41, 59, 0.90), None)?;

            Ok(Self {
                d2d_factory,
                dwrite_factory,
                dc_target,
                surface: None,
                fmt_brand,
                fmt_clock,
                fmt_badge,
                fmt_label,
                fmt_metric_lg,
                fmt_metric_md,
                fmt_body,
                fmt_mono_sm,
                fmt_mono_sm_right,
                fmt_tiny,
                fmt_tiny_right,
                br_card_bg,
                br_sub_bg,
                br_footer_bg,
                br_border,
                br_cyan,
                br_cyan_dim,
                br_cyan_fill,
                br_cyan_soft,
                br_emerald,
                br_amber,
                br_rose,
                br_text_primary,
                br_text_muted,
                br_text_subtle,
                br_track,
            })
        }
    }

    pub fn dpi_scale(hwnd: HWND) -> f32 {
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 {
            1.0
        } else {
            dpi as f32 / 96.0
        }
    }

    pub fn render_to_window(&mut self, hwnd: HWND, state: &HudRenderState<'_>) -> Result<()> {
        let scale = Self::dpi_scale(hwnd);
        let dpi = scale * 96.0;
        let width_px = (state.logical_width * scale).round() as i32;
        let height_px = (state.logical_height * scale).round() as i32;

        if self.surface.is_none() {
            self.surface = Some(LayeredSurface::new(width_px, height_px)?);
        } else if let Some(surf) = self.surface.as_mut() {
            surf.ensure_size(width_px, height_px)?;
        }

        let surf = self.surface.as_ref().unwrap();
        let bind_rect = RECT {
            left: 0,
            top: 0,
            right: width_px,
            bottom: height_px,
        };

        unsafe {
            self.dc_target.BindDC(surf.mem_dc, &bind_rect)?;
            self.dc_target.SetDpi(dpi, dpi);

            let card_alpha = (state.opacity as f32 / 255.0).clamp(0.35, 0.98);
            self.br_card_bg.SetOpacity(card_alpha);
            self.br_sub_bg.SetOpacity((card_alpha * 0.88).clamp(0.30, 0.92));

            self.dc_target.BeginDraw();
            self.dc_target.Clear(Some(&rgba(0, 0, 0, 0.0)));

            self.draw_hud_contents(state);

            self.dc_target.EndDraw(None, None)?;

            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let size = SIZE {
                cx: width_px,
                cy: height_px,
            };
            UpdateLayeredWindow(
                hwnd,
                HDC::default(),
                None,
                Some(&size),
                surf.mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
        }

        Ok(())
    }

    unsafe fn draw_hud_contents(&self, state: &HudRenderState<'_>) {
        let rt = &self.dc_target;
        let w = state.logical_width;
        let h = state.logical_height;
        let pad = 14.0;
        let inner_w = w - pad * 2.0;
        let m = state.metrics;

        // Outer glass card.
        let outer = D2D1_ROUNDED_RECT {
            rect: rect_f(1.0, 1.0, w - 1.0, h - 1.0),
            radiusX: 14.0,
            radiusY: 14.0,
        };
        rt.FillRoundedRectangle(&outer, &self.br_card_bg);
        rt.DrawRoundedRectangle(&outer, &self.br_border, 1.1, None);

        // Subtle cyan top accent bar.
        let accent = D2D1_ROUNDED_RECT {
            rect: rect_f(20.0, 1.5, w - 20.0, 3.2),
            radiusX: 1.0,
            radiusY: 1.0,
        };
        rt.FillRoundedRectangle(&accent, &self.br_cyan_dim);

        // ── HEADER (y: 12..56) ───────────────────────────────────────────────
        let dot = D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: pad + 4.5, y: 24.5 },
            radiusX: 3.5,
            radiusY: 3.5,
        };
        rt.FillEllipse(&dot, &self.br_cyan);

        draw_text(
            rt,
            "FLUX HUD",
            &self.fmt_brand,
            rect_f(pad + 14.0, 15.0, pad + 112.0, 34.0),
            &self.br_cyan,
        );

        let badge_rect = D2D1_ROUNDED_RECT {
            rect: rect_f(pad + 94.0, 17.5, pad + 136.0, 31.5),
            radiusX: 4.5,
            radiusY: 4.5,
        };
        rt.FillRoundedRectangle(&badge_rect, &self.br_cyan_fill);
        rt.DrawRoundedRectangle(&badge_rect, &self.br_cyan_dim, 0.9, None);
        draw_text(
            rt,
            state.mode.as_badge(),
            &self.fmt_badge,
            badge_rect.rect,
            &self.br_cyan_soft,
        );

        let sub_date = format!("{}  •  up {}", m.date_str, format_uptime(m.uptime_seconds));
        draw_text(
            rt,
            &sub_date,
            &self.fmt_tiny,
            rect_f(pad, 36.0, pad + 195.0, 52.0),
            &self.br_text_muted,
        );

        draw_text(
            rt,
            &m.time_str,
            &self.fmt_clock,
            rect_f(w - pad - 105.0, 14.0, w - pad, 46.0),
            &self.br_text_primary,
        );

        // ── CPU CARD (y: 62..142) ────────────────────────────────────────────
        let cpu_card = D2D1_ROUNDED_RECT {
            rect: rect_f(pad, 62.0, w - pad, 142.0),
            radiusX: 10.0,
            radiusY: 10.0,
        };
        rt.FillRoundedRectangle(&cpu_card, &self.br_sub_bg);
        rt.DrawRoundedRectangle(&cpu_card, &self.br_border, 1.0, None);

        draw_text(
            rt,
            "CPU UTILIZATION",
            &self.fmt_label,
            rect_f(pad + 12.0, 70.0, pad + 126.0, 86.0),
            &self.br_text_muted,
        );

        let cpu_val = format!("{:.0}%", m.cpu_percent.clamp(0.0, 100.0));
        let cpu_brush = self.threshold_brush(m.cpu_percent);
        draw_text(
            rt,
            &cpu_val,
            &self.fmt_metric_lg,
            rect_f(pad + 12.0, 90.0, pad + 110.0, 132.0),
            cpu_brush,
        );

        self.draw_sparkline(
            &m.cpu_history,
            rect_f(pad + 108.0, 74.0, w - pad - 12.0, 132.0),
            &self.br_cyan,
            &self.br_cyan_fill,
        );

        // ── RAM CARD (y: 150..232) ───────────────────────────────────────────
        let ram_card = D2D1_ROUNDED_RECT {
            rect: rect_f(pad, 150.0, w - pad, 232.0),
            radiusX: 10.0,
            radiusY: 10.0,
        };
        rt.FillRoundedRectangle(&ram_card, &self.br_sub_bg);
        rt.DrawRoundedRectangle(&ram_card, &self.br_border, 1.0, None);

        let ram_header = format!("MEMORY  {:.1} / {:.1} GB", m.ram_used_gb, m.ram_total_gb);
        draw_text(
            rt,
            &ram_header,
            &self.fmt_label,
            rect_f(pad + 12.0, 158.0, w - pad - 62.0, 174.0),
            &self.br_text_muted,
        );

        let ram_pct_text = format!("{:.0}%", m.ram_percent.clamp(0.0, 100.0));
        let ram_brush = self.threshold_brush(m.ram_percent);
        draw_text(
            rt,
            &ram_pct_text,
            &self.fmt_metric_md,
            rect_f(w - pad - 60.0, 156.0, w - pad - 12.0, 176.0),
            ram_brush,
        );

        self.draw_progress_bar(
            rect_f(pad + 12.0, 180.0, w - pad - 12.0, 186.0),
            m.ram_percent / 100.0,
            ram_brush,
        );

        self.draw_sparkline(
            &m.ram_history,
            rect_f(pad + 12.0, 193.0, w - pad - 12.0, 224.0),
            &self.br_cyan_soft,
            &self.br_cyan_fill,
        );

        // ── NETWORK & DISK ROW (y: 240..300) ─────────────────────────────────
        let gap = 8.0;
        let half_w = (inner_w - gap) / 2.0;

        let net_card = D2D1_ROUNDED_RECT {
            rect: rect_f(pad, 240.0, pad + half_w, 300.0),
            radiusX: 10.0,
            radiusY: 10.0,
        };
        rt.FillRoundedRectangle(&net_card, &self.br_sub_bg);
        rt.DrawRoundedRectangle(&net_card, &self.br_border, 1.0, None);

        draw_text(
            rt,
            "NETWORK",
            &self.fmt_label,
            rect_f(pad + 10.0, 246.0, pad + half_w - 8.0, 260.0),
            &self.br_text_muted,
        );
        let dl_text = format!("DL  {}", format_rate(m.net_rx_bytes_per_sec));
        let ul_text = format!("UL  {}", format_rate(m.net_tx_bytes_per_sec));
        draw_text(
            rt,
            &dl_text,
            &self.fmt_mono_sm,
            rect_f(pad + 10.0, 262.0, pad + half_w - 8.0, 278.0),
            &self.br_cyan,
        );
        draw_text(
            rt,
            &ul_text,
            &self.fmt_mono_sm,
            rect_f(pad + 10.0, 279.0, pad + half_w - 8.0, 295.0),
            &self.br_emerald,
        );

        let disk_x = pad + half_w + gap;
        let disk_card = D2D1_ROUNDED_RECT {
            rect: rect_f(disk_x, 240.0, w - pad, 300.0),
            radiusX: 10.0,
            radiusY: 10.0,
        };
        rt.FillRoundedRectangle(&disk_card, &self.br_sub_bg);
        rt.DrawRoundedRectangle(&disk_card, &self.br_border, 1.0, None);

        let disk_title = format!("DISK {}", m.disk_label);
        draw_text(
            rt,
            &disk_title,
            &self.fmt_label,
            rect_f(disk_x + 10.0, 246.0, w - pad - 44.0, 260.0),
            &self.br_text_muted,
        );
        let disk_pct_str = format!("{:.0}%", m.disk_percent.clamp(0.0, 100.0));
        draw_text(
            rt,
            &disk_pct_str,
            &self.fmt_tiny_right,
            rect_f(w - pad - 44.0, 246.0, w - pad - 10.0, 260.0),
            self.threshold_brush(m.disk_percent),
        );
        let disk_usage = format!("{:.0} / {:.0} GB", m.disk_used_gb, m.disk_total_gb);
        draw_text(
            rt,
            &disk_usage,
            &self.fmt_mono_sm,
            rect_f(disk_x + 10.0, 262.0, w - pad - 10.0, 278.0),
            &self.br_text_primary,
        );
        self.draw_progress_bar(
            rect_f(disk_x + 10.0, 284.0, w - pad - 10.0, 290.0),
            m.disk_percent / 100.0,
            self.threshold_brush(m.disk_percent),
        );

        // ── TOP PROCESSES CARD (y: 308..380) ─────────────────────────────────
        let proc_card = D2D1_ROUNDED_RECT {
            rect: rect_f(pad, 308.0, w - pad, 380.0),
            radiusX: 10.0,
            radiusY: 10.0,
        };
        rt.FillRoundedRectangle(&proc_card, &self.br_sub_bg);
        rt.DrawRoundedRectangle(&proc_card, &self.br_border, 1.0, None);

        draw_text(
            rt,
            "TOP PROCESSES",
            &self.fmt_label,
            rect_f(pad + 12.0, 314.0, pad + 135.0, 328.0),
            &self.br_text_muted,
        );
        let self_mem_str = format!("HUD {}", format_memory_mb(m.self_memory_mb));
        draw_text(
            rt,
            &self_mem_str,
            &self.fmt_tiny_right,
            rect_f(w - pad - 115.0, 314.0, w - pad - 12.0, 328.0),
            &self.br_cyan_soft,
        );

        for idx in 0..3 {
            let row_y = 330.0 + (idx as f32) * 15.5;
            if let Some(p) = m.top_processes.get(idx) {
                draw_text(
                    rt,
                    &p.name,
                    &self.fmt_body,
                    rect_f(pad + 12.0, row_y, w - pad - 116.0, row_y + 15.0),
                    &self.br_text_primary,
                );
                let cpu_col = format!("{:.1}%", p.cpu_percent);
                draw_text(
                    rt,
                    &cpu_col,
                    &self.fmt_mono_sm_right,
                    rect_f(w - pad - 114.0, row_y, w - pad - 68.0, row_y + 15.0),
                    &self.br_cyan,
                );
                let mem_col = format_memory_mb(p.memory_mb);
                draw_text(
                    rt,
                    &mem_col,
                    &self.fmt_mono_sm_right,
                    rect_f(w - pad - 66.0, row_y, w - pad - 12.0, row_y + 15.0),
                    &self.br_text_muted,
                );
            } else if idx == 0 {
                draw_text(
                    rt,
                    "Sampling processes...",
                    &self.fmt_tiny,
                    rect_f(pad + 12.0, row_y, w - pad - 12.0, row_y + 15.0),
                    &self.br_text_subtle,
                );
            }
        }

        // ── FOOTER SEARCH BAR (y: 388..h-14) ─────────────────────────────────
        let footer_bottom = (h - 14.0).max(406.0);
        let footer = D2D1_ROUNDED_RECT {
            rect: rect_f(pad, 388.0, w - pad, footer_bottom),
            radiusX: 8.0,
            radiusY: 8.0,
        };
        rt.FillRoundedRectangle(&footer, &self.br_footer_bg);
        rt.DrawRoundedRectangle(&footer, &self.br_cyan_dim, 1.0, None);

        let footer_hint = if let Some(banner) = state.status_banner {
            banner.to_string()
        } else {
            format!("{} to search apps & commands", state.hotkey_label)
        };
        draw_text(
            rt,
            &footer_hint,
            &self.fmt_tiny,
            rect_f(pad + 10.0, 388.0, w - pad - 58.0, footer_bottom),
            &self.br_cyan_soft,
        );

        let lock_tag = if state.locked { "LOCKED" } else { "DRAG" };
        draw_text(
            rt,
            lock_tag,
            &self.fmt_tiny_right,
            rect_f(w - pad - 56.0, 388.0, w - pad - 10.0, footer_bottom),
            &self.br_text_subtle,
        );
    }

    fn threshold_brush(&self, percent: f32) -> &ID2D1SolidColorBrush {
        if percent >= 90.0 {
            &self.br_rose
        } else if percent >= 75.0 {
            &self.br_amber
        } else {
            &self.br_text_primary
        }
    }

    unsafe fn draw_progress_bar(
        &self,
        bounds: D2D_RECT_F,
        ratio: f32,
        fill_brush: &ID2D1SolidColorBrush,
    ) {
        let rt = &self.dc_target;
        let radius = (bounds.bottom - bounds.top) * 0.5;
        let track = D2D1_ROUNDED_RECT {
            rect: bounds,
            radiusX: radius,
            radiusY: radius,
        };
        rt.FillRoundedRectangle(&track, &self.br_track);

        let clamped = ratio.clamp(0.0, 1.0);
        let fill_w = (bounds.right - bounds.left) * clamped;
        if fill_w >= 2.0 {
            let fill = D2D1_ROUNDED_RECT {
                rect: rect_f(bounds.left, bounds.top, bounds.left + fill_w, bounds.bottom),
                radiusX: radius,
                radiusY: radius,
            };
            let brush = if ptr::eq(fill_brush, &self.br_text_primary) {
                &self.br_cyan
            } else {
                fill_brush
            };
            rt.FillRoundedRectangle(&fill, brush);
        }
    }

    unsafe fn draw_sparkline(
        &self,
        samples: &VecDeque<f32>,
        bounds: D2D_RECT_F,
        stroke_brush: &ID2D1SolidColorBrush,
        fill_brush: &ID2D1SolidColorBrush,
    ) {
        let count = samples.len();
        if count < 2 {
            return;
        }
        let w = (bounds.right - bounds.left).max(1.0);
        let h = (bounds.bottom - bounds.top).max(1.0);
        let step_x = w / (count - 1) as f32;

        self.dc_target.DrawLine(
            D2D_POINT_2F {
                x: bounds.left,
                y: bounds.bottom,
            },
            D2D_POINT_2F {
                x: bounds.right,
                y: bounds.bottom,
            },
            &self.br_border,
            0.75,
            None,
        );

        let Ok(fill_geo) = self.d2d_factory.CreatePathGeometry() else {
            return;
        };
        let Ok(line_geo) = self.d2d_factory.CreatePathGeometry() else {
            return;
        };

        if let (Ok(fill_sink), Ok(line_sink)) = (fill_geo.Open(), line_geo.Open()) {
            let first_val = samples[0].clamp(0.0, 100.0) / 100.0;
            let p0 = D2D_POINT_2F {
                x: bounds.left,
                y: bounds.bottom - first_val * h,
            };
            fill_sink.BeginFigure(
                D2D_POINT_2F {
                    x: bounds.left,
                    y: bounds.bottom,
                },
                D2D1_FIGURE_BEGIN_FILLED,
            );
            fill_sink.AddLine(p0);
            line_sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
            let mut last_pt = p0;

            for (i, &val) in samples.iter().enumerate().skip(1) {
                let norm = val.clamp(0.0, 100.0) / 100.0;
                let pt = D2D_POINT_2F {
                    x: bounds.left + (i as f32) * step_x,
                    y: bounds.bottom - norm * h,
                };
                fill_sink.AddLine(pt);
                line_sink.AddLine(pt);
                last_pt = pt;
            }

            fill_sink.AddLine(D2D_POINT_2F {
                x: bounds.right,
                y: bounds.bottom,
            });
            fill_sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            line_sink.EndFigure(D2D1_FIGURE_END_OPEN);

            let _ = fill_sink.Close();
            let _ = line_sink.Close();

            self.dc_target.FillGeometry(&fill_geo, fill_brush, None);
            self.dc_target.DrawGeometry(&line_geo, stroke_brush, 1.5, None);

            let tip = D2D1_ELLIPSE {
                point: last_pt,
                radiusX: 2.6,
                radiusY: 2.6,
            };
            self.dc_target.FillEllipse(&tip, stroke_brush);
        }
    }
}

pub unsafe fn create_text_format(
    factory: &IDWriteFactory,
    font_name: windows::core::PCWSTR,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    size: f32,
    text_align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    para_align: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT,
) -> Result<IDWriteTextFormat> {
    let fmt = factory.CreateTextFormat(
        font_name,
        None,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        w!("en-us"),
    )?;
    fmt.SetTextAlignment(text_align)?;
    fmt.SetParagraphAlignment(para_align)?;
    fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    let trimming = DWRITE_TRIMMING {
        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
        delimiter: 0,
        delimiterCount: 0,
    };
    let _ = fmt.SetTrimming(&trimming, None);
    Ok(fmt)
}

pub unsafe fn draw_text(
    rt: &ID2D1DCRenderTarget,
    text: &str,
    format: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    rt.DrawText(
        &wide,
        format,
        &rect,
        brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
        DWRITE_MEASURING_MODE_NATURAL,
    );
}

#[inline]
pub fn rect_f(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

#[inline]
pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}
