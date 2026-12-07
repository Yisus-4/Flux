use std::ffi::c_void;
use std::ptr;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HDC, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    PostMessageW, SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WM_APP, WM_NULL,
};

use crate::config::DesktopMode;

pub const WM_APP_TRAY_CALLBACK: u32 = WM_APP + 10;

pub const IDM_OPEN_LAUNCHER: usize = 1001;
pub const IDM_MODE_HUD: usize = 1002;
pub const IDM_MODE_WALLPAPER: usize = 1003;
pub const IDM_MODE_TOP: usize = 1004;
pub const IDM_TOGGLE_LOCK: usize = 1005;
pub const IDM_TOGGLE_VISIBLE: usize = 1006;
pub const IDM_RELOAD_INDEX: usize = 1007;
pub const IDM_EXIT: usize = 1008;

const TRAY_UID: u32 = 1;

pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(host_hwnd: HWND) -> Self {
        let icon = create_flux_icon();
        let mut tray = Self {
            hwnd: host_hwnd,
            icon,
            added: false,
        };
        tray.add_to_shell();
        tray
    }

    /// Re-registers the tray icon after Explorer restarts (`TaskbarCreated`).
    pub fn recreate(&mut self) {
        self.added = false;
        self.add_to_shell();
    }

    fn add_to_shell(&mut self) {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_UID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY_CALLBACK;
        nid.hIcon = self.icon;

        let tip = "Flux HUD — Desktop Monitor & Launcher";
        for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
            *dst = src;
        }

        self.added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() };
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            if self.added && !self.hwnd.0.is_null() {
                let mut nid = NOTIFYICONDATAW::default();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = self.hwnd;
                nid.uID = TRAY_UID;
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            if !self.icon.0.is_null() {
                let _ = DestroyIcon(self.icon);
            }
        }
    }
}

/// Displays the popup menu anchored to the hidden top-level host window (without `WS_EX_NOACTIVATE`)
/// so `SetForegroundWindow` succeeds and clicking outside the menu always dismisses it.
pub fn show_context_menu(
    host_hwnd: HWND,
    mode: DesktopMode,
    locked: bool,
    hud_visible: bool,
    hotkey_label: &str,
) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let launcher_label: Vec<u16> = format!("Open Launcher ({})\0", hotkey_label)
            .encode_utf16()
            .collect();
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            IDM_OPEN_LAUNCHER,
            PCWSTR(launcher_label.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let hud_flag = if mode == DesktopMode::Hud {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        let wall_flag = if mode == DesktopMode::Wallpaper {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        let top_flag = if mode == DesktopMode::Top {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };

        let _ = AppendMenuW(
            menu,
            hud_flag,
            IDM_MODE_HUD,
            w!("Mode: Desktop HUD (Rainmeter)"),
        );
        let _ = AppendMenuW(
            menu,
            wall_flag,
            IDM_MODE_WALLPAPER,
            w!("Mode: Wallpaper (Behind Icons)"),
        );
        let _ = AppendMenuW(
            menu,
            top_flag,
            IDM_MODE_TOP,
            w!("Mode: Floating (Always on Top)"),
        );

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let lock_flag = if locked {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        let _ = AppendMenuW(menu, lock_flag, IDM_TOGGLE_LOCK, w!("Lock HUD Position"));

        let vis_label = if hud_visible {
            w!("Hide HUD")
        } else {
            w!("Show HUD")
        };
        let _ = AppendMenuW(menu, MF_STRING, IDM_TOGGLE_VISIBLE, vis_label);
        let _ = AppendMenuW(menu, MF_STRING, IDM_RELOAD_INDEX, w!("Reload App Index"));

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, IDM_EXIT, w!("Exit Flux HUD"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);

        let _ = SetForegroundWindow(host_hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            host_hwnd,
            None,
        );
        let _ = PostMessageW(host_hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

/// Programmatically builds a crisp 32x32 ARGB noir-and-cyan Flux tray icon with zeroed AND-mask.
fn create_flux_icon() -> HICON {
    const SIZE: i32 = 32;
    unsafe {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE, // Top-down DIB.
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };

        let mut bits: *mut c_void = ptr::null_mut();
        let Ok(color_bmp) =
            CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            return HICON::default();
        };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(color_bmp.0));
            return HICON::default();
        }

        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (SIZE * SIZE) as usize);
        let bg = pack_bgra(15, 17, 23, 255); // #0F1117
        let border = pack_bgra(34, 211, 238, 255); // #22D3EE
        let glow = pack_bgra(14, 116, 144, 255); // #0E7490
        let fg = pack_bgra(248, 250, 252, 255); // #F8FAFC

        for y in 0..SIZE {
            for x in 0..SIZE {
                let idx = (y * SIZE + x) as usize;
                let dx = if x < 5 {
                    5 - x
                } else if x >= SIZE - 5 {
                    x - (SIZE - 6)
                } else {
                    0
                };
                let dy = if y < 5 {
                    5 - y
                } else if y >= SIZE - 5 {
                    y - (SIZE - 6)
                } else {
                    0
                };
                if dx * dx + dy * dy > 28 {
                    pixels[idx] = 0;
                    continue;
                }

                let on_border = x <= 1
                    || x >= SIZE - 2
                    || y <= 1
                    || y >= SIZE - 2
                    || (dx * dx + dy * dy >= 18);

                pixels[idx] = if on_border { border } else { bg };

                let in_f_stem = (8..=11).contains(&x) && (7..=24).contains(&y);
                let in_f_top = (8..=23).contains(&x) && (7..=10).contains(&y);
                let in_f_mid = (8..=20).contains(&x) && (14..=17).contains(&y);
                let in_pulse_dot = (20..=24).contains(&x) && (21..=24).contains(&y);
                let in_subtle_bar = (14..=18).contains(&x) && (22..=23).contains(&y);

                if in_f_stem || in_f_top || in_f_mid {
                    pixels[idx] = fg;
                } else if in_pulse_dot {
                    pixels[idx] = border;
                } else if in_subtle_bar {
                    pixels[idx] = glow;
                }
            }
        }

        // Deterministic zero-initialized 32x32 1-bpp monochrome AND-mask (128 bytes).
        let mask_bits = [0u8; 128];
        let mask_bmp = CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bits.as_ptr().cast()));
        let icon_info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&icon_info).unwrap_or_default();

        let _ = DeleteObject(HGDIOBJ(color_bmp.0));
        if !mask_bmp.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(mask_bmp.0));
        }
        icon
    }
}

#[inline]
fn pack_bgra(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}
