//! Live data from this PC and the TV, so the twin shows what is really there:
//! the real monitor layout (sizes, resolutions, arrangement), what is on each
//! screen (captured a few times a second; frames stay in memory, are never
//! saved and never reach the AI), the TV over adb, and light system stats.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::capture::{CaptureHub, CaptureOptions, Frame};
use crate::displays::MonitorInfo;
use crate::tv::{self, AdbState, Tv, TvFrame, TvInfo, TvLive};

/// Capture settings: small frames, a few per second, only when content changes.
const CAPTURE_WIDTH: u32 = 640;
const CAPTURE_FPS: f32 = 4.0;
const TV_WIDTH: u32 = 960;
const TV_FPS: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TvConn {
    Idle,
    Connecting,
    Connected,
    Failed(AdbState),
}

pub struct TvLink {
    pub conn: TvConn,
    pub ip: Option<String>,
    pub tv: Option<Tv>,
    pub info: Option<TvInfo>,
    pub apps: Vec<tv::App>,
    /// adb's own words from the last attempt (shown in the details).
    pub detail: String,
    pub frames: u64,
    pub last_frame: Option<Instant>,
    live: Option<TvLive>,
    slot: Arc<Mutex<Option<TvFrame>>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SysStats {
    pub cpu: f32,
    pub mem_used_gb: f32,
    pub mem_total_gb: f32,
    pub uptime: Duration,
}

pub struct Live {
    pub monitors: Vec<MonitorInfo>,
    pub mirroring: bool,
    hub: Option<CaptureHub>,
    slots: Arc<Mutex<HashMap<String, Frame>>>,
    dirty: Arc<AtomicBool>,
    pub last_frame: HashMap<String, Instant>,
    pub tv: TvLink,
    pub sys: SysStats,
    cpu_prev: Option<(u64, u64)>,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            monitors: Vec::new(),
            mirroring: false,
            hub: None,
            slots: Arc::new(Mutex::new(HashMap::new())),
            dirty: Arc::new(AtomicBool::new(false)),
            last_frame: HashMap::new(),
            tv: TvLink {
                conn: TvConn::Idle,
                ip: None,
                tv: None,
                info: None,
                apps: Vec::new(),
                detail: String::new(),
                frames: 0,
                last_frame: None,
                live: None,
                slot: Arc::new(Mutex::new(None)),
            },
            sys: SysStats::default(),
            cpu_prev: None,
        }
    }
}

impl Live {
    /// Reads the monitor inventory (a few ms).
    pub fn refresh_monitors(&mut self) {
        self.monitors = crate::displays::monitors();
        crate::prefabs::set_displays(self.monitors.iter().map(shape_of).collect());
    }

    /// The live texture key for a monitor id ("display:2").
    pub fn key_of(&self, monitor_id: &str) -> Option<String> {
        self.monitors.iter().position(|m| m.id == monitor_id).map(|i| format!("display:{i}"))
    }

    pub fn start_mirroring(&mut self) {
        if self.hub.is_some() {
            return;
        }
        let slots = self.slots.clone();
        let dirty = self.dirty.clone();
        match CaptureHub::start(CaptureOptions { max_width: CAPTURE_WIDTH, fps: CAPTURE_FPS }, move |f| {
            if let Ok(mut s) = slots.lock() {
                s.insert(f.monitor_id.clone(), f);
            }
            dirty.store(true, Ordering::Release);
        }) {
            Ok(hub) => {
                self.hub = Some(hub);
                self.mirroring = true;
            }
            Err(e) => log::warn!("screen mirroring unavailable: {e:#}"),
        }
    }

    pub fn stop_mirroring(&mut self) {
        if let Some(h) = self.hub.take() {
            h.stop();
        }
        self.mirroring = false;
        if let Ok(mut s) = self.slots.lock() {
            s.clear();
        }
    }

    /// New frames since the last call: (texture key, width, height, rgba).
    pub fn take_frames(&mut self) -> Vec<(String, u32, u32, Vec<u8>)> {
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let frames: Vec<Frame> = self.slots.lock().map(|mut s| s.drain().map(|(_, f)| f).collect()).unwrap_or_default();
        for f in frames {
            if let Some(key) = self.key_of(&f.monitor_id) {
                self.last_frame.insert(f.monitor_id.clone(), Instant::now());
                out.push((key, f.width, f.height, f.rgba));
            }
        }
        if let Some(f) = self.tv.slot.lock().ok().and_then(|mut s| s.take()) {
            self.tv.frames += 1;
            self.tv.last_frame = Some(Instant::now());
            out.push(("tv".into(), f.width, f.height, f.rgba));
        }
        out
    }

    /// Starts mirroring a connected TV.
    pub fn start_tv_live(&mut self) {
        let Some(tv) = self.tv.tv.clone() else { return };
        if self.tv.live.is_some() {
            return;
        }
        let slot = self.tv.slot.clone();
        let dirty = self.dirty.clone();
        match TvLive::start(tv, TV_WIDTH, TV_FPS, move |f| {
            if let Ok(mut s) = slot.lock() {
                *s = Some(f);
            }
            dirty.store(true, Ordering::Release);
        }) {
            Ok(l) => self.tv.live = Some(l),
            Err(e) => log::warn!("tv mirroring unavailable: {e:#}"),
        }
    }

    pub fn stop_tv_live(&mut self) {
        if let Some(l) = self.tv.live.take() {
            l.stop();
        }
    }

    pub fn tv_mirroring(&self) -> bool {
        self.tv.live.is_some()
    }

    /// CPU, memory and uptime (cheap; call about once a second).
    pub fn sample_system(&mut self) {
        #[cfg(target_os = "windows")]
        unsafe {
            use windows::Win32::Foundation::FILETIME;
            use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
            use windows::Win32::System::Threading::GetSystemTimes;
            let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
            if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
                let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
                let (idle, busy_total) = (t(idle), t(kernel) + t(user));
                if let Some((pi, pt)) = self.cpu_prev {
                    let dt = busy_total.saturating_sub(pt);
                    let di = idle.saturating_sub(pi);
                    if dt > 0 {
                        self.sys.cpu = (1.0 - di as f32 / dt as f32).clamp(0.0, 1.0);
                    }
                }
                self.cpu_prev = Some((idle, busy_total));
            }
            let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            if GlobalMemoryStatusEx(&mut m).is_ok() {
                let gb = 1024.0 * 1024.0 * 1024.0;
                self.sys.mem_total_gb = m.ullTotalPhys as f32 / gb;
                self.sys.mem_used_gb = (m.ullTotalPhys - m.ullAvailPhys) as f32 / gb;
            }
            self.sys.uptime = Duration::from_millis(GetTickCount64());
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop_mirroring();
        self.stop_tv_live();
    }
}

/// Physical shape of a monitor for the 3D desk (inches from EDID, or a
/// sensible guess from the pixel aspect when the monitor doesn't say).
pub fn shape_of(m: &MonitorInfo) -> crate::prefabs::DisplayShape {
    let aspect = m.width_px.max(1) as f32 / m.height_px.max(1) as f32;
    let (w_in, h_in) = match (m.width_in, m.height_in) {
        (Some(w), Some(h)) if w > 5.0 && h > 3.0 && w < 120.0 => (w, h),
        _ => {
            // 24 inch diagonal at the monitor's aspect.
            let d = m.diagonal_in.filter(|d| *d > 8.0 && *d < 120.0).unwrap_or(24.0);
            let h = d / (1.0 + aspect * aspect).sqrt();
            (h * aspect, h)
        }
    };
    crate::prefabs::DisplayShape {
        w_ft: w_in / 12.0,
        h_ft: h_in / 12.0,
        x: m.x,
        y: m.y,
        w_px: m.width_px as i32,
        h_px: m.height_px as i32,
        primary: m.primary,
    }
}

/// "LG 32GK850G · 2560 × 1440 · 165 Hz · 31.5 in"
pub fn describe(m: &MonitorInfo) -> String {
    let mut s = format!("{} × {} · {:.0} Hz", m.width_px, m.height_px, m.refresh_hz);
    if let Some(d) = m.diagonal_in {
        s.push_str(&format!(" · {d:.1} in"));
    }
    if m.portrait {
        s.push_str(" · portrait");
    }
    if m.hdr == Some(true) {
        s.push_str(" · HDR");
    }
    s
}

pub fn display_name(m: &MonitorInfo) -> String {
    match &m.manufacturer {
        Some(maker) if !m.name.to_lowercase().contains(&maker.to_lowercase()) => format!("{maker} {}", m.name),
        _ => m.name.clone(),
    }
}
