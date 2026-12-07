use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow, GetParent,
    GetWindow, GetWindowLongPtrW, SendMessageTimeoutW, SetParent, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOP,
    HWND_TOPMOST, SMTO_NORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SW_SHOWNA, WINDOWPOS, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use crate::config::DesktopMode;

const WM_SPAWN_WORKER: u32 = 0x052C;

const CLASS_PROGMAN: &[u16] = &[
    b'P' as u16,
    b'r' as u16,
    b'o' as u16,
    b'g' as u16,
    b'm' as u16,
    b'a' as u16,
    b'n' as u16,
];
const CLASS_WORKERW: &[u16] = &[
    b'W' as u16,
    b'o' as u16,
    b'r' as u16,
    b'k' as u16,
    b'e' as u16,
    b'r' as u16,
    b'W' as u16,
];

#[derive(Debug, Clone)]
pub struct ModeApplyResult {
    pub applied_mode: DesktopMode,
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, Copy)]
enum WallpaperHost {
    /// Windows 11 24H2 (Build 26100+): both `SHELLDLL_DefView` and `WorkerW` are direct children
    /// of `Progman`. Parent HUD to `progman` and place immediately beneath `defview`
    /// (`SHELLDLL_DefView -> FluxHUD -> WorkerW`).
    Win11_24H2 { progman: HWND, defview: HWND },
    /// Classic Windows 10 / 11 (pre-24H2): a top-level `WorkerW` holds `SHELLDLL_DefView`,
    /// and the next sibling top-level `WorkerW` directly behind it hosts wallpaper windows.
    Classic { workerw: HWND },
}

fn find_wallpaper_host() -> Option<WallpaperHost> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), PCWSTR::null()).ok()?;
        if progman.0.is_null() {
            return None;
        }

        // Trigger Explorer to spawn the WorkerW wallpaper layer.
        let _ = SendMessageTimeoutW(
            progman,
            WM_SPAWN_WORKER,
            WPARAM(0x0D),
            LPARAM(0x01),
            SMTO_NORMAL,
            1000,
            None,
        );
        if let Some(host) = locate_wallpaper_host(progman) {
            return Some(host);
        }

        let _ = SendMessageTimeoutW(
            progman,
            WM_SPAWN_WORKER,
            WPARAM(0),
            LPARAM(0),
            SMTO_NORMAL,
            1000,
            None,
        );
        locate_wallpaper_host(progman)
    }
}

unsafe fn locate_wallpaper_host(progman: HWND) -> Option<WallpaperHost> {
    // 1. Windows 11 24H2 (Build 26100): SHELLDLL_DefView is a direct child of Progman,
    // and WorkerW is a sibling child behind it inside Progman.
    if let Ok(defview) =
        FindWindowExW(progman, HWND::default(), w!("SHELLDLL_DefView"), PCWSTR::null())
    {
        if !defview.0.is_null() {
            if let Ok(workerw) = FindWindowExW(progman, defview, w!("WorkerW"), PCWSTR::null()) {
                if !workerw.0.is_null() {
                    return Some(WallpaperHost::Win11_24H2 { progman, defview });
                }
            }
        }
    }

    // 2. Classic Win10 / Win11 (pre-24H2): find top-level WorkerW hosting SHELLDLL_DefView,
    // and target ONLY the top-level WorkerW sibling immediately following it.
    let mut ctx = ClassicEnumCtx {
        progman,
        found_workerw: HWND::default(),
    };
    let _ = EnumWindows(
        Some(enum_windows_find_classic_workerw),
        LPARAM((&mut ctx as *mut ClassicEnumCtx) as isize),
    );
    if !ctx.found_workerw.0.is_null() {
        return Some(WallpaperHost::Classic {
            workerw: ctx.found_workerw,
        });
    }

    None
}

struct ClassicEnumCtx {
    progman: HWND,
    found_workerw: HWND,
}

unsafe extern "system" fn enum_windows_find_classic_workerw(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut ClassicEnumCtx);
    if hwnd == ctx.progman {
        return BOOL(1);
    }
    if let Ok(defview) =
        FindWindowExW(hwnd, HWND::default(), w!("SHELLDLL_DefView"), PCWSTR::null())
    {
        if !defview.0.is_null() {
            // Strictly the sibling top-level WorkerW immediately following the DefView host.
            if let Ok(workerw) =
                FindWindowExW(HWND::default(), hwnd, w!("WorkerW"), PCWSTR::null())
            {
                if !workerw.0.is_null() {
                    ctx.found_workerw = workerw;
                    return BOOL(0);
                }
            }
        }
    }
    BOOL(1)
}

/// Applies the requested desktop placement mode to the HUD window.
/// Coordinates `(screen_x, screen_y)` are always in virtual screen pixels.
pub fn apply_desktop_mode(
    hwnd: HWND,
    requested: DesktopMode,
    screen_x: i32,
    screen_y: i32,
    width_px: i32,
    height_px: i32,
) -> ModeApplyResult {
    unsafe {
        let old_parent = GetParent(hwnd).unwrap_or_default();

        match requested {
            DesktopMode::Wallpaper => {
                if let Some(host) = find_wallpaper_host() {
                    if let Err(reason) = attach_to_wallpaper_host(
                        hwnd, old_parent, host, screen_x, screen_y, width_px, height_px,
                    ) {
                        // Roll back cleanly to Desktop HUD mode.
                        let cur_parent = GetParent(hwnd).unwrap_or_default();
                        detach_to_top_level(
                            hwnd,
                            cur_parent,
                            HWND_BOTTOM,
                            screen_x,
                            screen_y,
                            width_px,
                            height_px,
                        );
                        return ModeApplyResult {
                            applied_mode: DesktopMode::Hud,
                            fallback_reason: Some(reason),
                        };
                    }
                    return ModeApplyResult {
                        applied_mode: DesktopMode::Wallpaper,
                        fallback_reason: None,
                    };
                }

                detach_to_top_level(
                    hwnd,
                    old_parent,
                    HWND_BOTTOM,
                    screen_x,
                    screen_y,
                    width_px,
                    height_px,
                );
                ModeApplyResult {
                    applied_mode: DesktopMode::Hud,
                    fallback_reason: Some(
                        "Wallpaper host unavailable; fell back to Desktop HUD mode.".to_string(),
                    ),
                }
            }
            DesktopMode::Hud => {
                detach_to_top_level(
                    hwnd,
                    old_parent,
                    HWND_BOTTOM,
                    screen_x,
                    screen_y,
                    width_px,
                    height_px,
                );
                ModeApplyResult {
                    applied_mode: DesktopMode::Hud,
                    fallback_reason: None,
                }
            }
            DesktopMode::Top => {
                detach_to_top_level(
                    hwnd,
                    old_parent,
                    HWND_TOPMOST,
                    screen_x,
                    screen_y,
                    width_px,
                    height_px,
                );
                ModeApplyResult {
                    applied_mode: DesktopMode::Top,
                    fallback_reason: None,
                }
            }
        }
    }
}

unsafe fn attach_to_wallpaper_host(
    hwnd: HWND,
    old_parent: HWND,
    host: WallpaperHost,
    screen_x: i32,
    screen_y: i32,
    width_px: i32,
    height_px: i32,
) -> Result<(), String> {
    // Always clear WS_EX_TOPMOST before transitioning Top -> Wallpaper.
    let ex_now = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if (ex_now & WS_EX_TOPMOST.0) != 0 {
        let _ = SetWindowPos(
            hwnd,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }

    let (target_parent, insert_after) = match host {
        WallpaperHost::Win11_24H2 { progman, defview } => (progman, defview),
        WallpaperHost::Classic { workerw } => (workerw, HWND_TOP),
    };

    if !old_parent.0.is_null() && old_parent != target_parent {
        let _ = SetParent(hwnd, HWND::default());
        let _ = InvalidateRect(old_parent, None, BOOL(1));
    }

    let mut pt = POINT {
        x: screen_x,
        y: screen_y,
    };
    let _ = ScreenToClient(target_parent, &mut pt);

    let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
    let new_style = (style & !WS_POPUP.0) | WS_CHILD.0 | WS_VISIBLE.0;
    SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    let new_ex =
        (ex_style & !WS_EX_TOPMOST.0) | WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex as isize);

    SetParent(hwnd, target_parent)
        .map_err(|_| "SetParent to wallpaper host failed; using Desktop HUD mode.".to_string())?;

    SetWindowPos(
        hwnd,
        insert_after,
        pt.x,
        pt.y,
        width_px,
        height_px,
        SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW,
    )
    .map_err(|_| "SetWindowPos in wallpaper layer failed; using Desktop HUD mode.".to_string())?;

    let _ = ShowWindow(hwnd, SW_SHOWNA);
    Ok(())
}

/// Detaches the HUD back to a top-level window in `DesktopMode::Hud` (used for rollback too).
pub fn rollback_to_hud(
    hwnd: HWND,
    screen_x: i32,
    screen_y: i32,
    width_px: i32,
    height_px: i32,
) {
    unsafe {
        let old_parent = GetParent(hwnd).unwrap_or_default();
        detach_to_top_level(
            hwnd,
            old_parent,
            HWND_BOTTOM,
            screen_x,
            screen_y,
            width_px,
            height_px,
        );
    }
}

unsafe fn detach_to_top_level(
    hwnd: HWND,
    old_parent: HWND,
    insert_after: HWND,
    screen_x: i32,
    screen_y: i32,
    width_px: i32,
    height_px: i32,
) {
    if !old_parent.0.is_null() {
        let _ = SetParent(hwnd, HWND::default());
        let _ = InvalidateRect(old_parent, None, BOOL(1));
    }

    let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
    let new_style = (style & !WS_CHILD.0) | WS_POPUP.0 | WS_VISIBLE.0;
    SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    let mut new_ex = ex_style | WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
    if insert_after != HWND_TOPMOST {
        new_ex &= !WS_EX_TOPMOST.0;
    }
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex as isize);

    if insert_after == HWND_BOTTOM {
        let _ = SetWindowPos(
            hwnd,
            HWND_NOTOPMOST,
            screen_x,
            screen_y,
            width_px,
            height_px,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }

    let _ = SetWindowPos(
        hwnd,
        insert_after,
        screen_x,
        screen_y,
        width_px,
        height_px,
        SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    let _ = ShowWindow(hwnd, SW_SHOWNA);
}

/// Prevents the HUD from rising above normal applications in `DesktopMode::Hud`,
/// while allowing it to stay visible above the desktop during `Win+D` (Show Desktop).
pub fn enforce_window_pos_changing(hwnd: HWND, lparam: LPARAM, mode: DesktopMode) {
    if mode != DesktopMode::Hud || lparam.0 == 0 {
        return;
    }
    unsafe {
        let wp = &mut *(lparam.0 as *mut WINDOWPOS);
        if let Some(fg) = foreground_desktop_window() {
            // Check if any normal window is above the desktop window.
            let prev = GetWindow(fg, GW_HWNDPREV).unwrap_or_default();
            if prev.0.is_null() || prev == hwnd {
                // True Show Desktop (`Win+D`): allow HUD at top above desktop.
                return;
            }
            // User merely clicked empty desktop while normal apps remain open above it:
            // keep HUD directly above the desktop, strictly beneath `prev`.
            wp.hwndInsertAfter = prev;
            wp.flags &= !SWP_NOZORDER;
            return;
        }
        wp.hwndInsertAfter = HWND_BOTTOM;
        wp.flags &= !SWP_NOZORDER;
    }
}

/// Keeps the HUD visible after `Win+D` (Show Desktop) in `DesktopMode::Hud` WITHOUT
/// jumping above open application windows when the user merely clicks empty desktop space.
pub fn sync_hud_zorder_for_show_desktop(hwnd: HWND, mode: DesktopMode, visible: bool) {
    if !visible || mode != DesktopMode::Hud || hwnd.0.is_null() {
        return;
    }
    unsafe {
        if let Some(fg) = foreground_desktop_window() {
            let prev = GetWindow(fg, GW_HWNDPREV).unwrap_or_default();
            if prev.0.is_null() {
                // Windows actually raised the desktop to the top (`Win+D`).
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            } else if prev != hwnd {
                // Open apps still sit above `fg`: insert HUD immediately above `fg`
                // (i.e. right after `prev`), never covering open applications.
                let _ = SetWindowPos(
                    hwnd,
                    prev,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        } else {
            let _ = SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// Returns `Some(fg)` if the current foreground window is Explorer's `Progman` or `WorkerW`,
/// comparing UTF-16 class names directly on the stack with zero heap allocations.
fn foreground_desktop_window() -> Option<HWND> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(fg, &mut buf) as usize;
        if len == 0 {
            return None;
        }
        let slice = &buf[..len];
        if slice == CLASS_PROGMAN || slice == CLASS_WORKERW {
            Some(fg)
        } else {
            None
        }
    }
}
