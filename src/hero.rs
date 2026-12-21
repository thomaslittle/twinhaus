//! The locked realism cameras. Every realism pass re-renders exactly these
//! views off-screen at 1920x1080, so before and after compare like for like.
//! `tools/hero.ps1` drives them through the `hero=` harness step.

use glam::Vec3;
use gpui::Context;

use crate::app::Twinhaus;
use crate::daylight;
use crate::gpu::{EntityFrame, FrameLight};
use crate::math::Camera;

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
/// Frames rendered per view; the first draws the shadow map and is not timed.
const FRAMES: u32 = 61;
/// A warm 2900 K lamp, in linear RGB.
pub const LAMP: [f32; 3] = [1.0, 0.71, 0.42];

#[derive(Clone, Copy)]
pub struct Hero {
    pub name: &'static str,
    /// Which staged home the view belongs to.
    pub set: &'static str,
    pub eye: [f32; 3],
    pub target: [f32; 3],
    /// Vertical field of view, radians.
    pub fov: f32,
    /// True for the dollhouse view with the near walls and ceiling open.
    pub cutaway: bool,
    /// Local hour of the sun, on the longest day of the year.
    pub hour: f32,
    /// Brightness of every lamp in the room, 0..1.
    pub lamps: f32,
    /// Exposure for this shot, as a photographer would set it.
    pub exposure: f32,
}

pub const HEROES: [Hero; 9] = [
    Hero {
        name: "wide",
        set: "sample",
        eye: [16.9, 5.2, 11.3],
        target: [5.8, 2.9, 2.6],
        fov: 0.86,
        cutaway: false,
        hour: 11.0,
        lamps: 0.6,
        exposure: 1.0,
    },
    Hero {
        name: "detail",
        set: "sample",
        eye: [9.7, 4.5, 4.6],
        target: [13.4, 3.0, 1.3],
        fov: 0.62,
        cutaway: false,
        hour: 11.0,
        lamps: 0.6,
        exposure: 1.0,
    },
    Hero {
        name: "exterior",
        set: "sample",
        eye: [19.4, 15.3, 23.0],
        target: [8.8, 2.1, 5.8],
        fov: 0.8,
        cutaway: true,
        hour: 11.0,
        lamps: 0.6,
        exposure: 1.0,
    },
    Hero {
        name: "window",
        set: "living",
        eye: [3.4, 5.0, 12.4],
        target: [15.2, 3.6, 5.6],
        fov: 0.86,
        cutaway: false,
        hour: 16.6,
        lamps: 0.0,
        exposure: 1.0,
    },
    // Not one of the original four: the only view of a pitched roof.
    Hero {
        name: "gable",
        set: "gable",
        eye: [13.0, 5.0, 10.0],
        target: [0.0, 4.5, 5.0],
        fov: 0.86,
        cutaway: false,
        hour: 9.0,
        lamps: 0.0,
        exposure: 1.0,
    },
    // The demo home, for the README and the site.
    Hero {
        name: "house",
        set: "demo",
        eye: [57.0, 40.0, 58.0],
        target: [28.5, 0.0, 13.0],
        fov: 0.66,
        cutaway: true,
        hour: 10.0,
        lamps: 0.0,
        exposure: 1.0,
    },
    Hero {
        name: "studio-day",
        set: "demo-studio",
        eye: [20.0, 14.0, 22.5],
        target: [8.8, 2.0, 5.6],
        fov: 0.78,
        cutaway: true,
        hour: 10.5,
        lamps: 0.5,
        exposure: 1.0,
    },
    Hero {
        name: "studio-night",
        set: "demo-studio",
        eye: [20.0, 14.0, 22.5],
        target: [8.8, 2.0, 5.6],
        fov: 0.78,
        cutaway: true,
        hour: 23.5,
        lamps: 1.0,
        exposure: 1.0,
    },
    Hero {
        name: "studio-desk",
        set: "demo-studio",
        eye: [9.7, 4.5, 4.6],
        target: [13.4, 3.0, 1.3],
        fov: 0.62,
        cutaway: false,
        hour: 19.5,
        lamps: 0.9,
        exposure: 1.0,
    },
];

impl Hero {
    /// The orbit camera that sees this view.
    pub fn camera(&self) -> Camera {
        let target = Vec3::from_array(self.target);
        let d = Vec3::from_array(self.eye) - target;
        let dist = d.length();
        Camera { yaw: d.x.atan2(d.z), pitch: (d.y / dist).asin(), dist, target, fov: self.fov }
    }
}

/// A camera move for the demo film: from one view to another.
struct Clip {
    name: &'static str,
    set: &'static str,
    /// The view it starts from, in [`HEROES`].
    from: &'static str,
    eye: [f32; 3],
    target: [f32; 3],
    hours: [f32; 2],
    lamps: [f32; 2],
    /// Sweep the lamps through the colour wheel, as a Hue scene would.
    colours: bool,
    seconds: f32,
}

const FPS: f32 = 30.0;

const CLIPS: [Clip; 3] = [
    Clip {
        name: "1-house",
        set: "demo",
        from: "house",
        eye: [30.0, 40.0, 66.0],
        target: [27.0, 0.0, 12.0],
        hours: [10.0, 21.5],
        lamps: [0.0, 0.9],
        colours: false,
        seconds: 6.0,
    },
    Clip {
        name: "2-studio-dusk",
        set: "demo-studio",
        from: "studio-day",
        eye: [13.5, 12.0, 21.0],
        target: [8.8, 2.0, 5.2],
        hours: [16.5, 23.0],
        lamps: [0.3, 1.0],
        colours: false,
        seconds: 6.0,
    },
    Clip {
        name: "3-studio-lights",
        set: "demo-studio",
        from: "studio-night",
        eye: [22.5, 11.0, 17.0],
        target: [8.8, 2.2, 5.0],
        hours: [23.5, 23.5],
        lamps: [1.0, 1.0],
        colours: true,
        seconds: 6.0,
    },
];

/// A warm lamp at both ends, once round the colour wheel in between.
fn sweep(t: f32) -> [f32; 3] {
    let h = t * 6.0;
    let wheel = Vec3::new((h - 3.0).abs() - 1.0, 2.0 - (h - 2.0).abs(), 2.0 - (h - 4.0).abs()).clamp(Vec3::splat(0.04), Vec3::ONE);
    let ends = (1.0 - (t * (1.0 - t) * 12.0)).clamp(0.0, 1.0);
    wheel.lerp(Vec3::from_array(LAMP), ends).to_array()
}

impl Twinhaus {
    /// The open scene as `hero` would photograph it, with lamps of one colour.
    fn hero_state(&self, hero: &Hero, lamp: [f32; 3]) -> crate::gpu::FrameState {
        let mut state = self.frame_state();
        state.camera = hero.camera();
        state.cutaway = hero.cutaway;
        state.selection = None;
        state.hover = None;
        state.ring = None;
        state.grid = false;
        state.time = 0.0;
        state.exposure = hero.exposure;
        state.daylight = daylight::at(hero.hour, 172);
        let color = Vec3::from_array(lamp);
        if let Some(hv) = &self.house_view {
            state.lights = hv.lamps(hero.lamps);
            for (i, e) in state.entities.iter_mut().enumerate() {
                let lit = hero.lamps > 0.0 && hv.layout.light(i).is_some();
                e.tint = if lit { [color.x, color.y, color.z, 2.4 + 4.0 * hero.lamps] } else { [1.0, 0.85, 0.7, 0.02] };
            }
            return state;
        }
        state.lights = self
            .light_devs
            .iter()
            .filter_map(|dev| {
                let (pos, axis) = self.layout.light(dev.entity)?;
                Some(FrameLight { pos, axis, color: lamp, on: hero.lamps > 0.0, intensity: hero.lamps, form: dev.form })
            })
            .collect();
        for dev in &self.light_devs {
            if let Some(e) = state.entities.get_mut(dev.entity) {
                let tint = if hero.lamps > 0.0 { [color.x, color.y, color.z, 2.4 + 4.0 * hero.lamps] } else { [1.0, 0.85, 0.7, 0.02] };
                *e = EntityFrame { tint, ..*e };
            }
        }
        state
    }

    /// Renders one set of film clips to numbered JPEGs in `TWINHAUS_HERO_DIR`, then quits.
    pub fn run_film(&mut self, set: &str, cx: &mut Context<Self>) {
        let dir = std::path::PathBuf::from(std::env::var("TWINHAUS_HERO_DIR").unwrap_or_else(|_| "hero".into()));
        for clip in CLIPS.iter().filter(|c| c.set == set) {
            let Some(from) = HEROES.iter().find(|h| h.name == clip.from) else { continue };
            let out = dir.join(clip.name);
            let _ = std::fs::create_dir_all(&out);
            let frames = (clip.seconds * FPS) as u32;
            for n in 0..frames {
                let t = n as f32 / (frames - 1) as f32;
                let ease = t * t * (3.0 - 2.0 * t);
                let mix = |a: [f32; 3], b: [f32; 3]| Vec3::from_array(a).lerp(Vec3::from_array(b), ease).to_array();
                let hero = Hero {
                    eye: mix(from.eye, clip.eye),
                    target: mix(from.target, clip.target),
                    hour: clip.hours[0] + (clip.hours[1] - clip.hours[0]) * ease,
                    lamps: clip.lamps[0] + (clip.lamps[1] - clip.lamps[0]) * ease,
                    ..*from
                };
                let state = self.hero_state(&hero, if clip.colours { sweep(t) } else { LAMP });
                let shot = self.viewport.borrow_mut().as_mut().and_then(|vp| vp.film_frame(&state, WIDTH, HEIGHT));
                let Some(shot) = shot else { return cx.quit() };
                let rgb: Vec<u8> = shot.rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
                let saved = std::fs::File::create(out.join(format!("{n:04}.jpg"))).map_err(image::ImageError::IoError).and_then(|f| {
                    image::codecs::jpeg::JpegEncoder::new_with_quality(f, 96).encode(
                        &rgb,
                        shot.width,
                        shot.height,
                        image::ExtendedColorType::Rgb8,
                    )
                });
                if let Err(e) = saved {
                    log::error!("film {} frame {n}: {e}", clip.name);
                    return cx.quit();
                }
            }
            log::info!("FILM {} {frames} frames", clip.name);
        }
        cx.quit();
    }

    /// Renders one set of hero views to `TWINHAUS_HERO_DIR`, then quits.
    pub fn run_hero(&mut self, set: &str, cx: &mut Context<Self>) {
        let dir = std::path::PathBuf::from(std::env::var("TWINHAUS_HERO_DIR").unwrap_or_else(|_| "hero".into()));
        let _ = std::fs::create_dir_all(&dir);
        let mut times = serde_json::Map::new();
        for hero in HEROES.iter().filter(|h| h.set == set) {
            let state = self.hero_state(hero, LAMP);
            let shot = self.viewport.borrow_mut().as_mut().and_then(|vp| vp.hero(&state, WIDTH, HEIGHT, FRAMES));
            let Some(shot) = shot else {
                log::error!("hero {}: no viewport", hero.name);
                continue;
            };
            let path = dir.join(format!("{}.png", hero.name));
            if let Err(e) = image::save_buffer(&path, &shot.rgba, shot.width, shot.height, image::ExtendedColorType::Rgba8) {
                log::error!("hero {}: {e}", hero.name);
            }
            log::info!("HERO {} {:?} ms over {} frames", hero.name, shot.gpu_ms, shot.frames);
            times.insert(hero.name.into(), serde_json::json!({ "gpu_ms": shot.gpu_ms, "frames": shot.frames }));
        }
        let _ = std::fs::write(dir.join(format!("frame-times-{set}.json")), serde_json::to_vec_pretty(&times).unwrap_or_default());
        cx.quit();
    }
}
