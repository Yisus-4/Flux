use std::collections::HashSet;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_INDEX_READY: u32 = WM_APP + 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    App,
    Setting,
    Command,
}

impl EntryKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::App => "APP",
            Self::Setting => "SET",
            Self::Command => "CMD",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LaunchEntry {
    pub name: String,
    pub subtitle: String,
    pub target: String,
    pub kind: EntryKind,
    pub name_lower: String,
    pub keywords_lower: String,
}

impl LaunchEntry {
    pub fn new(
        name: impl Into<String>,
        subtitle: impl Into<String>,
        target: impl Into<String>,
        kind: EntryKind,
        keywords: impl Into<String>,
    ) -> Self {
        let name = name.into();
        let subtitle = subtitle.into();
        let target = target.into();
        let name_lower = name.to_lowercase();
        let keywords_lower = keywords.into().to_lowercase();
        Self {
            name,
            subtitle,
            target,
            kind,
            name_lower,
            keywords_lower,
        }
    }
}

pub fn build_builtin_entries() -> Vec<LaunchEntry> {
    let mut items = Vec::with_capacity(32);

    // Built-in HUD commands (prefix with `>`).
    let commands = [
        (
            ">mode hud",
            "Switch HUD to Desktop HUD (Rainmeter) mode",
            "cmd:mode:hud",
            "desktop rainmeter bottom layer",
        ),
        (
            ">mode wallpaper",
            "Attach HUD behind desktop icons (Wallpaper mode)",
            "cmd:mode:wallpaper",
            "behind icons workerw progman background",
        ),
        (
            ">mode top",
            "Switch HUD to Floating Always-on-Top mode",
            "cmd:mode:top",
            "floating topmost overlay pin",
        ),
        (
            ">lock",
            "Lock HUD position against accidental dragging",
            "cmd:lock",
            "freeze pin position",
        ),
        (
            ">unlock",
            "Unlock HUD position for dragging",
            "cmd:unlock",
            "move drag unpin position",
        ),
        (
            ">reload",
            "Re-scan Start Menu apps and settings",
            "cmd:reload",
            "refresh index rescan apps",
        ),
        (
            ">quit",
            "Exit Flux HUD cleanly",
            "cmd:quit",
            "exit close shutdown stop",
        ),
    ];
    for (name, subtitle, target, kw) in commands {
        items.push(LaunchEntry::new(
            name,
            subtitle,
            target,
            EntryKind::Command,
            kw,
        ));
    }

    // Curated Windows 11 Settings and essential system utilities.
    let settings = [
        (
            "Display Settings",
            "Resolution, refresh rate, scale, HDR",
            "ms-settings:display",
            "monitor screen brightness resolution hdr refresh",
        ),
        (
            "Sound Settings",
            "Output devices, volume mixer, microphone",
            "ms-settings:sound",
            "audio speaker headphones mic volume",
        ),
        (
            "Bluetooth & Devices",
            "Pair headphones, mice, keyboards",
            "ms-settings:bluetooth",
            "wireless devices pair",
        ),
        (
            "Wi-Fi Settings",
            "Manage wireless networks",
            "ms-settings:network-wifi",
            "wifi wireless internet network",
        ),
        (
            "Network & Internet",
            "Ethernet, VPN, proxy, status",
            "ms-settings:network-status",
            "ethernet vpn ip proxy dns",
        ),
        (
            "Windows Update",
            "Check for OS & security updates",
            "ms-settings:windowsupdate",
            "update patch security",
        ),
        (
            "Installed Apps",
            "Uninstall and manage applications",
            "ms-settings:appsfeatures",
            "programs uninstall apps features",
        ),
        (
            "Startup Apps",
            "Control apps that run at sign-in",
            "ms-settings:startupapps",
            "boot autostart login",
        ),
        (
            "Default Apps",
            "File type and protocol associations",
            "ms-settings:defaultapps",
            "browser associations open with",
        ),
        (
            "Personalization",
            "Background, colors, themes, taskbar",
            "ms-settings:personalization",
            "wallpaper theme dark mode colors taskbar",
        ),
        (
            "System Info (About)",
            "Device specs, Windows version, rename PC",
            "ms-settings:about",
            "specs version cpu ram build",
        ),
        (
            "Power & Battery",
            "Sleep timers, power mode, screen timeout",
            "ms-settings:powersleep",
            "sleep energy battery performance",
        ),
        (
            "Storage Sense",
            "Disk usage, temporary files, drives",
            "ms-settings:storagesense",
            "disk space cleanup drive",
        ),
        (
            "Notifications",
            "Focus assist and app alerts",
            "ms-settings:notifications",
            "do not disturb focus alerts",
        ),
        (
            "Privacy & Security",
            "Windows Security, permissions, location",
            "ms-settings:privacy",
            "defender firewall camera microphone",
        ),
        (
            "Date & Time",
            "Time zone, clock sync, regional format",
            "ms-settings:dateandtime",
            "clock timezone calendar",
        ),
        (
            "Task Manager",
            "Processes, performance, startup impact",
            "taskmgr.exe",
            "processes cpu memory kill",
        ),
        (
            "Windows Terminal",
            "Modern command line shell",
            "wt.exe",
            "cmd terminal console shell",
        ),
        (
            "Control Panel",
            "Classic Windows system settings",
            "control.exe",
            "classic settings hardware",
        ),
        (
            "PowerShell",
            "Windows PowerShell console",
            "powershell.exe",
            "shell script terminal",
        ),
        (
            "File Explorer",
            "Browse local files and drives",
            "explorer.exe",
            "files folders directory",
        ),
        (
            "Notepad",
            "Quick plain-text editor",
            "notepad.exe",
            "text notes edit",
        ),
    ];

    for (name, subtitle, target, kw) in settings {
        items.push(LaunchEntry::new(
            name,
            subtitle,
            target,
            EntryKind::Setting,
            kw,
        ));
    }

    items
}

pub fn build_full_index() -> Vec<LaunchEntry> {
    let mut entries = build_builtin_entries();
    let mut seen: HashSet<String> = entries.iter().map(|e| e.name_lower.clone()).collect();

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        roots.push(
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Some(programdata) = std::env::var_os("ProgramData") {
        roots.push(
            PathBuf::from(programdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }

    for root in roots {
        if root.exists() {
            scan_start_menu_dir(&root, &root, 0, &mut seen, &mut entries);
        }
    }

    entries
}

fn scan_start_menu_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<LaunchEntry>,
) {
    if depth > 5 {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };

    for entry in read_dir.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            scan_start_menu_dir(root, &path, depth + 1, seen, out);
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("lnk") && !ext.eq_ignore_ascii_case("url") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let display = stem.trim();
        if display.is_empty() {
            continue;
        }
        let lower = display.to_lowercase();
        if is_noisy_shortcut(&lower) || !seen.insert(lower) {
            continue;
        }
        let rel_folder = path
            .parent()
            .and_then(|p| p.strip_prefix(root).ok())
            .map(|p| p.to_string_lossy().replace('\\', " / "))
            .unwrap_or_default();
        let subtitle = if rel_folder.is_empty() {
            "Start Menu Application".to_string()
        } else {
            rel_folder.clone()
        };
        out.push(LaunchEntry::new(
            display,
            subtitle,
            path.to_string_lossy().to_string(),
            EntryKind::App,
            rel_folder,
        ));
    }
}

fn is_noisy_shortcut(lower_name: &str) -> bool {
    lower_name.contains("uninstall")
        || lower_name.contains("desinstalar")
        || lower_name.starts_with("remove ")
        || lower_name == "readme"
        || lower_name.ends_with(" documentation")
        || lower_name.ends_with(" manual")
}

pub fn spawn_indexer_thread(shared: Arc<Mutex<Vec<LaunchEntry>>>, notify_hwnd_raw: isize) {
    thread::spawn(move || {
        let index = build_full_index();
        if let Ok(mut guard) = shared.lock() {
            *guard = index;
        }
        if notify_hwnd_raw != 0 {
            unsafe {
                let hwnd = HWND(notify_hwnd_raw as *mut c_void);
                let _ = PostMessageW(hwnd, WM_APP_INDEX_READY, WPARAM(0), LPARAM(0));
            }
        }
    });
}

pub fn search_entries(entries: &[LaunchEntry], query: &str, limit: usize) -> Vec<LaunchEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut defaults: Vec<LaunchEntry> = entries
            .iter()
            .filter(|e| e.kind == EntryKind::Command || e.kind == EntryKind::Setting)
            .take(limit)
            .cloned()
            .collect();
        if defaults.len() < limit {
            for e in entries.iter().filter(|e| e.kind == EntryKind::App) {
                if defaults.len() >= limit {
                    break;
                }
                defaults.push(e.clone());
            }
        }
        return defaults;
    }

    let q_lower = trimmed.to_lowercase();
    let command_mode = q_lower.starts_with('>');

    let mut scored: Vec<(i32, usize)> = Vec::new();
    for (idx, entry) in entries.iter().enumerate() {
        if command_mode && entry.kind != EntryKind::Command {
            continue;
        }
        if let Some(score) = score_entry(entry, &q_lower, command_mode) {
            scored.push((score, idx));
        }
    }

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| entries[a.1].name_lower.cmp(&entries[b.1].name_lower))
    });
    scored.truncate(limit);
    scored.into_iter().map(|(_, i)| entries[i].clone()).collect()
}

pub fn score_entry(entry: &LaunchEntry, query_lower: &str, command_mode: bool) -> Option<i32> {
    let name = &entry.name_lower;
    let base_kind_bonus = match entry.kind {
        EntryKind::Command => {
            if command_mode {
                120
            } else {
                -20
            }
        }
        EntryKind::App => 30,
        EntryKind::Setting => 20,
    };

    if name == query_lower {
        return Some(1000 + base_kind_bonus);
    }

    if name.starts_with(query_lower) {
        let name_chars = name.chars().count();
        let query_chars = query_lower.chars().count();
        let len_penalty = (name_chars.saturating_sub(query_chars) as i32).min(120);
        return Some(700 - len_penalty + base_kind_bonus);
    }

    if let Some(byte_pos) = name.find(query_lower) {
        let is_word_start = byte_pos == 0
            || name[..byte_pos]
                .chars()
                .next_back()
                .map(is_word_separator)
                .unwrap_or(false);
        let char_pos = name[..byte_pos].chars().count();
        let word_bonus = if is_word_start { 140 } else { 0 };
        let pos_penalty = (char_pos as i32 * 4).min(120);
        return Some(420 + word_bonus - pos_penalty + base_kind_bonus);
    }

    if let Some(fuzzy) = fuzzy_subsequence_score(name, query_lower) {
        return Some(180 + fuzzy + base_kind_bonus);
    }

    if !entry.keywords_lower.is_empty() && entry.keywords_lower.contains(query_lower) {
        return Some(120 + base_kind_bonus);
    }

    None
}

#[inline]
fn is_word_separator(ch: char) -> bool {
    matches!(ch, ' ' | '-' | '_' | '/' | '>')
}

/// Unicode-safe fuzzy subsequence scorer using character indices (safe for Spanish/accented UTF-8).
fn fuzzy_subsequence_score(haystack: &str, needle: &str) -> Option<i32> {
    let mut h_chars = haystack.chars().enumerate();
    let mut prev_match_char_idx: Option<usize> = None;
    let mut prev_seen_char: Option<char> = None;
    let mut score: i32 = 0;

    for nc in needle.chars() {
        let mut found: Option<(usize, Option<char>)> = None;
        for (char_idx, hc) in h_chars.by_ref() {
            let char_before = prev_seen_char;
            prev_seen_char = Some(hc);
            if hc == nc {
                found = Some((char_idx, char_before));
                break;
            }
        }
        let (char_idx, char_before) = found?;
        score += 12;
        if let Some(prev_idx) = prev_match_char_idx {
            if char_idx == prev_idx + 1 {
                score += 18; // Consecutive character match bonus.
            } else {
                score -= ((char_idx - prev_idx) as i32).min(10);
            }
        } else if char_idx == 0 {
            score += 24;
        }
        if let Some(before) = char_before {
            if is_word_separator(before) {
                score += 16; // Word-boundary match bonus.
            }
        }
        prev_match_char_idx = Some(char_idx);
    }

    Some(score.clamp(1, 220))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> Vec<LaunchEntry> {
        let mut items = build_builtin_entries();
        items.push(LaunchEntry::new(
            "Visual Studio Code",
            "Dev / Editors",
            "C:\\Users\\Test\\VSCode.lnk",
            EntryKind::App,
            "vscode editor ide",
        ));
        items.push(LaunchEntry::new(
            "Discord",
            "Start Menu Application",
            "C:\\Users\\Test\\Discord.lnk",
            EntryKind::App,
            "chat voice",
        ));
        items.push(LaunchEntry::new(
            "Configuración Rápida",
            "Herramientas Español",
            "C:\\Users\\Test\\Config.lnk",
            EntryKind::App,
            "música cámara ñandú",
        ));
        items
    }

    #[test]
    fn exact_and_prefix_outrank_fuzzy() {
        let entries = sample_entries();
        let results = search_entries(&entries, "disc", 5);
        assert!(!results.is_empty());
        assert_eq!(results[0].name, "Discord");
    }

    #[test]
    fn fuzzy_matches_initials_and_subsequences() {
        let entries = sample_entries();
        let results = search_entries(&entries, "vsc", 5);
        assert!(results.iter().any(|r| r.name == "Visual Studio Code"));
    }

    #[test]
    fn unicode_and_spanish_accented_matching() {
        let entries = sample_entries();
        // Uppercase Spanish query must match lowercase/accented entry via Unicode .to_lowercase().
        let exact_sub = search_entries(&entries, "RÁPIDA", 5);
        assert_eq!(exact_sub[0].name, "Configuración Rápida");

        // Fuzzy subsequence across multi-byte UTF-8 characters (`ó`, `á`) must score cleanly.
        let fuzzy = search_entries(&entries, "córp", 5);
        assert!(fuzzy.iter().any(|r| r.name == "Configuración Rápida"));

        // Keyword match with Spanish accents/ñ.
        let kw = search_entries(&entries, "ÑANDÚ", 5);
        assert!(kw.iter().any(|r| r.name == "Configuración Rápida"));
    }

    #[test]
    fn command_prefix_filters_only_commands() {
        let entries = sample_entries();
        let results = search_entries(&entries, ">mode", 7);
        assert_eq!(results.len(), 3);
        assert!(results.iter().all(|r| r.kind == EntryKind::Command));
    }

    #[test]
    fn noisy_shortcuts_filtered() {
        assert!(is_noisy_shortcut("uninstall discord"));
        assert!(is_noisy_shortcut("desinstalar juego"));
        assert!(is_noisy_shortcut("readme"));
        assert!(!is_noisy_shortcut("visual studio code"));
    }
}
