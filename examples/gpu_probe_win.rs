//! Milestone 1 architecture probe.
//!
//! Proves the exact integration path used by Twinhaus:
//!
//!   GPUI Fast window
//!     -> DirectComposition native visual (Window::enable_window_composition)
//!     -> wgpu 30 DX12 surface created from that IDCompositionVisual
//!     -> GPU-composited inside the GPUI window (no readback, no pixel copy)
//!
//! Run with:
//!   cargo run --example gpu_probe --release

use std::any::Any;
use std::time::Duration;

use bytemuck::{Pod, Zeroable};
use gpui::prelude::*;
use gpui::{div, point, px, rgb, size, App, Bounds, Context, IntoElement, Render, Window, WindowBounds, WindowOptions};
use gpui_platform::application;
use wgpu::util::DeviceExt;
use windows::core::{IUnknown, Interface};
use windows::Win32::Graphics::DirectComposition::IDCompositionVisual;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 2],
    color: [f32; 3],
}

const SHADER: &str = r#"
struct Uniforms {
    time: f32,
    aspect: f32,
};

@group(0) @binding(0)
var<uniform> u: Uniforms;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@vertex
fn vs_main(@location(0) pos: vec2<f32>, @location(1) color: vec3<f32>) -> VOut {
    let a = u.time;
    let s = sin(a);
    let c = cos(a);
    let p = vec2<f32>(pos.x * c - pos.y * s, pos.x * s + pos.y * c);
    var out: VOut;
    out.pos = vec4<f32>(p.x / u.aspect, p.y, 0.0, 1.0);
    out.color = color;
    return out;
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color, 1.0);
}
"#;

struct Gpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    vertex_buffer: wgpu::Buffer,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    start: std::time::Instant,
}

struct Probe {
    gpu: Gpu,
    _visual: IDCompositionVisual,
    composition_surface: gpui::WindowCompositionSurface,
    size: (u32, u32),
}

impl Probe {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composition = window.enable_window_composition().expect("GPUI DirectComposition must be available");

        let surface_handle = composition.create_native_surface().expect("create native composition surface");

        let any: Box<dyn Any> =
            surface_handle.platform_surface().expect("native surface attachment").platform_handle().expect("composition visual handle");
        let unknown = any.downcast::<IUnknown>().expect("GPUI native surface handle is an IUnknown");
        let visual: IDCompositionVisual = unknown.cast().expect("composition visual is an IDCompositionVisual");

        let scale = window.scale_factor();
        let initial = window.viewport_size();
        let bounds = Bounds::new(point(px(80.0), px(80.0)), initial);
        let device_bounds = bounds.to_device_pixels(scale);
        surface_handle.platform_surface().unwrap().set_bounds(device_bounds).expect("set composition visual bounds");

        let (gpu, size) = pollster::block_on(Gpu::new(
            visual.as_raw(),
            device_bounds.size.width.0.max(1) as u32,
            device_bounds.size.height.0.max(1) as u32,
        ));

        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(16)).await;
            let alive = this.update(cx, |probe, cx| {
                probe.draw();
                cx.notify();
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();

        Self { gpu, _visual: visual, composition_surface: surface_handle, size }
    }

    fn draw(&mut self) {
        let t = self.gpu.start.elapsed().as_secs_f32();
        let aspect = self.size.0 as f32 / self.size.1.max(1) as f32;
        self.gpu.queue.write_buffer(&self.gpu.uniform_buffer, 0, bytemuck::cast_slice(&[t, aspect]));

        let frame = match self.gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                let (w, h) = self.size;
                self.gpu.resize(w, h);
                frame
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                let (w, h) = self.size;
                self.gpu.resize(w, h);
                return;
            }
            _ => return,
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("probe") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("probe-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.03, g: 0.04, b: 0.06, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.gpu.pipeline);
            pass.set_bind_group(0, &self.gpu.bind_group, &[]);
            pass.set_vertex_buffer(0, self.gpu.vertex_buffer.slice(..));
            pass.draw(0..3, 0..1);
        }
        self.gpu.queue.submit([encoder.finish()]);
        self.gpu.queue.present(frame);
    }
}

impl Gpu {
    async fn new(visual: *mut core::ffi::c_void, width: u32, height: u32) -> (Self, (u32, u32)) {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = unsafe {
            instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CompositionVisual(visual))
                .expect("wgpu surface from IDCompositionVisual")
        };
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .expect("DX12 adapter");
        let info = adapter.get_info();
        eprintln!("GPU: {} ({:?}, {:?})", info.name, info.backend, info.device_type);
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor { label: Some("twinhaus-probe-device"), ..Default::default() })
            .await
            .expect("wgpu device");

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
            label: Some("probe-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("probe-vertices"),
            contents: bytemuck::cast_slice(&[
                Vertex { pos: [0.0, 0.75], color: [1.0, 0.55, 0.25] },
                Vertex { pos: [-0.65, -0.55], color: [0.25, 0.65, 1.0] },
                Vertex { pos: [0.65, -0.55], color: [0.95, 0.95, 0.9] },
            ]),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("probe-uniforms"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("probe-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("probe-bg"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform_buffer.as_entire_binding() }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("probe-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("probe-pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x2 },
                        wgpu::VertexAttribute { offset: 8, shader_location: 1, format: wgpu::VertexFormat::Float32x3 },
                    ],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        (
            Self { surface, device, queue, config, pipeline, vertex_buffer, uniform_buffer, bind_group, start: std::time::Instant::now() },
            (width, height),
        )
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.config.width = width.max(1);
        self.config.height = height.max(1);
        self.surface.configure(&self.device, &self.config);
    }
}

impl Render for Probe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = window.scale_factor();
        let bounds = Bounds::new(point(px(80.0), px(80.0)), window.viewport_size()).to_device_pixels(scale);
        let size = (bounds.size.width.0.max(1) as u32, bounds.size.height.0.max(1) as u32);
        if size != self.size {
            self.size = size;
            self.gpu.resize(size.0, size.1);
            if let Ok(attachment) = self.composition_surface.platform_surface() {
                let _ = attachment.set_bounds(bounds);
            }
            // Commit the visual's new offset/size and make GPUI resync geometry.
            let _ = window.enable_window_composition();
        }
        cx.notify();
        div().size_full().bg(rgb(0x0a0c10)).child(
            div()
                .absolute()
                .left(px(80.0))
                .top(px(16.0))
                .text_size(px(11.0))
                .text_color(rgb(0xe9e5dd))
                .child("GPU probe — wgpu 30 on GPUI DirectComposition visual"),
        )
    }
}

pub fn main() {
    env_logger::init();
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1200.0), px(800.0)), cx);
        cx.open_window(WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() }, |window, cx| {
            cx.new(|cx| Probe::new(window, cx))
        })
        .expect("open probe window");
        cx.activate(true);
    });
}
