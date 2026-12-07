use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sysinfo::{
    CpuRefreshKind, Disks, MemoryRefreshKind, Networks, ProcessRefreshKind, ProcessesToUpdate,
    RefreshKind, System, UpdateKind,
};
use windows::Win32::Foundation::{HWND, LPARAM, SYSTEMTIME, WPARAM};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_METRICS_UPDATED: u32 = WM_APP + 1;
pub const HISTORY_LEN: usize = 45;

/// Interruptible shutdown signal backed by a `Mutex<bool>` + `Condvar`.
/// Allows the telemetry thread to sleep for the full interval and wake immediately on exit.
#[derive(Default)]
pub struct ShutdownSignal {
    stopped: Mutex<bool>,
    cv: Condvar,
}

impl ShutdownSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request_stop(&self) {
        if let Ok(mut guard) = self.stopped.lock() {
            *guard = true;
            self.cv.notify_all();
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.lock().map(|g| *g).unwrap_or(true)
    }

    /// Waits up to `duration`, returning `true` immediately if shutdown was requested.
    pub fn wait_timeout(&self, duration: Duration) -> bool {
        let Ok(guard) = self.stopped.lock() else {
            return true;
        };
        if *guard {
            return true;
        }
        match self.cv.wait_timeout(guard, duration) {
            Ok((guard, _)) => *guard,
            Err(_) => true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProcessSummary {
    pub name: String,
    pub cpu_percent: f32,
    pub memory_mb: f32,
}

#[derive(Debug, Clone)]
pub struct SystemMetrics {
    pub cpu_percent: f32,
    pub cpu_history: VecDeque<f32>,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub ram_percent: f32,
    pub ram_history: VecDeque<f32>,
    pub disk_label: String,
    pub disk_used_gb: f32,
    pub disk_total_gb: f32,
    pub disk_percent: f32,
    pub net_rx_bytes_per_sec: f64,
    pub net_tx_bytes_per_sec: f64,
    pub top_processes: Vec<ProcessSummary>,
    pub self_memory_mb: f32,
    pub uptime_seconds: u64,
    pub time_str: String,
    pub date_str: String,
}

impl Default for SystemMetrics {
    fn default() -> Self {
        let (time_str, date_str) = current_local_clock();
        Self {
            cpu_percent: 0.0,
            cpu_history: VecDeque::from(vec![0.0; HISTORY_LEN]),
            ram_used_gb: 0.0,
            ram_total_gb: 0.0,
            ram_percent: 0.0,
            ram_history: VecDeque::from(vec![0.0; HISTORY_LEN]),
            disk_label: "C:".to_string(),
            disk_used_gb: 0.0,
            disk_total_gb: 0.0,
            disk_percent: 0.0,
            net_rx_bytes_per_sec: 0.0,
            net_tx_bytes_per_sec: 0.0,
            top_processes: Vec::new(),
            self_memory_mb: query_self_working_set_mb(),
            uptime_seconds: System::uptime(),
            time_str,
            date_str,
        }
    }
}

pub fn push_sample(buf: &mut VecDeque<f32>, value: f32, max_len: usize) {
    if max_len == 0 {
        return;
    }
    let clamped = if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    };
    while buf.len() >= max_len {
        buf.pop_front();
    }
    buf.push_back(clamped);
}

pub fn format_rate(bytes_per_sec: f64) -> String {
    let bps = if bytes_per_sec.is_finite() && bytes_per_sec > 0.0 {
        bytes_per_sec
    } else {
        0.0
    };
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    if bps >= GB {
        format!("{:.2} GB/s", bps / GB)
    } else if bps >= MB {
        format!("{:.1} MB/s", bps / MB)
    } else if bps >= KB {
        format!("{:.0} KB/s", bps / KB)
    } else {
        format!("{:.0} B/s", bps)
    }
}

pub fn format_uptime(seconds: u64) -> String {
    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let mins = (seconds % 3_600) / 60;
    if days > 0 {
        format!("{}d {:02}h", days, hours)
    } else if hours > 0 {
        format!("{}h {:02}m", hours, mins)
    } else {
        format!("{}m", mins)
    }
}

pub fn format_memory_mb(mb: f32) -> String {
    let val = if mb.is_finite() && mb > 0.0 { mb } else { 0.0 };
    if val >= 1024.0 {
        format!("{:.1} GB", val / 1024.0)
    } else if val >= 100.0 {
        format!("{:.0} MB", val)
    } else {
        format!("{:.1} MB", val)
    }
}

pub fn query_self_working_set_mb() -> f32 {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS::default();
        let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, cb).is_ok() {
            return pmc.WorkingSetSize as f32 / (1024.0 * 1024.0);
        }
    }
    0.0
}

pub fn current_local_clock() -> (String, String) {
    let st: SYSTEMTIME = unsafe { GetLocalTime() };
    let weekday = match st.wDayOfWeek {
        0 => "Sun",
        1 => "Mon",
        2 => "Tue",
        3 => "Wed",
        4 => "Thu",
        5 => "Fri",
        6 => "Sat",
        _ => "---",
    };
    let month = match st.wMonth {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "---",
    };
    let time = format!("{:02}:{:02}", st.wHour, st.wMinute);
    let date = format!("{}, {} {:02}", weekday, month, st.wDay);
    (time, date)
}

pub fn spawn_metrics_thread(
    shared: Arc<Mutex<SystemMetrics>>,
    notify_hwnd_raw: isize,
    refresh_ms: u64,
    shutdown: Arc<ShutdownSignal>,
) -> JoinHandle<()> {
    let interval = Duration::from_millis(refresh_ms.clamp(250, 10_000));
    thread::spawn(move || {
        let mut sys = System::new_with_specifics(
            RefreshKind::new()
                .with_cpu(CpuRefreshKind::new().with_cpu_usage())
                .with_memory(MemoryRefreshKind::new().with_ram()),
        );
        let mut disks = Disks::new_with_refreshed_list();
        let mut networks = Networks::new_with_refreshed_list();

        // Warm up CPU measurement delta once (interruptible).
        if shutdown.wait_timeout(Duration::from_millis(180)) {
            return;
        }

        let mut last_net_sample = Instant::now();
        let mut tick: u64 = 0;

        while !shutdown.is_stopped() {
            sys.refresh_cpu_usage();
            sys.refresh_memory();

            let cpu_pct = sys.global_cpu_usage();
            let total_mem = sys.total_memory() as f64;
            let used_mem = sys.used_memory() as f64;
            let gb = 1024.0 * 1024.0 * 1024.0;
            let ram_total_gb = (total_mem / gb) as f32;
            let ram_used_gb = (used_mem / gb) as f32;
            let ram_pct = if total_mem > 0.0 {
                ((used_mem / total_mem) * 100.0) as f32
            } else {
                0.0
            };

            // Refresh network deltas every tick.
            networks.refresh();
            let elapsed = last_net_sample.elapsed().as_secs_f64().max(0.1);
            last_net_sample = Instant::now();
            let mut rx_total: u64 = 0;
            let mut tx_total: u64 = 0;
            for (iface_name, data) in networks.list() {
                if iface_name
                    .as_bytes()
                    .windows(8)
                    .any(|w| w.eq_ignore_ascii_case(b"loopback"))
                {
                    continue;
                }
                rx_total = rx_total.saturating_add(data.received());
                tx_total = tx_total.saturating_add(data.transmitted());
            }
            let net_rx = rx_total as f64 / elapsed;
            let net_tx = tx_total as f64 / elapsed;

            // Refresh disks every 10 ticks (`refresh_list` already refreshes each disk).
            if tick > 0 && tick % 10 == 0 {
                disks.refresh_list();
            }
            let (disk_label, disk_used_gb, disk_total_gb, disk_pct) = pick_primary_disk(&disks);

            // Refresh processes lightly every 3 ticks (keeps idle CPU < 1%).
            let updated_top = if tick % 3 == 0 {
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::All,
                    true,
                    ProcessRefreshKind::new()
                        .with_cpu()
                        .with_memory()
                        .with_exe(UpdateKind::Never),
                );
                Some(collect_top_processes(&sys))
            } else {
                None
            };

            let (time_str, date_str) = current_local_clock();
            let self_mb = query_self_working_set_mb();
            let uptime = System::uptime();

            if let Ok(mut guard) = shared.lock() {
                guard.cpu_percent = cpu_pct;
                push_sample(&mut guard.cpu_history, cpu_pct, HISTORY_LEN);
                guard.ram_used_gb = ram_used_gb;
                guard.ram_total_gb = ram_total_gb;
                guard.ram_percent = ram_pct;
                push_sample(&mut guard.ram_history, ram_pct, HISTORY_LEN);
                guard.disk_label = disk_label;
                guard.disk_used_gb = disk_used_gb;
                guard.disk_total_gb = disk_total_gb;
                guard.disk_percent = disk_pct;
                guard.net_rx_bytes_per_sec = net_rx;
                guard.net_tx_bytes_per_sec = net_tx;
                if let Some(top) = updated_top {
                    guard.top_processes = top;
                }
                guard.self_memory_mb = self_mb;
                guard.uptime_seconds = uptime;
                guard.time_str = time_str;
                guard.date_str = date_str;
            }

            if notify_hwnd_raw != 0 && !shutdown.is_stopped() {
                unsafe {
                    let hwnd = HWND(notify_hwnd_raw as *mut c_void);
                    let _ = PostMessageW(hwnd, WM_APP_METRICS_UPDATED, WPARAM(0), LPARAM(0));
                }
            }

            tick = tick.wrapping_add(1);

            if shutdown.wait_timeout(interval) {
                break;
            }
        }
    })
}

fn pick_primary_disk(disks: &Disks) -> (String, f32, f32, f32) {
    let mut chosen = disks.list().iter().find(|d| {
        d.mount_point()
            .to_str()
            .map(|s| s.len() >= 2 && s.as_bytes()[0].eq_ignore_ascii_case(&b'c') && s.as_bytes()[1] == b':')
            .unwrap_or(false)
    });
    if chosen.is_none() {
        chosen = disks.list().first();
    }
    if let Some(disk) = chosen {
        let gb = 1024.0 * 1024.0 * 1024.0;
        let total = disk.total_space() as f64;
        let avail = disk.available_space() as f64;
        let used = (total - avail).max(0.0);
        let pct = if total > 0.0 {
            ((used / total) * 100.0) as f32
        } else {
            0.0
        };
        let label = disk
            .mount_point()
            .to_string_lossy()
            .trim_end_matches('\\')
            .to_string();
        (
            if label.is_empty() {
                "C:".to_string()
            } else {
                label
            },
            (used / gb) as f32,
            (total / gb) as f32,
            pct,
        )
    } else {
        ("C:".to_string(), 0.0, 0.0, 0.0)
    }
}

/// Collects the top 3 processes, allocating `String` names only for the winning 3.
fn collect_top_processes(sys: &System) -> Vec<ProcessSummary> {
    let cpu_count = sys.cpus().len().max(1) as f32;
    let mut top: [(f32, f32, f32, Option<&std::ffi::OsStr>); 3] =
        [(f32::NEG_INFINITY, 0.0, 0.0, None); 3];

    for p in sys.processes().values() {
        let os_name = p.name();
        if os_name.is_empty() {
            continue;
        }
        if let Some(s) = os_name.to_str() {
            let trimmed = s.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("System Idle Process")
                || trimmed.eq_ignore_ascii_case("Memory Compression")
            {
                continue;
            }
        }
        let cpu_percent = (p.cpu_usage() / cpu_count).clamp(0.0, 100.0);
        let memory_mb = p.memory() as f32 / (1024.0 * 1024.0);
        let score = cpu_percent * 12.0 + (memory_mb / 128.0);

        // Insert into fixed-size 3-slot leaderboard without sorting or allocating.
        if score > top[2].0 {
            top[2] = (score, cpu_percent, memory_mb, Some(os_name));
            if top[2].0 > top[1].0 {
                top.swap(1, 2);
                if top[1].0 > top[0].0 {
                    top.swap(0, 1);
                }
            }
        }
    }

    top.into_iter()
        .filter_map(|(_, cpu_percent, memory_mb, os_name)| {
            let raw = os_name?.to_string_lossy();
            let clean = raw.trim();
            let display = clean
                .strip_suffix(".exe")
                .or_else(|| clean.strip_suffix(".EXE"))
                .unwrap_or(clean)
                .to_string();
            Some(ProcessSummary {
                name: display,
                cpu_percent,
                memory_mb,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_caps_and_clamps() {
        let mut buf = VecDeque::new();
        push_sample(&mut buf, -15.0, 3);
        push_sample(&mut buf, 42.5, 3);
        push_sample(&mut buf, 140.0, 3);
        push_sample(&mut buf, f32::NAN, 3);
        assert_eq!(buf.len(), 3);
        assert_eq!(buf[0], 42.5);
        assert_eq!(buf[1], 100.0);
        assert_eq!(buf[2], 0.0);
    }

    #[test]
    fn format_rate_units() {
        assert_eq!(format_rate(0.0), "0 B/s");
        assert_eq!(format_rate(512.0), "512 B/s");
        assert_eq!(format_rate(2048.0), "2 KB/s");
        assert_eq!(format_rate(3.5 * 1024.0 * 1024.0), "3.5 MB/s");
        assert_eq!(format_rate(1.25 * 1024.0 * 1024.0 * 1024.0), "1.25 GB/s");
    }

    #[test]
    fn format_uptime_and_memory() {
        assert_eq!(format_uptime(45 * 60), "45m");
        assert_eq!(format_uptime(3 * 3600 + 7 * 60), "3h 07m");
        assert_eq!(format_uptime(2 * 86_400 + 5 * 3600), "2d 05h");

        assert_eq!(format_memory_mb(14.25), "14.2 MB");
        assert_eq!(format_memory_mb(256.4), "256 MB");
        assert_eq!(format_memory_mb(1536.0), "1.5 GB");
    }

    #[test]
    fn shutdown_signal_wakes_immediately() {
        let sig = Arc::new(ShutdownSignal::new());
        assert!(!sig.is_stopped());
        sig.request_stop();
        assert!(sig.is_stopped());
        assert!(sig.wait_timeout(Duration::from_secs(10)));
    }
}
