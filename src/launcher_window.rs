use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, HDC, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, SetFocus, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT,
    MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_SPACE,
    VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, GetWindowLongPtrW, KillTimer, LoadCursorW,
    PostMessageW, RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST,
    IDC_ARROW, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, ULW_ALPHA, WA_INACTIVE,
    WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE,
    WM_NCDESTROY, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::hud_window::{create_text_format, draw_text, rect_f, rgba, LayeredSurface};
use crate::indexer::{search_entries, EntryKind, LaunchEntry};

pub const HOTKEY_LAUNCHER_ID: i32 = 1;
pub const WM_APP_EXEC_COMMAND: u32 = WM_APP + 20;

pub const CMD_MODE_HUD: usize = 1;
pub const CMD_MODE_WALLPAPER: usize = 2;
pub const CMD_MODE_TOP: usize = 3;
pub const CMD_LOCK: usize = 4;
pub const CMD_UNLOCK: usize = 5;
pub const CMD_RELOAD: usize = 6;
pub const CMD_QUIT: usize = 7;

const LAUNCHER_WIDTH_DIP: f32 = 560.0;
const INPUT_BAR_HEIGHT_DIP: f32 = 54.0;
const ROW_HEIGHT_DIP: f32 = 46.0;
const FOOTER_HEIGHT_DIP: f32 = 28.0;
const MAX_VISIBLE_RESULTS: usize = 7;
const CARET_TIMER_ID: usize = 42;
const TOGGLE_DEBOUNCE_MS: u64 = 250;

struct LauncherRenderer {
    #[allow(dead_code)]
    d2d_factory: ID2D1Factory,
    dwrite_factory: IDWriteFactory,
    dc_target: ID2D1DCRenderTarget,
    surface: Option<LayeredSurface>,

    fmt_input: IDWriteTextFormat,
    fmt_name: IDWriteTextFormat,
    fmt_sub: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    fmt_footer: IDWriteTextFormat,
    fmt_footer_right: IDWriteTextFormat,

    br_bg: ID2D1SolidColorBrush,
    br_border: ID2D1SolidColorBrush,
    br_row_sel: ID2D1SolidColorBrush,
    br_divider: ID2D1SolidColorBrush,
    br_cyan: ID2D1SolidColorBrush,
    br_cyan_fill: ID2D1SolidColorBrush,
    br_cyan_dim: ID2D1SolidColorBrush,
    br_emerald: ID2D1SolidColorBrush,
    br_emerald_fill: ID2D1SolidColorBrush,
    br_amber: ID2D1SolidColorBrush,
    br_amber_fill: ID2D1SolidColorBrush,
    br_text: ID2D1SolidColorBrush,
    br_muted: ID2D1SolidColorBrush,
    br_subtle: ID2D1SolidColorBrush,
}

impl LauncherRenderer {
    fn new() -> Result<Self> {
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

            let fmt_input = create_text_format(
                &dwrite_factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_NORMAL,
                17.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_name = create_text_format(
                &dwrite_factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                13.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_sub = create_text_format(
                &dwrite_factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_NORMAL,
                10.5,
                DWRITE_TEXT_ALIGNMENT_LEADING,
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
            let fmt_footer = create_text_format(
                &dwrite_factory,
                w!("Segoe UI"),
                DWRITE_FONT_WEIGHT_NORMAL,
                9.5,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;
            let fmt_footer_right = create_text_format(
                &dwrite_factory,
                w!("Consolas"),
                DWRITE_FONT_WEIGHT_NORMAL,
                9.5,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?;

            let br_bg = dc_target.CreateSolidColorBrush(&rgba(13, 16, 23, 0.96), None)?;
            let br_border = dc_target.CreateSolidColorBrush(&rgba(34, 211, 238, 0.45), None)?;
            let br_row_sel = dc_target.CreateSolidColorBrush(&rgba(34, 211, 238, 0.14), None)?;
            let br_divider = dc_target.CreateSolidColorBrush(&rgba(30, 41, 59, 0.90), None)?;
            let br_cyan = dc_target.CreateSolidColorBrush(&rgba(34, 211, 238, 1.0), None)?;
            let br_cyan_fill = dc_target.CreateSolidColorBrush(&rgba(34, 211, 238, 0.16), None)?;
            let br_cyan_dim = dc_target.CreateSolidColorBrush(&rgba(34, 211, 238, 0.50), None)?;
            let br_emerald = dc_target.CreateSolidColorBrush(&rgba(52, 211, 153, 1.0), None)?;
            let br_emerald_fill =
                dc_target.CreateSolidColorBrush(&rgba(52, 211, 153, 0.16), None)?;
            let br_amber = dc_target.CreateSolidColorBrush(&rgba(251, 191, 36, 1.0), None)?;
            let br_amber_fill = dc_target.CreateSolidColorBrush(&rgba(251, 191, 36, 0.16), None)?;
            let br_text = dc_target.CreateSolidColorBrush(&rgba(248, 250, 252, 1.0), None)?;
            let br_muted = dc_target.CreateSolidColorBrush(&rgba(148, 163, 184, 1.0), None)?;
            let br_subtle = dc_target.CreateSolidColorBrush(&rgba(100, 116, 139, 1.0), None)?;

            Ok(Self {
                d2d_factory,
                dwrite_factory,
                dc_target,
                surface: None,
                fmt_input,
                fmt_name,
                fmt_sub,
                fmt_badge,
                fmt_footer,
                fmt_footer_right,
                br_bg,
                br_border,
                br_row_sel,
                br_divider,
                br_cyan,
                br_cyan_fill,
                br_cyan_dim,
                br_emerald,
                br_emerald_fill,
                br_amber,
                br_amber_fill,
                br_text,
                br_muted,
                br_subtle,
            })
        }
    }

    fn render_at_dpi(
        &mut self,
        hwnd: HWND,
        dpi: f32,
        query: &str,
        results: &[LaunchEntry],
        selected: usize,
        caret_visible: bool,
        total_indexed: usize,
    ) -> Result<(i32, i32)> {
        let scale = (dpi / 96.0).clamp(1.0, 4.0);
        let logical_w = LAUNCHER_WIDTH_DIP;
        let rows = results.len().max(1);
        let logical_h =
            INPUT_BAR_HEIGHT_DIP + (rows as f32) * ROW_HEIGHT_DIP + FOOTER_HEIGHT_DIP + 12.0;

        let width_px = (logical_w * scale).round() as i32;
        let height_px = (logical_h * scale).round() as i32;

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

            self.dc_target.BeginDraw();
            self.dc_target.Clear(Some(&rgba(0, 0, 0, 0.0)));

            let rt = &self.dc_target;
            let outer = D2D1_ROUNDED_RECT {
                rect: rect_f(1.0, 1.0, logical_w - 1.0, logical_h - 1.0),
                radiusX: 14.0,
                radiusY: 14.0,
            };
            rt.FillRoundedRectangle(&outer, &self.br_bg);
            rt.DrawRoundedRectangle(&outer, &self.br_border, 1.2, None);

            draw_text(
                rt,
                ">",
                &self.fmt_input,
                rect_f(18.0, 6.0, 36.0, INPUT_BAR_HEIGHT_DIP),
                &self.br_cyan,
            );

            let input_left = 42.0;
            let input_right = logical_w - 20.0;
            let input_rect = rect_f(input_left, 6.0, input_right, INPUT_BAR_HEIGHT_DIP);

            if query.is_empty() {
                draw_text(
                    rt,
                    "Search apps, Windows settings, or type >command...",
                    &self.fmt_input,
                    input_rect,
                    &self.br_subtle,
                );
            } else {
                draw_text(rt, query, &self.fmt_input, input_rect, &self.br_text);
            }

            if caret_visible {
                let caret_x =
                    self.measure_text_width(query, input_right - input_left) + input_left;
                let cx = caret_x.min(input_right - 2.0);
                rt.DrawLine(
                    D2D_POINT_2F { x: cx, y: 17.0 },
                    D2D_POINT_2F { x: cx, y: 41.0 },
                    &self.br_cyan,
                    1.8,
                    None,
                );
            }

            rt.DrawLine(
                D2D_POINT_2F {
                    x: 12.0,
                    y: INPUT_BAR_HEIGHT_DIP,
                },
                D2D_POINT_2F {
                    x: logical_w - 12.0,
                    y: INPUT_BAR_HEIGHT_DIP,
                },
                &self.br_divider,
                1.0,
                None,
            );

            let list_top = INPUT_BAR_HEIGHT_DIP + 6.0;
            if results.is_empty() {
                draw_text(
                    rt,
                    "No matching applications, settings, or commands.",
                    &self.fmt_sub,
                    rect_f(20.0, list_top, logical_w - 20.0, list_top + ROW_HEIGHT_DIP),
                    &self.br_muted,
                );
            } else {
                for (i, item) in results.iter().enumerate() {
                    let y = list_top + (i as f32) * ROW_HEIGHT_DIP;
                    let is_sel = i == selected;
                    if is_sel {
                        let sel_rect = D2D1_ROUNDED_RECT {
                            rect: rect_f(
                                10.0,
                                y + 2.0,
                                logical_w - 10.0,
                                y + ROW_HEIGHT_DIP - 2.0,
                            ),
                            radiusX: 8.0,
                            radiusY: 8.0,
                        };
                        rt.FillRoundedRectangle(&sel_rect, &self.br_row_sel);
                        rt.DrawRoundedRectangle(&sel_rect, &self.br_cyan_dim, 0.9, None);
                    }

                    let (badge_fg, badge_bg) = match item.kind {
                        EntryKind::App => (&self.br_cyan, &self.br_cyan_fill),
                        EntryKind::Setting => (&self.br_emerald, &self.br_emerald_fill),
                        EntryKind::Command => (&self.br_amber, &self.br_amber_fill),
                    };

                    let badge = D2D1_ROUNDED_RECT {
                        rect: rect_f(20.0, y + 13.0, 56.0, y + 33.0),
                        radiusX: 5.0,
                        radiusY: 5.0,
                    };
                    rt.FillRoundedRectangle(&badge, badge_bg);
                    draw_text(rt, item.kind.badge(), &self.fmt_badge, badge.rect, badge_fg);

                    draw_text(
                        rt,
                        &item.name,
                        &self.fmt_name,
                        rect_f(68.0, y + 5.0, logical_w - 24.0, y + 25.0),
                        &self.br_text,
                    );
                    draw_text(
                        rt,
                        &item.subtitle,
                        &self.fmt_sub,
                        rect_f(68.0, y + 24.0, logical_w - 24.0, y + 41.0),
                        &self.br_muted,
                    );
                }
            }

            let footer_y = logical_h - FOOTER_HEIGHT_DIP;
            rt.DrawLine(
                D2D_POINT_2F {
                    x: 12.0,
                    y: footer_y,
                },
                D2D_POINT_2F {
                    x: logical_w - 12.0,
                    y: footer_y,
                },
                &self.br_divider,
                1.0,
                None,
            );
            draw_text(
                rt,
                "Enter: launch   •   ↑↓/Tab: select   •   Esc: close   •   >: HUD commands",
                &self.fmt_footer,
                rect_f(16.0, footer_y + 2.0, logical_w - 110.0, logical_h - 4.0),
                &self.br_subtle,
            );
            let count_txt = format!("{} indexed", total_indexed);
            draw_text(
                rt,
                &count_txt,
                &self.fmt_footer_right,
                rect_f(
                    logical_w - 110.0,
                    footer_y + 2.0,
                    logical_w - 16.0,
                    logical_h - 4.0,
                ),
                &self.br_subtle,
            );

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

        Ok((width_px, height_px))
    }

    unsafe fn measure_text_width(&self, text: &str, max_width: f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        if let Ok(layout) =
            self.dwrite_factory
                .CreateTextLayout(&wide, &self.fmt_input, max_width.max(10.0), 40.0)
        {
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_ok() {
                return metrics.widthIncludingTrailingWhitespace;
            }
        }
        0.0
    }
}

/// Window-owned state stored in `GWLP_USERDATA` via `Box::into_raw` and freed in `WM_NCDESTROY`.
struct LauncherData {
    inner: RefCell<LauncherInner>,
}

struct LauncherInner {
    hwnd: HWND,
    host_hwnd: HWND,
    entries: Arc<Mutex<Vec<LaunchEntry>>>,
    query: String,
    results: Vec<LaunchEntry>,
    selected: usize,
    visible: bool,
    caret_visible: bool,
    active_dpi: f32,
    last_hidden_at: Option<Instant>,
    renderer: Option<LauncherRenderer>,
}

impl LauncherInner {
    fn refresh_results(&mut self) {
        let entries = self.entries.lock().map(|g| g.clone()).unwrap_or_default();
        self.results = search_entries(&entries, &self.query, MAX_VISIBLE_RESULTS);
        if self.selected >= self.results.len() {
            self.selected = 0;
        }
    }

    fn redraw(&mut self) -> Result<(i32, i32)> {
        if self.renderer.is_none() {
            self.renderer = Some(LauncherRenderer::new()?);
        }
        let total = self.entries.lock().map(|g| g.len()).unwrap_or(0);
        if let Some(renderer) = self.renderer.as_mut() {
            return renderer.render_at_dpi(
                self.hwnd,
                self.active_dpi,
                &self.query,
                &self.results,
                self.selected,
                self.caret_visible,
                total,
            );
        }
        Ok((560, 300))
    }

    fn hit_test_row(&self, y_px: i32) -> Option<usize> {
        let scale = (self.active_dpi / 96.0).clamp(1.0, 4.0);
        let y_dip = y_px as f32 / scale;
        let list_top = INPUT_BAR_HEIGHT_DIP + 6.0;
        if y_dip < list_top {
            return None;
        }
        let idx = ((y_dip - list_top) / ROW_HEIGHT_DIP) as usize;
        if idx < self.results.len() {
            Some(idx)
        } else {
            None
        }
    }
}

/// Non-owning handle to the launcher window. Never aliases the `Box<LauncherData>` owned by
/// `GWLP_USERDATA`.
#[derive(Clone, Copy)]
pub struct LauncherHandle {
    pub hwnd: HWND,
}

impl LauncherHandle {
    pub fn create(
        host_hwnd: HWND,
        entries: Arc<Mutex<Vec<LaunchEntry>>>,
    ) -> Result<Self> {
        let class_name = w!("FluxHudLauncherWindow");

        unsafe {
            let hinstance = GetModuleHandleW(None)?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(launcher_wnd_proc),
                hInstance: hinstance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name,
                w!("Flux HUD Launcher"),
                WS_POPUP,
                0,
                0,
                560,
                300,
                None,
                None,
                hinstance,
                None,
            )?;

            let data = Box::new(LauncherData {
                inner: RefCell::new(LauncherInner {
                    hwnd,
                    host_hwnd,
                    entries,
                    query: String::new(),
                    results: Vec::new(),
                    selected: 0,
                    visible: false,
                    caret_visible: true,
                    active_dpi: 96.0,
                    last_hidden_at: None,
                    renderer: None,
                }),
            });
            // Transfer ownership strictly to GWLP_USERDATA; reclaimed once in WM_NCDESTROY.
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(data) as isize);

            Ok(Self { hwnd })
        }
    }

    pub fn toggle(self, debounce_recent_hide: bool) {
        let Some(data) = (unsafe { get_launcher_data(self.hwnd) }) else {
            return;
        };
        let (is_visible, should_debounce) = {
            let inner = data.inner.borrow();
            let debounced = debounce_recent_hide
                && inner
                    .last_hidden_at
                    .map(|t| t.elapsed() < Duration::from_millis(TOGGLE_DEBOUNCE_MS))
                    .unwrap_or(false);
            (inner.visible, debounced)
        };

        if is_visible {
            hide_launcher(self.hwnd);
        } else if !should_debounce {
            show_launcher(self.hwnd);
        }
    }

    pub fn show(self) {
        show_launcher(self.hwnd);
    }

    pub fn on_index_updated(self) {
        let Some(data) = (unsafe { get_launcher_data(self.hwnd) }) else {
            return;
        };
        if let Ok(mut inner) = data.inner.try_borrow_mut() {
            if inner.visible {
                inner.refresh_results();
                let _ = inner.redraw();
            }
        }
    }
}

unsafe fn get_launcher_data<'a>(hwnd: HWND) -> Option<&'a LauncherData> {
    if hwnd.0.is_null() {
        return None;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const LauncherData;
    ptr.as_ref()
}

fn query_target_monitor_work_and_dpi() -> (RECT, f32) {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let hmon = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);

        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if !hmon.0.is_null() && GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            }
        };

        let mut dpi_x: u32 = 0;
        let mut dpi_y: u32 = 0;
        let dpi = if !hmon.0.is_null()
            && GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x > 0
        {
            dpi_x as f32
        } else {
            let sys = GetDpiForSystem();
            if sys > 0 {
                sys as f32
            } else {
                96.0
            }
        };

        (work, dpi)
    }
}

fn show_launcher(hwnd: HWND) {
    let Some(data) = (unsafe { get_launcher_data(hwnd) }) else {
        return;
    };

    // Query target monitor work area & DPI before rendering so first frame is razor-sharp.
    let (work, target_dpi) = query_target_monitor_work_and_dpi();

    let (x, y, width_px, height_px) = {
        let mut inner = data.inner.borrow_mut();
        inner.query.clear();
        inner.selected = 0;
        inner.caret_visible = true;
        inner.active_dpi = target_dpi;
        inner.visible = true;
        inner.refresh_results();

        // Render layered surface BEFORE showing window so there is zero blank flash.
        let (w_px, h_px) = inner.redraw().unwrap_or((560, 300));
        let x = work.left + ((work.right - work.left) - w_px) / 2;
        let y = work.top + ((work.bottom - work.top) as f32 * 0.20) as i32;
        (x, y, w_px, h_px)
    };
    // RefMut is dropped BEFORE calling re-entrant Win32 APIs (SetWindowPos, ShowWindow, SetForegroundWindow).

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            width_px,
            height_px,
            SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        let _ = SetTimer(hwnd, CARET_TIMER_ID, 530, None);
    }
}

fn hide_launcher(hwnd: HWND) {
    let Some(data) = (unsafe { get_launcher_data(hwnd) }) else {
        return;
    };

    let was_visible = {
        let mut inner = data.inner.borrow_mut();
        if !inner.visible {
            false
        } else {
            inner.visible = false;
            inner.last_hidden_at = Some(Instant::now());
            if let Some(renderer) = inner.renderer.as_mut() {
                renderer.surface = None;
            }
            true
        }
    };
    // RefMut is dropped BEFORE calling ShowWindow / KillTimer.

    if was_visible {
        unsafe {
            let _ = KillTimer(hwnd, CARET_TIMER_ID);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn execute_selected_entry(hwnd: HWND) {
    let Some(data) = (unsafe { get_launcher_data(hwnd) }) else {
        return;
    };

    let (entry_opt, host_hwnd) = {
        let inner = data.inner.borrow();
        (inner.results.get(inner.selected).cloned(), inner.host_hwnd)
    };

    hide_launcher(hwnd);

    let Some(entry) = entry_opt else {
        return;
    };

    if entry.kind == EntryKind::Command {
        let cmd_id = match entry.target.as_str() {
            "cmd:mode:hud" => Some(CMD_MODE_HUD),
            "cmd:mode:wallpaper" => Some(CMD_MODE_WALLPAPER),
            "cmd:mode:top" => Some(CMD_MODE_TOP),
            "cmd:lock" => Some(CMD_LOCK),
            "cmd:unlock" => Some(CMD_UNLOCK),
            "cmd:reload" => Some(CMD_RELOAD),
            "cmd:quit" => Some(CMD_QUIT),
            _ => None,
        };
        if let Some(id) = cmd_id {
            unsafe {
                let _ = PostMessageW(host_hwnd, WM_APP_EXEC_COMMAND, WPARAM(id), LPARAM(0));
            }
        }
        return;
    }

    let target_wide: Vec<u16> = entry
        .target
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(target_wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Registers the configured hotkey with safe fallbacks (`Ctrl+Space` -> `Ctrl+Shift+Space` -> `Alt+Shift+Space`)
/// without hijacking Windows' built-in `Alt+Space` window menu.
pub fn register_launcher_hotkey(host_hwnd: HWND, pref_mods: u32, pref_vk: u32) -> String {
    let candidates: Vec<(HOT_KEY_MODIFIERS, u32, String)> = vec![
        (
            HOT_KEY_MODIFIERS(pref_mods) | MOD_NOREPEAT,
            pref_vk,
            format_hotkey_label(pref_mods, pref_vk),
        ),
        (
            MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
            VK_SPACE.0 as u32,
            "Ctrl+Shift+Space".to_string(),
        ),
        (
            MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            VK_SPACE.0 as u32,
            "Alt+Shift+Space".to_string(),
        ),
    ];

    for (mods, vk, label) in candidates {
        unsafe {
            if RegisterHotKey(host_hwnd, HOTKEY_LAUNCHER_ID, mods, vk).is_ok() {
                return label;
            }
        }
    }

    "Click/Tray".to_string()
}

pub fn unregister_launcher_hotkey(host_hwnd: HWND) {
    unsafe {
        let _ = UnregisterHotKey(host_hwnd, HOTKEY_LAUNCHER_ID);
    }
}

fn format_hotkey_label(mods: u32, vk: u32) -> String {
    let mut parts = Vec::new();
    if mods & MOD_CONTROL.0 != 0 {
        parts.push("Ctrl");
    }
    if mods & MOD_ALT.0 != 0 {
        parts.push("Alt");
    }
    if mods & MOD_SHIFT.0 != 0 {
        parts.push("Shift");
    }
    let key = if vk == VK_SPACE.0 as u32 {
        "Space".to_string()
    } else if (0x41..=0x5A).contains(&vk) {
        ((vk as u8) as char).to_string()
    } else {
        format!("VK{}", vk)
    };
    if parts.is_empty() {
        key
    } else {
        format!("{}+{}", parts.join("+"), key)
    }
}

unsafe extern "system" fn launcher_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut LauncherData;
        if !raw.is_null() {
            drop(Box::from_raw(raw));
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let Some(data) = get_launcher_data(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    match msg {
        WM_CLOSE => {
            // Prevent Alt+F4 from destroying the launcher window; hide it instead.
            hide_launcher(hwnd);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let active_state = (wparam.0 & 0xFFFF) as u32;
            if active_state == WA_INACTIVE {
                hide_launcher(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == CARET_TIMER_ID {
                if let Ok(mut inner) = data.inner.try_borrow_mut() {
                    if inner.visible {
                        inner.caret_visible = !inner.caret_visible;
                        let _ = inner.redraw();
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                hide_launcher(hwnd);
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                execute_selected_entry(hwnd);
                return LRESULT(0);
            }
            if vk == VK_DOWN.0 || vk == VK_UP.0 || vk == VK_TAB.0 {
                let shift_down = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                let move_up = vk == VK_UP.0 || (vk == VK_TAB.0 && shift_down);
                if let Ok(mut inner) = data.inner.try_borrow_mut() {
                    if !inner.results.is_empty() {
                        if move_up {
                            inner.selected = if inner.selected == 0 {
                                inner.results.len() - 1
                            } else {
                                inner.selected - 1
                            };
                        } else {
                            inner.selected = (inner.selected + 1) % inner.results.len();
                        }
                        let _ = inner.redraw();
                    }
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CHAR => {
            let ch_code = wparam.0 as u32;
            if let Ok(mut inner) = data.inner.try_borrow_mut() {
                match ch_code {
                    0x08 => {
                        inner.query.pop();
                    }
                    0x7F => {
                        while inner.query.ends_with(' ') {
                            inner.query.pop();
                        }
                        while let Some(c) = inner.query.chars().last() {
                            if c == ' ' {
                                break;
                            }
                            inner.query.pop();
                        }
                    }
                    0x1B | 0x0D | 0x09 => {
                        return LRESULT(0);
                    }
                    c if c >= 0x20 => {
                        if let Some(ch) = char::from_u32(c) {
                            if inner.query.chars().count() < 80 {
                                inner.query.push(ch);
                            }
                        }
                    }
                    _ => return LRESULT(0),
                }
                inner.selected = 0;
                inner.caret_visible = true;
                inner.refresh_results();
                let _ = inner.redraw();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Ok(mut inner) = data.inner.try_borrow_mut() {
                if let Some(idx) = inner.hit_test_row(y_px) {
                    if idx != inner.selected {
                        inner.selected = idx;
                        let _ = inner.redraw();
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let clicked = {
                let mut inner = data.inner.borrow_mut();
                if let Some(idx) = inner.hit_test_row(y_px) {
                    inner.selected = idx;
                    true
                } else {
                    false
                }
            };
            if clicked {
                execute_selected_entry(hwnd);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
