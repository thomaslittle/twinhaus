//! Material textures: CPU mip chains (gamma-correct for colour, renormalised
//! for normals), BC7 / BC5 block compression with a disk cache, and an RGBA8
//! fallback for adapters without BC support.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use rayon::prelude::*;

use crate::gpu_scene::ImageDef;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TexKind {
    /// Base colour / emissive.
    Srgb,
    /// Occlusion and other linear data.
    Linear,
    /// Tangent-space normal map; only RG is kept (BC5), z is rebuilt in the shader.
    Normal,
}

pub struct Encoded {
    pub format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
    /// One entry per mip level: (level width, level height, bytes).
    pub mips: Vec<(u32, u32, Vec<u8>)>,
}

const CACHE_VERSION: u32 = 2;

fn cache_dir() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("Twinhaus").join("texcache");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Encodes every (image, kind) pair, in parallel, reusing cached results.
pub fn encode_all(wanted: &[(std::sync::Arc<ImageDef>, TexKind)], bc: bool) -> Vec<Encoded> {
    let cache = if bc { cache_dir() } else { None };
    wanted
        .par_iter()
        .map(|(image, kind)| {
            let (image, kind) = (image.as_ref(), *kind);
            let key = cache_key(image, kind, bc);
            if let Some(dir) = &cache {
                if let Some(hit) = read_cache(&dir.join(format!("{key:016x}.bin"))) {
                    return hit;
                }
            }
            let encoded = encode(image, kind, bc);
            if let Some(dir) = &cache {
                write_cache(&dir.join(format!("{key:016x}.bin")), &encoded);
            }
            encoded
        })
        .collect()
}

fn cache_key(image: &ImageDef, kind: TexKind, bc: bool) -> u64 {
    let mut h = DefaultHasher::new();
    CACHE_VERSION.hash(&mut h);
    kind.hash(&mut h);
    bc.hash(&mut h);
    image.width.hash(&mut h);
    image.height.hash(&mut h);
    // Sample the pixels with a stride: plenty to tell textures apart, cheap.
    for chunk in image.rgba.chunks(4096) {
        chunk[..chunk.len().min(64)].hash(&mut h);
    }
    image.rgba.len().hash(&mut h);
    h.finish()
}

fn format_id(f: wgpu::TextureFormat) -> u32 {
    match f {
        wgpu::TextureFormat::Bc7RgbaUnormSrgb => 1,
        wgpu::TextureFormat::Bc7RgbaUnorm => 2,
        wgpu::TextureFormat::Bc5RgUnorm => 3,
        wgpu::TextureFormat::Rgba8UnormSrgb => 4,
        _ => 5,
    }
}

fn format_from_id(id: u32) -> Option<wgpu::TextureFormat> {
    Some(match id {
        1 => wgpu::TextureFormat::Bc7RgbaUnormSrgb,
        2 => wgpu::TextureFormat::Bc7RgbaUnorm,
        3 => wgpu::TextureFormat::Bc5RgUnorm,
        4 => wgpu::TextureFormat::Rgba8UnormSrgb,
        5 => wgpu::TextureFormat::Rgba8Unorm,
        _ => return None,
    })
}

fn read_cache(path: &std::path::Path) -> Option<Encoded> {
    let bytes = std::fs::read(path).ok()?;
    let mut at = 0usize;
    let u32_at = |at: &mut usize| -> Option<u32> {
        let v = u32::from_le_bytes(bytes.get(*at..*at + 4)?.try_into().ok()?);
        *at += 4;
        Some(v)
    };
    if u32_at(&mut at)? != 0x4855_4554 {
        return None;
    }
    let format = format_from_id(u32_at(&mut at)?)?;
    let width = u32_at(&mut at)?;
    let height = u32_at(&mut at)?;
    let count = u32_at(&mut at)?;
    let mut mips = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let w = u32_at(&mut at)?;
        let h = u32_at(&mut at)?;
        let len = u32_at(&mut at)? as usize;
        let data = bytes.get(at..at + len)?.to_vec();
        at += len;
        mips.push((w, h, data));
    }
    Some(Encoded { format, width, height, mips })
}

fn write_cache(path: &std::path::Path, e: &Encoded) {
    let mut out = Vec::new();
    for v in [0x4855_4554u32, format_id(e.format), e.width, e.height, e.mips.len() as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for (w, h, data) in &e.mips {
        for v in [*w, *h, data.len() as u32] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(data);
    }
    let _ = std::fs::write(path, out);
}

fn srgb_to_linear(v: u8) -> f32 {
    let v = v as f32 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0 + 0.5) as u8
}

/// Builds the full mip chain as RGBA8.
fn mip_chain(image: &ImageDef, kind: TexKind) -> Vec<(u32, u32, Vec<u8>)> {
    let mut levels = vec![(image.width, image.height, image.rgba.clone())];
    let lut: Vec<f32> = (0..=255u8).map(srgb_to_linear).collect();
    while let Some((w, h, data)) = levels.last() {
        let (w, h) = (*w, *h);
        if w == 1 && h == 1 {
            break;
        }
        let nw = (w / 2).max(1);
        let nh = (h / 2).max(1);
        let mut out = vec![0u8; (nw * nh * 4) as usize];
        for y in 0..nh {
            for x in 0..nw {
                let mut acc = [0f32; 4];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let sx = (x * 2 + dx).min(w - 1);
                    let sy = (y * 2 + dy).min(h - 1);
                    let i = ((sy * w + sx) * 4) as usize;
                    for c in 0..4 {
                        let v = data[i + c];
                        acc[c] += match kind {
                            TexKind::Srgb if c < 3 => lut[v as usize],
                            TexKind::Normal if c < 3 => v as f32 / 127.5 - 1.0,
                            _ => v as f32 / 255.0,
                        };
                    }
                }
                let i = ((y * nw + x) * 4) as usize;
                let avg = acc.map(|v| v * 0.25);
                match kind {
                    TexKind::Srgb => {
                        for c in 0..3 {
                            out[i + c] = linear_to_srgb(avg[c]);
                        }
                    }
                    TexKind::Normal => {
                        let len = (avg[0] * avg[0] + avg[1] * avg[1] + avg[2] * avg[2]).sqrt().max(1e-5);
                        for c in 0..3 {
                            out[i + c] = ((avg[c] / len * 0.5 + 0.5) * 255.0 + 0.5) as u8;
                        }
                    }
                    TexKind::Linear => {
                        for c in 0..3 {
                            out[i + c] = (avg[c] * 255.0 + 0.5) as u8;
                        }
                    }
                }
                out[i + 3] = (avg[3] * 255.0 + 0.5) as u8;
            }
        }
        levels.push((nw, nh, out));
    }
    levels
}

/// Pads an RGBA level to a multiple of 4 in both directions (edge clamp).
fn pad4(w: u32, h: u32, data: &[u8]) -> (u32, u32, Vec<u8>) {
    let pw = w.div_ceil(4) * 4;
    let ph = h.div_ceil(4) * 4;
    if pw == w && ph == h {
        return (w, h, data.to_vec());
    }
    let mut out = vec![0u8; (pw * ph * 4) as usize];
    for y in 0..ph {
        for x in 0..pw {
            let s = ((y.min(h - 1) * w + x.min(w - 1)) * 4) as usize;
            let d = ((y * pw + x) * 4) as usize;
            out[d..d + 4].copy_from_slice(&data[s..s + 4]);
        }
    }
    (pw, ph, out)
}

fn encode(image: &ImageDef, kind: TexKind, bc: bool) -> Encoded {
    let chain = mip_chain(image, kind);
    if !bc {
        return Encoded {
            format: if kind == TexKind::Srgb { wgpu::TextureFormat::Rgba8UnormSrgb } else { wgpu::TextureFormat::Rgba8Unorm },
            width: image.width,
            height: image.height,
            mips: chain,
        };
    }
    let has_alpha = image.rgba.as_chunks::<4>().0.iter().any(|p| p[3] < 250);
    let settings = if has_alpha { intel_tex_2::bc7::alpha_fast_settings() } else { intel_tex_2::bc7::opaque_fast_settings() };
    let mips = chain
        .iter()
        .map(|(w, h, data)| {
            let (pw, ph, padded) = pad4(*w, *h, data);
            let blocks = match kind {
                TexKind::Normal => {
                    let rg: Vec<u8> = padded.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1]]).collect();
                    intel_tex_2::bc5::compress_blocks(&intel_tex_2::RgSurface { data: &rg, width: pw, height: ph, stride: pw * 2 })
                }
                _ => intel_tex_2::bc7::compress_blocks(
                    &settings,
                    &intel_tex_2::RgbaSurface { data: &padded, width: pw, height: ph, stride: pw * 4 },
                ),
            };
            (*w, *h, blocks)
        })
        .collect();
    Encoded {
        format: match kind {
            TexKind::Srgb => wgpu::TextureFormat::Bc7RgbaUnormSrgb,
            TexKind::Linear => wgpu::TextureFormat::Bc7RgbaUnorm,
            TexKind::Normal => wgpu::TextureFormat::Bc5RgUnorm,
        },
        width: image.width,
        height: image.height,
        mips,
    }
}

/// Uploads an encoded texture with all its mips.
pub fn upload(device: &wgpu::Device, queue: &wgpu::Queue, e: &Encoded) -> wgpu::TextureView {
    let block = e.format.block_dimensions().0;
    // Block-compressed textures need block-aligned base sizes.
    let (bw, bh) = if block > 1 { (e.width.div_ceil(block) * block, e.height.div_ceil(block) * block) } else { (e.width, e.height) };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("material texture"),
        size: wgpu::Extent3d { width: bw, height: bh, depth_or_array_layers: 1 },
        mip_level_count: e.mips.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: e.format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, (w, h, data)) in e.mips.iter().enumerate() {
        let (pw, ph, bytes_per_row) = if block > 1 {
            let bx = w.div_ceil(block);
            let by = h.div_ceil(block);
            let block_bytes = e.format.block_copy_size(None).unwrap_or(16);
            (bx * block, by * block, bx * block_bytes)
        } else {
            (*w, *h, w * 4)
        };
        // The physical size of a small mip of a padded BC texture can exceed
        // its logical size; copy what the texture actually holds.
        let mip_w = (bw >> level).max(1);
        let mip_h = (bh >> level).max(1);
        let copy_w = if block > 1 { mip_w.div_ceil(block) * block } else { mip_w };
        let copy_h = if block > 1 { mip_h.div_ceil(block) * block } else { mip_h };
        if copy_w != pw || copy_h != ph {
            // Logical and physical sizes disagree (non-power-of-two padding);
            // skip the level rather than upload mismatched data.
            continue;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bytes_per_row), rows_per_image: None },
            wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
        );
    }
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}
