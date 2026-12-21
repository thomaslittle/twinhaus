//! Native GPU viewport for Twinhaus.
//!
//! GPUI Fast exposes a DirectComposition visual for a native child surface.
//! wgpu 30 creates a DX12 swap chain directly on that visual, so the 3D scene
//! is composited by Windows together with the GPUI UI: no readback, no CPU
//! frame upload and no second window.
//!
//! Frame: (sun shadow map, only when geometry moved) -> HDR MSAA scene pass ->
//! resolve -> bloom down/up chain -> AgX tone map onto the swap chain.
//! Frames are only rendered when the frame state changes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, Result};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec2, Vec3, Vec4};
use gpui::{Bounds, DevicePixels, DispatchEventResult, MouseButton, Pixels, PlatformInput, ScrollDelta, Window, WindowCompositionSurface};
use wgpu::util::DeviceExt;

use crate::gpu_scene::{self, MaterialDef, SceneData, Vertex};
use crate::gpu_textures::{self, TexKind};
use crate::math::Camera;
use crate::scene_meta::LightForm;

#[cfg(target_os = "windows")]
use windows::core::Interface as _;

const MSAA: u32 = 4;
const SHADOW: u32 = 4096;
const MAX_POINTS: usize = 16;
const MAX_BOXES: usize = 24;
const MAX_WINDOWS: usize = 4;
const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const BLOOM_LEVELS: usize = 6;
/// Levels of the scene blur pyramid that glossy reflections read (half size down).
const SCENE_MIPS: usize = 5;
/// The lens the depth of field models: aperture (f-number) on a sensor 24 mm high.
const F_NUMBER: f32 = 2.8;
const SENSOR_MM: f32 = 24.0;
/// Prepass normals (world space) for SSAO.
const GBUF: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const AO: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
/// Tone-mapped picture, display encoded with luma in alpha, for FXAA.
const LDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const SLOT: u64 = 256;

// ---- GPU-side structs (must match the WGSL) ---------------------------------

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PointGpu {
    pos_radius: [f32; 4],
    color_power: [f32; 4],
}

/// A window as a rectangular sky light: centre and half extents. The cross
/// of `u` and `v` points into the room.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct WindowGpu {
    center: [f32; 4],
    u: [f32; 4],
    v: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug, Default)]
pub struct AoBox {
    pub a: [f32; 4],
    pub b: [f32; 4],
    pub c: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    camera: [f32; 4],
    sun_dir: [f32; 4],
    sun_color: [f32; 4],
    fill_dir: [f32; 4],
    fill_color: [f32; 4],
    ambient_sky: [f32; 4],
    ambient_ground: [f32; 4],
    shadow_matrix: [[f32; 4]; 4],
    params: [f32; 4],
    screen: [f32; 4],
    sel_rect: [f32; 4],
    sel_info: [f32; 4],
    sel_ring: [f32; 4],
    hov_rect: [f32; 4],
    hov_info: [f32; 4],
    misc: [f32; 4],
    accent: [f32; 4],
    sky_windows: [f32; 4],
    windows: [WindowGpu; MAX_WINDOWS],
    points: [PointGpu; MAX_POINTS],
    boxes: [AoBox; MAX_BOXES],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq)]
struct EntityGpu {
    model: [[f32; 4]; 4],
    normal_mat: [[f32; 4]; 4],
    flags: [f32; 4],
    info: [f32; 4],
    /// Hue light colour (linear rgb) and emissive strength for this entity.
    tint: [f32; 4],
    _pad: [f32; 20],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialGpuUniform {
    base_color: [f32; 4],
    emissive: [f32; 4],
    params: [f32; 4],
    uv: [f32; 4],
    extra: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PostGpu {
    texel: [f32; 4],
    params: [f32; 4],
    extra: [f32; 4],
    _pad: [f32; 52],
}

// ---- frame description from the app ------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct EntityFrame {
    pub model: Mat4,
    pub selected: bool,
    pub hover: bool,
    /// Screen power: 0 = off (dark glass), 1 = on.
    pub power: f32,
    /// Screen warm-up progress 0..1 (1 = fully on).
    pub reveal: f32,
    /// Hue light colour (linear rgb) + emissive strength, for light fixtures.
    pub tint: [f32; 4],
    /// "Just built" glow 0..1 while an agent change animates in.
    pub glow: f32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct FrameLight {
    pub pos: Vec3,
    /// Unit direction strips and bias lights spread along.
    pub axis: Vec3,
    /// Linear RGB.
    pub color: [f32; 3],
    pub on: bool,
    pub intensity: f32,
    pub form: LightForm,
}

/// A window opening, lighting the room as a patch of sky.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct WindowLight {
    pub center: Vec3,
    /// Half extents; `half_u` x `half_v` points into the room.
    pub half_u: Vec3,
    pub half_v: Vec3,
}

/// A footprint outline drawn on the surface an entity stands or hangs on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Outline {
    /// centre u, centre v, half u, half v (plane coordinates)
    pub rect: [f32; 4],
    /// cos yaw, sin yaw, plane coordinate, axis (0 floor, 1 left wall, 2 back wall)
    pub info: [f32; 4],
}

#[derive(Clone, PartialEq, Debug)]
pub struct FrameState {
    pub camera: Camera,
    pub entities: Vec<EntityFrame>,
    pub lights: Vec<FrameLight>,
    pub windows: Vec<WindowLight>,
    pub boxes: Vec<AoBox>,
    pub selection: Option<Outline>,
    /// Rotation ring (radius, yaw) around the selected floor entity.
    pub ring: Option<(f32, f32)>,
    pub ring_hot: bool,
    pub hover: Option<Outline>,
    pub cutaway: bool,
    pub grid: bool,
    pub exposure: f32,
    pub time: f32,
    /// Sun, sky and ground light (follows the real clock in Live mode).
    pub daylight: crate::daylight::Daylight,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
}

#[derive(Clone, Debug)]
pub enum ViewInput {
    Down { x: f32, y: f32, button: MouseButton, mods: Modifiers, clicks: usize },
    Move { x: f32, y: f32, pressed: bool },
    Up,
    Scroll { x: f32, y: f32, dy: f32 },
    Leave,
}

pub struct ViewportStats {
    pub gpu_ms: Option<f32>,
    pub cpu_ms: f32,
    pub triangles: usize,
    pub draws: usize,
    pub visible: usize,
    pub compressed: bool,
}

/// One off-screen hero capture: sRGB RGBA8 pixels and the median GPU time.
pub struct HeroShot {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub gpu_ms: Option<f32>,
    pub frames: u32,
}

/// Window-space rectangles (logical px) where UI overlays the viewport; input
/// there goes to GPUI, not the camera.
pub type InputMask = Rc<RefCell<Vec<[f32; 4]>>>;

/// Viewport input goes to the app over a channel, so it wakes immediately.
#[derive(Clone)]
pub struct ViewSender(futures::channel::mpsc::UnboundedSender<ViewInput>);

impl ViewSender {
    pub fn new(tx: futures::channel::mpsc::UnboundedSender<ViewInput>) -> Self {
        Self(tx)
    }

    fn send(&self, input: ViewInput) {
        let _ = self.0.unbounded_send(input);
    }
}

pub struct Viewport {
    gpu: Option<Gpu>,
    error: Option<String>,
    bounds: Bounds<Pixels>,
}

impl Viewport {
    pub fn new(window: &mut Window, input: ViewSender, mask: InputMask, lib: &gpu_scene::Library, scene: SceneData) -> Self {
        match Self::init(window, input, mask, lib, scene) {
            Ok(gpu) => Self { gpu: Some(gpu), error: None, bounds: Bounds::default() },
            Err(error) => {
                log::error!("GPU viewport unavailable: {error:#}");
                Self { gpu: None, error: Some(format!("{error:#}")), bounds: Bounds::default() }
            }
        }
    }

    fn init(window: &mut Window, input: ViewSender, mask: InputMask, lib: &gpu_scene::Library, scene: SceneData) -> Result<Gpu> {
        let composition = window.enable_window_composition().context("enabling DirectComposition")?;
        let surface_handle = composition.create_native_surface().context("creating native composition surface")?;
        let handle = surface_handle.platform_surface().context("native surface attachment")?.platform_handle().context("visual handle")?;

        #[cfg(target_os = "windows")]
        let visual: windows::Win32::Graphics::DirectComposition::IDCompositionVisual = {
            let unknown = handle.downcast::<windows::core::IUnknown>().map_err(|_| anyhow::anyhow!("native handle is not IUnknown"))?;
            unknown.cast().context("casting IDCompositionVisual")?
        };
        #[cfg(not(target_os = "windows"))]
        let _ = handle;

        #[cfg(target_os = "windows")]
        let gpu = pollster::block_on(Gpu::new(window, surface_handle, visual, lib, scene))?;
        #[cfg(not(target_os = "windows"))]
        let gpu = pollster::block_on(Gpu::new(window, surface_handle, lib, scene))?;

        let area = gpu.input_area.clone();
        let queue = input;
        let was_inside = Cell::new(false);
        composition
            .on_input(gpu.composition_surface.id(), move |event| {
                let (ax, ay, aw, ah) = area.get();
                let inside = |x: f32, y: f32| {
                    x >= ax
                        && x <= ax + aw
                        && y >= ay
                        && y <= ay + ah
                        && !mask.borrow().iter().any(|r| x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3])
                };
                let q = &queue;
                let propagate = match event {
                    PlatformInput::MouseDown(e) if matches!(e.button, MouseButton::Left | MouseButton::Right | MouseButton::Middle) => {
                        let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
                        if inside(x, y) {
                            q.send(ViewInput::Down {
                                x,
                                y,
                                button: e.button,
                                mods: Modifiers { shift: e.modifiers.shift, alt: e.modifiers.alt },
                                clicks: e.click_count,
                            });
                            false
                        } else {
                            true
                        }
                    }
                    PlatformInput::MouseUp(e) => {
                        let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
                        q.send(ViewInput::Up);
                        !inside(x, y)
                    }
                    PlatformInput::MouseMove(e) => {
                        let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
                        let pressed = e.pressed_button.is_some();
                        let now_inside = inside(x, y);
                        if pressed || now_inside {
                            q.send(ViewInput::Move { x, y, pressed });
                        } else if was_inside.get() {
                            q.send(ViewInput::Leave);
                        }
                        was_inside.set(now_inside);
                        !pressed && !inside(x, y)
                    }
                    PlatformInput::Scroll(e) => {
                        let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
                        if inside(x, y) {
                            let dy = match e.delta {
                                ScrollDelta::Lines(p) => p.y,
                                ScrollDelta::Pixels(p) => f32::from(p.y) / 24.0,
                            };
                            q.send(ViewInput::Scroll { x, y, dy });
                            false
                        } else {
                            true
                        }
                    }
                    PlatformInput::MouseExited(_) => {
                        q.send(ViewInput::Leave);
                        true
                    }
                    _ => true,
                };
                DispatchEventResult { propagate, default_prevented: false }
            })
            .context("registering viewport input")?;
        Ok(gpu)
    }

    pub fn present(&mut self, bounds: Bounds<Pixels>, window: &mut Window, state: &FrameState) {
        self.bounds = bounds;
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.present(bounds, window, state);
        }
    }

    pub fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    /// Swaps in a rebuilt scene (agent edits, a new home).  Textures and
    /// pipelines are kept; geometry, entity slots and materials are replaced.
    pub fn set_scene(&mut self, scene: SceneData) {
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.set_scene(scene);
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Queues a live frame (tightly packed sRGB RGBA, upright) for screens
    /// whose material listens to `key`.  The newest frame per key wins.
    pub fn set_live_frame(&mut self, key: &str, width: u32, height: u32, rgba: Vec<u8>) {
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.live_pending.insert(key.to_string(), (width, height, rgba));
        }
    }

    /// Stops showing a live source; its screens fall back to their image.
    pub fn drop_live(&mut self, key: &str) {
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.live_pending.remove(key);
            if gpu.live.remove(key).is_some() {
                gpu.rebind_live(key);
            }
        }
    }

    /// Mesh-accurate pick: the nearest entity under a world-space ray, using
    /// the model matrices the GPU is drawing with.  Returns the entity name.
    pub fn pick(&self, origin: Vec3, dir: Vec3, models: &[Mat4], cutaway: bool) -> Option<(String, f32)> {
        let gpu = self.gpu.as_ref()?;
        let mut all = gpu.static_models.clone();
        let n = models.len().min(all.len());
        all[..n].copy_from_slice(&models[..n]);
        gpu_scene::pick(&gpu.scene, &all, origin, dir, cutaway).map(|(e, t)| (gpu.scene.entities[e].name.clone(), t))
    }

    /// Off-screen render of a staged frame, for the realism captures.
    pub fn hero(&mut self, state: &FrameState, width: u32, height: u32, frames: u32) -> Option<HeroShot> {
        self.gpu.as_mut().map(|gpu| gpu.hero(state, width, height, frames, false))
    }

    /// One film frame. Keeps the off-screen targets for the next, since making
    /// them costs far more than drawing. Only for a run that ends by quitting.
    pub fn film_frame(&mut self, state: &FrameState, width: u32, height: u32) -> Option<HeroShot> {
        self.gpu.as_mut().map(|gpu| gpu.hero(state, width, height, 2, true))
    }

    pub fn stats(&self) -> Option<ViewportStats> {
        self.gpu.as_ref().map(|gpu| ViewportStats {
            gpu_ms: gpu.timing.as_ref().and_then(|t| t.last_ms),
            cpu_ms: gpu.last_cpu_ms,
            triangles: gpu.scene.triangle_count(),
            draws: gpu.scene.draws.len(),
            visible: gpu.last_visible,
            compressed: gpu.compressed,
        })
    }
}

// ---- GPU timing ---------------------------------------------------------------

struct Timing {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    pending: bool,
    ready: Arc<AtomicBool>,
    period: f32,
    last_ms: Option<f32>,
}

// ---- the renderer ----------------------------------------------------------------

struct PostTargets {
    hdr_msaa: wgpu::TextureView,
    hdr: wgpu::TextureView,
    depth: wgpu::TextureView,
    /// The scene after the resolve pass (reflections added, blur circle in
    /// alpha); bloom and the composite read this.
    lit: wgpu::TextureView,
    scene_mip_views: Vec<wgpu::TextureView>,
    scene_mip_groups: Vec<wgpu::BindGroup>,
    resolve_group: wgpu::BindGroup,
    bloom_views: Vec<wgpu::TextureView>,
    down_groups: Vec<wgpu::BindGroup>,
    up_groups: Vec<wgpu::BindGroup>,
    composite_group: wgpu::BindGroup,
    ldr: wgpu::TextureView,
    fxaa_group: wgpu::BindGroup,
    gbuf_normal: wgpu::TextureView,
    gbuf_depth: wgpu::TextureView,
    ao_raw: wgpu::TextureView,
    ao: wgpu::TextureView,
    ao_group: wgpu::BindGroup,
    blur_group: wgpu::BindGroup,
    /// Group 3 of the scene pass: the blurred occlusion.
    frame_group: wgpu::BindGroup,
}

/// Layouts and sampler the occlusion targets are built against.
struct AoKit {
    ao_layout: wgpu::BindGroupLayout,
    blur_layout: wgpu::BindGroupLayout,
    frame_layout: wgpu::BindGroupLayout,
    resolve_layout: wgpu::BindGroupLayout,
    env_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
}

struct Gpu {
    _instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    scene: SceneData,
    composition_surface: WindowCompositionSurface,
    #[cfg(target_os = "windows")]
    _visual: windows::Win32::Graphics::DirectComposition::IDCompositionVisual,

    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    entity_buffer: wgpu::Buffer,
    entity_bind_group: wgpu::BindGroup,
    entity_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    views: HashMap<(usize, TexKind), wgpu::TextureView>,
    defaults: Defaults,
    entity_uniforms: Vec<EntityGpu>,
    uploaded: Vec<Option<EntityGpu>>,
    static_models: Vec<Mat4>,
    world_aabbs: Vec<(Vec3, Vec3)>,

    globals_buffer: wgpu::Buffer,
    globals_bind_group: wgpu::BindGroup,
    shadow_globals_bind_group: wgpu::BindGroup,

    materials: Vec<wgpu::BindGroup>,
    material_buffer: wgpu::Buffer,

    shadow_view: wgpu::TextureView,
    shadow_matrix: Mat4,
    penumbra_scale: f32,

    shadow_pipeline: wgpu::RenderPipeline,
    main_opaque: wgpu::RenderPipeline,
    main_double: wgpu::RenderPipeline,
    main_alpha: wgpu::RenderPipeline,
    prepass_pipeline: wgpu::RenderPipeline,
    ssao_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    resolve_pipeline: wgpu::RenderPipeline,
    ao_kit: AoKit,
    sky_pipeline: wgpu::RenderPipeline,
    down_pipeline: wgpu::RenderPipeline,
    up_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,
    fxaa_pipeline: wgpu::RenderPipeline,
    post_layout: wgpu::BindGroupLayout,
    post_sampler: wgpu::Sampler,
    post_buffer: wgpu::Buffer,
    targets: PostTargets,
    target: (u32, u32),

    timing: Option<Timing>,
    compressed: bool,
    /// Live textures (captured monitors, the TV) survive scene rebuilds.
    live: HashMap<String, LiveTex>,
    live_pending: HashMap<String, (u32, u32, Vec<u8>)>,
    /// Current sun direction (the shadow map is fitted to it).
    sun: Vec3,

    bounds_set: bool,
    last_device_bounds: Option<Bounds<DevicePixels>>,
    input_area: Rc<Cell<(f32, f32, f32, f32)>>,
    last_state: Option<FrameState>,
    shadow_dirty: bool,
    force: bool,
    last_cpu_ms: f32,
    last_visible: usize,
}

#[cfg(not(target_os = "windows"))]
impl Gpu {
    /// The 3D viewport is built on a DirectComposition visual, which GPUI Fast
    /// only exposes on Windows. Linux builds keep the rest of the app (and the
    /// test suite) working and show the viewport's error fallback.
    async fn new(
        window: &Window,
        composition_surface: WindowCompositionSurface,
        lib: &gpu_scene::Library,
        scene: SceneData,
    ) -> Result<Self> {
        let _ = (window, composition_surface, lib, scene);
        anyhow::bail!("the 3D viewport needs DirectComposition, so it is Windows-only")
    }
}

impl Gpu {
    #[cfg(target_os = "windows")]
    async fn new(
        window: &Window,
        composition_surface: WindowCompositionSurface,
        #[cfg(target_os = "windows")] visual: windows::Win32::Graphics::DirectComposition::IDCompositionVisual,
        lib: &gpu_scene::Library,
        scene: SceneData,
    ) -> Result<Self> {
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let width = (f32::from(viewport.width) * scale).max(320.0) as u32;
        let height = (f32::from(viewport.height) * scale).max(240.0) as u32;

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        #[cfg(target_os = "windows")]
        let raw = visual.as_raw();
        #[cfg(not(target_os = "windows"))]
        let raw = std::ptr::null_mut();
        let surface: wgpu::Surface<'static> = unsafe {
            instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CompositionVisual(raw))
                .context("creating wgpu surface on IDCompositionVisual")?
        };
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .context("requesting DX12 adapter")?;
        log::info!("adapter: {}", adapter.get_info().name);
        let available = adapter.features();
        let wanted = wgpu::Features::TEXTURE_COMPRESSION_BC | wgpu::Features::TIMESTAMP_QUERY;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("Twinhaus wgpu device"),
                required_features: available & wanted,
                ..Default::default()
            })
            .await
            .context("requesting wgpu device")?;
        let compressed = device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC);
        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Twinhaus scene shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gpu_shader.wgsl").into()),
        });
        let post_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Twinhaus post shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("post.wgsl").into()),
        });

        // ---- bind group layouts -------------------------------------------
        let uniform_entry = |binding, visibility, dynamic: bool, min: u64| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: dynamic,
                min_binding_size: wgpu::BufferSize::new(min),
            },
            count: None,
        };
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let globals_size = std::mem::size_of::<Globals>() as u64;
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, false, globals_size),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let shadow_globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow globals layout"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX, false, globals_size)],
        });
        let entity_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("entity layout"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, true, SLOT)],
        });
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, false, 80),
                tex_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                tex_entry(3),
                tex_entry(4),
                tex_entry(5),
                tex_entry(6),
            ],
        });
        let depth_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let ao_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao layout"),
            entries: &[tex_entry(3), depth_entry(4)],
        });
        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao blur layout"),
            entries: &[depth_entry(4), tex_entry(5)],
        });
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame layout"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let resolve_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("resolve layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                tex_entry(3),
                depth_entry(4),
                tex_entry(6),
                tex_entry(7),
            ],
        });
        let post_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post layout"),
            entries: &[
                tex_entry(0),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                uniform_entry(2, wgpu::ShaderStages::FRAGMENT, false, 48),
                tex_entry(3),
            ],
        });

        // ---- shadow map, fitted to the room ---------------------------------
        let shadow_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sun shadow map"),
            size: wgpu::Extent3d { width: SHADOW, height: SHADOW, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let (shadow_matrix, penumbra_scale) = fit_shadow(sun_direction());

        // ---- globals ----------------------------------------------------------
        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: globals_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals bg"),
            layout: &globals_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals_buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&shadow_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&shadow_sampler) },
            ],
        });
        let shadow_globals_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow globals bg"),
            layout: &shadow_globals_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals_buffer.as_entire_binding() }],
        });

        // ---- textures for the whole material library (encoded once) ----------
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("material sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        let defaults = Defaults {
            white_srgb: solid_view(&device, &queue, [255, 255, 255, 255], true, "white srgb"),
            white_linear: solid_view(&device, &queue, [255, 255, 255, 255], false, "white linear"),
            flat_normal: solid_view(&device, &queue, [128, 128, 255, 255], false, "flat normal"),
        };
        let t0 = Instant::now();
        let mut views = HashMap::new();
        let n = ensure_views(&device, &queue, &mut views, lib.materials.iter().chain(scene.materials.iter()), compressed);
        log::info!("{n} textures ready in {:?} ({})", t0.elapsed(), if compressed { "BC7/BC5" } else { "RGBA8" });
        let res =
            SceneResources::create(&device, &queue, &scene, &entity_layout, &material_layout, &sampler, &views, &defaults, &HashMap::new());

        // ---- pipelines ----------------------------------------------------------------
        let main_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("main layout"),
            bind_group_layouts: &[Some(&globals_layout), Some(&material_layout), Some(&entity_layout), Some(&frame_layout)],
            immediate_size: 0,
        });
        let prepass_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("prepass layout"),
            bind_group_layouts: &[Some(&globals_layout), Some(&material_layout), Some(&entity_layout)],
            immediate_size: 0,
        });
        let ao_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ssao pipeline layout"),
            bind_group_layouts: &[Some(&globals_layout), None, None, Some(&ao_layout)],
            immediate_size: 0,
        });
        let blur_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ssao blur pipeline layout"),
            bind_group_layouts: &[Some(&globals_layout), None, None, Some(&blur_layout)],
            immediate_size: 0,
        });
        let resolve_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("resolve pipeline layout"),
            bind_group_layouts: &[Some(&globals_layout), None, None, Some(&resolve_layout)],
            immediate_size: 0,
        });
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow layout"),
            // vs_shadow uses group 0 (shadow globals) and group 2 (entity);
            // group 1 (material) is unused, so leave it as a hole.
            bind_group_layouts: &[Some(&shadow_globals_layout), None, Some(&entity_layout)],
            immediate_size: 0,
        });
        let sky_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sky layout"),
            bind_group_layouts: &[Some(&globals_layout)],
            immediate_size: 0,
        });
        let post_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post layout"),
            bind_group_layouts: &[Some(&post_layout)],
            immediate_size: 0,
        });

        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x2],
        };
        let shadow_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        };
        let depth_state = |write: bool, compare| wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(write),
            depth_compare: Some(compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        };
        let main_opaque = scene_pipeline(
            &device,
            &shader,
            &main_layout,
            &vertex_layout,
            depth_state(true, wgpu::CompareFunction::Less),
            Some(wgpu::Face::Back),
            false,
        );
        let main_double =
            scene_pipeline(&device, &shader, &main_layout, &vertex_layout, depth_state(true, wgpu::CompareFunction::Less), None, false);
        let main_alpha = scene_pipeline(
            &device,
            &shader,
            &main_layout,
            &vertex_layout,
            depth_state(false, wgpu::CompareFunction::LessEqual),
            None,
            true,
        );
        let prepass_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("normal prepass"),
            layout: Some(&prepass_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(vertex_layout.clone())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_prepass"),
                targets: &[Some(wgpu::ColorTargetState { format: GBUF, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: Some(depth_state(true, wgpu::CompareFunction::Less)),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let fullscreen = |label: &str, layout: &wgpu::PipelineLayout, entry: &str, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_sky"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let ssao_pipeline = fullscreen("ssao", &ao_pipeline_layout, "fs_ssao", AO);
        let blur_pipeline = fullscreen("ssao blur", &blur_pipeline_layout, "fs_ssao_blur", AO);
        let resolve_pipeline = fullscreen("resolve", &resolve_pipeline_layout, "fs_resolve", HDR);
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow pipeline"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_shadow"),
                buffers: &[Some(shadow_vertex_layout)],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sky_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sky pipeline"),
            layout: Some(&sky_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_sky"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_sky"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(depth_state(false, wgpu::CompareFunction::Always)),
            multisample: wgpu::MultisampleState { count: MSAA, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        let post_pipeline = |entry: &str, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&post_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &post_shader,
                    entry_point: Some("vs_full"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &post_shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let additive = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::REPLACE,
        };
        let down_pipeline = post_pipeline("fs_down", HDR, Some(wgpu::BlendState::REPLACE));
        let up_pipeline = post_pipeline("fs_up", HDR, Some(additive));
        let composite_pipeline = post_pipeline("fs_composite", LDR, Some(wgpu::BlendState::REPLACE));
        let fxaa_pipeline = post_pipeline("fs_fxaa", format, Some(wgpu::BlendState::REPLACE));
        let post_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("post sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let post_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post uniforms"),
            size: SLOT * (BLOOM_LEVELS as u64 * 2 + 2 + SCENE_MIPS as u64),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ao_kit = AoKit {
            ao_layout,
            blur_layout,
            frame_layout,
            resolve_layout,
            env_view: load_env(&device, &queue),
            // Shared by the occlusion and the probe; the probe wraps around in u.
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("frame sampler"),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            }),
        };
        let targets = make_targets(&device, &queue, &post_layout, &post_sampler, &post_buffer, &ao_kit, width, height);

        let timing = device.features().contains(wgpu::Features::TIMESTAMP_QUERY).then(|| Timing {
            set: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("frame timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            }),
            resolve: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timestamp resolve"),
                size: 16,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            read: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timestamp read"),
                size: 16,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            pending: false,
            ready: Arc::new(AtomicBool::new(false)),
            period: queue.get_timestamp_period(),
            last_ms: None,
        });

        let n = scene.entities.len();
        Ok(Self {
            _instance: instance,
            surface,
            device,
            queue,
            config,
            scene,
            composition_surface,
            #[cfg(target_os = "windows")]
            _visual: visual,
            vertex_buffer: res.vertex_buffer,
            index_buffer: res.index_buffer,
            entity_buffer: res.entity_buffer,
            entity_bind_group: res.entity_bind_group,
            entity_layout,
            material_layout,
            sampler,
            views,
            defaults,
            entity_uniforms: Vec::with_capacity(n),
            uploaded: vec![None; n],
            static_models: res.static_models,
            world_aabbs: vec![(Vec3::ZERO, Vec3::ZERO); n],
            globals_buffer,
            globals_bind_group,
            shadow_globals_bind_group,
            materials: res.materials,
            material_buffer: res.material_buffer,
            shadow_view,
            shadow_matrix,
            penumbra_scale,
            shadow_pipeline,
            main_opaque,
            main_double,
            main_alpha,
            prepass_pipeline,
            ssao_pipeline,
            blur_pipeline,
            resolve_pipeline,
            ao_kit,
            sky_pipeline,
            down_pipeline,
            up_pipeline,
            composite_pipeline,
            fxaa_pipeline,
            post_layout,
            post_sampler,
            post_buffer,
            targets,
            target: (width, height),
            timing,
            compressed,
            live: HashMap::new(),
            live_pending: HashMap::new(),
            sun: sun_direction(),
            bounds_set: false,
            last_device_bounds: None,
            input_area: Rc::new(Cell::new((0.0, 0.0, 0.0, 0.0))),
            last_state: None,
            shadow_dirty: true,
            force: true,
            last_cpu_ms: 0.0,
            last_visible: 0,
        })
    }

    fn set_scene(&mut self, scene: SceneData) {
        ensure_views(&self.device, &self.queue, &mut self.views, scene.materials.iter(), self.compressed);
        let res = SceneResources::create(
            &self.device,
            &self.queue,
            &scene,
            &self.entity_layout,
            &self.material_layout,
            &self.sampler,
            &self.views,
            &self.defaults,
            &self.live,
        );
        let n = scene.entities.len();
        self.vertex_buffer = res.vertex_buffer;
        self.index_buffer = res.index_buffer;
        self.entity_buffer = res.entity_buffer;
        self.entity_bind_group = res.entity_bind_group;
        self.materials = res.materials;
        self.material_buffer = res.material_buffer;
        self.static_models = res.static_models;
        self.uploaded = vec![None; n];
        self.world_aabbs = vec![(Vec3::ZERO, Vec3::ZERO); n];
        self.scene = scene;
        let (m, p) = fit_shadow(self.sun);
        self.shadow_matrix = m;
        self.penumbra_scale = p;
        self.shadow_dirty = true;
        self.force = true;
        self.last_state = None;
    }

    fn present(&mut self, bounds: Bounds<Pixels>, window: &mut Window, state: &FrameState) {
        self.upload_live();
        let scale = window.scale_factor();
        self.input_area.set((
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width).max(1.0),
            f32::from(bounds.size.height).max(1.0),
        ));
        let device_bounds = bounds.to_device_pixels(scale);
        let width = device_bounds.size.width.0.max(1) as u32;
        let height = device_bounds.size.height.0.max(1) as u32;

        if self.target != (width, height) {
            self.target = (width, height);
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&self.device, &self.config);
            self.targets = make_targets(
                &self.device,
                &self.queue,
                &self.post_layout,
                &self.post_sampler,
                &self.post_buffer,
                &self.ao_kit,
                width,
                height,
            );
            self.force = true;
        }
        if !self.bounds_set || self.last_device_bounds != Some(device_bounds) {
            if let Ok(attachment) = self.composition_surface.platform_surface() {
                let _ = attachment.set_bounds(device_bounds);
            }
            // configure() calls IDCompositionVisual::SetContent; commit it.
            let _ = window.enable_window_composition();
            self.bounds_set = true;
            self.last_device_bounds = Some(device_bounds);
        }

        self.poll_timing();
        let changed = self.last_state.as_ref() != Some(state);
        if !changed && !self.force {
            return;
        }
        if let Some(last) = &self.last_state {
            if last.cutaway != state.cutaway || last.entities.iter().map(|e| e.model).ne(state.entities.iter().map(|e| e.model)) {
                self.shadow_dirty = true;
            }
        }

        let start = Instant::now();
        self.update_entities(state);
        self.update_globals(state);
        let acquire = self.render(state);
        // CPU cost of building the frame, excluding the wait for a swap-chain image.
        self.last_cpu_ms = (start.elapsed().as_secs_f32() - acquire).max(0.0) * 1000.0;
        self.last_state = Some(state.clone());
        self.shadow_dirty = false;
        self.force = false;
    }

    fn poll_timing(&mut self) {
        let Some(t) = self.timing.as_mut() else { return };
        if !t.pending {
            return;
        }
        let _ = self.device.poll(wgpu::PollType::Poll);
        if t.ready.swap(false, Ordering::AcqRel) {
            if let Ok(view) = t.read.get_mapped_range(..) {
                let a = u64::from_le_bytes(view[0..8].try_into().unwrap_or([0; 8]));
                let b = u64::from_le_bytes(view[8..16].try_into().unwrap_or([0; 8]));
                if b > a {
                    t.last_ms = Some((b - a) as f32 * t.period / 1_000_000.0);
                }
            }
            t.read.unmap();
            t.pending = false;
        }
    }

    /// Writes only the entity slots whose transform or flags changed, and
    /// coalesces neighbouring dirty slots into one upload.
    fn update_entities(&mut self, state: &FrameState) {
        self.entity_uniforms.clear();
        for (i, def) in self.scene.entities.iter().enumerate() {
            let frame = state.entities.get(i).copied();
            let model = frame.map(|f| f.model).unwrap_or(self.static_models[i]);
            let flags = frame
                .map(|f| {
                    [f.selected as u8 as f32, if f.glow > 0.001 { 2.0 + f.glow.min(1.0) } else { f.hover as u8 as f32 }, f.power, f.reveal]
                })
                .unwrap_or([0.0, 0.0, 1.0, 1.0]);
            let tint = frame.map(|f| f.tint).unwrap_or([1.0, 0.85, 0.7, 0.02]);
            self.entity_uniforms.push(EntityGpu {
                model: model.to_cols_array_2d(),
                normal_mat: model.inverse().transpose().to_cols_array_2d(),
                flags,
                info: [i as f32, 0.0, 0.0, 0.0],
                tint,
                _pad: [0.0; 20],
            });
            self.world_aabbs[i] = transform_aabb(model, def.aabb_min, def.aabb_max);
        }
        let mut i = 0;
        while i < self.entity_uniforms.len() {
            if self.uploaded[i] == Some(self.entity_uniforms[i]) {
                i += 1;
                continue;
            }
            let start = i;
            while i < self.entity_uniforms.len() && self.uploaded[i] != Some(self.entity_uniforms[i]) {
                self.uploaded[i] = Some(self.entity_uniforms[i]);
                i += 1;
            }
            let bytes: &[u8] = bytemuck::cast_slice(&self.entity_uniforms[start..i]);
            self.queue.write_buffer(&self.entity_buffer, SLOT * start as u64, bytes);
        }
    }

    fn update_globals(&mut self, state: &FrameState) {
        let (w, h) = self.target;
        let aspect = w as f32 / h.max(1) as f32;
        let eye = state.camera.eye();
        let vp = state.camera.view_proj(aspect);

        let mut points = [PointGpu::zeroed(); MAX_POINTS];
        let mut count = 0usize;
        let mut bounce = Vec3::ZERO;
        for light in &state.lights {
            if !light.on || light.intensity <= 0.01 {
                continue;
            }
            let color = Vec3::from_array(light.color);
            let (total, radius, spread, n): (f32, f32, f32, usize) = match light.form {
                LightForm::Desk => (12.0, 6.5, 0.0, 1),
                LightForm::Floor => (20.0, 9.0, 0.0, 1),
                LightForm::Strip => (16.0, 7.0, 3.2, 4),
                LightForm::Ceiling => (28.0, 12.0, 0.0, 1),
                LightForm::Bias => (9.0, 5.5, 4.6, 3),
            };
            let total = total * light.intensity.powf(1.6);
            bounce += color * total;
            for k in 0..n {
                if count >= MAX_POINTS {
                    break;
                }
                let t = if n > 1 { (k as f32 / (n - 1) as f32 - 0.5) * spread } else { 0.0 };
                let p = light.pos + light.axis * t;
                points[count] =
                    PointGpu { pos_radius: [p.x, p.y, p.z, radius], color_power: [color.x, color.y, color.z, total / n as f32] };
                count += 1;
            }
        }
        // Room bounce: the Hue lights tint the ambient term (below).

        let mut boxes = [AoBox::zeroed(); MAX_BOXES];
        for (dst, src) in boxes.iter_mut().zip(state.boxes.iter()) {
            *dst = *src;
        }
        let mut windows = [WindowGpu::zeroed(); MAX_WINDOWS];
        for (dst, w) in windows.iter_mut().zip(state.windows.iter()) {
            *dst = WindowGpu {
                center: w.center.extend(1.0).to_array(),
                u: w.half_u.extend(0.0).to_array(),
                v: w.half_v.extend(0.0).to_array(),
            };
        }
        let none = [0.0, 0.0, 0.0, -1.0];
        let day = state.daylight;
        // A sun that moved noticeably needs a new shadow map.
        if (day.sun_dir - self.sun).length() > 0.004 {
            self.sun = day.sun_dir;
            let (m, p) = fit_shadow(self.sun);
            self.shadow_matrix = m;
            self.penumbra_scale = p;
            self.shadow_dirty = true;
        }
        let sky = day.sky + bounce * 0.0040;
        let ground = day.ground + bounce * 0.0052;
        let lens = lens(state.camera.fov, state.camera.dist, h as f32);
        let sun = self.sun;
        let globals = Globals {
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: vp.inverse().to_cols_array_2d(),
            camera: [eye.x, eye.y, eye.z, state.camera.dist],
            sun_dir: [sun.x, sun.y, sun.z, day.sun_intensity],
            sun_color: [day.sun_color[0], day.sun_color[1], day.sun_color[2], 1.0],
            fill_dir: [0.40, 0.35, 0.82, 0.22],
            fill_color: [0.58, 0.68, 1.0, 1.0],
            ambient_sky: sky.extend(lens.0).to_array(),
            ambient_ground: ground.extend(lens.1).to_array(),
            shadow_matrix: self.shadow_matrix.to_cols_array_2d(),
            params: [state.exposure, state.time, count as f32, aspect],
            screen: [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32],
            sel_rect: state.selection.map(|o| o.rect).unwrap_or([0.0; 4]),
            sel_info: state.selection.map(|o| o.info).unwrap_or(none),
            sel_ring: match state.ring {
                Some((r, yaw)) => [r, yaw, 1.0, if state.ring_hot { 1.6 } else { 1.0 }],
                None => [0.0; 4],
            },
            hov_rect: state.hover.map(|o| o.rect).unwrap_or([0.0; 4]),
            hov_info: state.hover.map(|o| o.info).unwrap_or(none),
            misc: [state.grid as u8 as f32, state.boxes.len().min(MAX_BOXES) as f32, 1.0 / SHADOW as f32, self.penumbra_scale],
            accent: [1.0, 0.58, 0.24, 1.0],
            sky_windows: [day.sky.x, day.sky.y, day.sky.z, state.windows.len().min(MAX_WINDOWS) as f32],
            windows,
            points,
            boxes,
        };
        self.queue.write_buffer(&self.globals_buffer, 0, bytemuck::bytes_of(&globals));
    }

    /// Records and submits the frame; returns seconds spent acquiring the image.
    fn render(&mut self, state: &FrameState) -> f32 {
        let acquire_start = Instant::now();
        let acquired = self.surface.get_current_texture();
        let acquire = acquire_start.elapsed().as_secs_f32();
        let frame = match acquired {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                self.force = true;
                return acquire;
            }
            _ => return acquire,
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("Twinhaus frame") });
        let timing_on = self.timing.as_ref().is_some_and(|t| !t.pending);
        self.encode_frame(&mut encoder, &view, state, timing_on);
        self.submit_timed(encoder, timing_on);
        self.queue.present(frame);
        acquire
    }

    /// Records every pass of a frame into `view`: the swap chain, or an
    /// off-screen colour target for the hero captures.
    fn encode_frame(&mut self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, state: &FrameState, timing_on: bool) {
        fn ts(begin: Option<u32>, end: Option<u32>, t: &Option<Timing>, on: bool) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
            t.as_ref().filter(|_| on && (begin.is_some() || end.is_some())).map(|t| wgpu::RenderPassTimestampWrites {
                query_set: &t.set,
                beginning_of_pass_write_index: begin,
                end_of_pass_write_index: end,
            })
        }
        let hidden = |d: &gpu_scene::DrawDef| d.cutaway && state.cutaway;

        // ---- sun shadows (only when something moved) ---------------------
        let mut first_written = false;
        if self.shadow_dirty {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sun shadow pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: ts(Some(0), None, &self.timing, timing_on),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            first_written = true;
            pass.set_pipeline(&self.shadow_pipeline);
            pass.set_bind_group(0, &self.shadow_globals_bind_group, &[]);
            pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            let mut order: Vec<usize> =
                (0..self.scene.draws.len()).filter(|&i| !self.scene.draws[i].alpha_blend && !hidden(&self.scene.draws[i])).collect();
            order.sort_by_key(|&i| self.scene.draws[i].entity);
            let mut bound = usize::MAX;
            for i in order {
                let d = &self.scene.draws[i];
                if d.entity != bound {
                    pass.set_bind_group(2, &self.entity_bind_group, &[(d.entity as u64 * SLOT) as u32]);
                    bound = d.entity;
                }
                pass.draw_indexed(d.index_start..d.index_start + d.index_count, 0, 0..1);
            }
        }

        // ---- HDR scene pass --------------------------------------------------------
        let planes = frustum_planes(state.camera.view_proj(self.target.0 as f32 / self.target.1.max(1) as f32));
        let visible = |i: usize| {
            let d = &self.scene.draws[i];
            let (mn, mx) = transform_aabb(Mat4::from_cols_array_2d(&self.entity_uniforms[d.entity].model), d.aabb_min, d.aabb_max);
            aabb_in_frustum(&planes, mn, mx)
        };
        let mut opaque: Vec<usize> = (0..self.scene.draws.len())
            .filter(|&i| {
                let d = &self.scene.draws[i];
                !d.alpha_blend && !hidden(d) && aabb_in_frustum(&planes, self.world_aabbs[d.entity].0, self.world_aabbs[d.entity].1)
            })
            .filter(|&i| visible(i))
            .collect();
        // Batch by pipeline, then material, then entity slot.
        opaque.sort_by_key(|&i| {
            let d = &self.scene.draws[i];
            (d.double_sided, d.material, d.entity)
        });
        let eye = state.camera.eye();
        let mut alpha: Vec<(usize, f32)> = (0..self.scene.draws.len())
            .filter(|&i| {
                let d = &self.scene.draws[i];
                d.alpha_blend && !hidden(d)
            })
            .filter(|&i| visible(i))
            .map(|i| {
                let d = &self.scene.draws[i];
                let m = Mat4::from_cols_array_2d(&self.entity_uniforms[d.entity].model);
                let c = m.transform_point3((d.aabb_min + d.aabb_max) * 0.5);
                (i, (c - eye).length_squared())
            })
            .collect();
        alpha.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        self.last_visible = opaque.len() + alpha.len();

        // ---- normals + depth prepass, then SSAO at half size ----------------------
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("normal prepass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.gbuf_normal,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.targets.gbuf_depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: ts(if first_written { None } else { Some(0) }, None, &self.timing, timing_on),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.prepass_pipeline);
            pass.set_bind_group(0, &self.globals_bind_group, &[]);
            pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            let (mut mat, mut ent) = (usize::MAX, usize::MAX);
            for &i in &opaque {
                let d = &self.scene.draws[i];
                if d.material != mat {
                    pass.set_bind_group(1, &self.materials[d.material], &[]);
                    mat = d.material;
                }
                if d.entity != ent {
                    pass.set_bind_group(2, &self.entity_bind_group, &[(d.entity as u64 * SLOT) as u32]);
                    ent = d.entity;
                }
                pass.draw_indexed(d.index_start..d.index_start + d.index_count, 0, 0..1);
            }
        }
        for (target, pipeline, group) in [
            (&self.targets.ao_raw, &self.ssao_pipeline, &self.targets.ao_group),
            (&self.targets.ao, &self.blur_pipeline, &self.targets.blur_group),
        ] {
            let mut pass = post_pass(encoder, target, "ssao", None);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.globals_bind_group, &[]);
            pass.set_bind_group(3, group, &[]);
            pass.draw(0..3, 0..1);
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.hdr_msaa,
                    resolve_target: Some(&self.targets.hdr),
                    depth_slice: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.targets.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.sky_pipeline);
            pass.set_bind_group(0, &self.globals_bind_group, &[]);
            pass.draw(0..3, 0..1);
            pass.set_bind_group(3, &self.targets.frame_group, &[]);

            pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
            pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            let (mut pipe, mut mat, mut ent) = (u8::MAX, usize::MAX, usize::MAX);
            for &i in &opaque {
                let d = &self.scene.draws[i];
                let kind = d.double_sided as u8;
                if kind != pipe {
                    pass.set_pipeline(if d.double_sided { &self.main_double } else { &self.main_opaque });
                    pipe = kind;
                }
                if d.material != mat {
                    pass.set_bind_group(1, &self.materials[d.material], &[]);
                    mat = d.material;
                }
                if d.entity != ent {
                    pass.set_bind_group(2, &self.entity_bind_group, &[(d.entity as u64 * SLOT) as u32]);
                    ent = d.entity;
                }
                pass.draw_indexed(d.index_start..d.index_start + d.index_count, 0, 0..1);
            }
            if !alpha.is_empty() {
                pass.set_pipeline(&self.main_alpha);
            }
            for &(i, _) in &alpha {
                let d = &self.scene.draws[i];
                pass.set_bind_group(1, &self.materials[d.material], &[]);
                pass.set_bind_group(2, &self.entity_bind_group, &[(d.entity as u64 * SLOT) as u32]);
                pass.draw_indexed(d.index_start..d.index_start + d.index_count, 0, 0..1);
            }
        }

        // ---- resolve: blur pyramid of the scene, then reflections and blur circle ---------
        for (view, group) in self.targets.scene_mip_views.iter().zip(&self.targets.scene_mip_groups) {
            let mut pass = post_pass(encoder, view, "scene blur", None);
            pass.set_pipeline(&self.down_pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
        {
            let mut pass = post_pass(encoder, &self.targets.lit, "resolve", None);
            pass.set_pipeline(&self.resolve_pipeline);
            pass.set_bind_group(0, &self.globals_bind_group, &[]);
            pass.set_bind_group(3, &self.targets.resolve_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // ---- bloom ------------------------------------------------------------------------
        let levels = self.targets.bloom_views.len();
        for i in 0..levels {
            let mut pass = post_pass(encoder, &self.targets.bloom_views[i], "bloom down", None);
            pass.set_pipeline(&self.down_pipeline);
            pass.set_bind_group(0, &self.targets.down_groups[i], &[]);
            pass.draw(0..3, 0..1);
        }
        for i in (0..levels.saturating_sub(1)).rev() {
            let mut pass = post_pass(encoder, &self.targets.bloom_views[i], "bloom up", Some(()));
            pass.set_pipeline(&self.up_pipeline);
            pass.set_bind_group(0, &self.targets.up_groups[i], &[]);
            pass.draw(0..3, 0..1);
        }

        // ---- tone map, then FXAA onto the swap chain ---------------------------------
        {
            let mut pass = post_pass(encoder, &self.targets.ldr, "composite", None);
            pass.set_pipeline(&self.composite_pipeline);
            pass.set_bind_group(0, &self.targets.composite_group, &[]);
            pass.draw(0..3, 0..1);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("fxaa"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts(None, Some(1), &self.timing, timing_on),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.fxaa_pipeline);
            pass.set_bind_group(0, &self.targets.fxaa_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    fn submit_timed(&mut self, mut encoder: wgpu::CommandEncoder, timing_on: bool) {
        if let Some(t) = self.timing.as_mut().filter(|_| timing_on) {
            encoder.resolve_query_set(&t.set, 0..2, &t.resolve, 0);
            encoder.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, 16);
        }
        self.queue.submit([encoder.finish()]);
        if let Some(t) = self.timing.as_mut().filter(|_| timing_on) {
            let ready = t.ready.clone();
            t.read.map_async(wgpu::MapMode::Read, .., move |r| {
                if r.is_ok() {
                    ready.store(true, Ordering::Release);
                }
            });
            t.pending = true;
        }
    }

    /// Renders `state` off-screen at a fixed size for the hero captures,
    /// `frames` times, and returns the last image with the median GPU time.
    /// The first frame draws the shadow map and is left out of the timing.
    fn hero(&mut self, state: &FrameState, width: u32, height: u32, frames: u32, keep: bool) -> HeroShot {
        let saved = self.target;
        if !keep || saved != (width, height) {
            self.target = (width, height);
            self.targets = make_targets(
                &self.device,
                &self.queue,
                &self.post_layout,
                &self.post_sampler,
                &self.post_buffer,
                &self.ao_kit,
                width,
                height,
            );
        }
        let colour = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hero colour"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = colour.create_view(&Default::default());
        self.update_entities(state);
        self.update_globals(state);
        self.shadow_dirty = true;
        let wait = || wgpu::PollType::Wait { submission_index: None, timeout: None };
        let mut times = Vec::new();
        for i in 0..frames.max(2) {
            let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("hero frame") });
            let timing_on = i > 0 && self.timing.as_ref().is_some_and(|t| !t.pending);
            self.encode_frame(&mut encoder, &view, state, timing_on);
            self.submit_timed(encoder, timing_on);
            self.shadow_dirty = false;
            let _ = self.device.poll(wait());
            self.poll_timing();
            if let Some(ms) = self.timing.as_ref().and_then(|t| t.last_ms).filter(|_| timing_on) {
                times.push(ms);
            }
        }
        times.sort_by(f32::total_cmp);
        let gpu_ms = times.get(times.len() / 2).copied();

        let row = (4 * width).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let read = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hero readback"),
            size: (row * height) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("hero readback") });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &colour, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(height) },
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.queue.submit([encoder.finish()]);
        read.map_async(wgpu::MapMode::Read, .., |_| {});
        let _ = self.device.poll(wait());
        let bgra = matches!(self.config.format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
        let mut rgba = Vec::with_capacity((4 * width * height) as usize);
        if let Ok(data) = read.get_mapped_range(..) {
            for line in data.chunks_exact(row as usize) {
                for px in line[..(4 * width) as usize].as_chunks::<4>().0 {
                    let (r, b) = if bgra { (px[2], px[0]) } else { (px[0], px[2]) };
                    rgba.extend_from_slice(&[r, px[1], b, 255]);
                }
            }
        }
        read.unmap();

        if !keep {
            self.target = saved;
            self.targets = make_targets(
                &self.device,
                &self.queue,
                &self.post_layout,
                &self.post_sampler,
                &self.post_buffer,
                &self.ao_kit,
                saved.0,
                saved.1,
            );
        }
        self.force = true;
        self.last_state = None;
        HeroShot { width, height, rgba, gpu_ms, frames: times.len() as u32 }
    }
}

fn post_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    target: &'a wgpu::TextureView,
    label: &'a str,
    keep: Option<()>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: if keep.is_some() { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::BLACK) },
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// The lens behind the depth of field, for a camera with vertical field of
/// view `fov` focused `focus_ft` away, on a picture `height` pixels tall.
/// Returns the blur circle radius of a point at infinity, in pixels (the
/// shader scales it by how far a surface is from the focus plane), and the
/// pixels one radian covers at the screen centre.
fn lens(fov: f32, focus_ft: f32, height: f32) -> (f32, f32) {
    let half = (fov * 0.5).tan().max(1e-3);
    let focal_mm = SENSOR_MM * 0.5 / half;
    let focus_mm = (focus_ft * 304.8).max(focal_mm * 2.0);
    let circle_mm = focal_mm * focal_mm / (F_NUMBER * (focus_mm - focal_mm));
    (0.5 * circle_mm * height / SENSOR_MM, height * 0.5 / half)
}

fn sun_direction() -> Vec3 {
    Vec3::new(-0.34, 0.88, 0.42).normalize()
}

/// Orthographic sun frustum fitted tightly around the room, so the 4096²
/// map spends its texels on the 16 × 10 × 8 ft box and nothing else.
fn fit_shadow(sun: Vec3) -> (Mat4, f32) {
    let room = crate::scene_meta::room();
    let lo = Vec3::new(-0.4, -0.35, -0.4);
    let hi = Vec3::new(room.x + 0.4, room.y + 0.3, room.z + 0.4);
    let center = (lo + hi) * 0.5;
    let view = glam::camera::rh::view::look_at_mat4(center + sun * 30.0, center, Vec3::Y);
    let mut mn = Vec3::splat(f32::INFINITY);
    let mut mx = Vec3::splat(f32::NEG_INFINITY);
    for i in 0..8 {
        let c = Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z });
        let v = view.transform_point3(c);
        mn = mn.min(v);
        mx = mx.max(v);
    }
    let pad = 0.25;
    let proj = glam::camera::rh::proj::directx::orthographic(mn.x - pad, mx.x + pad, mn.y - pad, mx.y + pad, -mx.z - 1.0, -mn.z + 1.0);
    let bias = Mat4::from_translation(Vec3::new(0.5, 0.5, 0.0)) * Mat4::from_scale(Vec3::new(0.5, -0.5, 1.0));
    let depth_range = (mx.z - mn.z) + 2.0;
    let width = (mx.x - mn.x).max(mx.y - mn.y) + pad * 2.0;
    // Sun softness (the shader has SUN_SOFTNESS to match), wider than the
    // true half degree so sky-lit edges feather too: uv per unit of depth.
    (bias * proj * view, depth_range * 0.045 / width)
}

fn transform_aabb(m: Mat4, mn: Vec3, mx: Vec3) -> (Vec3, Vec3) {
    let c = (mn + mx) * 0.5;
    let e = (mx - mn) * 0.5;
    let wc = m.transform_point3(c);
    let abs = glam::Mat3::from_cols(m.x_axis.truncate().abs(), m.y_axis.truncate().abs(), m.z_axis.truncate().abs());
    let we = abs * e;
    (wc - we, wc + we)
}

fn frustum_planes(vp: Mat4) -> [Vec4; 6] {
    let r0 = vp.row(0);
    let r1 = vp.row(1);
    let r2 = vp.row(2);
    let r3 = vp.row(3);
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2]
}

fn aabb_in_frustum(planes: &[Vec4; 6], mn: Vec3, mx: Vec3) -> bool {
    planes.iter().all(|p| {
        let v = Vec3::new(if p.x >= 0.0 { mx.x } else { mn.x }, if p.y >= 0.0 { mx.y } else { mn.y }, if p.z >= 0.0 { mx.z } else { mn.z });
        p.truncate().dot(v) + p.w >= 0.0
    })
}

#[allow(clippy::too_many_arguments)]
fn make_targets(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    post_buffer: &wgpu::Buffer,
    ao_kit: &AoKit,
    width: u32,
    height: u32,
) -> PostTargets {
    let tex = |label, w: u32, h: u32, samples, format, usage, mips| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
            mip_level_count: mips,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let att = wgpu::TextureUsages::RENDER_ATTACHMENT;
    let both = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    let hdr_msaa = tex("hdr msaa", width, height, MSAA, HDR, att, 1).create_view(&Default::default());
    let depth = tex("depth", width, height, MSAA, DEPTH, att, 1).create_view(&Default::default());
    let hdr = tex("hdr resolve", width, height, 1, HDR, both, 1).create_view(&Default::default());

    let mut sizes = Vec::new();
    let (mut w, mut h) = (width / 2, height / 2);
    for _ in 0..BLOOM_LEVELS {
        if w < 4 || h < 4 {
            break;
        }
        sizes.push((w, h));
        w /= 2;
        h /= 2;
    }
    let bloom = tex("bloom", sizes[0].0, sizes[0].1, 1, HDR, both, sizes.len() as u32);
    let views: Vec<wgpu::TextureView> = (0..sizes.len())
        .map(|i| {
            bloom.create_view(&wgpu::TextureViewDescriptor { base_mip_level: i as u32, mip_level_count: Some(1), ..Default::default() })
        })
        .collect();

    let mut slot = 0u64;
    let mut group = |src: &wgpu::TextureView, aux: &wgpu::TextureView, src_size: (u32, u32), params: [f32; 4], extra: [f32; 4]| {
        let uniform = PostGpu {
            texel: [1.0 / src_size.0 as f32, 1.0 / src_size.1 as f32, src_size.0 as f32, src_size.1 as f32],
            params,
            extra,
            _pad: [0.0; 52],
        };
        let offset = slot * SLOT;
        slot += 1;
        queue.write_buffer(post_buffer, offset, bytemuck::bytes_of(&uniform));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post bg"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: post_buffer,
                        offset,
                        size: wgpu::BufferSize::new(48),
                    }),
                },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(aux) },
            ],
        })
    };
    // The scene's blur pyramid, in the compressed space the scene resolves in.
    let lit = tex("lit", width, height, 1, HDR, both, 1).create_view(&Default::default());
    let mut mip_sizes = Vec::new();
    let (mut w, mut h) = (width / 2, height / 2);
    for _ in 0..SCENE_MIPS {
        if w < 4 || h < 4 {
            break;
        }
        mip_sizes.push((w, h));
        w /= 2;
        h /= 2;
    }
    let scene_mips = tex("scene blur", mip_sizes[0].0, mip_sizes[0].1, 1, HDR, both, mip_sizes.len() as u32);
    let scene_mip_views: Vec<wgpu::TextureView> = (0..mip_sizes.len())
        .map(|i| {
            scene_mips.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: i as u32,
                mip_level_count: Some(1),
                ..Default::default()
            })
        })
        .collect();
    let mut scene_mip_groups = Vec::new();
    for i in 0..mip_sizes.len() {
        if i == 0 {
            scene_mip_groups.push(group(&hdr, &hdr, (width, height), [0.0; 4], [0.0; 4]));
        } else {
            scene_mip_groups.push(group(&scene_mip_views[i - 1], &scene_mip_views[i - 1], mip_sizes[i - 1], [0.0; 4], [0.0; 4]));
        }
    }

    let threshold = [1.1, 0.55, 0.0, 1.0];
    let mut down_groups = Vec::new();
    for i in 0..sizes.len() {
        if i == 0 {
            down_groups.push(group(&lit, &lit, (width, height), threshold, [0.0; 4]));
        } else {
            down_groups.push(group(&views[i - 1], &views[i - 1], sizes[i - 1], [0.0; 4], [0.0; 4]));
        }
    }
    let mut up_groups = Vec::new();
    for i in 0..sizes.len().saturating_sub(1) {
        up_groups.push(group(&views[i + 1], &views[i + 1], sizes[i + 1], [0.0; 4], [0.0; 4]));
    }
    // Bloom at 0.14 (was 0.22): the glow around a bright window stays close to
    // the frame. extra.z is the grain, in display levels over the dither.
    let composite_group = group(&lit, &views[0], (width, height), [0.0, 0.0, 0.14, 0.0], [0.0, 0.32, 0.8, 0.0]);
    let ldr = tex("ldr", width, height, 1, LDR, both, 1).create_view(&Default::default());
    let fxaa_group = group(&ldr, &ldr, (width, height), [0.0; 4], [0.0; 4]);

    let gbuf_normal = tex("gbuf normal", width, height, 1, GBUF, both, 1).create_view(&Default::default());
    let gbuf_depth = tex("gbuf depth", width, height, 1, DEPTH, both, 1).create_view(&Default::default());
    let (hw, hh) = (width.div_ceil(2), height.div_ceil(2));
    let ao_raw = tex("ao raw", hw, hh, 1, AO, both, 1).create_view(&Default::default());
    let ao = tex("ao", hw, hh, 1, AO, both, 1).create_view(&Default::default());
    let tv = wgpu::BindingResource::TextureView;
    let ao_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ssao bg"),
        layout: &ao_kit.ao_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 3, resource: tv(&gbuf_normal) },
            wgpu::BindGroupEntry { binding: 4, resource: tv(&gbuf_depth) },
        ],
    });
    let blur_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ssao blur bg"),
        layout: &ao_kit.blur_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 4, resource: tv(&gbuf_depth) },
            wgpu::BindGroupEntry { binding: 5, resource: tv(&ao_raw) },
        ],
    });
    let frame_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("frame bg"),
        layout: &ao_kit.frame_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: tv(&ao) },
            wgpu::BindGroupEntry { binding: 1, resource: tv(&ao_kit.env_view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&ao_kit.sampler) },
        ],
    });
    let resolve_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("resolve bg"),
        layout: &ao_kit.resolve_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&ao_kit.sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: tv(&gbuf_normal) },
            wgpu::BindGroupEntry { binding: 4, resource: tv(&gbuf_depth) },
            wgpu::BindGroupEntry { binding: 6, resource: tv(&hdr) },
            wgpu::BindGroupEntry { binding: 7, resource: tv(&scene_mips.create_view(&Default::default())) },
        ],
    });
    PostTargets {
        hdr_msaa,
        hdr,
        depth,
        lit,
        scene_mip_views,
        scene_mip_groups,
        resolve_group,
        bloom_views: views,
        down_groups,
        up_groups,
        composite_group,
        ldr,
        fxaa_group,
        gbuf_normal,
        gbuf_depth,
        ao_raw,
        ao,
        ao_group,
        blur_group,
        frame_group,
    }
}

/// The room light probe (`assets/env/room_daylight.hdr`, rendered by
/// `assets/blender/env_probe.py`): an equirect panorama normalised to an
/// average brightness of 1, with a box-filtered mip chain that stands in for
/// roughness. The shader multiplies it into the daylight and Hue ambient, so
/// it adds the room's shape to reflections without changing their level.
/// Without the file, a 1x1 white texture leaves lighting as it was.
fn load_env(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    let levels = crate::scene_meta::assets_dir()
        .and_then(|dir| std::fs::read(dir.join("env").join("room_daylight.hdr")).ok())
        .and_then(|bytes| image::load_from_memory_with_format(&bytes, image::ImageFormat::Hdr).ok())
        .map(|img| env_mips(&img.to_rgb32f()))
        .unwrap_or_else(|| vec![(1, 1, vec![[1.0f32; 3]])]);
    let (w, h, _) = &levels[0];
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("environment probe"),
        size: wgpu::Extent3d { width: *w, height: *h, depth_or_array_layers: 1 },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, (lw, lh, px)) in levels.iter().enumerate() {
        let data: Vec<u16> = px.iter().flat_map(|c| [f16(c[0]), f16(c[1]), f16(c[2]), f16(1.0)]).collect();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&data),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(lw * 8), rows_per_image: Some(*lh) },
            wgpu::Extent3d { width: *lw, height: *lh, depth_or_array_layers: 1 },
        );
    }
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// Normalises an equirect panorama (solid-angle weighted mean luminance 1)
/// and builds its 2x2 box mip chain down to one texel.
fn env_mips(img: &image::Rgb32FImage) -> Vec<(u32, u32, Vec<[f32; 3]>)> {
    let (w, h) = img.dimensions();
    let mut px: Vec<[f32; 3]> = img.pixels().map(|p| [p[0].max(0.0), p[1].max(0.0), p[2].max(0.0)]).collect();
    let (mut sum, mut weight) = (0.0f64, 0.0f64);
    for y in 0..h {
        let wgt = (std::f64::consts::PI * (y as f64 + 0.5) / h as f64).sin();
        for x in 0..w {
            let c = px[(y * w + x) as usize];
            sum += (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]) as f64 * wgt;
            weight += wgt;
        }
    }
    let k = if sum > 0.0 { (weight / sum) as f32 } else { 1.0 };
    for c in &mut px {
        *c = c.map(|v| v * k);
    }
    let mut levels = vec![(w, h, px)];
    while let Some((lw, lh, prev)) = levels.last().filter(|(lw, lh, _)| *lw > 1 || *lh > 1) {
        let (nw, nh) = ((lw / 2).max(1), (lh / 2).max(1));
        let mut next = vec![[0.0f32; 3]; (nw * nh) as usize];
        for y in 0..nh {
            for x in 0..nw {
                let mut acc = [0.0f32; 3];
                let mut n = 0.0;
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let (sx, sy) = ((x * 2 + dx).min(lw - 1), (y * 2 + dy).min(lh - 1));
                    let c = prev[(sy * lw + sx) as usize];
                    for i in 0..3 {
                        acc[i] += c[i];
                    }
                    n += 1.0;
                }
                next[(y * nw + x) as usize] = acc.map(|v| v / n);
            }
        }
        levels.push((nw, nh, next));
    }
    levels
}

/// f32 -> IEEE half (round to nearest; out of range clamps to the largest half).
fn f16(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    let man = b & 0x7f_ffff;
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = (man | 0x80_0000) >> (1 - exp);
        return sign | ((m + 0x1000) >> 13) as u16;
    }
    if exp >= 31 {
        return sign | 0x7bff;
    }
    let r = (((exp as u32) << 10) | (man >> 13)) + ((man >> 12) & 1);
    sign | r.min(0x7bff) as u16
}

fn scene_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    vertex: &wgpu::VertexBufferLayout<'_>,
    depth: wgpu::DepthStencilState,
    cull: Option<wgpu::Face>,
    alpha: bool,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if alpha { "alpha" } else { "opaque" }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(vertex.clone())],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR,
                blend: Some(if alpha { wgpu::BlendState::ALPHA_BLENDING } else { wgpu::BlendState::REPLACE }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: cull,
            ..Default::default()
        },
        depth_stencil: Some(depth),
        multisample: wgpu::MultisampleState { count: MSAA, mask: !0, alpha_to_coverage_enabled: false },
        multiview_mask: None,
        cache: None,
    })
}

fn material_gpu(mat: &MaterialDef) -> MaterialGpuUniform {
    MaterialGpuUniform {
        base_color: mat.base_color,
        // Negative strength = "take the colour from the entity's Hue light".
        emissive: if mat.hue.is_some() {
            [1.0, 1.0, 1.0, -1.0]
        } else {
            [mat.emissive[0], mat.emissive[1], mat.emissive[2], mat.emissive_strength]
        },
        params: [mat.metallic, mat.roughness, mat.normal_scale, mat.occlusion_strength],
        uv: [mat.uv.offset[0], mat.uv.offset[1], mat.uv.scale[0], mat.uv.scale[1]],
        extra: [
            mat.uv.rotation,
            if mat.alpha_mode == 2 { mat.alpha_cutoff } else { 0.0 },
            mat.alpha_mode as f32,
            if mat.double_sided { 1.0 } else { 0.0 },
        ],
    }
}

fn solid_view(device: &wgpu::Device, queue: &wgpu::Queue, rgba: [u8; 4], srgb: bool, label: &str) -> wgpu::TextureView {
    let texture = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: if srgb { wgpu::TextureFormat::Rgba8UnormSrgb } else { wgpu::TextureFormat::Rgba8Unorm },
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &rgba,
    );
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// sRGB-encoded colour channel -> linear.
pub fn srgb_to_linear(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

pub fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    let h = h.rem_euclid(1.0) * 6.0;
    let s = s.clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c * 0.5;
    [(r + m).clamp(0.0, 1.0), (g + m).clamp(0.0, 1.0), (b + m).clamp(0.0, 1.0)]
}

#[allow(dead_code)]
fn _assert_sizes() {
    const _: () = assert!(std::mem::size_of::<EntityGpu>() == 256);
    const _: () = assert!(std::mem::size_of::<PostGpu>() == 256);
    let _ = Vec2::ZERO;
}

struct Defaults {
    white_srgb: wgpu::TextureView,
    white_linear: wgpu::TextureView,
    flat_normal: wgpu::TextureView,
}

struct LiveTex {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: (u32, u32),
}

impl Gpu {
    /// Uploads queued live frames; (re)creates textures when sizes change.
    fn upload_live(&mut self) {
        if self.live_pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.live_pending);
        let mut rebind = Vec::new();
        for (key, (w, h, rgba)) in pending {
            if w == 0 || h == 0 || w > 8192 || h > 8192 || rgba.len() < (w * h * 4) as usize {
                continue;
            }
            if self.live.get(&key).is_none_or(|t| t.size != (w, h)) {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("live screen"),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                self.live.insert(key.clone(), LiveTex { texture, view, size: (w, h) });
                rebind.push(key.clone());
            }
            let t = &self.live[&key];
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &t.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &rgba[..(w * h * 4) as usize],
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * w), rows_per_image: Some(h) },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        }
        for key in rebind {
            self.rebind_live(&key);
        }
        self.force = true;
    }

    /// Rebuilds the bind groups of materials that show `key`.
    fn rebind_live(&mut self, key: &str) {
        for i in 0..self.scene.materials.len() {
            let m = &self.scene.materials[i];
            if (m.live.as_deref() == Some(key) || m.picture.as_deref() == Some(key)) && i < self.materials.len() {
                self.materials[i] = material_bind_group(
                    &self.device,
                    &self.queue,
                    &self.material_layout,
                    &self.sampler,
                    &self.views,
                    &self.defaults,
                    &self.material_buffer,
                    i,
                    &self.scene.materials[i],
                    &self.live,
                );
            }
        }
        self.force = true;
    }
}

/// Uploads whatever these materials use that the GPU doesn't have yet, and
/// returns how many textures that was.
fn ensure_views<'a>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    views: &mut HashMap<(usize, TexKind), wgpu::TextureView>,
    materials: impl Iterator<Item = &'a MaterialDef>,
    compressed: bool,
) -> usize {
    let mut wanted: Vec<(usize, TexKind)> = Vec::new();
    for mat in materials {
        for (img, kind) in [
            (mat.base_image, TexKind::Srgb),
            (mat.emissive_image, TexKind::Srgb),
            (mat.normal_image, TexKind::Normal),
            (mat.occlusion_image, TexKind::Linear),
            (mat.metal_rough_image, TexKind::Linear),
        ] {
            if let Some(i) = img {
                if !views.contains_key(&(i, kind)) && !wanted.contains(&(i, kind)) {
                    wanted.push((i, kind));
                }
            }
        }
    }
    let jobs: Vec<(std::sync::Arc<gpu_scene::ImageDef>, TexKind, (usize, TexKind))> =
        wanted.iter().filter_map(|&(i, kind)| gpu_scene::image(i).map(|img| (img, kind, (i, kind)))).collect();
    let encoded = gpu_textures::encode_all(&jobs.iter().map(|(img, kind, _)| (img.clone(), *kind)).collect::<Vec<_>>(), compressed);
    for ((_, _, key), e) in jobs.iter().zip(encoded.iter()) {
        views.insert(*key, gpu_textures::upload(device, queue, e));
    }
    jobs.len()
}

#[allow(clippy::too_many_arguments)]
fn material_bind_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    material_layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    views: &HashMap<(usize, TexKind), wgpu::TextureView>,
    defaults: &Defaults,
    material_buffer: &wgpu::Buffer,
    index: usize,
    mat: &MaterialDef,
    live: &HashMap<String, LiveTex>,
) -> wgpu::BindGroup {
    let view = |img: Option<usize>, kind: TexKind, fallback: &wgpu::TextureView| {
        img.and_then(|i| views.get(&(i, kind)).cloned()).unwrap_or_else(|| fallback.clone())
    };
    let base = match mat.picture.as_ref().and_then(|k| live.get(k)) {
        Some(t) => t.view.clone(),
        None => view(mat.base_image, TexKind::Srgb, &defaults.white_srgb),
    };
    let normal = view(mat.normal_image, TexKind::Normal, &defaults.flat_normal);
    let occlusion = view(mat.occlusion_image, TexKind::Linear, &defaults.white_linear);
    let metal_rough = view(mat.metal_rough_image, TexKind::Linear, &defaults.white_linear);
    let live_view = mat.live.as_ref().and_then(|k| live.get(k)).map(|t| t.view.clone());
    let emissive = live_view.clone().unwrap_or_else(|| view(mat.emissive_image, TexKind::Srgb, &defaults.white_srgb));
    let mut uniform = material_gpu(mat);
    if live_view.is_some() {
        // The frame carries the colour; keep the authored brightness.
        let strength = if mat.emissive_strength > 0.0 { mat.emissive_strength } else { 1.0 };
        uniform.emissive = [1.0, 1.0, 1.0, strength];
    }
    let offset = SLOT * index as u64;
    queue.write_buffer(material_buffer, offset, bytemuck::bytes_of(&uniform));
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("material bg"),
        layout: material_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: material_buffer,
                    offset,
                    size: wgpu::BufferSize::new(80),
                }),
            },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&base) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&normal) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&emissive) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&occlusion) },
            wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&metal_rough) },
        ],
    })
}

/// Everything that depends on the scene's contents rather than the device.
struct SceneResources {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    entity_buffer: wgpu::Buffer,
    entity_bind_group: wgpu::BindGroup,
    material_buffer: wgpu::Buffer,
    materials: Vec<wgpu::BindGroup>,
    static_models: Vec<Mat4>,
}

impl SceneResources {
    #[allow(clippy::too_many_arguments)]
    fn create(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &SceneData,
        entity_layout: &wgpu::BindGroupLayout,
        material_layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        views: &HashMap<(usize, TexKind), wgpu::TextureView>,
        defaults: &Defaults,
        live: &HashMap<String, LiveTex>,
    ) -> Self {
        // wgpu rejects zero-sized buffers; keep at least one element.
        let verts: &[u8] = if scene.vertices.is_empty() { &[0u8; 48] } else { bytemuck::cast_slice(&scene.vertices) };
        let inds: &[u8] = if scene.indices.is_empty() { &[0u8; 12] } else { bytemuck::cast_slice(&scene.indices) };
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vertices"),
            contents: verts,
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("indices"),
            contents: inds,
            usage: wgpu::BufferUsages::INDEX,
        });
        let entity_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("entity uniforms"),
            size: SLOT * scene.entities.len().max(1) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let entity_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("entity bg"),
            layout: entity_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &entity_buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(SLOT),
                }),
            }],
        });
        // Static entities (architecture) sit at their authored place.
        let static_models: Vec<Mat4> = scene.entities.iter().map(|e| Mat4::from_translation(e.pivot)).collect();

        let material_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("material uniforms"),
            size: SLOT * scene.materials.len().max(1) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut materials = Vec::with_capacity(scene.materials.len());
        for (index, mat) in scene.materials.iter().enumerate() {
            materials.push(material_bind_group(
                device,
                queue,
                material_layout,
                sampler,
                views,
                defaults,
                &material_buffer,
                index,
                mat,
                live,
            ));
        }
        Self { vertex_buffer, index_buffer, entity_buffer, entity_bind_group, material_buffer, materials, static_models }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats_round_trip_the_values_we_use() {
        let back = |h: u16| {
            let (s, e, m) = ((h >> 15) & 1, ((h >> 10) & 31) as i32, (h & 1023) as f32);
            let v = if e == 0 { m / 1024.0 * 2f32.powi(-14) } else { (1.0 + m / 1024.0) * 2f32.powi(e - 15) };
            if s == 1 {
                -v
            } else {
                v
            }
        };
        assert_eq!(f16(0.0), 0);
        assert_eq!(f16(1.0), 0x3c00);
        for v in [0.001, 0.25, 0.5, 1.7, 3.0, 63.9, 1000.0] {
            assert!((back(f16(v)) - v).abs() / v < 1e-3, "{v}");
        }
        assert_eq!(f16(1e9), 0x7bff, "clamps instead of overflowing to infinity");
    }

    #[test]
    fn the_lens_blurs_close_ups_and_leaves_the_dollhouse_sharp() {
        // The detail hero view: a 37 mm lens at f/2.8 focused 3.4 ft away.
        let (near, per_radian) = lens(0.62, 3.4, 1080.0);
        assert!((8.0..16.0).contains(&near), "close-up blur circle {near}");
        assert!((per_radian - 540.0 / 0.31f32.tan()).abs() < 0.5);
        // The default dollhouse view is focused 21.5 ft away: under a pixel.
        let (far, _) = lens(0.80, 21.5, 1080.0);
        assert!(far < 1.0, "dollhouse blur circle {far}");
        // A focus distance inside the lens stays finite.
        assert!(lens(0.8, 0.0, 1080.0).0.is_finite());
    }

    #[test]
    fn the_probe_is_normalised_and_mipped_to_one_texel() {
        let mut img = image::Rgb32FImage::new(64, 32);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgb([x as f32 * 0.1, 2.0, if y < 4 { 40.0 } else { 0.5 }]);
        }
        let levels = env_mips(&img);
        assert_eq!(levels.len(), 7);
        assert_eq!((levels[6].0, levels[6].1), (1, 1));
        // Solid-angle weighted mean luminance is 1.
        let (w, h, px) = &levels[0];
        let (mut sum, mut weight) = (0.0f64, 0.0f64);
        for y in 0..*h {
            let wgt = (std::f64::consts::PI * (y as f64 + 0.5) / *h as f64).sin();
            for x in 0..*w {
                let c = px[(y * w + x) as usize];
                sum += (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]) as f64 * wgt;
                weight += wgt;
            }
        }
        assert!((sum / weight - 1.0).abs() < 1e-3, "{}", sum / weight);
    }
}
