# Flux HUD

Ultra-lightweight native Windows 11 desktop HUD and quick launcher built in **Rust** with **Win32 + Direct2D + DirectWrite**.

- **Single native executable, 1 process** — zero WebView2, zero Electron, zero Chromium.
- **Tiny footprint** — designed for `< 25 MB` RAM (typically ~10–20 MB working set) and `< 1%` idle CPU.
- **Noir + Cyan aesthetic** — per-pixel alpha rounded glass cards (`#0F1117` + `#22D3EE`), DPI-aware crisp typography, live sparklines, zero flicker.

## Features

- **Live System Telemetry HUD**
  - CPU utilization % with a 45-sample filled Direct2D sparkline.
  - Memory usage (GB & %) with threshold-aware progress bar and 45-sample sparkline.
  - Live Network download (`DL`) and upload (`UL`) speeds.
  - Primary disk (`C:`) usage and progress bar.
  - Top 3 active processes (CPU % & RAM) plus `flux-hud`'s own working-set memory badge.
  - Local clock, date, and system uptime.
- **Three Desktop Placement Modes** (Windows 11 24H2 / Build 26100 compatible)
  - **Desktop HUD (`hud`, default — Rainmeter style):** Pinned at `HWND_BOTTOM`, never steals focus or covers normal windows, survives `Win+D` (Show Desktop).
  - **Wallpaper (`wallpaper`):** Attached behind desktop icons via `Progman` / `WorkerW` (Windows 11 24H2: child of `Progman` ordered directly beneath `SHELLDLL_DefView`; classic Win10/11: child of the sibling `WorkerW` directly behind `SHELLDLL_DefView`), with automatic rollback to `hud` mode if unavailable.
  - **Floating (`top`):** Always-on-top overlay.
- **Native Quick Launcher (`Ctrl+Space`)**
  - Global hotkey (`Ctrl+Space`, with safe automatic fallback to `Ctrl+Shift+Space` or `Alt+Shift+Space` so Windows' `Alt+Space` window menu is never hijacked).
  - Indexes Start Menu applications (`.lnk` / `.url`), 22 curated Windows Settings (`ms-settings:*`) and system tools, and built-in HUD commands (`>mode hud`, `>mode wallpaper`, `>mode top`, `>lock`, `>unlock`, `>reload`, `>quit`).
  - Fast Unicode-aware deterministic fuzzy + substring matching, full keyboard navigation (`Up`/`Down`, `Tab`/`Shift+Tab`, `Enter`, `Esc`, `Backspace`, `Ctrl+Backspace`), mouse click support, and auto-hide on focus loss or `Alt+F4` while keeping the HUD visible.
- **System Tray & Context Menu**
  - Programmatically generated crisp tray icon (no external `.ico` files required).
  - Right-click either the tray icon or the HUD itself to switch modes, lock/unlock drag position, toggle visibility, open the launcher, reload the app index, or exit.

## Configuration

Settings are automatically persisted to:

```text
%APPDATA%\flux-hud\config.json
```

| Field | Default | Description |
| --- | --- | --- |
| `mode` | `"hud"` | `"hud"`, `"wallpaper"`, or `"top"` |
| `hud_x`, `hud_y` | Top-right of work area | Virtual screen pixel coordinates |
| `hud_width`, `hud_height` | `340`, `430` | Logical DIP dimensions |
| `locked` | `false` | Locks HUD dragging when `true` |
| `opacity` | `225` | Card translucency (`80..=255`) |
| `refresh_ms` | `1000` | Telemetry refresh interval in ms (`250..=10000`) |
| `hotkey_modifiers`, `hotkey_vk` | `Ctrl+Space` (`0x0002`, `0x20`) | Global launcher hotkey |

## Architecture

```text
src/
├── main.rs            # Single-instance mutex, Win32 message loop, event dispatch
├── config.rs          # JSON config persistence & bounds sanitization
├── metrics.rs         # Low-overhead background telemetry sampler & formatting helpers
├── indexer.rs         # Start Menu / Windows Settings indexer & fuzzy search engine
├── desktop_layer.rs   # Windows 11 24H2 + classic WorkerW / HWND_BOTTOM / Topmost layer manager
├── hud_window.rs      # Direct2D + DirectWrite per-pixel alpha HUD renderer
├── launcher_window.rs # Direct2D Quick Launcher popup & hotkey registration
└── tray.rs            # Programmatic ARGB tray icon & shared context menu
```

## Build & Run

Requires Rust stable (`x86_64-pc-windows-gnu` or `x86_64-pc-windows-msvc`):

```powershell
# Run unit tests
cargo test

# Build optimized release binary
cargo build --release

# Launch
.\target\release\flux-hud.exe
```
