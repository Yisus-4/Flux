#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod desktop_layer;
mod hud_window;
mod indexer;
mod launcher_window;
mod metrics;
mod tray;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT,
    WPARAM,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    FindWindowW, GetCursorPos, GetMessageW, GetParent, GetWindowLongPtrW, GetWindowThreadProcessId,
    KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_SHOWNA, WM_APP, WM_CAPTURECHANGED, WM_COMMAND, WM_DESTROY, WM_DPICHANGED, WM_HOTKEY,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_RBUTTONUP, WM_TIMER,
    WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

use config::{Config, DesktopMode};
use desktop_layer::{
    apply_desktop_mode, enforce_window_pos_changing, rollback_to_hud,
    sync_hud_zorder_for_show_desktop,
};
use hud_window::{HudRenderState, HudRenderer, FOOTER_HIT_TOP_DIP};
use indexer::{spawn_indexer_thread, LaunchEntry, WM_APP_INDEX_READY};
use launcher_window::{
    register_launcher_hotkey, unregister_launcher_hotkey, LauncherHandle, CMD_LOCK, CMD_MODE_HUD,
    CMD_MODE_TOP, CMD_MODE_WALLPAPER, CMD_QUIT, CMD_RELOAD, CMD_UNLOCK, HOTKEY_LAUNCHER_ID,
    WM_APP_EXEC_COMMAND,
};
use metrics::{spawn_metrics_thread, ShutdownSignal, SystemMetrics, WM_APP_METRICS_UPDATED};
use tray::{
    show_context_menu, TrayIcon, IDM_EXIT, IDM_MODE_HUD, IDM_MODE_TOP, IDM_MODE_WALLPAPER,
    IDM_OPEN_LAUNCHER, IDM_RELOAD_INDEX, IDM_TOGGLE_LOCK, IDM_TOGGLE_VISIBLE,
    WM_APP_TRAY_CALLBACK,
};

const HOST_CLASS_NAME: PCWSTR = w!("FluxHudHostWindow");
const HUD_CLASS_NAME: PCWSTR = w!("FluxHudMainWindow");

const WM_APP_OPEN_LAUNCHER: u32 = WM_APP + 30;
const WM_APP_RECREATE_HUD: u32 = WM_APP + 31;
const SHOW_DESKTOP_TIMER_ID: usize = 101;

struct SingleInstanceGuard(HANDLE);

impl SingleInstanceGuard {
    fn acquire() -> Option<Self> {
        unsafe {
            let handle = CreateMutexW(None, false, w!("Global\\FluxHudSingleInstanceMutex"))
                .or_else(|_| CreateMutexW(None, false, w!("Local\\FluxHudSingleInstanceMutex")))
                .ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(Self(handle))
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_invalid() {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Shared application controller stored in `GWLP_USERDATA` of both `host_hwnd` and `hud_hwnd`
/// via `Rc::into_raw` (reclaimed once per window in `WM_NCDESTROY`).
///
/// Re-entrancy invariant:
/// - `mode_fast` is a `Cell<DesktopMode>` readable in `WM_WINDOWPOSCHANGING` without borrowing `state`.
/// - Every `RefMut` borrow of `state` MUST be dropped BEFORE invoking any re-entrant Win32 API.
struct AppController {
    mode_fast: Cell<DesktopMode>,
    exiting: Cell<bool>,
    taskbar_created_msg: u32,
    state: RefCell<AppInner>,
}

struct AppInner {
    host_hwnd: HWND,
    hud_hwnd: HWND,
    config: Config,
    hud_visible: bool,
    hotkey_label: String,
    metrics: Arc<Mutex<SystemMetrics>>,
    entries: Arc<Mutex<Vec<LaunchEntry>>>,
    shutdown: Arc<ShutdownSignal>,
    renderer: HudRenderer,
    launcher: LauncherHandle,
    tray: Option<TrayIcon>,

    dragging: bool,
    drag_start_cursor: POINT,
    drag_start_window: POINT,
    status_banner: Option<(String, Instant)>,
}

impl AppInner {
    fn set_banner(&mut self, msg: impl Into<String>, secs: u64) {
        self.status_banner = Some((msg.into(), Instant::now() + Duration::from_secs(secs)));
    }

    fn active_banner(&mut self) -> Option<String> {
        if let Some((_, expires)) = &self.status_banner {
            if Instant::now() >= *expires {
                self.status_banner = None;
            }
        }
        self.status_banner.as_ref().map(|(s, _)| s.clone())
    }

    fn render_hud(&mut self) -> Result<()> {
        if !self.hud_visible || self.hud_hwnd.0.is_null() {
            return Ok(());
        }
        let metrics_snapshot = self.metrics.lock().map(|g| g.clone()).unwrap_or_default();
        let banner = self.active_banner();
        let render_state = HudRenderState {
            metrics: &metrics_snapshot,
            mode: self.config.mode,
            locked: self.config.locked,
            opacity: self.config.opacity,
            logical_width: self.config.hud_width as f32,
            logical_height: self.config.hud_height as f32,
            hotkey_label: &self.hotkey_label,
            status_banner: banner.as_deref(),
        };
        self.renderer.render_to_window(self.hud_hwnd, &render_state)
    }
}

impl AppController {
    fn render_hud(&self) {
        if let Ok(mut inner) = self.state.try_borrow_mut() {
            let _ = inner.render_hud();
        }
    }

    fn apply_mode(&self, requested: DesktopMode, is_startup: bool) {
        let (hud_hwnd, x, y, w_dip, h_dip) = {
            let inner = self.state.borrow();
            (
                inner.hud_hwnd,
                inner.config.hud_x,
                inner.config.hud_y,
                inner.config.hud_width,
                inner.config.hud_height,
            )
        };
        if hud_hwnd.0.is_null() {
            return;
        }

        let scale = HudRenderer::dpi_scale(hud_hwnd);
        let w_px = (w_dip as f32 * scale).round() as i32;
        let h_px = (h_dip as f32 * scale).round() as i32;

        // Pre-update mode_fast so WM_WINDOWPOSCHANGING during transition respects target mode.
        self.mode_fast.set(requested);

        // Call Win32 placement WITHOUT holding RefMut on `state`.
        let mut res = apply_desktop_mode(hud_hwnd, requested, x, y, w_px, h_px);
        self.mode_fast.set(res.applied_mode);

        // Attempt initial layered render; if Wallpaper mode cannot render layered content, roll back!
        let render_ok = {
            let mut inner = self.state.borrow_mut();
            inner.config.mode = res.applied_mode;
            inner.hud_visible = true;
            if let Some(reason) = &res.fallback_reason {
                inner.set_banner(reason.clone(), 5);
            } else if !is_startup {
                inner.set_banner(format!("Mode: {}", res.applied_mode.display_name()), 3);
            }
            inner.render_hud().is_ok()
        };

        if !render_ok && res.applied_mode == DesktopMode::Wallpaper {
            self.mode_fast.set(DesktopMode::Hud);
            rollback_to_hud(hud_hwnd, x, y, w_px, h_px);
            res.applied_mode = DesktopMode::Hud;
            res.fallback_reason = Some(
                "Layered rendering unavailable in Wallpaper mode; fell back to Desktop HUD."
                    .to_string(),
            );
            let mut inner = self.state.borrow_mut();
            inner.config.mode = DesktopMode::Hud;
            inner.set_banner(res.fallback_reason.clone().unwrap(), 5);
            let _ = inner.render_hud();
        }

        let inner = self.state.borrow();
        let _ = inner.config.save();
    }

    fn set_locked(&self, locked: bool) {
        let mut inner = self.state.borrow_mut();
        inner.config.locked = locked;
        let _ = inner.config.save();
        inner.set_banner(
            if locked {
                "HUD position locked"
            } else {
                "HUD unlocked — drag to move"
            },
            3,
        );
        let _ = inner.render_hud();
    }

    fn toggle_visible(&self) {
        let (hud_hwnd, now_visible) = {
            let mut inner = self.state.borrow_mut();
            inner.hud_visible = !inner.hud_visible;
            (inner.hud_hwnd, inner.hud_visible)
        };
        if !hud_hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(hud_hwnd, if now_visible { SW_SHOWNA } else { SW_HIDE });
            }
        }
        if now_visible {
            self.render_hud();
        }
    }

    fn reload_index(&self) {
        let (entries, host_hwnd) = {
            let mut inner = self.state.borrow_mut();
            inner.set_banner("Reloading Start Menu index...", 2);
            let _ = inner.render_hud();
            (Arc::clone(&inner.entries), inner.host_hwnd)
        };
        spawn_indexer_thread(entries, host_hwnd.0 as isize);
    }

    fn show_context_menu(&self) {
        let (host_hwnd, mode, locked, visible, hotkey) = {
            let inner = self.state.borrow();
            (
                inner.host_hwnd,
                inner.config.mode,
                inner.config.locked,
                inner.hud_visible,
                inner.hotkey_label.clone(),
            )
        };
        // Ref borrow is dropped BEFORE TrackPopupMenu runs its nested message loop!
        show_context_menu(host_hwnd, mode, locked, visible, &hotkey);
    }

    fn toggle_launcher(&self, debounce: bool) {
        let launcher = self.state.borrow().launcher;
        launcher.toggle(debounce);
    }

    fn show_launcher(&self) {
        let launcher = self.state.borrow().launcher;
        launcher.show();
    }

    fn request_exit(&self) {
        if self.exiting.replace(true) {
            return;
        }
        let (host_hwnd, hud_hwnd, launcher_hwnd) = {
            let mut inner = self.state.borrow_mut();
            inner.shutdown.request_stop();
            // Drop tray icon while host_hwnd is still valid.
            inner.tray = None;
            (inner.host_hwnd, inner.hud_hwnd, inner.launcher.hwnd)
        };

        // Perform all Win32 teardown WITHOUT holding any RefMut borrow.
        unsafe {
            let _ = KillTimer(host_hwnd, SHOW_DESKTOP_TIMER_ID);
            unregister_launcher_hotkey(host_hwnd);
            if !launcher_hwnd.0.is_null() {
                let _ = DestroyWindow(launcher_hwnd);
            }
            if !hud_hwnd.0.is_null() {
                let _ = DestroyWindow(hud_hwnd);
            }
            if !host_hwnd.0.is_null() {
                let _ = DestroyWindow(host_hwnd);
            }
            PostQuitMessage(0);
        }
    }

    fn recreate_hud_window(self: &Rc<Self>) {
        if self.exiting.get() {
            return;
        }
        let (x, y, w, h) = {
            let inner = self.state.borrow();
            (
                inner.config.hud_x,
                inner.config.hud_y,
                inner.config.hud_width,
                inner.config.hud_height,
            )
        };
        if let Ok(new_hud) = create_hud_window(self, x, y, w, h) {
            {
                let mut inner = self.state.borrow_mut();
                inner.hud_hwnd = new_hud;
            }
            self.apply_mode(DesktopMode::Hud, false);
        }
    }
}

fn create_hud_window(
    controller: &Rc<AppController>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> Result<HWND> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            HUD_CLASS_NAME,
            w!("Flux HUD"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            hinstance,
            None,
        )?;
        let raw = Rc::into_raw(Rc::clone(controller));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        Ok(hwnd)
    }
}

fn main() {
    // Ensure single running instance; if already running, notify its always-top-level host window.
    let Some(_instance_guard) = SingleInstanceGuard::acquire() else {
        unsafe {
            if let Ok(existing) = FindWindowW(HOST_CLASS_NAME, PCWSTR::null()) {
                if !existing.0.is_null() {
                    let mut pid: u32 = 0;
                    GetWindowThreadProcessId(existing, Some(&mut pid));
                    if pid != 0 {
                        let _ = AllowSetForegroundWindow(pid);
                    }
                    let _ = PostMessageW(existing, WM_APP_OPEN_LAUNCHER, WPARAM(0), LPARAM(0));
                }
            }
        }
        return;
    };

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    if let Err(err) = run_app() {
        eprintln!("flux-hud fatal error: {err:?}");
    }

    unsafe {
        CoUninitialize();
    }
}

fn run_app() -> Result<()> {
    let mut config = Config::load();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--mode" {
            if let Some(val) = args.next() {
                if let Some(parsed) = DesktopMode::from_str_loose(&val) {
                    config.mode = parsed;
                }
            }
        }
    }

    let metrics = Arc::new(Mutex::new(SystemMetrics::default()));
    let entries = Arc::new(Mutex::new(indexer::build_builtin_entries()));
    let shutdown = Arc::new(ShutdownSignal::new());

    unsafe {
        let hinstance = GetModuleHandleW(None)?;

        let host_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: HOST_CLASS_NAME,
            ..Default::default()
        };
        RegisterClassExW(&host_wc);

        let hud_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(hud_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: HUD_CLASS_NAME,
            ..Default::default()
        };
        RegisterClassExW(&hud_wc);

        // Dedicated hidden top-level host window (NO WS_EX_NOACTIVATE) for tray, hotkey, menu & IPC.
        let host_hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            HOST_CLASS_NAME,
            w!("Flux HUD Host"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )?;

        let renderer = match HudRenderer::new() {
            Ok(r) => r,
            Err(err) => {
                let _ = DestroyWindow(host_hwnd);
                return Err(err);
            }
        };

        let launcher = match LauncherHandle::create(host_hwnd, Arc::clone(&entries)) {
            Ok(l) => l,
            Err(err) => {
                let _ = DestroyWindow(host_hwnd);
                return Err(err);
            }
        };

        let tray = TrayIcon::new(host_hwnd);
        let hotkey_label =
            register_launcher_hotkey(host_hwnd, config.hotkey_modifiers, config.hotkey_vk);
        let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));

        let refresh_ms = config.refresh_ms;
        let initial_mode = config.mode;
        let hud_x = config.hud_x;
        let hud_y = config.hud_y;
        let hud_w = config.hud_width;
        let hud_h = config.hud_height;

        let controller = Rc::new(AppController {
            mode_fast: Cell::new(initial_mode),
            exiting: Cell::new(false),
            taskbar_created_msg,
            state: RefCell::new(AppInner {
                host_hwnd,
                hud_hwnd: HWND::default(),
                config,
                hud_visible: true,
                hotkey_label,
                metrics: Arc::clone(&metrics),
                entries: Arc::clone(&entries),
                shutdown: Arc::clone(&shutdown),
                renderer,
                launcher,
                tray: Some(tray),
                dragging: false,
                drag_start_cursor: POINT::default(),
                drag_start_window: POINT::default(),
                status_banner: None,
            }),
        });

        let host_raw = Rc::into_raw(Rc::clone(&controller));
        SetWindowLongPtrW(host_hwnd, GWLP_USERDATA, host_raw as isize);

        let hud_hwnd = match create_hud_window(&controller, hud_x, hud_y, hud_w, hud_h) {
            Ok(h) => h,
            Err(err) => {
                controller.request_exit();
                return Err(err);
            }
        };
        controller.state.borrow_mut().hud_hwnd = hud_hwnd;

        // Apply saved desktop layer mode (preserving any startup fallback banner!).
        controller.apply_mode(initial_mode, true);

        // Lightweight timer on host window keeps HUD visible after Win+D without covering apps.
        let _ = SetTimer(host_hwnd, SHOW_DESKTOP_TIMER_ID, 600, None);

        // Start background telemetry sampler & Start Menu indexer posting to the always-alive host window.
        let metrics_handle = spawn_metrics_thread(
            Arc::clone(&metrics),
            host_hwnd.0 as isize,
            refresh_ms,
            Arc::clone(&shutdown),
        );
        spawn_indexer_thread(Arc::clone(&entries), host_hwnd.0 as isize);

        // Standard Win32 message loop — checks `> 0` so `-1` error never infinite-loops.
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Ensure clean teardown even if loop terminated externally.
        controller.request_exit();
        drop(controller);

        let _ = metrics_handle.join();
    }

    Ok(())
}

unsafe fn clone_controller(hwnd: HWND) -> Option<Rc<AppController>> {
    let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const AppController;
    if raw.is_null() {
        return None;
    }
    Rc::increment_strong_count(raw);
    Some(Rc::from_raw(raw))
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const AppController;
        if !raw.is_null() {
            drop(Rc::from_raw(raw));
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let Some(app) = clone_controller(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    // Handle Explorer taskbar restart (`TaskbarCreated`).
    if app.taskbar_created_msg != 0 && msg == app.taskbar_created_msg {
        if let Ok(mut inner) = app.state.try_borrow_mut() {
            if let Some(tray) = inner.tray.as_mut() {
                tray.recreate();
            }
        }
        return LRESULT(0);
    }

    match msg {
        WM_APP_METRICS_UPDATED => {
            app.render_hud();
            LRESULT(0)
        }
        WM_APP_INDEX_READY => {
            let launcher = app.state.borrow().launcher;
            launcher.on_index_updated();
            LRESULT(0)
        }
        WM_APP_OPEN_LAUNCHER => {
            app.show_launcher();
            LRESULT(0)
        }
        WM_APP_RECREATE_HUD => {
            app.recreate_hud_window();
            LRESULT(0)
        }
        WM_APP_EXEC_COMMAND => {
            match wparam.0 {
                CMD_MODE_HUD => app.apply_mode(DesktopMode::Hud, false),
                CMD_MODE_WALLPAPER => app.apply_mode(DesktopMode::Wallpaper, false),
                CMD_MODE_TOP => app.apply_mode(DesktopMode::Top, false),
                CMD_LOCK => app.set_locked(true),
                CMD_UNLOCK => app.set_locked(false),
                CMD_RELOAD => app.reload_index(),
                CMD_QUIT => app.request_exit(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_LAUNCHER_ID {
                app.toggle_launcher(false);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == SHOW_DESKTOP_TIMER_ID {
                let (hud_hwnd, visible) = {
                    let inner = app.state.borrow();
                    (inner.hud_hwnd, inner.hud_visible)
                };
                sync_hud_zorder_for_show_desktop(hud_hwnd, app.mode_fast.get(), visible);
            }
            LRESULT(0)
        }
        WM_APP_TRAY_CALLBACK => {
            let tray_event = (lparam.0 & 0xFFFF) as u32;
            if tray_event == WM_RBUTTONUP {
                app.show_context_menu();
            } else if tray_event == WM_LBUTTONUP {
                // Single click only + 250ms debounce so clicking tray while launcher is open hides cleanly.
                app.toggle_launcher(true);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            match cmd {
                IDM_OPEN_LAUNCHER => app.toggle_launcher(false),
                IDM_MODE_HUD => app.apply_mode(DesktopMode::Hud, false),
                IDM_MODE_WALLPAPER => app.apply_mode(DesktopMode::Wallpaper, false),
                IDM_MODE_TOP => app.apply_mode(DesktopMode::Top, false),
                IDM_TOGGLE_LOCK => {
                    let locked = app.state.borrow().config.locked;
                    app.set_locked(!locked);
                }
                IDM_TOGGLE_VISIBLE => app.toggle_visible(),
                IDM_RELOAD_INDEX => app.reload_index(),
                IDM_EXIT => app.request_exit(),
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const AppController;
        if !raw.is_null() {
            drop(Rc::from_raw(raw));
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let Some(app) = clone_controller(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    match msg {
        WM_WINDOWPOSCHANGING => {
            // Read lock-free Cell<DesktopMode> — never borrows RefCell during re-entrant SetWindowPos!
            enforce_window_pos_changing(hwnd, lparam, app.mode_fast.get());
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            if lparam.0 != 0 {
                let suggested = *(lparam.0 as *const RECT);
                let (w_dip, h_dip) = {
                    let mut inner = app.state.borrow_mut();
                    inner.config.hud_x = suggested.left;
                    inner.config.hud_y = suggested.top;
                    (inner.config.hud_width, inner.config.hud_height)
                };
                let new_dpi = ((wparam.0 & 0xFFFF) as u32).max(96) as f32;
                let scale = new_dpi / 96.0;
                let w_px = (w_dip as f32 * scale).round() as i32;
                let h_px = (h_dip as f32 * scale).round() as i32;
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    suggested.left,
                    suggested.top,
                    w_px,
                    h_px,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            app.render_hud();
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let scale = HudRenderer::dpi_scale(hwnd);
            let y_dip = y_px as f32 / scale;

            if y_dip >= FOOTER_HIT_TOP_DIP {
                app.toggle_launcher(true);
                return LRESULT(0);
            }

            let start_drag = {
                let mut inner = app.state.borrow_mut();
                if inner.config.locked {
                    false
                } else {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    inner.dragging = true;
                    inner.drag_start_cursor = pt;
                    inner.drag_start_window = POINT {
                        x: inner.config.hud_x,
                        y: inner.config.hud_y,
                    };
                    true
                }
            };
            if start_drag {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let move_target = {
                let mut inner = app.state.borrow_mut();
                if inner.dragging {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let new_x = inner.drag_start_window.x + (pt.x - inner.drag_start_cursor.x);
                    let new_y = inner.drag_start_window.y + (pt.y - inner.drag_start_cursor.y);
                    inner.config.hud_x = new_x;
                    inner.config.hud_y = new_y;
                    Some((new_x, new_y, inner.config.mode))
                } else {
                    None
                }
            };

            if let Some((screen_x, screen_y, mode)) = move_target {
                let mut target_pt = POINT {
                    x: screen_x,
                    y: screen_y,
                };
                if mode == DesktopMode::Wallpaper {
                    if let Ok(parent) = GetParent(hwnd) {
                        if !parent.0.is_null() {
                            let _ = ScreenToClient(parent, &mut target_pt);
                        }
                    }
                }
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    target_pt.x,
                    target_pt.y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let was_dragging = {
                let mut inner = app.state.borrow_mut();
                if inner.dragging {
                    inner.dragging = false;
                    let _ = inner.config.save();
                    true
                } else {
                    false
                }
            };
            if was_dragging {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if let Ok(mut inner) = app.state.try_borrow_mut() {
                if inner.dragging {
                    inner.dragging = false;
                    let _ = inner.config.save();
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            app.show_context_menu();
            LRESULT(0)
        }
        WM_DESTROY => {
            // Only quit if explicit exit was requested. If Explorer destroyed a Wallpaper-parented
            // HUD child window during an Explorer restart, recreate the HUD cleanly instead!
            if !app.exiting.get() {
                let host_hwnd = {
                    let mut inner = app.state.borrow_mut();
                    inner.hud_hwnd = HWND::default();
                    inner.host_hwnd
                };
                if !host_hwnd.0.is_null() {
                    let _ = PostMessageW(host_hwnd, WM_APP_RECREATE_HUD, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
