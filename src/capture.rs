//! Live, low-overhead thumbnails of every monitor.
//!
//! # Design
//! * One **supervisor** thread re-enumerates outputs every 2 s (cheap: one
//!   DXGI factory + one `QueryDisplayConfig`) and keeps exactly one **worker**
//!   thread per desktop source (`\\.\DISPLAYn`). Hot-plug, unplug, moving a
//!   monitor, or a worker dying all converge within ~2 s; a failing worker is
//!   restarted with a 1 s backoff.
//! * **DXGI Desktop Duplication** (default): each worker creates its own
//!   D3D11 device on the adapter that owns its output (works with multiple
//!   GPUs / hybrid laptops), duplicates the output, and only wakes up when
//!   DWM reports a new desktop image (`LastPresentTime != 0`; pointer-only
//!   updates are ignored). Frames are downscaled **on the GPU** with a
//!   gamma-correct box filter (point samples over each output pixel's
//!   footprint, averaged in linear light) in a pixel shader that also applies the output
//!   rotation, so only the small thumbnail (e.g. 640x360x4 = 0.9 MB) is read
//!   back. `DXGI_ERROR_ACCESS_LOST` (mode change, rotation, fullscreen-exclusive
//!   app, desktop switch) recreates the duplication; secure desktop / UAC /
//!   lock screen (`E_ACCESSDENIED`) is retried every 500 ms.
//! * **GDI fallback**: if DXGI has no output for a monitor, or duplication is
//!   `DXGI_ERROR_UNSUPPORTED`, or [`Backend::ForceGdi`] is requested, the
//!   worker `StretchBlt`s (HALFTONE) the monitor rectangle into a
//!   thumbnail-sized DIB each tick and only emits when the pixels changed.
//! * Rate limiting: a frame is delivered at most every `1/fps` seconds per
//!   monitor, and only when the content changed (an additional cheap hash
//!   check drops presents that produced identical thumbnails). A static
//!   desktop therefore costs ~nothing: the worker blocks in
//!   `AcquireNextFrame(50 ms)`.
//!
//! The mouse cursor is not included (neither duplication nor BitBlt draws it).
//! DRM-protected windows (Netflix in Edge, etc.) come out black; see
//! [`MonitorStats::protected_content`]. On HDR monitors Windows converts the
//! desktop to 8-bit sRGB for us (HDR highlights clip).
//!
//! # Threading contract
//! `on_frame` is invoked on capture worker threads, serialized by a mutex
//! (never concurrently). Keep it short: hand the frame to the UI thread (a
//! channel, or swap into an `Arc<Mutex<Option<Frame>>>` per monitor) and
//! return. Do not call [`CaptureHub::stop`] from inside the callback.

use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

/// Capture parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptureOptions {
    /// Frames are downscaled (aspect preserved) so `width <= max_width` (as displayed). Min 16.
    pub max_width: u32,
    /// Upper bound on frames per second, per monitor. Clamped to 0.1..=60.
    pub fps: f32,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        CaptureOptions { max_width: 640, fps: 6.0 }
    }
}

/// One downscaled monitor image.
#[derive(Clone, Debug)]
pub struct Frame {
    /// [`crate::displays::MonitorInfo::id`] of the monitor (falls back to the GDI name `\\.\DISPLAYn`).
    pub monitor_id: String,
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 (`width * height * 4` bytes), sRGB, upright as displayed, alpha = 255.
    pub rgba: Vec<u8>,
    /// Per-monitor sequence number, starting at 1 for each worker start. Gaps never happen;
    /// a reset to 1 means the worker was restarted (mode change, hot-plug...).
    pub seq: u64,
}

/// Capture backend preference (see [`CaptureHub::start_with`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backend {
    /// DXGI Desktop Duplication, GDI where duplication is unavailable.
    #[default]
    Auto,
    /// GDI `StretchBlt` for every monitor (diagnostics / benchmarking).
    ForceGdi,
}

/// Extra knobs not needed in normal use.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AdvancedOptions {
    pub backend: Backend,
    /// Benchmark only: process and deliver a frame on *every* tick even when the
    /// screen did not change (DXGI re-processes its last desktop image). Gives the
    /// worst-case cost of the pipeline at the configured fps.
    pub benchmark_every_tick: bool,
}

/// Per-monitor diagnostics, see [`CaptureHub::stats`].
#[derive(Clone, Debug, Default, Serialize)]
pub struct MonitorStats {
    pub monitor_id: String,
    /// `\\.\DISPLAYn`
    pub gdi_name: String,
    /// "dxgi" or "gdi".
    pub backend: &'static str,
    pub width: u32,
    pub height: u32,
    pub frames_sent: u64,
    /// Presents/ticks that produced a thumbnail identical to the previous one (not sent).
    pub frames_unchanged: u64,
    pub worker_starts: u32,
    /// Exponential moving average of capture+downscale+readback time, ms.
    pub avg_process_ms: f32,
    /// DWM masked out DRM-protected content in the last frame (it shows black).
    pub protected_content: bool,
    pub last_error: Option<String>,
}

type Callback = Box<dyn Fn(Frame) + Send>;

struct Shared {
    stop: AtomicBool,
    paused: AtomicBool,
    fps_bits: AtomicU32,
    max_width: u32,
    adv: AdvancedOptions,
    on_frame: Mutex<Callback>,
    stats: Mutex<HashMap<String, MonitorStats>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn interval(&self) -> Duration {
        let fps = f32::from_bits(self.fps_bits.load(Ordering::Relaxed));
        Duration::from_secs_f32(1.0 / fps)
    }
    fn emit(&self, f: Frame) {
        let cb = lock(&self.on_frame);
        // A panicking callback must not take the capture thread down with it.
        let _ = catch_unwind(AssertUnwindSafe(|| (*cb)(f)));
    }
    fn stat<R>(&self, gdi: &str, f: impl FnOnce(&mut MonitorStats) -> R) -> R {
        let mut s = lock(&self.stats);
        f(s.entry(gdi.to_string()).or_default())
    }
}

/// Owns the capture threads. Dropping it (or [`CaptureHub::stop`]) stops and joins them.
pub struct CaptureHub {
    shared: Arc<Shared>,
    supervisor: Option<JoinHandle<()>>,
}

impl CaptureHub {
    /// Start capturing all monitors in the background. Returns once the
    /// supervisor thread is running; the first frames arrive within ~100 ms.
    pub fn start(opts: CaptureOptions, on_frame: impl Fn(Frame) + Send + 'static) -> anyhow::Result<Self> {
        Self::start_with(opts, AdvancedOptions::default(), on_frame)
    }

    /// [`CaptureHub::start`] with a backend preference / benchmark switch.
    pub fn start_with(opts: CaptureOptions, adv: AdvancedOptions, on_frame: impl Fn(Frame) + Send + 'static) -> anyhow::Result<Self> {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            fps_bits: AtomicU32::new(clamp_fps(opts.fps).to_bits()),
            max_width: opts.max_width.max(16),
            adv,
            on_frame: Mutex::new(Box::new(on_frame)),
            stats: Mutex::new(HashMap::new()),
        });
        let s2 = shared.clone();
        let supervisor = std::thread::Builder::new().name("capture-supervisor".into()).spawn(move || supervisor(s2))?;
        Ok(CaptureHub { shared, supervisor: Some(supervisor) })
    }

    /// Pause/resume. While paused the duplications are released (zero DWM cost)
    /// and no frames are delivered; resuming re-delivers every monitor once.
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
    }

    /// Change the per-monitor frame-rate cap (0.1..=60), effective immediately.
    pub fn set_fps(&self, fps: f32) {
        self.shared.fps_bits.store(clamp_fps(fps).to_bits(), Ordering::Relaxed);
    }

    /// Snapshot of per-monitor diagnostics (backend, counters, errors).
    pub fn stats(&self) -> Vec<MonitorStats> {
        let mut v: Vec<MonitorStats> = lock(&self.shared.stats).values().cloned().collect();
        v.sort_by(|a, b| a.gdi_name.cmp(&b.gdi_name));
        v
    }

    /// Stop and join all capture threads (typically < 100 ms).
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.supervisor.take() {
            let _ = h.join();
        }
    }
}

impl Drop for CaptureHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn clamp_fps(fps: f32) -> f32 {
    if fps.is_finite() {
        fps.clamp(0.1, 60.0)
    } else {
        6.0
    }
}

/// Output size for a `w x h` (as displayed) source with a width cap.
pub fn fit_width(w: u32, h: u32, max_width: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (1, 1);
    }
    if w <= max_width {
        return (w, h);
    }
    let oh = ((h as u64 * max_width as u64 + w as u64 / 2) / w as u64).max(1) as u32;
    (max_width, oh)
}

/// Cheap 64-bit content hash for change detection (not cryptographic).
fn hash_bytes(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let (words, rest) = b.as_chunks::<8>();
    for c in words {
        let v = u64::from_le_bytes(*c);
        h = (h ^ v).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(29);
    }
    for &x in rest {
        h = (h ^ x as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Sleep until `deadline` in short slices; returns `false` if asked to stop/pause meanwhile.
fn sleep_until(shared: &Shared, wstop: &AtomicBool, deadline: Instant) -> bool {
    loop {
        if shared.stop.load(Ordering::Relaxed) || wstop.load(Ordering::Relaxed) || shared.paused.load(Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(20)));
    }
}

fn stopping(shared: &Shared, wstop: &AtomicBool) -> bool {
    shared.stop.load(Ordering::Relaxed) || wstop.load(Ordering::Relaxed)
}

/// Advance a pacing deadline by one interval without accumulating debt.
fn next_deadline(prev: Instant, interval: Duration) -> Instant {
    let now = Instant::now();
    let n = prev + interval;
    if n < now {
        now
    } else {
        n
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Dxgi,
    Gdi { x: i32, y: i32, w: u32, h: u32 },
}

#[derive(Clone, Debug, PartialEq)]
struct TargetCfg {
    gdi: String,
    monitor_id: String,
    kind: Kind,
}

enum WorkerExit {
    Stopped,
    /// Duplication not possible for this output: switch it to GDI.
    Unsupported(String),
    Error(String),
}

struct Slot {
    cfg: TargetCfg,
    stop: Arc<AtomicBool>,
    handle: JoinHandle<WorkerExit>,
}

fn supervisor(shared: Arc<Shared>) {
    let mut slots: HashMap<String, Slot> = HashMap::new();
    let mut gdi_forced: HashSet<String> = HashSet::new();
    let mut not_before: HashMap<String, Instant> = HashMap::new();
    let mut next_scan = Instant::now();

    while !shared.stop.load(Ordering::Relaxed) {
        // Reap finished workers.
        let done: Vec<String> = slots.iter().filter(|(_, s)| s.handle.is_finished()).map(|(k, _)| k.clone()).collect();
        for k in done {
            if let Some(slot) = slots.remove(&k) {
                let exit = slot.handle.join().unwrap_or_else(|_| WorkerExit::Error("worker panicked".into()));
                match exit {
                    WorkerExit::Stopped => {}
                    WorkerExit::Unsupported(e) => {
                        shared.stat(&k, |s| s.last_error = Some(format!("dxgi unsupported, using gdi: {e}")));
                        gdi_forced.insert(k);
                    }
                    WorkerExit::Error(e) => {
                        shared.stat(&k, |s| s.last_error = Some(e));
                        not_before.insert(k, Instant::now() + Duration::from_secs(1));
                    }
                }
                next_scan = Instant::now();
            }
        }

        let now = Instant::now();
        if now >= next_scan {
            next_scan = now + Duration::from_secs(2);
            let targets = enumerate_targets(&shared.adv, &gdi_forced);
            let keys: HashSet<&String> = targets.iter().map(|t| &t.gdi).collect();
            // Stop workers whose monitor vanished or changed configuration.
            let stale: Vec<String> = slots
                .iter()
                .filter(|(k, s)| !keys.contains(k) || targets.iter().any(|t| &t.gdi == *k && t != &s.cfg))
                .map(|(k, _)| k.clone())
                .collect();
            for k in stale {
                if let Some(slot) = slots.remove(&k) {
                    slot.stop.store(true, Ordering::Relaxed);
                    let _ = slot.handle.join();
                }
            }
            lock(&shared.stats).retain(|k, _| keys.contains(k));
            for t in targets {
                if slots.contains_key(&t.gdi) || not_before.get(&t.gdi).is_some_and(|&nb| nb > now) {
                    continue;
                }
                let wstop = Arc::new(AtomicBool::new(false));
                let (sh, ws, cfg) = (shared.clone(), wstop.clone(), t.clone());
                let spawned = std::thread::Builder::new().name(format!("capture {}", t.gdi)).spawn(move || run_worker(&sh, &cfg, &ws));
                match spawned {
                    Ok(handle) => {
                        shared.stat(&t.gdi, |s| {
                            s.monitor_id = t.monitor_id.clone();
                            s.gdi_name = t.gdi.clone();
                            s.backend = if t.kind == Kind::Dxgi { "dxgi" } else { "gdi" };
                            s.worker_starts += 1;
                        });
                        slots.insert(t.gdi.clone(), Slot { cfg: t, stop: wstop, handle });
                    }
                    Err(e) => {
                        shared.stat(&t.gdi, |s| s.last_error = Some(format!("spawn failed: {e}")));
                        not_before.insert(t.gdi.clone(), now + Duration::from_secs(1));
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    for s in slots.values() {
        s.stop.store(true, Ordering::Relaxed);
    }
    for (_, s) in slots.drain() {
        let _ = s.handle.join();
    }
}

fn enumerate_targets(adv: &AdvancedOptions, gdi_forced: &HashSet<String>) -> Vec<TargetCfg> {
    let dxgi = if adv.backend == Backend::ForceGdi { HashSet::new() } else { win::dxgi_output_names() };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (m, gdi) in crate::displays::monitors_with_gdi_names() {
        if gdi.is_empty() || !seen.insert(gdi.clone()) {
            continue; // clone mode: one source shown on several monitors -> capture once
        }
        let kind = if dxgi.contains(&gdi) && !gdi_forced.contains(&gdi) {
            Kind::Dxgi
        } else {
            Kind::Gdi { x: m.x, y: m.y, w: m.width_px, h: m.height_px }
        };
        out.push(TargetCfg { gdi, monitor_id: m.id, kind });
    }
    out
}

fn run_worker(shared: &Shared, cfg: &TargetCfg, wstop: &AtomicBool) -> WorkerExit {
    win::lower_thread_priority();
    let _dpi = crate::displays::DpiGuard::per_monitor_v2();
    match cfg.kind {
        Kind::Dxgi => win::dxgi_worker(shared, cfg, wstop),
        Kind::Gdi { x, y, w, h } => win::gdi_worker(shared, cfg, wstop, (x, y, w, h)),
    }
}

/// CPU reference of the shader's coordinate mapping: for a displayed-space
/// normalized coordinate, return the source (unrotated desktop texture)
/// coordinate. `rotation_deg` is DXGI's: the desktop image must be rotated
/// clockwise by this much to appear as displayed.
pub fn displayed_to_source(x: f32, y: f32, rotation_deg: u32) -> (f32, f32) {
    match rotation_deg {
        90 => (y, 1.0 - x),
        180 => (1.0 - x, 1.0 - y),
        270 => (1.0 - y, x),
        _ => (x, y),
    }
}

mod win {
    use super::*;
    use windows::core::{Interface, PCSTR};
    use windows::Win32::Foundation::E_ACCESSDENIED;
    use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
    use windows::Win32::Graphics::Direct3D::{
        ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};

    pub(super) fn lower_thread_priority() {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }

    fn wstr(buf: &[u16]) -> String {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }

    /// GDI names of all DXGI outputs attached to the desktop, across all adapters.
    pub(super) fn dxgi_output_names() -> HashSet<String> {
        let mut out = HashSet::new();
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return out };
        for a in 0.. {
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(a) }) else { break };
            for o in 0.. {
                let Ok(output) = (unsafe { adapter.EnumOutputs(o) }) else { break };
                if let Ok(d) = unsafe { output.GetDesc() } {
                    if d.AttachedToDesktop.as_bool() {
                        out.insert(wstr(&d.DeviceName));
                    }
                }
            }
        }
        out
    }

    fn find_output(gdi: &str) -> Option<(IDXGIAdapter1, IDXGIOutput)> {
        let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok()?;
        for a in 0.. {
            let adapter = unsafe { factory.EnumAdapters1(a) }.ok()?;
            for o in 0.. {
                let Ok(output) = (unsafe { adapter.EnumOutputs(o) }) else { break };
                if let Ok(d) = unsafe { output.GetDesc() } {
                    if d.AttachedToDesktop.as_bool() && wstr(&d.DeviceName).eq_ignore_ascii_case(gdi) {
                        return Some((adapter, output));
                    }
                }
            }
        }
        None
    }

    const HLSL: &str = r#"
cbuffer P : register(b0) {
    float2 srcSize;     // source texture size, texels
    float2 footprint;   // source texels covered by one output pixel (x, y in source space)
    uint rotation;      // 0,1,2,3 = 0/90/180/270 deg clockwise (DXGI_MODE_ROTATION - 1)
    uint nx;
    uint ny;
    uint linearIn;      // 1 = source is scRGB linear (FP16), 0 = sRGB-encoded 8-bit
};
Texture2D<float4> src : register(t0);
struct VSOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
VSOut vs_main(uint id : SV_VertexID) {
    VSOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
    o.uv = uv;
    return o;
}
float2 toSrc(float2 o) {
    if (rotation == 1) return float2(o.y, 1 - o.x);
    if (rotation == 2) return float2(1 - o.x, 1 - o.y);
    if (rotation == 3) return float2(1 - o.y, o.x);
    return o;
}
float4 ps_main(VSOut i) : SV_Target {
    // Exact box filter: nx*ny point samples spread evenly over this output
    // pixel's footprint, averaged in linear light (gamma-correct).
    float2 lo = toSrc(i.uv) * srcSize - footprint * 0.5;
    float2 stp = footprint / float2(nx, ny);
    int2 maxT = int2(srcSize) - 1;
    float3 acc = 0;
    [loop] for (uint y = 0; y < ny; y++) {
        [loop] for (uint x = 0; x < nx; x++) {
            int2 t = clamp(int2(floor(lo + (float2(x, y) + 0.5) * stp)), int2(0, 0), maxT);
            float3 s = saturate(src.Load(int3(t, 0)).rgb);
            acc += linearIn ? s : pow(s, 2.2);
        }
    }
    acc /= (float)(nx * ny);
    return float4(pow(acc, 1.0 / 2.2), 1);
}
"#;

    fn compile(entry: &str, target: &str) -> Result<Vec<u8>, String> {
        let entry_c = format!("{entry}\0");
        let target_c = format!("{target}\0");
        let mut code: Option<ID3DBlob> = None;
        let mut errs: Option<ID3DBlob> = None;
        let r = unsafe {
            D3DCompile(
                HLSL.as_ptr() as *const _,
                HLSL.len(),
                PCSTR(c"downscale.hlsl".as_ptr() as *const u8),
                None,
                None,
                PCSTR(entry_c.as_ptr()),
                PCSTR(target_c.as_ptr()),
                D3DCOMPILE_OPTIMIZATION_LEVEL3,
                0,
                &mut code,
                Some(&mut errs),
            )
        };
        let blob_bytes =
            |b: &ID3DBlob| unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec() };
        match (r, code) {
            (Ok(()), Some(c)) => Ok(blob_bytes(&c)),
            (r, _) => Err(format!(
                "D3DCompile {entry}: {:?} {}",
                r.err(),
                errs.map(|e| String::from_utf8_lossy(&blob_bytes(&e)).into_owned()).unwrap_or_default()
            )),
        }
    }

    /// Shader bytecode is device independent: compile once per process.
    type Bytecode = (Vec<u8>, Vec<u8>);
    fn shaders() -> Result<&'static Bytecode, String> {
        static CELL: std::sync::OnceLock<Result<Bytecode, String>> = std::sync::OnceLock::new();
        CELL.get_or_init(|| Ok((compile("vs_main", "vs_4_0")?, compile("ps_main", "ps_4_0")?))).as_ref().map_err(|e| e.clone())
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Params {
        src_size: [f32; 2],
        footprint: [f32; 2],
        rotation: u32,
        nx: u32,
        ny: u32,
        linear_in: u32,
    }

    /// Thumbnail-sized render target + its CPU-readable staging copy.
    struct OutTargets {
        w: u32,
        h: u32,
        rt: ID3D11Texture2D,
        rtv: ID3D11RenderTargetView,
        staging: ID3D11Texture2D,
    }

    /// GPU downscaler bound to one D3D11 device.
    pub(crate) struct Gpu {
        pub(crate) device: ID3D11Device,
        ctx: ID3D11DeviceContext,
        vs: ID3D11VertexShader,
        ps: ID3D11PixelShader,
        cbuf: ID3D11Buffer,
        out: Option<OutTargets>,
        /// Copy of the desktop image when the acquired texture can't be bound as SRV (or for benchmarks).
        scratch: Option<ID3D11Texture2D>,
    }

    fn tex_desc(w: u32, h: u32, fmt: DXGI_FORMAT, usage: D3D11_USAGE, bind: u32, cpu: u32) -> D3D11_TEXTURE2D_DESC {
        D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: fmt,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage,
            BindFlags: bind,
            CPUAccessFlags: cpu,
            MiscFlags: 0,
        }
    }

    impl Gpu {
        /// `adapter = None` uses the default hardware adapter.
        pub(crate) fn new(adapter: Option<&IDXGIAdapter1>) -> windows::core::Result<Gpu> {
            let (vsb, psb) = shaders().map_err(|e| windows::core::Error::new(DXGI_ERROR_UNSUPPORTED, e))?;
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
            let mut device = None;
            let mut ctx = None;
            unsafe {
                let adapter: Option<IDXGIAdapter> = adapter.map(|a| a.cast()).transpose()?;
                let driver =
                    if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE };
                D3D11CreateDevice(
                    adapter.as_ref(),
                    driver,
                    windows::Win32::Foundation::HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut ctx),
                )?;
            }
            let device: ID3D11Device = device.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_UNSUPPORTED))?;
            let ctx = ctx.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_UNSUPPORTED))?;
            unsafe {
                let mut vs = None;
                device.CreateVertexShader(vsb, None, Some(&mut vs))?;
                let mut ps = None;
                device.CreatePixelShader(psb, None, Some(&mut ps))?;
                let bd = D3D11_BUFFER_DESC {
                    ByteWidth: 48,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                    StructureByteStride: 0,
                };
                let mut cbuf = None;
                device.CreateBuffer(&bd, None, Some(&mut cbuf))?;
                let missing = || windows::core::Error::from(DXGI_ERROR_UNSUPPORTED);
                Ok(Gpu {
                    device: device.clone(),
                    ctx,
                    vs: vs.ok_or_else(missing)?,
                    ps: ps.ok_or_else(missing)?,
                    cbuf: cbuf.ok_or_else(missing)?,
                    out: None,
                    scratch: None,
                })
            }
        }

        /// Keep a private copy of `src` in `self.scratch` (same size/format, SRV-bindable).
        pub(crate) fn copy_to_scratch(&mut self, src: &ID3D11Texture2D) -> windows::core::Result<()> {
            unsafe {
                let mut sd = D3D11_TEXTURE2D_DESC::default();
                src.GetDesc(&mut sd);
                let ok = self.scratch.as_ref().is_some_and(|t| {
                    let mut d = D3D11_TEXTURE2D_DESC::default();
                    t.GetDesc(&mut d);
                    d.Width == sd.Width && d.Height == sd.Height && d.Format == sd.Format
                });
                if !ok {
                    let d = tex_desc(sd.Width, sd.Height, sd.Format, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE.0 as u32, 0);
                    let mut t = None;
                    self.device.CreateTexture2D(&d, None, Some(&mut t))?;
                    self.scratch = t;
                }
                if let Some(t) = &self.scratch {
                    self.ctx.CopyResource(t, src);
                }
            }
            Ok(())
        }

        /// Downscale + rotate `src` (an unrotated desktop image) into upright RGBA8,
        /// `width <= max_width` as displayed. Blocks until the GPU finished (~1 ms).
        pub(crate) fn downscale(
            &mut self,
            src: Option<&ID3D11Texture2D>,
            rotation_deg: u32,
            max_width: u32,
        ) -> windows::core::Result<(u32, u32, Vec<u8>)> {
            unsafe {
                let src = match src {
                    Some(s) => {
                        let mut sd = D3D11_TEXTURE2D_DESC::default();
                        s.GetDesc(&mut sd);
                        if sd.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 == 0 {
                            self.copy_to_scratch(s)?;
                            self.scratch.clone()
                        } else {
                            Some(s.clone())
                        }
                    }
                    None => self.scratch.clone(),
                };
                let src = src.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_INVALID_CALL))?;
                let mut sd = D3D11_TEXTURE2D_DESC::default();
                src.GetDesc(&mut sd);
                let linear_in = match sd.Format {
                    DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8X8_UNORM => 0,
                    DXGI_FORMAT_R16G16B16A16_FLOAT => 1,
                    _ => return Err(windows::core::Error::new(DXGI_ERROR_UNSUPPORTED, format!("desktop format {:?}", sd.Format))),
                };
                let swap = rotation_deg == 90 || rotation_deg == 270;
                let (dw, dh) = if swap { (sd.Height, sd.Width) } else { (sd.Width, sd.Height) };
                let (ow, oh) = fit_width(dw, dh, max_width);

                if !self.out.as_ref().is_some_and(|o| o.w == ow && o.h == oh) {
                    let rd = tex_desc(ow, oh, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0);
                    let mut rt = None;
                    self.device.CreateTexture2D(&rd, None, Some(&mut rt))?;
                    let rt = rt.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_INVALID_CALL))?;
                    let mut rtv = None;
                    self.device.CreateRenderTargetView(&rt, None, Some(&mut rtv))?;
                    let rtv = rtv.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_INVALID_CALL))?;
                    let stg_d = tex_desc(ow, oh, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
                    let mut stg = None;
                    self.device.CreateTexture2D(&stg_d, None, Some(&mut stg))?;
                    let stg = stg.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_INVALID_CALL))?;
                    self.out = Some(OutTargets { w: ow, h: oh, rt, rtv, staging: stg });
                }
                let Some(OutTargets { rt, rtv, staging: stg, .. }) = self.out.as_ref() else {
                    return Err(windows::core::Error::from(DXGI_ERROR_INVALID_CALL));
                };

                let mut srv = None;
                self.device.CreateShaderResourceView(&src, None, Some(&mut srv))?;
                // Source texels per output pixel, measured in source axes.
                let (fx, fy) = if swap {
                    (sd.Width as f32 / oh as f32, sd.Height as f32 / ow as f32)
                } else {
                    (sd.Width as f32 / ow as f32, sd.Height as f32 / oh as f32)
                };
                let taps = |f: f32| (f.ceil() as u32).clamp(1, 12);
                let p = Params {
                    src_size: [sd.Width as f32, sd.Height as f32],
                    footprint: [fx, fy],
                    rotation: rotation_deg / 90 % 4,
                    nx: taps(fx),
                    ny: taps(fy),
                    linear_in,
                };
                self.ctx.UpdateSubresource(&self.cbuf, 0, None, &p as *const Params as *const _, 0, 0);
                self.ctx.IASetInputLayout(None);
                self.ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                self.ctx.VSSetShader(&self.vs, None);
                self.ctx.PSSetShader(&self.ps, None);
                self.ctx.PSSetShaderResources(0, Some(&[srv]));
                self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
                self.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: ow as f32,
                    Height: oh as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]));
                self.ctx.Draw(3, 0);
                // Unbind so we hold no reference to the desktop surface after ReleaseFrame.
                self.ctx.PSSetShaderResources(0, Some(&[None]));
                self.ctx.OMSetRenderTargets(None, None);
                self.ctx.CopyResource(stg, rt);

                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx.Map(stg, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
                let row = ow as usize * 4;
                let mut rgba = vec![0u8; row * oh as usize];
                for y in 0..oh as usize {
                    let s = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), row);
                    rgba[y * row..(y + 1) * row].copy_from_slice(s);
                }
                self.ctx.Unmap(stg, 0);
                Ok((ow, oh, rgba))
            }
        }

        /// Test hook: upload an RGBA8 image as a texture into `scratch`.
        pub(crate) fn upload_scratch(&mut self, w: u32, h: u32, rgba: &[u8]) -> windows::core::Result<()> {
            unsafe {
                let d = tex_desc(w, h, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE.0 as u32, 0);
                let init = D3D11_SUBRESOURCE_DATA { pSysMem: rgba.as_ptr() as *const _, SysMemPitch: w * 4, SysMemSlicePitch: 0 };
                let mut t = None;
                self.device.CreateTexture2D(&d, Some(&init), Some(&mut t))?;
                self.scratch = t;
            }
            Ok(())
        }
    }

    struct Dup {
        dup: IDXGIOutputDuplication,
        rotation_deg: u32,
    }

    fn create_dup(output: &IDXGIOutput, device: &ID3D11Device) -> windows::core::Result<Dup> {
        unsafe {
            // DuplicateOutput1 (Win10 1803+) lets Windows convert HDR/FP16 desktops to BGRA8 for us;
            // it requires a per-monitor-v2 DPI context (set on this thread). Fall back to DuplicateOutput.
            let dup = match output.cast::<IDXGIOutput5>() {
                Ok(o5) => match o5.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) {
                    Ok(d) => d,
                    Err(_) => output.cast::<IDXGIOutput1>()?.DuplicateOutput(device)?,
                },
                Err(_) => output.cast::<IDXGIOutput1>()?.DuplicateOutput(device)?,
            };
            let desc = dup.GetDesc();
            let rotation_deg = match desc.Rotation {
                DXGI_MODE_ROTATION_ROTATE90 => 90,
                DXGI_MODE_ROTATION_ROTATE180 => 180,
                DXGI_MODE_ROTATION_ROTATE270 => 270,
                _ => 0,
            };
            Ok(Dup { dup, rotation_deg })
        }
    }

    /// Releases an acquired duplication frame when dropped.
    struct Acquired<'a>(&'a IDXGIOutputDuplication);
    impl Drop for Acquired<'_> {
        fn drop(&mut self) {
            unsafe {
                let _ = self.0.ReleaseFrame();
            }
        }
    }

    fn record_frame(shared: &Shared, cfg: &TargetCfg, w: u32, h: u32, ms: f32, protected: bool, sent: bool) {
        shared.stat(&cfg.gdi, |s| {
            s.width = w;
            s.height = h;
            s.avg_process_ms = if s.avg_process_ms == 0.0 { ms } else { s.avg_process_ms * 0.9 + ms * 0.1 };
            s.protected_content = protected;
            if sent {
                s.frames_sent += 1;
            } else {
                s.frames_unchanged += 1;
            }
        });
    }

    pub(super) fn dxgi_worker(shared: &Shared, cfg: &TargetCfg, wstop: &AtomicBool) -> WorkerExit {
        let Some((adapter, output)) = find_output(&cfg.gdi) else {
            return WorkerExit::Error("dxgi output not found".into());
        };
        let dbg = std::env::var_os("TWINHAUS_CAPTURE_DEBUG").is_some();
        // Declared before the device so it is dropped after it (measures full teardown).
        let _teardown = TeardownTimer(dbg, cfg.gdi.clone(), std::cell::Cell::new(None));
        let tdev = Instant::now();
        let mut gpu = match Gpu::new(Some(&adapter)) {
            Ok(g) => g,
            Err(e) if e.code() == DXGI_ERROR_UNSUPPORTED => return WorkerExit::Unsupported(e.message()),
            Err(e) => return WorkerExit::Error(format!("d3d11 device: {e}")),
        };
        if dbg {
            eprintln!("[capture {}] device {:.1} ms", cfg.gdi, tdev.elapsed().as_secs_f64() * 1e3);
        }
        let bench = shared.adv.benchmark_every_tick;
        let mut dup: Option<Dup> = None;
        let mut seq = 0u64;
        let mut last_hash = None;
        let mut due = Instant::now();
        let mut have_scratch = false;
        let mut protected = false;

        loop {
            if stopping(shared, wstop) {
                _teardown.2.set(Some(Instant::now()));
                return WorkerExit::Stopped;
            }
            if shared.paused.load(Ordering::Relaxed) {
                dup = None; // release the duplication while paused
                last_hash = None; // re-deliver on resume
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            if dup.is_none() {
                let tdup = Instant::now();
                let r = create_dup(&output, &gpu.device);
                if dbg {
                    eprintln!("[capture {}] DuplicateOutput {:.1} ms ok={}", cfg.gdi, tdup.elapsed().as_secs_f64() * 1e3, r.is_ok());
                }
                match r {
                    Ok(d) => {
                        dup = Some(d);
                        shared.stat(&cfg.gdi, |s| s.last_error = None);
                    }
                    Err(e) if e.code() == DXGI_ERROR_UNSUPPORTED => return WorkerExit::Unsupported(e.message()),
                    Err(e)
                        if e.code() == E_ACCESSDENIED
                            || e.code() == DXGI_ERROR_SESSION_DISCONNECTED
                            || e.code() == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE =>
                    {
                        // Secure desktop (UAC, lock screen), RDP switch, or too many duplicators: retry.
                        shared.stat(&cfg.gdi, |s| s.last_error = Some(format!("duplication unavailable: {e}")));
                        if !sleep_until(shared, wstop, Instant::now() + Duration::from_millis(500)) && stopping(shared, wstop) {
                            return WorkerExit::Stopped;
                        }
                        continue;
                    }
                    Err(e) => return WorkerExit::Error(format!("DuplicateOutput: {e}")),
                }
            }
            if !sleep_until(shared, wstop, due) {
                continue;
            }
            let Some(d) = dup.as_ref() else { continue };
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match unsafe { d.dup.AcquireNextFrame(50, &mut info, &mut res) } {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    if bench && have_scratch {
                        let t0 = Instant::now();
                        match gpu.downscale(None, d.rotation_deg, shared.max_width) {
                            Ok((w, h, rgba)) => {
                                record_frame(shared, cfg, w, h, t0.elapsed().as_secs_f32() * 1000.0, protected, true);
                                seq += 1;
                                shared.emit(Frame { monitor_id: cfg.monitor_id.clone(), width: w, height: h, rgba, seq });
                                due = next_deadline(due, shared.interval());
                            }
                            Err(e) => return WorkerExit::Error(format!("downscale: {e}")),
                        }
                    }
                    continue;
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST || e.code() == E_ACCESSDENIED => {
                    dup = None; // mode change / rotation / desktop switch: recreate
                    continue;
                }
                Err(e) => return WorkerExit::Error(format!("AcquireNextFrame: {e}")),
            }
            let t0 = Instant::now();
            let guard = Acquired(&d.dup);
            if info.LastPresentTime == 0 {
                continue; // pointer-only update
            }
            protected = info.ProtectedContentMaskedOut.as_bool();
            let Some(tex) = res.and_then(|r| r.cast::<ID3D11Texture2D>().ok()) else { continue };
            if bench {
                have_scratch = gpu.copy_to_scratch(&tex).is_ok();
            }
            let result = gpu.downscale(Some(&tex), d.rotation_deg, shared.max_width);
            drop(guard);
            match result {
                Ok((w, h, rgba)) => {
                    let ms = t0.elapsed().as_secs_f32() * 1000.0;
                    let hsh = hash_bytes(&rgba);
                    let changed = bench || last_hash != Some(hsh);
                    record_frame(shared, cfg, w, h, ms, protected, changed);
                    if changed {
                        last_hash = Some(hsh);
                        seq += 1;
                        shared.emit(Frame { monitor_id: cfg.monitor_id.clone(), width: w, height: h, rgba, seq });
                        due = next_deadline(due, shared.interval());
                    }
                }
                Err(e) if e.code() == DXGI_ERROR_UNSUPPORTED => return WorkerExit::Unsupported(e.message()),
                Err(e) => return WorkerExit::Error(format!("downscale: {e}")),
            }
        }
    }

    /// Debug: reports how long releasing the duplication + device took.
    struct TeardownTimer(bool, String, std::cell::Cell<Option<Instant>>);
    impl Drop for TeardownTimer {
        fn drop(&mut self) {
            if let (true, Some(t)) = (self.0, self.2.get()) {
                eprintln!("[capture {}] teardown {:.1} ms", self.1, t.elapsed().as_secs_f64() * 1e3);
            }
        }
    }

    /// GDI objects for one monitor; released on drop.
    struct GdiCtx {
        screen: HDC,
        mem: HDC,
        bmp: HBITMAP,
        old: HGDIOBJ,
        bits: *const u8,
        w: u32,
        h: u32,
    }

    impl GdiCtx {
        fn new(w: u32, h: u32) -> Result<GdiCtx, String> {
            unsafe {
                let screen = GetDC(None);
                if screen.is_invalid() {
                    return Err("GetDC failed".into());
                }
                let mem = CreateCompatibleDC(Some(screen));
                if mem.is_invalid() {
                    ReleaseDC(None, screen);
                    return Err("CreateCompatibleDC failed".into());
                }
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w as i32,
                        biHeight: -(h as i32), // top-down
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
                let bmp = match CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(b) if !bits.is_null() => b,
                    _ => {
                        let _ = DeleteDC(mem);
                        ReleaseDC(None, screen);
                        return Err("CreateDIBSection failed".into());
                    }
                };
                let old = SelectObject(mem, bmp.into());
                SetStretchBltMode(mem, HALFTONE);
                let _ = SetBrushOrgEx(mem, 0, 0, None);
                Ok(GdiCtx { screen, mem, bmp, old, bits: bits as *const u8, w, h })
            }
        }
    }

    impl Drop for GdiCtx {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.mem, self.old);
                let _ = DeleteObject(self.bmp.into());
                let _ = DeleteDC(self.mem);
                ReleaseDC(None, self.screen);
            }
        }
    }

    pub(super) fn gdi_worker(shared: &Shared, cfg: &TargetCfg, wstop: &AtomicBool, rect: (i32, i32, u32, u32)) -> WorkerExit {
        let (x, y, w, h) = rect;
        let (ow, oh) = fit_width(w, h, shared.max_width);
        let g = match GdiCtx::new(ow, oh) {
            Ok(g) => g,
            Err(e) => return WorkerExit::Error(e),
        };
        let bench = shared.adv.benchmark_every_tick;
        let mut seq = 0u64;
        let mut last_hash = None;
        let mut due = Instant::now();
        loop {
            if stopping(shared, wstop) {
                return WorkerExit::Stopped;
            }
            if shared.paused.load(Ordering::Relaxed) {
                last_hash = None;
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            if !sleep_until(shared, wstop, due) {
                continue;
            }
            due = next_deadline(due, shared.interval());
            let t0 = Instant::now();
            let ok = unsafe { StretchBlt(g.mem, 0, 0, ow as i32, oh as i32, Some(g.screen), x, y, w as i32, h as i32, SRCCOPY).as_bool() };
            if !ok {
                shared.stat(&cfg.gdi, |s| s.last_error = Some("StretchBlt failed (secure desktop?)".into()));
                continue;
            }
            unsafe {
                let _ = GdiFlush();
            }
            let n = (g.w * g.h) as usize;
            let src = unsafe { std::slice::from_raw_parts(g.bits, n * 4) };
            let mut rgba = vec![0u8; n * 4];
            for (d, s) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
            let ms = t0.elapsed().as_secs_f32() * 1000.0;
            let hsh = hash_bytes(&rgba);
            let changed = bench || last_hash != Some(hsh);
            record_frame(shared, cfg, ow, oh, ms, false, changed);
            if changed {
                last_hash = Some(hsh);
                seq += 1;
                shared.emit(Frame { monitor_id: cfg.monitor_id.clone(), width: ow, height: oh, rgba, seq });
            }
        }
    }
}

/// Test/diagnostic hook: run the GPU downscaler on a synthetic RGBA image
/// (no screen content involved). Used by unit tests to verify rotation.
#[doc(hidden)]
pub fn gpu_downscale_image(w: u32, h: u32, rgba: &[u8], rotation_deg: u32, max_width: u32) -> anyhow::Result<(u32, u32, Vec<u8>)> {
    let mut gpu = win::Gpu::new(None)?;
    gpu.upload_scratch(w, h, rgba)?;
    Ok(gpu.downscale(None, rotation_deg, max_width)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit() {
        assert_eq!(fit_width(1920, 1080, 640), (640, 360));
        assert_eq!(fit_width(2560, 1440, 640), (640, 360));
        assert_eq!(fit_width(1080, 1920, 640), (640, 1138));
        assert_eq!(fit_width(320, 200, 640), (320, 200));
        assert_eq!(fit_width(0, 0, 640), (1, 1));
    }

    #[test]
    fn rotation_mapping_round_trip() {
        // Rotating the source clockwise by r and mapping back must give the identity.
        let fwd = |u: f32, v: f32, r: u32| match r {
            90 => (1.0 - v, u),
            180 => (1.0 - u, 1.0 - v),
            270 => (v, 1.0 - u),
            _ => (u, v),
        };
        for r in [0, 90, 180, 270] {
            for (u, v) in [(0.1, 0.2), (0.9, 0.3), (0.5, 0.75)] {
                let (x, y) = fwd(u, v, r);
                let (u2, v2) = displayed_to_source(x, y, r);
                assert!((u - u2).abs() < 1e-6 && (v - v2).abs() < 1e-6, "r={r}");
            }
        }
    }

    /// Runs the real shader on a synthetic 4-quadrant image and checks the
    /// quadrant colors land where a clockwise rotation puts them.
    #[test]
    fn gpu_downscale_rotates_and_averages() {
        let _graphics = crate::tests::native_graphics_test_lock();
        let (w, h) = (64u32, 32u32);
        let quad = |x: u32, y: u32| -> [u8; 4] {
            match (x < w / 2, y < h / 2) {
                (true, true) => [255, 0, 0, 255],       // TL red
                (false, true) => [0, 255, 0, 255],      // TR green
                (true, false) => [0, 0, 255, 255],      // BL blue
                (false, false) => [255, 255, 255, 255], // BR white
            }
        };
        let mut img = Vec::new();
        for y in 0..h {
            for x in 0..w {
                img.extend_from_slice(&quad(x, y));
            }
        }
        let Ok((ow, oh, out)) = gpu_downscale_image(w, h, &img, 0, 16) else {
            eprintln!("no D3D11 device available; skipping");
            return;
        };
        assert_eq!((ow, oh), (16, 8));
        let px = |o: &[u8], ow: u32, x: u32, y: u32| {
            [o[((y * ow + x) * 4) as usize], o[((y * ow + x) * 4 + 1) as usize], o[((y * ow + x) * 4 + 2) as usize]]
        };
        assert_eq!(px(&out, ow, 2, 2), [255, 0, 0]);
        assert_eq!(px(&out, ow, 13, 6), [255, 255, 255]);

        // 90 deg clockwise: TL(red) goes to TR, BL(blue) goes to TL.
        let (ow, oh, out) = gpu_downscale_image(w, h, &img, 90, 16).unwrap();
        assert_eq!((ow, oh), (16, 32));
        assert_eq!(px(&out, ow, 2, 2), [0, 0, 255], "TL after 90cw = old BL");
        assert_eq!(px(&out, ow, 13, 2), [255, 0, 0], "TR after 90cw = old TL");
        assert_eq!(px(&out, ow, 13, 29), [0, 255, 0], "BR after 90cw = old TR");

        // 270: TL <- old TR.
        let (ow, _, out) = gpu_downscale_image(w, h, &img, 270, 16).unwrap();
        assert_eq!(px(&out, ow, 2, 2), [0, 255, 0]);

        // Gamma-correct box filter: a 1px black/white checkerboard averages to ~sRGB 186, not 128.
        let mut cb = Vec::new();
        for y in 0..32u32 {
            for x in 0..32u32 {
                let v = if (x + y) % 2 == 0 { 255 } else { 0 };
                cb.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let (_, _, out) = gpu_downscale_image(32, 32, &cb, 0, 8).unwrap();
        let v = out[(3 * 8 + 3) * 4] as i32;
        assert!((v - 186).abs() <= 6, "box average {v}");
    }

    /// Live test against the real desktop (frames counted in memory only). Run with
    /// `cargo test -- --ignored hub_lifecycle`.
    #[test]
    #[ignore]
    fn hub_lifecycle() {
        use std::sync::atomic::AtomicU64;
        let n = Arc::new(AtomicU64::new(0));
        let n2 = n.clone();
        let hub = CaptureHub::start_with(
            CaptureOptions { max_width: 320, fps: 10.0 },
            AdvancedOptions { benchmark_every_tick: true, ..Default::default() },
            move |f| {
                assert_eq!(f.rgba.len(), (f.width * f.height * 4) as usize);
                assert!(f.width <= 320);
                n2.fetch_add(1, Ordering::Relaxed);
            },
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let running = n.load(Ordering::Relaxed);
        assert!(running > 0, "no frames");
        hub.set_paused(true);
        std::thread::sleep(Duration::from_millis(300));
        let at_pause = n.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(1000));
        assert_eq!(n.load(Ordering::Relaxed), at_pause, "frames while paused");
        hub.set_paused(false);
        hub.set_fps(2.0);
        std::thread::sleep(Duration::from_millis(1500));
        let resumed = n.load(Ordering::Relaxed) - at_pause;
        assert!(resumed > 0, "no frames after resume");
        let t = Instant::now();
        drop(hub);
        assert!(t.elapsed() < Duration::from_millis(500), "drop took {:?}", t.elapsed());
        eprintln!("frames: running {running}, after resume (2 fps) {resumed}");
    }

    #[test]
    fn hash_differs() {
        assert_ne!(hash_bytes(&[0u8; 100]), hash_bytes(&[1u8; 100]));
        assert_eq!(hash_bytes(&[7u8; 33]), hash_bytes(&[7u8; 33]));
    }
}
