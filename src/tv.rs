//! Android TV / Google TV over ADB (network debugging, port 5555).
//!
//! * Every `adb` invocation runs as a child process with a **hard timeout**
//!   (killed when it expires) and `CREATE_NO_WINDOW`; stdout/stderr are drained
//!   on helper threads so a chatty or hung adb can never block the caller
//!   beyond the timeout. The adb server is started once with null stdio so it
//!   never inherits our pipes.
//! * Every command targets the TV explicitly (`adb -s <ip:port>`), so other
//!   devices on the same adb server (e.g. a phone on USB) are never touched.
//! * Read-only queries: [`Tv::state`], [`Tv::info`], [`Tv::screencap`], [`Tv::apps`].
//!   Side effects: [`Tv::key`], [`Tv::launch`] only.
//!
//! First-time setup on the TV: Settings > System > About > tap "Build" 7x,
//! then Developer options > USB debugging / Network debugging ON. The first
//! [`Tv::connect`] shows an "Allow USB debugging?" prompt on the TV; until the
//! user accepts, the state is [`AdbState::Unauthorized`].
//!
//! **Screenshots and DRM:** most TVs (Sony BRAVIA included) render
//! DRM-protected video (Netflix, Prime, Disney+, many live-TV inputs, HDMI
//! inputs) on a secure overlay that `screencap` cannot read: those areas come
//! back **black** while the UI around them is visible. `screencap` of a TV in
//! standby returns a black frame or fails. A 1080p PNG screencap typically
//! takes 0.3-1.5 s on TV SoCs, so [`TvLive`] realistically reaches 1-3 fps.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

/// Connection state of the TV as seen by the local adb server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum AdbState {
    /// No `adb.exe` found.
    NoAdb,
    /// Not connected: host unreachable, timed out, or not in `adb devices`.
    Disconnected,
    /// TCP port closed: network debugging (ADB) is off on the TV.
    Refused,
    /// Connected, but the user must accept the "Allow debugging?" prompt on the TV.
    Unauthorized,
    /// Listed but offline (TV asleep / connection half-dead).
    Offline,
    /// Ready.
    Connected,
}

/// Read-only snapshot of the TV.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TvInfo {
    /// `ip:port` used with `adb -s`.
    pub serial: String,
    pub model: Option<String>,
    pub manufacturer: Option<String>,
    /// Android version ("12").
    pub android: Option<String>,
    /// From `dumpsys power` wakefulness (Awake/Dreaming = on, Asleep/Dozing = off).
    pub screen_on: Option<bool>,
    /// Package name of the resumed activity (e.g. `com.google.android.youtube.tv`);
    /// use [`known_app_label`] or [`Tv::apps`] for a display name.
    pub foreground_app: Option<String>,
    /// UI resolution from `wm size` (override size if set, else physical).
    pub resolution: Option<(u32, u32)>,
}

/// A launcher app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct App {
    pub package: String,
    /// Friendly name when known (built-in table; Android exposes no label strings over adb).
    pub label: Option<String>,
}

/// Remote keys (sent as `input keyevent`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TvKey {
    Power,
    Wake,
    Sleep,
    Home,
    Back,
    Up,
    Down,
    Left,
    Right,
    Center,
    PlayPause,
    VolumeUp,
    VolumeDown,
    Mute,
}

impl TvKey {
    /// Android key code name.
    pub fn keycode(self) -> &'static str {
        match self {
            TvKey::Power => "KEYCODE_POWER",
            TvKey::Wake => "KEYCODE_WAKEUP",
            TvKey::Sleep => "KEYCODE_SLEEP",
            TvKey::Home => "KEYCODE_HOME",
            TvKey::Back => "KEYCODE_BACK",
            TvKey::Up => "KEYCODE_DPAD_UP",
            TvKey::Down => "KEYCODE_DPAD_DOWN",
            TvKey::Left => "KEYCODE_DPAD_LEFT",
            TvKey::Right => "KEYCODE_DPAD_RIGHT",
            TvKey::Center => "KEYCODE_DPAD_CENTER",
            TvKey::PlayPause => "KEYCODE_MEDIA_PLAY_PAUSE",
            TvKey::VolumeUp => "KEYCODE_VOLUME_UP",
            TvKey::VolumeDown => "KEYCODE_VOLUME_DOWN",
            TvKey::Mute => "KEYCODE_VOLUME_MUTE",
        }
    }
}

/// A TV reachable through the local adb server. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Tv {
    adb: PathBuf,
    serial: String,
}

const T_CONNECT: Duration = Duration::from_secs(8);
const T_QUICK: Duration = Duration::from_secs(3);
const T_SHELL: Duration = Duration::from_secs(6);
const T_SCREENCAP: Duration = Duration::from_secs(10);

impl Tv {
    /// Locate `adb.exe`: `PATH`, `%LOCALAPPDATA%\Android\Sdk\platform-tools`,
    /// `%ANDROID_HOME%` / `%ANDROID_SDK_ROOT%`, WinGet (`Google.PlatformTools`
    /// package dir and the WinGet `Links` shim), Scoop and Chocolatey shims.
    pub fn find_adb() -> Option<PathBuf> {
        let exe = if cfg!(windows) { "adb.exe" } else { "adb" };
        let mut cands: Vec<PathBuf> = Vec::new();
        if let Some(path) = std::env::var_os("PATH") {
            cands.extend(std::env::split_paths(&path).map(|p| p.join(exe)));
        }
        let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
        if let Some(l) = env("LOCALAPPDATA") {
            cands.push(l.join(r"Android\Sdk\platform-tools").join(exe));
        }
        for k in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
            if let Some(h) = env(k) {
                cands.push(h.join("platform-tools").join(exe));
            }
        }
        if let Some(l) = env("LOCALAPPDATA") {
            let pk = l.join(r"Microsoft\WinGet\Packages");
            if let Ok(rd) = std::fs::read_dir(&pk) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().starts_with("Google.PlatformTools") {
                        cands.push(e.path().join("platform-tools").join(exe));
                        cands.push(e.path().join(exe));
                    }
                }
            }
            cands.push(l.join(r"Microsoft\WinGet\Links").join(exe));
        }
        if let Some(u) = env("USERPROFILE") {
            cands.push(u.join(r"scoop\shims").join(exe));
        }
        cands.push(PathBuf::from(r"C:\ProgramData\chocolatey\bin").join(exe));
        cands.into_iter().find(|p| p.is_file())
    }

    /// `adb connect <ip>:5555` (port optional in `ip`), one attempt, <= ~11 s worst case
    /// (8 s connect timeout + up to 3 s waiting for the device to leave "connecting").
    /// Returns a [`Tv`] for `Connected`, `Unauthorized` (poll [`Tv::state`] until the
    /// user accepts) and `Offline`.
    pub fn connect(ip: &str) -> (AdbState, Option<Tv>) {
        let (st, tv, _) = Self::connect_verbose(ip);
        (st, tv)
    }

    /// [`Tv::connect`], also returning adb's own message (for logs / UI hints).
    pub fn connect_verbose(ip: &str) -> (AdbState, Option<Tv>, String) {
        let Some(adb) = Self::find_adb() else { return (AdbState::NoAdb, None, "adb not found".into()) };
        let Some(serial) = normalize_serial(ip) else { return (AdbState::Disconnected, None, format!("invalid address {ip:?}")) };
        ensure_server(&adb);
        let out = match run(&adb, &["connect", &serial], T_CONNECT, None) {
            Ok(o) => o,
            Err(e) => return (AdbState::NoAdb, None, format!("failed to run adb: {e}")),
        };
        let msg = if out.timed_out { format!("adb connect timed out after {T_CONNECT:?}") } else { out.text().trim().to_string() };
        let mut st = if out.timed_out { AdbState::Disconnected } else { classify_connect(&msg) };
        let tv = Tv { adb, serial };
        if matches!(st, AdbState::Connected | AdbState::Unauthorized | AdbState::Offline) {
            // `connect` says "connected" before the auth handshake finishes; the
            // device list tells the truth. Wait briefly while it is transient.
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let (s, transient) = tv.state_detail();
                if s != AdbState::Disconnected {
                    st = s;
                }
                if !transient || Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        let keep = matches!(st, AdbState::Connected | AdbState::Unauthorized | AdbState::Offline);
        (st, keep.then_some(tv), msg)
    }

    /// Use a serial the adb server already knows (e.g. from a previous run) without
    /// calling `adb connect`. `None` if adb is missing or the serial is malformed.
    pub fn attach(serial: &str) -> Option<Tv> {
        Some(Tv { adb: Self::find_adb()?, serial: normalize_serial(serial)? })
    }

    /// The `ip:port` serial.
    pub fn serial(&self) -> &str {
        &self.serial
    }

    /// Current state from `adb devices` (local, fast, 3 s timeout).
    pub fn state(&self) -> AdbState {
        self.state_detail().0
    }

    fn state_detail(&self) -> (AdbState, bool) {
        match run(&self.adb, &["devices"], T_QUICK, None) {
            Ok(o) if !o.timed_out => {
                let list = parse_devices(&o.text());
                match list.iter().find(|(s, _)| s == &self.serial) {
                    Some((_, word)) => (device_word_state(word), matches!(word.as_str(), "authorizing" | "connecting")),
                    None => (AdbState::Disconnected, false),
                }
            }
            Ok(_) => (AdbState::Disconnected, false),
            Err(_) => (AdbState::NoAdb, false),
        }
    }

    fn shell(&self, script: &str, timeout: Duration) -> anyhow::Result<String> {
        let o = run(&self.adb, &["-s", &self.serial, "shell", script], timeout, None)?;
        if o.timed_out {
            anyhow::bail!("adb shell timed out after {timeout:?}");
        }
        let text = String::from_utf8_lossy(&o.stdout).into_owned();
        if o.code != Some(0) && text.trim().is_empty() {
            anyhow::bail!("adb shell failed: {}", String::from_utf8_lossy(&o.stderr).trim());
        }
        Ok(text)
    }

    /// Model, Android version, screen state, foreground app and resolution, in one
    /// read-only `adb shell` round trip (getprop + dumpsys power/activity/window + wm size).
    /// Fields that could not be read are `None`.
    pub fn info(&self) -> TvInfo {
        let mut info = TvInfo { serial: self.serial.clone(), ..Default::default() };
        let Ok(text) = self.shell(INFO_SCRIPT, T_SHELL) else { return info };
        let sec: Vec<&str> = text.split(SPLIT).collect();
        let props = parse_getprop(sec.first().copied().unwrap_or(""));
        let prop = |k: &str| props.get(k).filter(|v| !v.is_empty()).cloned();
        info.model = prop("ro.product.model");
        info.manufacturer = prop("ro.product.manufacturer");
        info.android = prop("ro.build.version.release");
        info.screen_on = sec.get(1).and_then(|s| parse_screen_on(s));
        info.foreground_app = sec.get(2).and_then(|s| parse_foreground(s)).or_else(|| sec.get(3).and_then(|s| parse_foreground(s)));
        info.resolution = sec.get(4).and_then(|s| parse_wm_size(s));
        info
    }

    /// `adb exec-out screencap -p`, decoded and downscaled (area average) to
    /// `width <= max_width`. Returns `(width, height, rgba8)`. DRM video is black.
    pub fn screencap(&self, max_width: u32) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        self.screencap_cancellable(max_width, None)
    }

    fn screencap_cancellable(&self, max_width: u32, cancel: Option<&AtomicBool>) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        let o = run(&self.adb, &["-s", &self.serial, "exec-out", "screencap", "-p"], T_SCREENCAP, cancel)?;
        if o.timed_out {
            anyhow::bail!("screencap timed out or cancelled");
        }
        decode_screencap(&o.stdout, max_width).map_err(|e| {
            let err = String::from_utf8_lossy(&o.stderr);
            anyhow::anyhow!("{e} ({} bytes; {})", o.stdout.len(), err.trim())
        })
    }

    /// Launcher apps (leanback launcher first; phone-style launcher if the TV has none).
    pub fn apps(&self) -> Vec<App> {
        let q = |cat: &str| {
            self.shell(
                &format!("cmd package query-activities --brief -a android.intent.action.MAIN -c android.intent.category.{cat}"),
                T_SHELL,
            )
            .map(|t| parse_query_activities(&t))
            .unwrap_or_default()
        };
        let mut pkgs = q("LEANBACK_LAUNCHER");
        if pkgs.is_empty() {
            pkgs = q("LAUNCHER");
        }
        let mut apps: Vec<App> = pkgs.into_iter().map(|p| App { label: known_app_label(&p).map(str::to_string), package: p }).collect();
        apps.sort_by(|a, b| {
            let ka = a.label.clone().unwrap_or_else(|| a.package.clone()).to_lowercase();
            let kb = b.label.clone().unwrap_or_else(|| b.package.clone()).to_lowercase();
            ka.cmp(&kb)
        });
        apps
    }

    /// Send a remote key (`input keyevent`). This changes the TV's state.
    pub fn key(&self, key: TvKey) -> anyhow::Result<()> {
        self.shell(&format!("input keyevent {}", key.keycode()), T_SHELL).map(|_| ())
    }

    /// Launch an app by package name (resolves its leanback/launcher activity, then `am start`).
    pub fn launch(&self, package: &str) -> anyhow::Result<()> {
        if !is_package_name(package) {
            anyhow::bail!("invalid package name {package:?}");
        }
        for cat in ["LEANBACK_LAUNCHER", "LAUNCHER"] {
            let out = self.shell(
                &format!("cmd package resolve-activity --brief -a android.intent.action.MAIN -c android.intent.category.{cat} {package}"),
                T_SHELL,
            )?;
            if let Some(comp) = last_component(&out).filter(|c| c.split('/').next() == Some(package)) {
                let r = self.shell(&format!("am start -n {comp}"), T_SHELL)?;
                if r.contains("Error") {
                    anyhow::bail!("am start failed: {}", r.trim());
                }
                return Ok(());
            }
        }
        anyhow::bail!("{package} has no launchable activity")
    }
}

// ---------------------------------------------------------------------------
// Live screencap loop
// ---------------------------------------------------------------------------

/// One TV screenshot delivered by [`TvLive`].
#[derive(Clone, Debug)]
pub struct TvFrame {
    pub serial: String,
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8, sRGB.
    pub rgba: Vec<u8>,
    pub seq: u64,
    /// How long the screencap (transfer + decode + downscale) took.
    pub capture_ms: u32,
}

/// Counters for [`TvLive`].
#[derive(Clone, Debug, Default, Serialize)]
pub struct TvLiveStats {
    pub frames_sent: u64,
    pub frames_unchanged: u64,
    pub errors: u64,
    pub avg_capture_ms: f32,
    pub last_error: Option<String>,
}

struct LiveShared {
    stop: AtomicBool,
    paused: AtomicBool,
    fps_bits: AtomicU32,
    stats: Mutex<TvLiveStats>,
}

/// Background screencap loop (default ~2 fps, bounded by how fast the TV can
/// encode a PNG). Only delivers a frame when the image changed. On errors
/// (TV asleep, network gone) it backs off exponentially up to 10 s.
pub struct TvLive {
    shared: Arc<LiveShared>,
    handle: Option<JoinHandle<()>>,
}

impl TvLive {
    /// Start the loop on its own thread. `on_frame` runs on that thread; keep it short.
    pub fn start(tv: Tv, max_width: u32, fps: f32, on_frame: impl Fn(TvFrame) + Send + 'static) -> anyhow::Result<TvLive> {
        let shared = Arc::new(LiveShared {
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            fps_bits: AtomicU32::new(clamp_fps(fps).to_bits()),
            stats: Mutex::new(TvLiveStats::default()),
        });
        let sh = shared.clone();
        let handle = std::thread::Builder::new().name("tv-live".into()).spawn(move || live_loop(tv, max_width.max(16), sh, on_frame))?;
        Ok(TvLive { shared, handle: Some(handle) })
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
    }

    /// Target rate (0.1..=10 fps); the TV usually caps it lower.
    pub fn set_fps(&self, fps: f32) {
        self.shared.fps_bits.store(clamp_fps(fps).to_bits(), Ordering::Relaxed);
    }

    pub fn stats(&self) -> TvLiveStats {
        self.shared.stats.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Stop and join. An in-flight screencap is cancelled (its adb process is killed),
    /// so this returns within ~50 ms.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for TvLive {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn clamp_fps(f: f32) -> f32 {
    if f.is_finite() {
        f.clamp(0.1, 10.0)
    } else {
        2.0
    }
}

fn live_loop(tv: Tv, max_width: u32, sh: Arc<LiveShared>, on_frame: impl Fn(TvFrame)) {
    let mut seq = 0;
    let mut last_hash = None;
    let mut fails = 0u32;
    let wait = |until: Instant| {
        while Instant::now() < until && !sh.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    while !sh.stop.load(Ordering::Relaxed) {
        if sh.paused.load(Ordering::Relaxed) {
            last_hash = None;
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        let t0 = Instant::now();
        let interval = Duration::from_secs_f32(1.0 / f32::from_bits(sh.fps_bits.load(Ordering::Relaxed)));
        match tv.screencap_cancellable(max_width, Some(&sh.stop)) {
            Ok((w, h, rgba)) => {
                fails = 0;
                let ms = t0.elapsed().as_millis() as u32;
                let hsh = quick_hash(&rgba);
                let changed = last_hash != Some(hsh);
                if let Ok(mut s) = sh.stats.lock() {
                    s.avg_capture_ms = if s.avg_capture_ms == 0.0 { ms as f32 } else { s.avg_capture_ms * 0.8 + ms as f32 * 0.2 };
                    if changed {
                        s.frames_sent += 1
                    } else {
                        s.frames_unchanged += 1
                    }
                }
                if changed {
                    last_hash = Some(hsh);
                    seq += 1;
                    let f = TvFrame { serial: tv.serial.clone(), width: w, height: h, rgba, seq, capture_ms: ms };
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_frame(f)));
                }
                wait(t0 + interval);
            }
            Err(e) => {
                if sh.stop.load(Ordering::Relaxed) {
                    break;
                }
                fails += 1;
                if let Ok(mut s) = sh.stats.lock() {
                    s.errors += 1;
                    s.last_error = Some(e.to_string());
                }
                let backoff = Duration::from_millis((500u64 << fails.min(5)).min(10_000));
                wait(Instant::now() + backoff);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Process runner with hard timeout
// ---------------------------------------------------------------------------

struct RunOut {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
}

impl RunOut {
    fn text(&self) -> String {
        format!("{}\n{}", String::from_utf8_lossy(&self.stdout), String::from_utf8_lossy(&self.stderr))
    }
}

fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Start the adb server once per process, with null stdio so the daemon never
/// inherits (and holds open) our pipes.
fn ensure_server(adb: &Path) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.load(Ordering::Relaxed) {
        return;
    }
    let mut cmd = Command::new(adb);
    cmd.arg("start-server").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    no_window(&mut cmd);
    if let Ok(mut child) = cmd.spawn() {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match child.try_wait() {
                Ok(Some(st)) => {
                    STARTED.store(st.success(), Ordering::Relaxed);
                    break;
                }
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
    }
}

fn spawn_reader(mut r: impl Read + Send + 'static, buf: Arc<Mutex<Vec<u8>>>) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("adb-pipe".into())
        .spawn(move || {
            let mut chunk = [0u8; 64 * 1024];
            while let Ok(n) = r.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                if let Ok(mut b) = buf.lock() {
                    b.extend_from_slice(&chunk[..n]);
                }
            }
        })
        .ok()
}

/// Run adb with a hard timeout. `cancel` (if given) aborts early (child killed).
fn run(adb: &Path, args: &[&str], timeout: Duration, cancel: Option<&AtomicBool>) -> std::io::Result<RunOut> {
    let mut cmd = Command::new(adb);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    no_window(&mut cmd);
    let mut child = cmd.spawn()?;
    let out = Arc::new(Mutex::new(Vec::new()));
    let err = Arc::new(Mutex::new(Vec::new()));
    let readers: Vec<JoinHandle<()>> =
        [child.stdout.take().and_then(|s| spawn_reader(s, out.clone())), child.stderr.take().and_then(|s| spawn_reader(s, err.clone()))]
            .into_iter()
            .flatten()
            .collect();

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let code = loop {
        match child.try_wait()? {
            Some(st) => break st.code(),
            None => {
                if Instant::now() >= deadline || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    };
    // Pipes close when the process exits, unless a grandchild inherited them:
    // give readers a short grace period, then take whatever arrived.
    let grace = Instant::now() + Duration::from_millis(300);
    while readers.iter().any(|r| !r.is_finished()) && Instant::now() < grace {
        std::thread::sleep(Duration::from_millis(2));
    }
    for r in readers {
        if r.is_finished() {
            let _ = r.join();
        }
    }
    let take = |b: &Arc<Mutex<Vec<u8>>>| b.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default();
    Ok(RunOut { code, stdout: take(&out), stderr: take(&err), timed_out })
}

// ---------------------------------------------------------------------------
// Parsing helpers (pure, unit-tested)
// ---------------------------------------------------------------------------

const SPLIT: &str = "__TWINHAUS_SPLIT__";
const INFO_SCRIPT: &str = "getprop; echo __TWINHAUS_SPLIT__; \
dumpsys power | grep -E 'mWakefulness=|Display Power: state='; echo __TWINHAUS_SPLIT__; \
dumpsys activity activities | grep -E 'ResumedActivity'; echo __TWINHAUS_SPLIT__; \
dumpsys window | grep -E 'mCurrentFocus|mFocusedApp'; echo __TWINHAUS_SPLIT__; \
wm size";

/// `192.168.1.5` -> `192.168.1.5:5555`; validates characters (no shell metacharacters).
pub fn normalize_serial(ip: &str) -> Option<String> {
    let ip = ip.trim();
    if ip.is_empty() || !ip.chars().all(|c| c.is_ascii_alphanumeric() || ".-:_".contains(c)) {
        return None;
    }
    Some(if ip.contains(':') { ip.to_string() } else { format!("{ip}:5555") })
}

/// Classify the output of `adb connect`.
pub fn classify_connect(text: &str) -> AdbState {
    let t = text.to_ascii_lowercase();
    if t.contains("failed to authenticate") || t.contains("unauthorized") {
        AdbState::Unauthorized
    } else if t.contains("refused") || t.contains("(10061)") {
        AdbState::Refused
    } else if t.contains("(10060)") || t.contains("timed out") || t.contains("failed to respond") || t.contains("no route") {
        AdbState::Disconnected
    } else if t.contains("connected to") {
        AdbState::Connected
    } else if t.contains("offline") {
        AdbState::Offline
    } else {
        AdbState::Disconnected
    }
}

/// Parse `adb devices` into `(serial, state-word)` pairs.
pub fn parse_devices(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('*') && !l.starts_with("List of devices"))
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.to_string(), it.next()?.to_string()))
        })
        .collect()
}

/// Map an `adb devices` state word to [`AdbState`].
pub fn device_word_state(word: &str) -> AdbState {
    match word {
        "device" => AdbState::Connected,
        "unauthorized" | "authorizing" => AdbState::Unauthorized,
        // "offline", "connecting", "no permissions", "recovery", ...
        _ => AdbState::Offline,
    }
}

/// Parse `getprop` (`[key]: [value]` per line).
pub fn parse_getprop(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            let (k, v) = l.split_once("]: [")?;
            Some((k.strip_prefix('[')?.to_string(), v.strip_suffix(']')?.to_string()))
        })
        .collect()
}

/// Screen on/off from `dumpsys power` (wakefulness, else display power state).
pub fn parse_screen_on(text: &str) -> Option<bool> {
    for l in text.lines() {
        if let Some(v) = l.trim().strip_prefix("mWakefulness=") {
            return match v.trim() {
                "Awake" | "Dreaming" => Some(true),
                "Asleep" | "Dozing" => Some(false),
                _ => None,
            };
        }
    }
    for l in text.lines() {
        if let Some(i) = l.find("Display Power: state=") {
            let v = &l[i + "Display Power: state=".len()..];
            return Some(v.trim().starts_with("ON"));
        }
    }
    None
}

/// Foreground package from `dumpsys activity activities` / `dumpsys window` lines
/// (`topResumedActivity=ActivityRecord{1a2b u0 com.pkg/.Main t42}`,
/// `mCurrentFocus=Window{3c4d u0 com.pkg/com.pkg.Main}`).
pub fn parse_foreground(text: &str) -> Option<String> {
    let prio = ["topResumedActivity", "mResumedActivity", "ResumedActivity", "mCurrentFocus", "mFocusedApp"];
    for key in prio {
        for l in text.lines().filter(|l| l.contains(key)) {
            let comp = l.split(|c: char| c.is_whitespace() || c == '{' || c == '}').find(|tok| tok.contains('/') && !tok.starts_with('/'));
            if let Some(pkg) = comp.and_then(|c| c.split('/').next()).filter(|p| is_package_name(p) && p.contains('.')) {
                return Some(pkg.to_string());
            }
        }
    }
    None
}

/// `wm size` -> override size if present, else physical.
pub fn parse_wm_size(text: &str) -> Option<(u32, u32)> {
    let grab = |prefix: &str| {
        text.lines().find_map(|l| {
            let v = l.trim().strip_prefix(prefix)?;
            let (w, h) = v.trim().split_once('x')?;
            Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
        })
    };
    grab("Override size:").or_else(|| grab("Physical size:"))
}

/// Package names from `cmd package query-activities --brief` output (`com.pkg/.Main` lines), deduped.
pub fn parse_query_activities(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in text.lines() {
        let l = l.trim();
        if l.contains(' ') {
            continue;
        }
        if let Some((pkg, cls)) = l.split_once('/') {
            if is_package_name(pkg) && pkg.contains('.') && !cls.is_empty() && !out.iter().any(|p| p == pkg) {
                out.push(pkg.to_string());
            }
        }
    }
    out
}

fn last_component(text: &str) -> Option<String> {
    text.lines().rev().map(str::trim).find(|l| !l.contains(' ') && l.contains('/')).map(str::to_string)
}

fn is_package_name(p: &str) -> bool {
    !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

/// Friendly names for common Android TV / Google TV packages.
pub fn known_app_label(pkg: &str) -> Option<&'static str> {
    Some(match pkg {
        "com.google.android.youtube.tv" => "YouTube",
        "com.google.android.youtube.tvmusic" => "YouTube Music",
        "com.google.android.youtube.tvkids" => "YouTube Kids",
        "com.google.android.apps.youtube.unplugged" => "YouTube TV",
        "com.netflix.ninja" => "Netflix",
        "com.amazon.amazonvideo.livingroom" => "Prime Video",
        "com.disney.disneyplus" => "Disney+",
        "com.wbd.stream" | "com.hbo.hbonow" => "Max",
        "com.apple.atve.androidtv.appletv" => "Apple TV",
        "com.spotify.tv.android" => "Spotify",
        "com.plexapp.android" => "Plex",
        "org.xbmc.kodi" => "Kodi",
        "tv.twitch.android.app" => "Twitch",
        "com.valvesoftware.steamlink" => "Steam Link",
        "com.crunchyroll.crunchyroid" => "Crunchyroll",
        "com.dazn" => "DAZN",
        "com.google.android.apps.tv.launcherx" => "Google TV Home",
        "com.google.android.tvlauncher" | "com.google.android.leanbacklauncher" => "Android TV Home",
        "com.google.android.videos" => "Google TV",
        "com.google.android.backdrop" => "Ambient Mode",
        "com.google.android.katniss" => "Google Assistant",
        "com.android.vending" => "Play Store",
        "com.google.android.play.games" => "Play Games",
        "com.android.tv.settings" => "Settings",
        "com.google.android.tv" | "com.android.tv" => "Live Channels",
        "com.sony.dtv.tvx" => "TV",
        "com.sony.dtv.sonyselect" => "Sony Select",
        "com.sony.dtv.bravialifehack" | "com.sony.dtv.bravia.core" => "BRAVIA",
        _ => return None,
    })
}

/// Decode `screencap -p` output (PNG) and downscale to `width <= max_width`.
pub fn decode_screencap(bytes: &[u8], max_width: u32) -> anyhow::Result<(u32, u32, Vec<u8>)> {
    const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let start = bytes.windows(8).take(4096).position(|w| w == PNG).ok_or_else(|| anyhow::anyhow!("screencap output is not a PNG"))?;
    let img = image::load_from_memory_with_format(&bytes[start..], image::ImageFormat::Png)?.to_rgba8();
    let (w, h) = img.dimensions();
    if w <= max_width {
        return Ok((w, h, img.into_raw()));
    }
    let nh = ((h as u64 * max_width as u64 + w as u64 / 2) / w as u64).max(1) as u32;
    let small = image::imageops::thumbnail(&img, max_width, nh);
    Ok((max_width, nh, small.into_raw()))
}

fn quick_hash(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for c in b.chunks(8) {
        let mut a = [0u8; 8];
        a[..c.len()].copy_from_slice(c);
        h = (h ^ u64::from_le_bytes(a)).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(29);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_classification() {
        use AdbState::*;
        let cases = [
            ("connected to 192.168.1.50:5555\n", Connected),
            ("already connected to 192.168.1.50:5555", Connected),
            ("failed to connect to '192.168.1.50:5555': Connection refused", Refused),
            (
                "cannot connect to 192.168.1.50:5555: No connection could be made because the target machine actively refused it. (10061)",
                Refused,
            ),
            ("failed to authenticate to 192.168.1.50:5555", Unauthorized),
            (
                "cannot connect to 192.168.1.50:5555: A connection attempt failed because the connected party did not properly respond after a period of time, or established connection failed because connected host has failed to respond. (10060)",
                Disconnected,
            ),
            ("failed to connect to '192.168.1.50:5555': Operation timed out", Disconnected),
            ("failed to resolve host: 'tv.local': No such host is known. (11001)", Disconnected),
            ("", Disconnected),
        ];
        for (text, want) in cases {
            assert_eq!(classify_connect(text), want, "{text}");
        }
    }

    #[test]
    fn devices_list() {
        let text = "* daemon not running; starting now at tcp:5037\n* daemon started successfully\nList of devices attached\nR5CT1234ABC\tdevice\n192.168.1.50:5555\tunauthorized\nemulator-5554\toffline\n\n";
        let d = parse_devices(text);
        assert_eq!(d.len(), 3);
        assert_eq!(d[1], ("192.168.1.50:5555".to_string(), "unauthorized".to_string()));
        assert_eq!(device_word_state(&d[0].1), AdbState::Connected);
        assert_eq!(device_word_state(&d[1].1), AdbState::Unauthorized);
        assert_eq!(device_word_state(&d[2].1), AdbState::Offline);
        assert!(parse_devices("List of devices attached\n\n").is_empty());
    }

    #[test]
    fn getprop_parsing() {
        let text = "[ro.build.version.release]: [12]\n[ro.product.manufacturer]: [Sony]\n[ro.product.model]: [BRAVIA 4K VH21]\n[ro.empty]: []\ngarbage line\n";
        let p = parse_getprop(text);
        assert_eq!(p.get("ro.product.model").map(String::as_str), Some("BRAVIA 4K VH21"));
        assert_eq!(p.get("ro.build.version.release").map(String::as_str), Some("12"));
        assert_eq!(p.get("ro.empty").map(String::as_str), Some(""));
        assert_eq!(p.len(), 4);
    }

    #[test]
    fn power_parsing() {
        assert_eq!(parse_screen_on("  mWakefulness=Awake\n  mWakefulnessChanging=false\nDisplay Power: state=ON\n"), Some(true));
        assert_eq!(parse_screen_on("  mWakefulness=Asleep\nDisplay Power: state=OFF"), Some(false));
        assert_eq!(parse_screen_on("  mWakefulness=Dreaming"), Some(true));
        assert_eq!(parse_screen_on("Display Power: state=OFF\n"), Some(false));
        assert_eq!(parse_screen_on(""), None);
    }

    #[test]
    fn foreground_parsing() {
        let act12 = "    topResumedActivity=ActivityRecord{8b3c0f2 u0 com.google.android.youtube.tv/com.google.android.apps.youtube.tv.activity.ShellActivity t1043}\n      ResumedActivity: ActivityRecord{8b3c0f2 u0 com.google.android.youtube.tv/com.google.android.apps.youtube.tv.activity.ShellActivity t1043}\n";
        assert_eq!(parse_foreground(act12).as_deref(), Some("com.google.android.youtube.tv"));
        let act9 = "    mResumedActivity: ActivityRecord{2f1e3a1 u0 com.netflix.ninja/.MainActivity t88}\n";
        assert_eq!(parse_foreground(act9).as_deref(), Some("com.netflix.ninja"));
        let win = "  mCurrentFocus=Window{5d7e9b0 u0 com.google.android.apps.tv.launcherx/com.google.android.apps.tv.launcherx.home.HomeActivity}\n  mFocusedApp=ActivityRecord{c1 u0 com.google.android.apps.tv.launcherx/.home.HomeActivity t2}";
        assert_eq!(parse_foreground(win).as_deref(), Some("com.google.android.apps.tv.launcherx"));
        assert_eq!(parse_foreground("  mCurrentFocus=Window{abc u0 NotificationShade}\n  mCurrentFocus=null"), None);
        assert_eq!(parse_foreground(""), None);
    }

    #[test]
    fn wm_size_parsing() {
        assert_eq!(parse_wm_size("Physical size: 3840x2160\n"), Some((3840, 2160)));
        assert_eq!(parse_wm_size("Physical size: 3840x2160\nOverride size: 1920x1080\n"), Some((1920, 1080)));
        assert_eq!(parse_wm_size("error"), None);
    }

    #[test]
    fn query_activities_parsing() {
        let text = "priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false\ncom.netflix.ninja/.MainActivity\npriority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false\ncom.google.android.youtube.tv/com.google.android.apps.youtube.tv.activity.ShellActivity\ncom.netflix.ninja/.OtherActivity\n";
        assert_eq!(parse_query_activities(text), vec!["com.netflix.ninja", "com.google.android.youtube.tv"]);
        assert_eq!(last_component(text).as_deref(), Some("com.netflix.ninja/.OtherActivity"));
        assert!(parse_query_activities("No activity found").is_empty());
    }

    #[test]
    fn serial_and_package_validation() {
        assert_eq!(normalize_serial("192.168.1.50").as_deref(), Some("192.168.1.50:5555"));
        assert_eq!(normalize_serial("192.168.1.50:5555").as_deref(), Some("192.168.1.50:5555"));
        assert_eq!(normalize_serial("1.2.3.4; reboot"), None);
        assert!(is_package_name("com.netflix.ninja"));
        assert!(!is_package_name("com.x; reboot"));
        assert_eq!(TvKey::Mute.keycode(), "KEYCODE_VOLUME_MUTE");
        assert_eq!(known_app_label("com.netflix.ninja"), Some("Netflix"));
    }

    #[test]
    fn screencap_decode_and_downscale() {
        let img = image::RgbaImage::from_pixel(1920, 1080, image::Rgba([10, 20, 30, 255]));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let (w, h, rgba) = decode_screencap(&png, 640).unwrap();
        assert_eq!((w, h), (640, 360));
        assert_eq!(rgba.len(), 640 * 360 * 4);
        assert_eq!(&rgba[..4], &[10, 20, 30, 255]);
        assert!(decode_screencap(b"error: device unauthorized", 640).is_err());
    }
}
