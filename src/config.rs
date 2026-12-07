use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    MonitorFromPoint, MonitorFromRect, MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_CONTROL, VK_SPACE};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

pub const DEFAULT_HUD_WIDTH: i32 = 340;
pub const DEFAULT_HUD_HEIGHT: i32 = 430;
pub const MIN_HUD_WIDTH: i32 = 280;
pub const MAX_HUD_WIDTH: i32 = 600;
pub const MIN_HUD_HEIGHT: i32 = 420;
pub const MAX_HUD_HEIGHT: i32 = 720;
pub const DEFAULT_OPACITY: u8 = 225;
pub const DEFAULT_REFRESH_MS: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesktopMode {
    Hud,
    Wallpaper,
    Top,
}

impl Default for DesktopMode {
    fn default() -> Self {
        Self::Hud
    }
}

impl DesktopMode {
    pub fn as_badge(self) -> &'static str {
        match self {
            Self::Hud => "HUD",
            Self::Wallpaper => "WALL",
            Self::Top => "TOP",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Hud => "Desktop HUD (Rainmeter)",
            Self::Wallpaper => "Wallpaper (Behind Icons)",
            Self::Top => "Floating (Always on Top)",
        }
    }

    pub fn from_str_loose(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "hud" | "desktop" | "rainmeter" => Some(Self::Hud),
            "wallpaper" | "wall" | "behind" => Some(Self::Wallpaper),
            "top" | "float" | "floating" | "topmost" => Some(Self::Top),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub mode: DesktopMode,
    pub hud_x: i32,
    pub hud_y: i32,
    pub hud_width: i32,
    pub hud_height: i32,
    pub locked: bool,
    pub opacity: u8,
    pub refresh_ms: u64,
    pub hotkey_modifiers: u32,
    pub hotkey_vk: u32,
}

impl Default for Config {
    fn default() -> Self {
        let (hud_x, hud_y) = default_hud_position(DEFAULT_HUD_WIDTH, DEFAULT_HUD_HEIGHT);
        Self {
            mode: DesktopMode::Hud,
            hud_x,
            hud_y,
            hud_width: DEFAULT_HUD_WIDTH,
            hud_height: DEFAULT_HUD_HEIGHT,
            locked: false,
            opacity: DEFAULT_OPACITY,
            refresh_ms: DEFAULT_REFRESH_MS,
            hotkey_modifiers: MOD_CONTROL.0,
            hotkey_vk: VK_SPACE.0 as u32,
        }
    }
}

impl Config {
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("flux-hud").join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<Config>(&raw) {
                cfg.sanitize();
                return cfg;
            }
        }
        let cfg = Self::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
        fs::write(path, json)
    }

    pub fn sanitize(&mut self) {
        self.hud_width = self.hud_width.clamp(MIN_HUD_WIDTH, MAX_HUD_WIDTH);
        self.hud_height = self.hud_height.clamp(MIN_HUD_HEIGHT, MAX_HUD_HEIGHT);
        self.opacity = self.opacity.clamp(80, 255);
        self.refresh_ms = self.refresh_ms.clamp(250, 10_000);
        if self.hotkey_vk == 0 {
            self.hotkey_vk = VK_SPACE.0 as u32;
        }
        self.ensure_on_screen();
    }

    /// Validates that the saved HUD rectangle intersects at least one active monitor.
    /// If off-screen (e.g. a secondary monitor was disconnected), resets to primary top-right.
    pub fn ensure_on_screen(&mut self) {
        let scale = primary_monitor_dpi_scale();
        let w_px = (self.hud_width as f32 * scale).round() as i32;
        let h_px = (self.hud_height as f32 * scale).round() as i32;
        let candidate = RECT {
            left: self.hud_x,
            top: self.hud_y,
            right: self.hud_x.saturating_add(w_px.max(64)),
            bottom: self.hud_y.saturating_add(h_px.max(64)),
        };
        let on_monitor = unsafe { MonitorFromRect(&candidate, MONITOR_DEFAULTTONULL) };
        if on_monitor.0.is_null() {
            let (x, y) = default_hud_position(self.hud_width, self.hud_height);
            self.hud_x = x;
            self.hud_y = y;
        }
    }
}

pub fn primary_monitor_dpi_scale() -> f32 {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut dpi_x: u32 = 0;
        let mut dpi_y: u32 = 0;
        if !hmon.0.is_null()
            && GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x > 0
        {
            return (dpi_x as f32 / 96.0).clamp(1.0, 4.0);
        }
        let sys_dpi = GetDpiForSystem();
        if sys_dpi > 0 {
            (sys_dpi as f32 / 96.0).clamp(1.0, 4.0)
        } else {
            1.0
        }
    }
}

pub fn default_hud_position(logical_width: i32, _logical_height: i32) -> (i32, i32) {
    let mut work = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    let scale = primary_monitor_dpi_scale();
    let width_px = (logical_width as f32 * scale).round() as i32;
    let margin = (24.0 * scale).round() as i32;
    let x = (work.right - width_px - margin).max(work.left + margin);
    let y = work.top + margin;
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_mode_roundtrip_and_loose_parse() {
        assert_eq!(DesktopMode::from_str_loose("hud"), Some(DesktopMode::Hud));
        assert_eq!(
            DesktopMode::from_str_loose("WALLPAPER"),
            Some(DesktopMode::Wallpaper)
        );
        assert_eq!(DesktopMode::from_str_loose("top"), Some(DesktopMode::Top));
        assert_eq!(DesktopMode::from_str_loose("invalid"), None);

        let serialized = serde_json::to_string(&DesktopMode::Wallpaper).unwrap();
        assert_eq!(serialized, "\"wallpaper\"");
        let parsed: DesktopMode = serde_json::from_str("\"top\"").unwrap();
        assert_eq!(parsed, DesktopMode::Top);
    }

    #[test]
    fn config_sanitize_clamps_bounds_and_resets_offscreen() {
        let mut cfg = Config {
            mode: DesktopMode::Hud,
            hud_x: -99_999,
            hud_y: -99_999,
            hud_width: 50,
            hud_height: 360,
            locked: false,
            opacity: 10,
            refresh_ms: 10,
            hotkey_modifiers: MOD_CONTROL.0,
            hotkey_vk: 0,
        };
        cfg.sanitize();
        assert_eq!(cfg.hud_width, MIN_HUD_WIDTH);
        assert_eq!(cfg.hud_height, MIN_HUD_HEIGHT);
        assert_eq!(cfg.opacity, 80);
        assert_eq!(cfg.refresh_ms, 250);
        assert_eq!(cfg.hotkey_vk, VK_SPACE.0 as u32);
        // Off-screen coordinates must be recovered onto an active monitor.
        assert!(cfg.hud_x > -99_999);
        assert!(cfg.hud_y > -99_999);
    }
}
