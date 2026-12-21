//! Application state and behaviour: Hue plumbing, the room layout editor,
//! viewport input, keyboard shortcuts, animation and persistence.
//! The sidebar lives in `panels.rs`, the viewport overlays at the bottom here.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use glam::{Mat4, Vec2, Vec3};
use gpui::prelude::*;
use gpui::{
    canvas, deferred, div, hsla, px, rgb, Animation, AnimationExt as _, AnyElement, Context, Entity, ExternalPaths, FocusHandle,
    FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, SharedString, Window,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::devices::{self, SystemAction, TvConfig};
use crate::gpu::{self, EntityFrame, FrameLight, FrameState, ViewInput};
use crate::gpu_scene;
use crate::home::Home;
use crate::hue;
use crate::layout::{wrap_angle, Layout, SavedPlacement};
use crate::math::{ease_out_cubic, ray_plane, Camera};
use crate::scene_meta::{self, LightForm, Mount, Placement, SceneMeta};
use crate::ui::{self, *};

// ---- config -------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone)]
pub struct Config {
    pub bridge_ip: Option<String>,
    #[serde(default)]
    pub ha_url: Option<String>,
    #[serde(default)]
    pub voice: crate::voice_worker::Config,
    pub username: Option<String>,
    #[serde(default)]
    pub bindings: HashMap<String, String>,
    /// Entities moved away from their authored place.
    #[serde(default)]
    pub layout: BTreeMap<String, SavedPlacement>,
    /// Legacy light positions (x, z) from before every entity was movable.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub positions: HashMap<String, [f32; 2]>,
    #[serde(default = "yes")]
    pub tv_on: bool,
    #[serde(default = "yes")]
    pub monitors_on: bool,
    #[serde(default = "yes")]
    pub hub_on: bool,
    #[serde(default)]
    pub tv: TvConfig,
    /// Screen power for screens other than the sample TV/monitors/hub.
    #[serde(default)]
    pub screens: BTreeMap<String, bool>,
    /// Onboarding finished (or skipped).
    #[serde(default)]
    pub onboarded: bool,
    /// Last AI the user chose: (connection id, model id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<(String, String)>,
    /// "live" (follows the clock), "day", "evening" or "night".
    #[serde(default = "live_daylight")]
    pub daylight: String,
    /// Show what's on the real monitors on the 3D screens.
    #[serde(default = "yes")]
    pub mirror_screens: bool,
    /// The sample's monitors were swapped for the real ones once already.
    #[serde(default)]
    pub matched_monitors: bool,
    /// The TV's address for adb, when the network scan can't find it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tv_ip: Option<String>,
    /// Remotif's page (shown when a TV has no network debugging).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remotif_url: Option<String>,
    /// Everything else in the file is kept as-is.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

fn yes() -> bool {
    true
}

fn live_daylight() -> String {
    "live".into()
}

/// Per-user data directory (`%APPDATA%\Twinhaus`).
pub fn data_dir() -> PathBuf {
    // Tests run against a throwaway directory.
    if let Some(dir) = std::env::var_os("TWINHAUS_DATA") {
        return PathBuf::from(dir);
    }
    std::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(".")).join("Twinhaus")
}

impl Default for Config {
    fn default() -> Self {
        serde_json::from_str("{}").expect("empty config")
    }
}

impl Config {
    pub fn path() -> PathBuf {
        let path = data_dir().join("config.json");
        // One-time migration from the HueHaus era: copy, never delete.
        if !path.exists() && std::env::var_os("TWINHAUS_DATA").is_none() {
            if let Ok(base) = std::env::var("APPDATA") {
                // The pre-rename app kept its config in %APPDATA%\HueHaus.
                let old = PathBuf::from(base).join(concat!("Hue", "Haus")).join("config.json");
                if old.exists() {
                    let _ = std::fs::create_dir_all(data_dir());
                    let _ = std::fs::copy(&old, &path);
                }
            }
        }
        path
    }

    pub fn load() -> Self {
        let path = Self::path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        match serde_json::from_str(&text) {
            Ok(cfg) => cfg,
            Err(e) => {
                // Never silently drop a user's bridge key: keep the bad file.
                let backup = path.with_extension("json.invalid");
                let _ = std::fs::copy(&path, &backup);
                log::error!("config.json unreadable ({e}); kept a copy at {}", backup.display());
                Self::default()
            }
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
}

// ---- model ------------------------------------------------------------------------

#[derive(Clone)]
pub enum Net {
    Idle,
    Searching,
    NotFound,
    Found(String),
    Pairing(String),
    Linked,
    Error(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Light,
    Tv,
    Pc,
    Monitors,
    Hub,
    Furniture,
}

impl Kind {
    pub fn of(kind: &str) -> Kind {
        match kind {
            k if crate::home::form_of_kind(k).is_some() => Kind::Light,
            "tv" | "tv.stand" => Kind::Tv,
            "pc" | "laptop" => Kind::Pc,
            "monitor" | "monitors.live" => Kind::Monitors,
            "smart_display" => Kind::Hub,
            _ => Kind::Furniture,
        }
    }
}

pub struct LightDev {
    pub entity: usize,
    pub hint: &'static str,
    pub hue_id: Option<String>,
    pub form: LightForm,
}

/// What the 3D view currently shows for a light, eased toward the bridge
/// state so scene changes cross-fade instead of popping.
#[derive(Clone, Copy)]
struct Shown {
    color: Vec3,
    intensity: f32,
}

enum Drag {
    Orbit { last: Vec2, travel: f32 },
    Pan { last: Vec2, travel: f32, right: bool },
    Move { idx: usize, offset: Vec2, plane: f32, before: Vec<Placement>, start: Vec2, moved: bool },
    Rotate { idx: usize, start_angle: f32, start_yaw: f32, before: Vec<Placement>, moved: bool },
}

/// An agent change animating in: a new piece grows in from nothing, a moved
/// one glides from where it was.
#[derive(Clone, Copy)]
pub(crate) struct Spawn {
    pub start: Instant,
    pub from: Option<Placement>,
}

const SPAWN_SECS: f32 = 0.55;
const SCAN_SECS: f32 = 1.5;
const GLOW_TAIL: f32 = 0.9;

fn ease_out_back(t: f32) -> f32 {
    let c1 = 1.45;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

pub(crate) struct CamAnim {
    from: Camera,
    to: Camera,
    start: Instant,
    secs: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Ok,
    Warn,
}

pub struct Toast {
    pub id: u64,
    pub text: SharedString,
    pub kind: ToastKind,
    /// Revision that undoes what the toast reports.
    pub undo: Option<u64>,
}

type Setter = Rc<dyn Fn(&mut Twinhaus, f32, &mut Context<Twinhaus>)>;

pub struct SliderDrag {
    pub track: Rc<Cell<(f32, f32)>>,
    pub set: Setter,
}

pub struct Scene {
    pub key: &'static str,
    pub label: &'static str,
    pub swatch: (f32, f32, f32),
}

pub const SCENES: [Scene; 5] = [
    Scene { key: "warm", label: "Warm", swatch: (0.08, 0.75, 0.62) },
    Scene { key: "focus", label: "Focus", swatch: (0.12, 0.25, 0.86) },
    Scene { key: "movie", label: "Movie", swatch: (0.66, 0.65, 0.55) },
    Scene { key: "night", label: "Night", swatch: (0.03, 0.85, 0.42) },
    Scene { key: "party", label: "Party", swatch: (0.85, 0.75, 0.62) },
];

/// Applies a scene's change to a cached light state.
type LightEdit = Box<dyn Fn(&mut hue::LightState)>;

pub struct Twinhaus {
    pub layout: Layout,
    pub meta_error: Option<String>,
    pub lights: HashMap<String, hue::LightState>,
    pub light_names: HashMap<String, String>,
    pub light_devs: Vec<LightDev>,
    /// A light control was used, so simulated lamps stop following the sun.
    pub lamps_touched: std::cell::Cell<bool>,
    shown: HashMap<usize, Shown>,
    pub bridge: Option<hue::Creds>,
    pub net: Net,
    pub selected: Option<usize>,
    pub hover: Option<usize>,
    drag: Option<Drag>,
    pub cam: Camera,
    pub(crate) cam_anim: Option<CamAnim>,
    pub cfg: Config,
    polling: bool,
    pub toasts: Vec<Toast>,
    next_toast: u64,
    pub(crate) panel_scroll: gpui::ScrollHandle,
    pub(crate) history_scroll: gpui::ScrollHandle,
    pub last_ip: Option<String>,
    pub viewport: Rc<RefCell<Option<gpu::Viewport>>>,
    mask: gpu::InputMask,
    pub cutaway: bool,
    pub layout_mode: bool,
    pub help_open: bool,
    pub active_scene: Option<usize>,
    pub(crate) scene_focus: [gpui::FocusHandle; SCENES.len()],
    pub scene_changed: Instant,
    pub tv_changed: Instant,
    pub confirm: Option<(SystemAction, Instant)>,
    focus: FocusHandle,
    kit_gate: Option<Entity<crate::kit_gate::KitGate>>,
    help_focus: FocusHandle,
    help_restore: Option<FocusHandle>,
    help_was_open: bool,
    rendered_screen: crate::studio::Screen,
    sheet_focus: FocusHandle,
    sheet_restore: Option<FocusHandle>,
    sheet_was_open: bool,
    pub panel_w: f32,
    pub win: Vec2,
    started: Instant,
    ring_hot: bool,
    pub kit_sliders: RefCell<HashMap<SharedString, Entity<crate::kit_slider::KitSlider>>>,
    pub slider_drag: Option<SliderDrag>,
    minimap_drag: Option<(usize, Vec<Placement>, bool)>,
    pub map_rect: Cell<[f32; 4]>,
    last_frame: Instant,
    pub fps: f32,
    bench: bool,
    bench_frames: u32,
    bench_gpu: f32,
    bench_cpu: f32,
    // ---- homes, agent, onboarding (see studio.rs) ----
    pub library: Option<Rc<gpu_scene::Library>>,
    pub template: SceneMeta,
    pub home: Home,
    pub house: crate::house::House,
    pub history: crate::house::History,
    pub room_switched: Instant,
    /// True while an agent batch runs, so it lands as one revision.
    pub batching: bool,
    pub house_ui: crate::house_ui::HouseUi,
    pub(crate) spawns: HashMap<String, Spawn>,
    pub palette: Option<crate::palette::Palette>,
    pub house_view: Option<crate::house_view::HouseView>,
    /// The AI is reading the room: a warm light sweeps across it.
    pub(crate) scan: Option<(Instant, Option<Instant>)>,
    /// Interface springs (gpui-motion).
    pub motions: crate::motion::UiMotion,
    /// Picture textures already loaded (by key).
    pub(crate) pictures: std::collections::HashSet<String>,
    pub context_menu: Option<crate::edit_ui::ContextMenu>,
    /// When the user last touched the 3D view (the agent's camera moves wait).
    pub(crate) last_view_input: Instant,
    pub live: crate::live::Live,
    pub studio: crate::studio::Studio,
    pub ha: crate::ha_ui::HaUi,
}

pub const EXPOSURE: f32 = 1.0;

impl Twinhaus {
    #[cfg(feature = "kit-replay")]
    pub(crate) fn sheet_contains_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.sheet_focus.contains_focused(window, cx)
    }
    pub(crate) fn restore_name_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.house_ui.sheet == crate::house_ui::Sheet::None {
            self.focus.focus(window, cx);
        } else {
            self.sheet_focus.focus(window, cx);
        }
    }
    pub(crate) fn focus_shell(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shell_owner = cx.entity().downgrade();
        let mut cfg = Config::load();
        let assets = scene_meta::template_dir();
        let (template, mut meta_error) = match assets.as_deref().map(scene_meta::load) {
            Some(Ok(m)) => (m, None),
            Some(Err(e)) => (empty_meta(), Some(format!("{e:#}"))),
            None => (empty_meta(), Some("assets/sample_home.glb or scene.json not found".into())),
        };
        let library = match assets.as_deref().map(gpu_scene::load_library) {
            Some(Ok(lib)) => {
                // Generate the material library while the window opens.
                crate::materials::prewarm();
                Some(Rc::new(lib))
            }
            Some(Err(e)) => {
                meta_error.get_or_insert(format!("{e:#}"));
                None
            }
            None => None,
        };
        let saved = crate::house::House::load();
        let first_run = saved.is_none() && !cfg.onboarded;
        let mut house = saved.unwrap_or_else(|| crate::house::House::with_room(Home::sample()));
        if !cfg.positions.is_empty() {
            let mut l = Layout::new(template.clone());
            l.migrate_legacy(&cfg.positions);
            cfg.positions.clear();
            cfg.layout = l.save();
            cfg.save();
        }
        // Sample-room moves used to live in config.json; they now travel with
        // the room (and its revisions).  config.json is left as it was.
        let active = house.active;
        if house.rooms[active].template.is_some() && house.rooms[active].placed.is_empty() && !cfg.layout.is_empty() {
            house.rooms[active].placed = cfg.layout.clone();
        }
        let home = house.rooms[house.active].clone();
        let mut history = crate::house::History::open();
        if history.latest().is_none() && !first_run {
            history.record(&house, "Opened", "start");
        }
        // The real monitors shape the monitor array, so read them first.
        let mut live = crate::live::Live::default();
        if !manual_fixture() {
            live.refresh_monitors();
        }
        let compiled = crate::home::compile(&home, Some(&template));
        scene_meta::set_room(home.room.w, home.room.peak(), home.room.d);
        scene_meta::set_roof(home.room.roof_kind(), home.room.h, home.room.peak());
        let scene = library.as_ref().map(|lib| gpu_scene::build(lib, &compiled, home.template.is_some()));
        let mut layout = Layout::new(compiled.meta);
        layout.load(&home.placed);

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ViewInput>();
        let mask: gpu::InputMask = Rc::new(RefCell::new(Vec::new()));
        let viewport = match (&library, scene) {
            (Some(lib), Some(scene)) => Some(gpu::Viewport::new(window, gpu::ViewSender::new(tx), mask.clone(), lib, scene)),
            _ => None,
        };
        let light_devs = light_devs_for(&layout.meta);

        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let now = Instant::now();
        let mut app = Self {
            layout,
            meta_error,
            lights: HashMap::new(),
            light_names: HashMap::new(),
            light_devs,
            lamps_touched: Default::default(),
            shown: HashMap::new(),
            bridge: None,
            net: Net::Idle,
            selected: None,
            hover: None,
            drag: None,
            cam: Camera::default(),
            cam_anim: None,
            cfg: cfg.clone(),
            polling: false,
            toasts: Vec::new(),
            next_toast: 0,
            panel_scroll: gpui::ScrollHandle::default(),
            history_scroll: gpui::ScrollHandle::default(),
            last_ip: None,
            viewport: Rc::new(RefCell::new(viewport)),
            mask,
            cutaway: true,
            layout_mode: false,
            help_open: false,
            active_scene: None,
            scene_focus: std::array::from_fn(|_| cx.focus_handle()),
            scene_changed: now - Duration::from_secs(10),
            tv_changed: now - Duration::from_secs(10),
            confirm: None,
            focus,
            kit_gate: crate::kit_gate::probe_enabled().then(|| cx.new(|cx| crate::kit_gate::KitGate::new(window, cx, Some(shell_owner)))),
            help_focus: cx.focus_handle(),
            help_restore: None,
            help_was_open: false,
            rendered_screen: crate::studio::Screen::Done,
            sheet_focus: cx.focus_handle(),
            sheet_restore: None,
            sheet_was_open: false,
            panel_w: 360.0,
            win: Vec2::new(1560.0, 940.0),
            started: now,
            ring_hot: false,
            kit_sliders: RefCell::new(HashMap::new()),
            slider_drag: None,
            minimap_drag: None,
            map_rect: Cell::new([0.0; 4]),
            last_frame: now,
            fps: 0.0,
            bench: std::env::var("TWINHAUS_BENCH").is_ok_and(|v| v == "1"),
            bench_frames: 0,
            bench_gpu: 0.0,
            bench_cpu: 0.0,
            library,
            template,
            home,
            house,
            history,
            room_switched: now - Duration::from_secs(10),
            batching: false,
            house_ui: Default::default(),
            spawns: HashMap::new(),
            palette: None,
            house_view: None,
            scan: None,
            motions: Default::default(),
            pictures: Default::default(),
            context_menu: None,
            last_view_input: now - Duration::from_secs(60),
            live,
            studio: crate::studio::Studio::new(first_run),
            ha: crate::ha_ui::HaUi::new(window, cx),
        };
        // A Kit control can disappear after activation while its focus handle
        // remains alive in element state. Restore the closest live shell/trap
        // ancestor so subsequent Tab and room shortcuts always have an owner.
        cx.on_focus_lost(window, |app, window, cx| {
            let target = window.focus_lost_restore_target(cx).unwrap_or_else(|| app.focus.clone());
            target.focus(window, cx);
        })
        .detach();
        app.cam = app.default_camera();
        crate::studio::start(&mut app, window, cx);
        if !manual_fixture() {
            app.start_live(cx);
        }
        app.start_ha(cx);
        if !first_run && !manual_fixture() {
            app.match_monitors(cx);
            // Returning users: find the TV and other devices in the background.
            app.begin_scan(cx);
        }

        // Viewport input arrives on a channel: no polling, instant wake-up.
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                }
                let alive = this.update(cx, |app, cx| {
                    for input in batch {
                        app.handle_view_input(input, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        if let Ok(show) = std::env::var("TWINHAUS_SHOW") {
            crate::selftest::show(show, cx);
        }
        if std::env::var("TWINHAUS_SELFTEST").is_ok_and(|v| v == "1") {
            crate::e2e::spawn(cx);
        }
        if let (Some(ip), Some(user)) = (cfg.bridge_ip.clone(), cfg.username.clone()) {
            app.bridge = Some(hue::Creds { ip, username: user });
            app.net = Net::Linked;
            app.start_poll(cx);
        } else {
            app.start_discovery(cx);
        }
        app
    }

    // ---- small helpers -----------------------------------------------------------

    pub fn name(&self, i: usize) -> &str {
        &self.layout.meta.entities[i].name
    }

    pub fn label(&self, i: usize) -> String {
        self.layout.meta.entities[i].label.clone()
    }

    pub fn kind(&self, i: usize) -> Kind {
        Kind::of(&self.layout.meta.entities[i].kind)
    }

    pub fn light_dev(&self, entity: usize) -> Option<&LightDev> {
        self.light_devs.iter().find(|d| d.entity == entity)
    }

    pub fn state_of(&self, entity: usize) -> Option<&hue::LightState> {
        self.lights.get(&self.hue_id(entity)?)
    }

    pub fn light_on(&self, entity: usize) -> bool {
        self.state_of(entity).is_some_and(|s| s.on && s.reachable)
    }

    pub fn device_color(&self, entity: usize) -> Hsla {
        match self.state_of(entity) {
            Some(st) if st.on && st.reachable => light_color(st),
            _ => hsla(0.08, 0.08, 0.40, 1.0),
        }
    }

    /// With no lamp linked to a real light, the lamps are simulated: every
    /// light control works on the 3D room alone. Linking one ends that, so the
    /// twin never shows a state the real home does not have.
    pub fn lamps_simulated(&self) -> bool {
        self.light_devs.iter().all(|d| d.hue_id.is_none())
    }

    fn simulated_id(&self, entity: usize) -> String {
        format!("sim:{}", self.name(entity))
    }

    /// Simulated lamps come on at dusk and go off in the morning, until
    /// someone uses a light control.
    fn follow_dusk(&mut self) {
        if !self.lamps_simulated() {
            return;
        }
        let dark = crate::daylight::for_mode(crate::daylight::Mode::parse(&self.cfg.daylight)).darkness() > 0.4;
        for i in 0..self.light_devs.len() {
            let id = self.simulated_id(self.light_devs[i].entity);
            let new = !self.lights.contains_key(&id);
            if new || !self.lamps_touched.get() {
                let lamp = hue::LightState { on: dark, bri: 190, hue: 0, sat: 0, ct: 366, mode: "ct".into(), reachable: true };
                self.lights.insert(id, lamp);
            }
        }
    }

    /// What lamps in the house view show: the open room's simulated level.
    fn house_lamps(&self) -> f32 {
        if !self.lamps_simulated() || self.light_devs.is_empty() {
            return 0.0;
        }
        self.light_devs.iter().map(|d| self.device_intensity(d.entity)).sum::<f32>() / self.light_devs.len() as f32
    }

    fn device_intensity(&self, entity: usize) -> f32 {
        match self.state_of(entity) {
            Some(st) if st.on && st.reachable => (st.bri as f32 / 254.0).max(0.05),
            _ => 0.0,
        }
    }

    /// A toast with an Undo that restores revision `undo`.
    pub fn toast_undo(&mut self, text: impl Into<SharedString>, undo: u64, cx: &mut Context<Self>) {
        self.toast(text, ToastKind::Ok, cx);
        if let Some(t) = self.toasts.last_mut() {
            t.undo = Some(undo);
        }
    }

    pub fn toast(&mut self, text: impl Into<SharedString>, kind: ToastKind, cx: &mut Context<Self>) {
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast { id, text: text.into(), kind, undo: None });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(3200)).await;
            let _ = this.update(cx, |app, cx| {
                app.toasts.retain(|t| t.id != id);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn viewport_size(&self) -> Vec2 {
        let b = self.viewport.borrow().as_ref().map(|v| v.bounds()).unwrap_or_default();
        Vec2::new(f32::from(b.size.width).max(1.0), f32::from(b.size.height).max(1.0))
    }

    pub(crate) fn viewport_origin(&self) -> Vec2 {
        let b = self.viewport.borrow().as_ref().map(|v| v.bounds()).unwrap_or_default();
        Vec2::new(f32::from(b.origin.x), f32::from(b.origin.y))
    }

    pub fn models(&self) -> Vec<Mat4> {
        self.layout.placements.iter().map(|p| p.model()).collect()
    }

    pub(crate) fn view_ray(&self, p: Vec2) -> (Vec3, Vec3) {
        self.ray(p)
    }

    fn ray(&self, p: Vec2) -> (Vec3, Vec3) {
        self.cam.ray(self.viewport_size(), p)
    }

    /// Entity under the cursor.  Mesh-accurate against the GPU geometry; the
    /// screen-space fallback only selects thin light fixtures (`exact=false`
    /// never starts a drag).
    pub(crate) fn pick(&self, p: Vec2) -> Option<(usize, bool)> {
        let (o, d) = self.ray(p);
        let hit = self.viewport.borrow().as_ref().and_then(|v| v.pick(o, d, &self.models(), self.cutaway));
        if let Some((name, _)) = &hit {
            if let Some(i) = self.layout.meta.index(name) {
                return Some((i, true));
            }
        }
        let size = self.viewport_size();
        let mut best: Option<(usize, f32)> = None;
        for dev in &self.light_devs {
            if let Some((pos, _)) = self.layout.light(dev.entity) {
                if let Some(s) = self.cam.project(size, pos) {
                    let dist = s.distance(p);
                    if dist < 16.0 && best.is_none_or(|(_, b)| dist < b) {
                        best = Some((dev.entity, dist));
                    }
                }
            }
        }
        best.map(|(i, _)| (i, false))
    }

    pub fn select(&mut self, idx: Option<usize>, cx: &mut Context<Self>) {
        if self.selected != idx {
            self.selected = idx;
            self.confirm = None;
            // Clicking the TV connects to it (once; the panel offers retries).
            if idx.is_some_and(|i| self.kind(i) == Kind::Tv) && self.live.tv.conn == crate::live::TvConn::Idle {
                self.connect_tv(cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn animate_camera(&mut self, to: Camera, secs: f32) {
        self.cam_anim = Some(CamAnim { from: self.cam, to, start: Instant::now(), secs });
    }

    pub fn reset_view(&mut self, cx: &mut Context<Self>) {
        let mut to = self.default_camera();
        // Take the short way round.
        to.yaw = self.cam.yaw + wrap_angle(to.yaw - self.cam.yaw);
        self.animate_camera(to, 0.55);
        cx.notify();
    }

    pub fn focus_on(&mut self, idx: usize, cx: &mut Context<Self>) {
        let (lo, hi) = self.layout.world_bounds(idx);
        let size = (hi - lo).length();
        let mut to = self.cam;
        to.target = (lo + hi) * 0.5;
        to.dist = (size * 1.9 + 3.5).clamp(6.0, 24.0);
        // Face wall-mounted things square-on (the short way round).
        let facing = match self.layout.meta.entities[idx].mount {
            Mount::WallX => Some(std::f32::consts::FRAC_PI_2 - 0.25),
            Mount::WallZ => Some(0.25),
            _ => None,
        };
        if let Some(yaw) = facing {
            to.yaw = self.cam.yaw + wrap_angle(yaw - self.cam.yaw);
            to.pitch = to.pitch.min(0.45);
        }
        self.animate_camera(to, 0.5);
        cx.notify();
    }

    pub(crate) fn persist_layout(&mut self) {
        if self.sync_layout() {
            self.save_house();
            self.record("Rearranged", "you");
        }
    }

    /// Copies live placements into the home document; true if anything moved.
    pub(crate) fn sync_layout(&mut self) -> bool {
        // Sample-room pieces keep their moves in `placed`; added items carry
        // their own placement.  Both live in the home document.
        let mut saved = self.layout.save();
        saved.retain(|name, _| self.template.index(name).is_some() && self.home.item(name).is_none());
        let mut changed = false;
        if self.home.template.is_some() && saved != self.home.placed {
            self.home.placed = saved;
            changed = true;
        }
        for (i, e) in self.layout.meta.entities.iter().enumerate() {
            if let Some(item) = self.home.items.iter_mut().find(|it| it.id == e.name) {
                let p = self.layout.placements[i];
                let pos = [round2(p.pos.x), round2(p.pos.y), round2(p.pos.z)];
                let yaw = round2(p.yaw.to_degrees());
                if item.pos != pos || (item.wall.is_none() && item.yaw != yaw) {
                    item.pos = pos;
                    if item.wall.is_none() {
                        item.yaw = yaw;
                    }
                    changed = true;
                }
            }
        }
        changed
    }

    /// Writes the open room back into the house and saves it.
    pub(crate) fn save_house(&mut self) {
        let active = self.house.active.min(self.house.rooms.len().saturating_sub(1));
        if self.house.rooms.is_empty() {
            self.house.rooms.push(self.home.clone());
        } else {
            self.house.rooms[active] = self.home.clone();
        }
        self.house.save();
    }

    /// Saves and snapshots the house into the revision history.
    pub(crate) fn record(&mut self, label: impl Into<String>, source: &str) -> u64 {
        self.save_house();
        if self.batching {
            // Inside an agent batch: one revision is written at the end.
            return self.history.latest().map(|r| r.id).unwrap_or(0);
        }
        self.history.record(&self.house, label, source)
    }

    /// Opens another room of the house with a short fade.
    pub(crate) fn switch_room(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.house.rooms.len() || index == self.house.active {
            return;
        }
        if self.house_view.take().is_some() {
            self.rebuild_home();
        }
        self.save_house();
        self.house.active = index;
        self.home = self.house.rooms[index].clone();
        self.selected = None;
        self.rebuild_home();
        let mut far = self.default_camera();
        far.dist *= 1.18;
        self.cam = far;
        let to = self.default_camera();
        self.animate_camera(to, 0.6);
        self.room_switched = Instant::now();
        self.studio.home_changed = true;
        self.house.save();
        cx.notify();
    }

    pub(crate) fn add_room(&mut self, name: Option<&str>, cx: &mut Context<Self>) -> usize {
        self.save_house();
        let n = self.house.rooms.len() + 1;
        let name = self.house.fresh_name(name.unwrap_or(&format!("Room {n}")));
        self.house.rooms.push(Home::empty(&name));
        let i = self.house.rooms.len() - 1;
        self.switch_room(i, cx);
        self.record(format!("Added {name}"), "you");
        i
    }

    pub(crate) fn rename_room(&mut self, index: usize, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() || index >= self.house.rooms.len() {
            return;
        }
        let old = self.house.rooms[index].name.clone();
        let name = if self.house.find(name).is_some_and(|i| i != index) { self.house.fresh_name(name) } else { name.to_string() };
        self.house.rooms[index].name = name.clone();
        if index == self.house.active {
            self.home.name = name.clone();
        }
        self.record(format!("Renamed {old} to {name}"), "you");
        cx.notify();
    }

    pub(crate) fn duplicate_room(&mut self, index: usize, cx: &mut Context<Self>) {
        self.save_house();
        let Some(mut copy) = self.house.rooms.get(index).cloned() else { return };
        copy.name = self.house.fresh_name(&format!("{} copy", copy.name));
        let name = copy.name.clone();
        self.house.rooms.insert(index + 1, copy);
        if self.house.active > index {
            self.house.active += 1;
        }
        self.record(format!("Duplicated into {name}"), "you");
        cx.notify();
    }

    pub(crate) fn delete_room(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.house.rooms.len() <= 1 || index >= self.house.rooms.len() {
            return;
        }
        self.save_house();
        let name = self.house.rooms.remove(index).name;
        let active = self.house.active;
        let new_active = if index < active {
            active - 1
        } else if index == active {
            index.min(self.house.rooms.len() - 1)
        } else {
            active
        };
        self.house.active = new_active;
        self.home = self.house.rooms[new_active].clone();
        if index == active {
            self.rebuild_home();
            self.cam = self.default_camera();
            self.room_switched = Instant::now();
        }
        self.record(format!("Deleted {name}"), "you");
        let label = format!("{name} deleted · restore it from History");
        self.toast(label, ToastKind::Info, cx);
    }

    /// Replaces the house with a saved revision (recorded as a new revision,
    /// so a restore can itself be undone).
    pub(crate) fn restore_revision(&mut self, id: u64, cx: &mut Context<Self>) {
        let label = self.history.revisions.iter().find(|r| r.id == id).map(|r| r.label.clone()).unwrap_or_default();
        let note = format!("Restored \u{201c}{label}\u{201d}");
        if self.restore_to(id, &note, cx) {
            self.toast(note, ToastKind::Ok, cx);
        }
    }

    /// Loads revision `id` as the current house and records that as a new
    /// revision labelled `label`, so it can be undone in turn.
    pub(crate) fn restore_to(&mut self, id: u64, label: &str, cx: &mut Context<Self>) -> bool {
        let Some(house) = self.history.load(id) else {
            self.toast("That version is no longer on disk", ToastKind::Warn, cx);
            return false;
        };
        let room_before = self.home.name.clone();
        self.house = house;
        self.house.active = self.house.active.min(self.house.rooms.len() - 1);
        self.home = self.house.rooms[self.house.active].clone();
        self.selected = None;
        self.rebuild_home();
        if self.home.name != room_before {
            self.room_switched = Instant::now();
        }
        self.studio.home_changed = true;
        self.record(label.to_string(), "restore");
        cx.notify();
        true
    }

    pub(crate) fn replace_house(&mut self, house: crate::house::House, label: &str, cx: &mut Context<Self>) {
        self.house = house;
        self.house.active = self.house.active.min(self.house.rooms.len().saturating_sub(1));
        self.home = self.house.rooms[self.house.active].clone();
        self.selected = None;
        self.rebuild_home();
        self.cam = self.default_camera();
        self.room_switched = Instant::now();
        self.studio.home_changed = true;
        self.record(label.to_string(), "you");
        cx.notify();
    }

    /// Recompiles the home document into layout + GPU scene (agent edits,
    /// template switches, room resizes).  Placements of unchanged entities and
    /// the camera are kept.
    pub(crate) fn rebuild_home(&mut self) {
        let compiled = crate::home::compile(&self.home, Some(&self.template));
        scene_meta::set_room(self.home.room.w, self.home.room.peak(), self.home.room.d);
        scene_meta::set_roof(self.home.room.roof_kind(), self.home.room.h, self.home.room.peak());
        if let Some(lib) = &self.library {
            let scene = gpu_scene::build(lib, &compiled, self.home.template.is_some());
            if let Some(v) = self.viewport.borrow_mut().as_mut() {
                v.set_scene(scene);
            }
        }
        let selected = self.selected.map(|i| self.name(i).to_string());
        self.layout.rebuild(compiled.meta);
        if self.home.template.is_some() {
            let saved = self.home.placed.clone();
            self.layout.load(&saved);
        }
        self.selected = selected.and_then(|n| self.layout.meta.index(&n));
        self.hover = None;
        // Re-bind lights to the new entity indices, keeping Hue ids by name.
        let old: HashMap<String, Option<String>> =
            self.light_devs.iter().map(|d| (self.name_of_entity_index(d.entity), d.hue_id.clone())).collect();
        self.light_devs = light_devs_for(&self.layout.meta);
        for d in &mut self.light_devs {
            let name = self.layout.meta.entities[d.entity].name.clone();
            if let Some(id) = old.get(&name).cloned().flatten() {
                d.hue_id = Some(id);
            } else if let Some(id) = self.layout.meta.entities[d.entity].hue.clone() {
                d.hue_id = Some(id);
            } else if let Some(id) = self.cfg.bindings.get(&name) {
                d.hue_id = Some(id.clone());
            }
        }
        self.shown.clear();
        self.save_house();
    }

    fn name_of_entity_index(&self, i: usize) -> String {
        // light_devs indices refer to the *previous* layout during a rebuild
        self.layout.meta.entities.get(i).map(|e| e.name.clone()).unwrap_or_default()
    }

    pub fn default_camera(&self) -> Camera {
        let r = scene_meta::room();
        Camera {
            target: Vec3::new(r.x * 0.5, 2.1, r.z * 0.5),
            dist: 21.5 * (r.x.max(r.z * 1.6) / 16.0).clamp(0.6, 2.5),
            ..Default::default()
        }
    }

    pub fn reset_entity(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.layout.reset(idx);
        self.persist_layout();
        let label = self.label(idx);
        self.toast(format!("{label} moved back · Ctrl+Z to undo"), ToastKind::Info, cx);
    }

    pub fn reset_layout(&mut self, cx: &mut Context<Self>) {
        self.layout.reset_all();
        self.persist_layout();
        self.toast("Layout reset · Ctrl+Z to undo", ToastKind::Info, cx);
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.layout.undo() {
            self.persist_layout();
            self.toast("Undone", ToastKind::Info, cx);
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if self.layout.redo() {
            self.persist_layout();
            self.toast("Redone", ToastKind::Info, cx);
        }
    }

    pub fn rotate_by(&mut self, idx: usize, degrees: f32, cx: &mut Context<Self>) {
        if !self.layout.meta.entities[idx].mount.rotates() {
            return;
        }
        let before = self.layout.snapshot();
        let yaw = self.layout.placements[idx].yaw + degrees.to_radians();
        self.layout.rotate_to(idx, yaw, false);
        self.layout.commit(before);
        self.persist_layout();
        cx.notify();
    }

    fn nudge(&mut self, idx: usize, d: Vec2, cx: &mut Context<Self>) {
        let before = self.layout.snapshot();
        let p = self.layout.placements[idx];
        match self.layout.meta.entities[idx].mount {
            Mount::Floor | Mount::Ceiling => self.layout.drag_floor(idx, p.pos.x + d.x, p.pos.z + d.y, false),
            Mount::WallX => self.layout.drag_wall(idx, p.pos.z + d.x, p.pos.y - d.y, false),
            Mount::WallZ => self.layout.drag_wall(idx, p.pos.x + d.x, p.pos.y - d.y, false),
        }
        self.layout.commit(before);
        self.persist_layout();
        cx.notify();
    }

    // ---- viewport input ------------------------------------------------------------

    pub(crate) fn handle_view_input(&mut self, input: ViewInput, cx: &mut Context<Self>) {
        if matches!(input, ViewInput::Down { .. } | ViewInput::Scroll { .. } | ViewInput::Move { pressed: true, .. }) {
            self.last_view_input = Instant::now();
        }
        let origin = self.viewport_origin();
        match input {
            ViewInput::Down { x, y, button, mods, clicks } => {
                let p = Vec2::new(x, y) - origin;
                self.focus_window_later(cx);
                if button != MouseButton::Left || mods.alt {
                    self.drag = Some(Drag::Pan { last: p, travel: 0.0, right: button == MouseButton::Right });
                    return;
                }
                if self.house_view.is_some() {
                    if clicks >= 2 {
                        if let Some(i) = self.house_room_at(p) {
                            self.exit_house_view(Some(i), cx);
                            return;
                        }
                    }
                    self.drag = Some(Drag::Orbit { last: p, travel: 0.0 });
                    return;
                }
                // Rotation ring knob of the selected floor entity.
                if let Some(sel) = self.selected {
                    if let Some(knob) = self.layout.knob(sel) {
                        let (o, d) = self.ray(p);
                        if let Some(hit) = ray_plane(o, d, 1, knob.y) {
                            if hit.distance(knob) < 0.32 {
                                let c = self.layout.placements[sel].pos;
                                self.drag = Some(Drag::Rotate {
                                    idx: sel,
                                    start_angle: (hit.x - c.x).atan2(hit.z - c.z),
                                    start_yaw: self.layout.placements[sel].yaw,
                                    before: self.layout.snapshot(),
                                    moved: false,
                                });
                                cx.notify();
                                return;
                            }
                        }
                    }
                }
                match self.pick(p) {
                    Some((idx, exact)) => {
                        self.select(Some(idx), cx);
                        if clicks >= 2 {
                            self.drag = None;
                            self.focus_on(idx, cx);
                            return;
                        }
                        if !exact {
                            self.drag = None;
                            return;
                        }
                        let mount = self.layout.meta.entities[idx].mount;
                        let pivot = self.layout.placements[idx].pos;
                        let (o, d) = self.ray(p);
                        if mods.shift && mount.rotates() {
                            if let Some(hit) = ray_plane(o, d, 1, pivot.y) {
                                self.drag = Some(Drag::Rotate {
                                    idx,
                                    start_angle: (hit.x - pivot.x).atan2(hit.z - pivot.z),
                                    start_yaw: self.layout.placements[idx].yaw,
                                    before: self.layout.snapshot(),
                                    moved: false,
                                });
                            }
                            return;
                        }
                        let (axis, plane) = match mount {
                            Mount::Floor | Mount::Ceiling => (1, pivot.y),
                            Mount::WallX => (0, pivot.x),
                            Mount::WallZ => (2, pivot.z),
                        };
                        if let Some(hit) = ray_plane(o, d, axis, plane) {
                            let (pu, hu) = plane_uv(mount, pivot, hit);
                            self.drag =
                                Some(Drag::Move { idx, offset: pu - hu, plane, before: self.layout.snapshot(), start: p, moved: false });
                        }
                    }
                    None => {
                        self.drag = Some(Drag::Orbit { last: p, travel: 0.0 });
                    }
                }
                cx.notify();
            }
            ViewInput::Move { x, y, pressed } => {
                let p = Vec2::new(x, y) - origin;
                if pressed {
                    if let Some(slider) = &self.slider_drag {
                        let (x0, w) = slider.track.get();
                        let v = ((x - x0) / w.max(1.0)).clamp(0.0, 1.0);
                        let set = slider.set.clone();
                        set(self, v, cx);
                        return;
                    }
                    self.drag_to(p, cx);
                } else {
                    self.update_hover(p, cx);
                }
            }
            ViewInput::Up => {
                self.slider_drag = None;
                match self.drag.take() {
                    Some(Drag::Move { before, moved: true, .. }) | Some(Drag::Rotate { before, moved: true, .. }) => {
                        self.layout.commit(before);
                        self.persist_layout();
                    }
                    Some(Drag::Orbit { travel, .. }) if travel < 4.0 => {
                        // A click on empty space (not an orbit) clears the selection.
                        self.select(None, cx);
                    }
                    Some(Drag::Pan { last, travel, right: true }) if travel < 4.0 => {
                        // A right-click (not a pan) opens the menu.
                        let at = last + self.viewport_origin();
                        self.open_context_menu(at, cx);
                    }
                    _ => {}
                }
                cx.notify();
            }
            ViewInput::Scroll { x, y, dy } => {
                // Zoom toward whatever is under the cursor.
                self.cam_anim = None;
                let p = Vec2::new(x, y) - origin;
                let (o, d) = self.ray(p);
                let old = self.cam.dist;
                let new = (old * (1.0 - dy * 0.07)).clamp(5.0, 55.0);
                if let Some(hit) = ray_plane(o, d, 1, self.cam.target.y) {
                    let pull = (1.0 - new / old).clamp(-0.5, 0.5);
                    let mut t = self.cam.target + (hit - self.cam.target) * pull;
                    t.x = t.x.clamp(-2.0, scene_meta::room().x + 2.0);
                    t.z = t.z.clamp(-2.0, scene_meta::room().z + 2.0);
                    self.cam.target = t;
                }
                self.cam.dist = new;
                cx.notify();
            }
            ViewInput::Leave => {
                if self.hover.is_some() || self.ring_hot {
                    self.hover = None;
                    self.ring_hot = false;
                    cx.notify();
                }
            }
        }
    }

    fn focus_window_later(&self, cx: &mut Context<Self>) {
        // Keyboard shortcuts keep working after clicking the 3D view.
        let _ = cx;
    }

    fn drag_to(&mut self, p: Vec2, cx: &mut Context<Self>) {
        let snap = self.layout_mode;
        let (o, d) = self.ray(p);
        match self.drag.as_mut() {
            Some(Drag::Orbit { last, travel }) => {
                let delta = p - *last;
                *travel += delta.length();
                self.cam_anim = None;
                // Intentionally inverted: drag right brings the left wall
                // toward the viewer, drag down brings the top-down view in.
                self.cam.yaw -= delta.x * 0.006;
                self.cam.pitch = (self.cam.pitch + delta.y * 0.004).clamp(0.16, 1.40);
                *last = p;
                cx.notify();
            }
            Some(Drag::Pan { last, travel, .. }) => {
                let delta = p - *last;
                *travel += delta.length();
                *last = p;
                self.cam_anim = None;
                let fwd = (self.cam.target - self.cam.eye()).normalize();
                let right = fwd.cross(Vec3::Y).normalize();
                let up = right.cross(fwd);
                let k = self.cam.dist * 0.0016;
                let mut t = self.cam.target - right * delta.x * k + up * delta.y * k;
                t.x = t.x.clamp(-2.0, scene_meta::room().x + 2.0);
                t.y = t.y.clamp(0.0, 8.0);
                t.z = t.z.clamp(-2.0, scene_meta::room().z + 2.0);
                self.cam.target = t;
                cx.notify();
            }
            Some(Drag::Move { idx, offset, plane, start, moved, .. }) => {
                let idx = *idx;
                if !*moved && p.distance(*start) < 3.0 {
                    return;
                }
                *moved = true;
                let offset = *offset;
                let plane = *plane;
                let mount = self.layout.meta.entities[idx].mount;
                let axis = match mount {
                    Mount::Floor | Mount::Ceiling => 1,
                    Mount::WallX => 0,
                    Mount::WallZ => 2,
                };
                if let Some(hit) = ray_plane(o, d, axis, plane) {
                    let (_, hu) = plane_uv(mount, self.layout.placements[idx].pos, hit);
                    let t = hu + offset;
                    match mount {
                        Mount::Floor | Mount::Ceiling => self.layout.drag_floor(idx, t.x, t.y, snap),
                        _ => self.layout.drag_wall(idx, t.x, t.y, snap),
                    }
                    cx.notify();
                }
            }
            Some(Drag::Rotate { idx, start_angle, start_yaw, moved, .. }) => {
                let idx = *idx;
                let c = self.layout.placements[idx].pos;
                if let Some(hit) = ray_plane(o, d, 1, c.y) {
                    let angle = (hit.x - c.x).atan2(hit.z - c.z);
                    let yaw = *start_yaw + wrap_angle(angle - *start_angle);
                    *moved = true;
                    self.layout.rotate_to(idx, yaw, snap);
                    cx.notify();
                }
            }
            None => {}
        }
    }

    fn update_hover(&mut self, p: Vec2, cx: &mut Context<Self>) {
        let hot = self.selected.and_then(|s| self.layout.knob(s)).is_some_and(|knob| {
            let (o, d) = self.ray(p);
            ray_plane(o, d, 1, knob.y).is_some_and(|h| h.distance(knob) < 0.32)
        });
        let hover = if hot { self.selected } else { self.pick(p).map(|(i, _)| i) };
        if hover != self.hover || hot != self.ring_hot {
            self.hover = hover;
            self.ring_hot = hot;
            cx.notify();
        }
    }

    // ---- keyboard -----------------------------------------------------------------

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Escape may deliberately bubble out of the multiline composer.
        if ev.keystroke.key == "escape" && !window.default_prevented() {
            self.handle_key("escape", false, false, cx);
            return;
        }
        // The composer handles (and prevents) its own keys, including dead keys.
        if !shell_owns_keys(&self.focus, window, cx) || self.studio.onboarding() {
            return;
        }
        let m = &ev.keystroke.modifiers;
        if (m.control || m.platform) && ev.keystroke.key.eq_ignore_ascii_case("k") {
            if self.palette.is_some() {
                self.close_palette(window, cx);
            } else {
                self.open_palette(window, cx);
            }
            return;
        }
        self.handle_key(&ev.keystroke.key, m.control || m.platform, m.shift, cx);
    }

    /// Keyboard shortcuts (see the help card / README).
    pub(crate) fn handle_key(&mut self, k: &str, ctrl: bool, shift: bool, cx: &mut Context<Self>) {
        match (k, ctrl, shift) {
            ("z", true, false) => self.undo(cx),
            ("z", true, true) | ("y", true, _) => self.redo(cx),
            ("escape", _, _) if self.context_menu.is_some() => self.close_context_menu(cx),
            ("escape", _, _) if self.house_view.is_some() => self.exit_house_view(None, cx),
            ("v", false, false) => self.toggle_house_view(cx),
            ("escape", _, _) => {
                if self.studio.busy {
                    // Esc stops the agent, like every agent chat.
                    if let Some(a) = &self.studio.agent {
                        a.send(crate::agent::Cmd::Cancel);
                    }
                } else if self.house_ui.sheet != crate::house_ui::Sheet::None {
                    self.close_sheet(cx);
                } else if self.help_open {
                    self.help_open = false;
                } else {
                    self.drag = None;
                    self.select(None, cx);
                }
                cx.notify();
            }
            ("pageup", true, _) if self.house.rooms.len() > 1 => {
                let n = self.house.rooms.len();
                self.switch_room((self.house.active + n - 1) % n, cx);
            }
            ("pagedown", true, _) if self.house.rooms.len() > 1 => {
                let n = self.house.rooms.len();
                self.switch_room((self.house.active + 1) % n, cx);
            }
            ("h", false, false) => self.open_sheet(crate::house_ui::Sheet::History, cx),
            ("r", false, _) => self.reset_view(cx),
            ("w", false, _) => {
                self.cutaway = !self.cutaway;
                cx.notify();
            }
            ("l", false, _) => {
                self.layout_mode = !self.layout_mode;
                let text = if self.layout_mode { "Layout mode · grid + snapping on" } else { "Layout mode off" };
                self.toast(text, ToastKind::Info, cx);
            }
            ("f", false, _) => {
                if let Some(i) = self.selected {
                    self.focus_on(i, cx);
                }
            }
            ("t", false, _) => {
                let on = !self.cfg.tv_on;
                self.set_tv(on, cx);
            }
            ("delete" | "backspace", _, true) => self.reset_layout(cx),
            ("delete" | "backspace", _, false) => {
                if let Some(i) = self.selected {
                    self.delete_entity(i, cx);
                }
            }
            ("q", false, _) => {
                if let Some(i) = self.selected {
                    self.rotate_by(i, 15.0, cx);
                }
            }
            ("e", false, _) => {
                if let Some(i) = self.selected {
                    self.rotate_by(i, -15.0, cx);
                }
            }
            ("[", false, _) => self.cycle_scene(-1, cx),
            ("]", false, _) => self.cycle_scene(1, cx),
            ("1" | "2" | "3" | "4" | "5", false, false) => {
                let n = k.parse::<usize>().unwrap_or(1) - 1;
                self.apply_scene(n, cx);
            }
            ("left" | "right" | "up" | "down", false, _) => {
                if let Some(i) = self.selected {
                    let step = if shift { 0.5 } else { 0.1 };
                    let d = match k {
                        "left" => Vec2::new(-step, 0.0),
                        "right" => Vec2::new(step, 0.0),
                        "up" => Vec2::new(0.0, -step),
                        _ => Vec2::new(0.0, step),
                    };
                    self.nudge(i, d, cx);
                }
            }
            ("/" | "?", false, _) | ("f1", _, _) => {
                self.help_open = !self.help_open;
                cx.notify();
            }
            _ => {}
        }
    }

    // ---- Hue plumbing ---------------------------------------------------------------

    pub fn start_discovery(&mut self, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("hue:discover") {
            return;
        }
        self.net = Net::Searching;
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async { hue::discover(Duration::from_secs(3)) }).await;
            let _ = this.update(cx, |app, cx| {
                app.net = match found {
                    Some(ip) => {
                        app.last_ip = Some(ip.clone());
                        Net::Found(ip)
                    }
                    None => Net::NotFound,
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn start_pairing(&mut self, ip: String, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("hue:pair") {
            return;
        }
        self.last_ip = Some(ip.clone());
        self.net = Net::Pairing(ip.clone());
        cx.spawn(async move |this, cx| {
            let ip2 = ip.clone();
            let res = cx.background_executor().spawn(async move { hue::pair(&ip2, Duration::from_secs(75)) }).await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(user) => {
                        app.cfg.bridge_ip = Some(ip.clone());
                        app.cfg.username = Some(user.clone());
                        app.cfg.save();
                        app.bridge = Some(hue::Creds { ip: ip.clone(), username: user });
                        app.net = Net::Linked;
                        app.start_poll(cx);
                        app.toast("Bridge paired", ToastKind::Ok, cx);
                    }
                    Err(e) => app.net = Net::Error(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn start_poll(&mut self, cx: &mut Context<Self>) {
        if self.polling {
            return;
        }
        let Some(creds) = self.bridge.clone() else {
            return;
        };
        self.polling = true;
        cx.spawn(async move |this, cx| loop {
            let c = creds.clone();
            let res = cx.background_executor().spawn(async move { hue::fetch_lights(&c) }).await;
            let alive = this
                .update(cx, |app, cx| {
                    match res {
                        Ok(lights) => {
                            app.bind_lights(lights);
                            app.net = Net::Linked;
                        }
                        Err(_) => {
                            if matches!(app.net, Net::Linked) {
                                app.net = Net::Error("Bridge not responding".into());
                            }
                        }
                    }
                    cx.notify();
                })
                .is_ok();
            if !alive {
                break;
            }
            cx.background_executor().timer(Duration::from_secs(2)).await;
        })
        .detach();
    }

    pub(crate) fn bind_lights(&mut self, lights: Vec<hue::HueLight>) {
        self.lights.retain(|id, _| id.starts_with("ha:"));
        self.light_names.retain(|id, _| id.starts_with("ha:"));
        self.lights.extend(lights.iter().map(|l| (l.id.clone(), l.state.clone())));
        self.light_names.extend(lights.iter().map(|l| (l.id.clone(), l.name.clone())));

        let mut used: HashSet<String> = HashSet::new();
        let mut changed = false;
        for di in 0..self.light_devs.len() {
            let entity = self.light_devs[di].entity;
            let name = self.layout.meta.entities[entity].name.clone();
            let hint = self.light_devs[di].hint;
            let exists = |id: &String| id.starts_with("ha:") || lights.iter().any(|l| &l.id == id);
            let mut chosen = self.light_devs[di].hue_id.clone().filter(|id| exists(id) && !used.contains(id));
            if chosen.is_none() {
                chosen = self.cfg.bindings.get(&name).filter(|id| exists(id) && !used.contains(*id)).cloned();
            }
            if chosen.is_none() {
                chosen = lights.iter().find(|l| l.name.to_lowercase().contains(hint) && !used.contains(&l.id)).map(|l| l.id.clone());
            }
            if chosen.is_none() {
                chosen = lights.iter().find(|l| !used.contains(&l.id)).map(|l| l.id.clone());
            }
            if let Some(id) = &chosen {
                used.insert(id.clone());
                if self.cfg.bindings.get(&name) != Some(id) {
                    self.cfg.bindings.insert(name.clone(), id.clone());
                    changed = true;
                }
            }
            self.light_devs[di].hue_id = chosen;
        }
        if changed {
            self.cfg.save();
        }
    }

    pub fn send(&self, hue_id: &str, body: Value, cx: &mut Context<Self>) {
        if hue_id.starts_with("sim:") {
            self.lamps_touched.set(true);
            return;
        }
        if let Some(entity) = hue_id.strip_prefix("ha:") {
            let Some(base) = self.cfg.ha_url.clone() else { return };
            let (service, data) = crate::homeassistant::light_call(entity, &body);
            cx.background_executor()
                .spawn(async move {
                    if let Ok(token) = crate::homeassistant::access_token() {
                        let _ = crate::homeassistant::call_service(&base, &token, "light", service, &data);
                    }
                })
                .detach();
            return;
        }
        let Some(creds) = self.bridge.clone() else {
            return;
        };
        let id = hue_id.to_string();
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = hue::put_state(&creds, &id, body) {
                    log::warn!("hue put {id}: {e}");
                }
            })
            .detach();
    }

    fn hue_id(&self, entity: usize) -> Option<String> {
        let dev = self.light_dev(entity)?;
        dev.hue_id.clone().or_else(|| self.lamps_simulated().then(|| self.simulated_id(entity)))
    }

    fn edit_light(&mut self, entity: usize, body: Value, edit: impl FnOnce(&mut hue::LightState), cx: &mut Context<Self>) {
        let Some(id) = self.hue_id(entity) else { return };
        if let Some(st) = self.lights.get_mut(&id) {
            edit(st);
        }
        self.active_scene = None;
        self.send(&id, body, cx);
        cx.notify();
    }

    pub fn set_power(&mut self, entity: usize, on: bool, cx: &mut Context<Self>) {
        self.edit_light(entity, json!({ "on": on }), |st| st.on = on, cx);
    }

    pub fn set_brightness(&mut self, entity: usize, v: f32, cx: &mut Context<Self>) {
        let bri = (v * 254.0).round().clamp(1.0, 254.0) as u8;
        self.edit_light(
            entity,
            json!({ "bri": bri, "on": true }),
            |st| {
                st.bri = bri;
                st.on = true;
            },
            cx,
        );
    }

    pub fn set_hue(&mut self, entity: usize, v: f32, cx: &mut Context<Self>) {
        let hue = (v * 65535.0).round() as u16;
        let sat = self.state_of(entity).map(|s| if s.sat < 40 { 200 } else { s.sat }).unwrap_or(200);
        self.edit_light(
            entity,
            json!({ "hue": hue, "sat": sat, "on": true }),
            |st| {
                st.hue = hue;
                st.sat = sat;
                st.mode = "hs".into();
                st.on = true;
            },
            cx,
        );
    }

    pub fn set_sat(&mut self, entity: usize, v: f32, cx: &mut Context<Self>) {
        let sat = (v * 254.0).round() as u8;
        self.edit_light(
            entity,
            json!({ "sat": sat, "on": true }),
            |st| {
                st.sat = sat;
                st.mode = "hs".into();
                st.on = true;
            },
            cx,
        );
    }

    pub fn set_ct(&mut self, entity: usize, v: f32, cx: &mut Context<Self>) {
        let ct = (153.0 + v * 347.0).round() as u16;
        self.edit_light(
            entity,
            json!({ "ct": ct, "on": true }),
            |st| {
                st.ct = ct;
                st.mode = "ct".into();
                st.on = true;
            },
            cx,
        );
    }

    pub fn set_color(&mut self, entity: usize, hue: u16, sat: u8, cx: &mut Context<Self>) {
        self.edit_light(
            entity,
            json!({ "hue": hue, "sat": sat, "on": true }),
            |st| {
                st.hue = hue;
                st.sat = sat;
                st.mode = "hs".into();
                st.on = true;
            },
            cx,
        );
    }

    pub fn blink(&mut self, entity: usize, cx: &mut Context<Self>) {
        if let Some(id) = self.hue_id(entity).filter(|id| !id.starts_with("sim:")) {
            self.send(&id, json!({ "alert": "select" }), cx);
            self.toast("Blinking the light", ToastKind::Info, cx);
        }
    }

    pub fn bind_device(&mut self, entity: usize, hue_id: String, cx: &mut Context<Self>) {
        let name = self.name(entity).to_string();
        if let Some(d) = self.light_devs.iter_mut().find(|d| d.entity == entity) {
            d.hue_id = Some(hue_id.clone());
        }
        self.cfg.bindings.insert(name, hue_id);
        self.cfg.save();
        cx.notify();
    }

    fn bound_ids(&self) -> Vec<String> {
        self.light_devs.iter().filter_map(|d| self.hue_id(d.entity)).collect()
    }

    pub fn all_on(&mut self, on: bool, cx: &mut Context<Self>) {
        for id in self.bound_ids() {
            if let Some(st) = self.lights.get_mut(&id) {
                st.on = on;
            }
            self.send(&id, json!({ "on": on }), cx);
        }
        self.active_scene = None;
        cx.notify();
    }

    pub fn all_brightness(&mut self, v: f32, cx: &mut Context<Self>) {
        let bri = (v * 254.0).round().clamp(1.0, 254.0) as u8;
        for id in self.bound_ids() {
            if let Some(st) = self.lights.get_mut(&id) {
                st.bri = bri;
                st.on = true;
            }
            self.send(&id, json!({ "bri": bri, "on": true }), cx);
        }
        cx.notify();
    }

    pub fn cycle_scene(&mut self, step: i32, cx: &mut Context<Self>) {
        let n = SCENES.len() as i32;
        let next = match self.active_scene {
            Some(i) => (i as i32 + step).rem_euclid(n),
            None if step > 0 => 0,
            None => n - 1,
        };
        self.apply_scene(next as usize, cx);
    }

    pub fn apply_scene(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(scene) = SCENES.get(index) else { return };
        for (i, id) in self.bound_ids().iter().enumerate() {
            let party_hue = ((i as u32 * 12000 + 2000) % 65535) as u16;
            let (body, edit): (Value, LightEdit) = match scene.key {
                "warm" => (
                    json!({"on": true, "ct": 366, "bri": 170}),
                    Box::new(|st| {
                        st.ct = 366;
                        st.bri = 170;
                        st.mode = "ct".into();
                    }),
                ),
                "focus" => (
                    json!({"on": true, "ct": 250, "bri": 230}),
                    Box::new(|st| {
                        st.ct = 250;
                        st.bri = 230;
                        st.mode = "ct".into();
                    }),
                ),
                "movie" => (
                    json!({"on": true, "hue": 46000, "sat": 210, "bri": 60}),
                    Box::new(|st| {
                        st.hue = 46000;
                        st.sat = 210;
                        st.bri = 60;
                        st.mode = "hs".into();
                    }),
                ),
                "night" => (
                    json!({"on": true, "hue": 3000, "sat": 220, "bri": 18}),
                    Box::new(|st| {
                        st.hue = 3000;
                        st.sat = 220;
                        st.bri = 18;
                        st.mode = "hs".into();
                    }),
                ),
                _ => (
                    json!({"on": true, "hue": party_hue, "sat": 240, "bri": 190}),
                    Box::new(move |st| {
                        st.hue = party_hue;
                        st.sat = 240;
                        st.bri = 190;
                        st.mode = "hs".into();
                    }),
                ),
            };
            let mut body = body;
            body["transitiontime"] = json!(6);
            if let Some(st) = self.lights.get_mut(id) {
                st.on = true;
                edit(st);
            }
            self.send(id, body, cx);
        }
        self.active_scene = Some(index);
        self.scene_changed = Instant::now();
        cx.notify();
    }

    pub fn apply_to_all(&mut self, entity: usize, cx: &mut Context<Self>) {
        let Some(src) = self.state_of(entity).cloned() else { return };
        let own = self.hue_id(entity);
        for id in self.bound_ids() {
            if Some(&id) == own.as_ref() {
                continue;
            }
            if let Some(st) = self.lights.get_mut(&id) {
                st.hue = src.hue;
                st.sat = src.sat;
                st.ct = src.ct;
                st.mode = src.mode.clone();
                st.bri = src.bri;
                st.on = true;
            }
            let body = if src.mode == "ct" {
                json!({"on": true, "ct": src.ct, "bri": src.bri})
            } else {
                json!({"on": true, "hue": src.hue, "sat": src.sat, "bri": src.bri})
            };
            self.send(&id, body, cx);
        }
        self.active_scene = None;
        self.toast("Copied to every light", ToastKind::Ok, cx);
    }

    // ---- other devices ----------------------------------------------------------------

    pub fn set_tv(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.cfg.tv_on == on {
            return;
        }
        self.cfg.tv_on = on;
        self.cfg.save();
        self.tv_changed = Instant::now();
        let tv = self.cfg.tv.clone();
        cx.spawn(async move |this, cx| {
            let res = cx.background_executor().spawn(async move { devices::tv_power(&tv, on) }).await;
            let _ = this.update(cx, |app, cx| match res {
                Ok(Some(msg)) => app.toast(msg, ToastKind::Ok, cx),
                Ok(None) => {}
                Err(e) => app.toast(e, ToastKind::Warn, cx),
            });
        })
        .detach();
        cx.notify();
    }

    pub fn set_screens(&mut self, which: Kind, on: bool, cx: &mut Context<Self>) {
        match which {
            Kind::Monitors => self.cfg.monitors_on = on,
            Kind::Hub => self.cfg.hub_on = on,
            _ => return,
        }
        self.cfg.save();
        cx.notify();
    }

    pub fn run_action(&mut self, action: SystemAction, cx: &mut Context<Self>) {
        if action.needs_confirm() {
            let armed = self.confirm.is_some_and(|(a, at)| a == action && at.elapsed() < Duration::from_secs(4));
            if !armed {
                self.confirm = Some((action, Instant::now()));
                self.toast(format!("Click {} again to confirm", action.label()), ToastKind::Warn, cx);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs(4)).await;
                    let _ = this.update(cx, |app, cx| {
                        if app.confirm.is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(4)) {
                            app.confirm = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
                return;
            }
        }
        self.confirm = None;
        if crate::kit_gate::intercept_effect(&format!("system:{}", action.label())) {
            return;
        }
        match action.run() {
            Ok(msg) => self.toast(msg, ToastKind::Ok, cx),
            Err(e) => self.toast(format!("{} failed: {e}", action.label()), ToastKind::Warn, cx),
        }
    }

    pub fn armed(&self, action: SystemAction) -> bool {
        self.confirm.is_some_and(|(a, at)| a == action && at.elapsed() < Duration::from_secs(4))
    }

    pub fn open_config(&mut self, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("open:config") {
            return;
        }
        self.cfg.save();
        let _ = std::process::Command::new("notepad.exe").arg(Config::path()).spawn();
        self.toast("Settings file opened. Save it, then press Reload.", ToastKind::Info, cx);
    }

    pub fn reload_config(&mut self, cx: &mut Context<Self>) {
        let fresh = Config::load();
        self.cfg.tv = fresh.tv;
        self.toast(format!("TV control: {}", self.cfg.tv.backend().label()), ToastKind::Ok, cx);
    }

    // ---- frame ------------------------------------------------------------------------

    /// Screen power and warm-up progress for an entity's emissive screens.
    fn screen_power(&self, idx: usize) -> (f32, f32) {
        let name = self.name(idx);
        if self.layout.meta.entities[idx].screen && !matches!(self.kind(idx), Kind::Tv | Kind::Monitors | Kind::Hub) {
            return (*self.cfg.screens.get(name).unwrap_or(&true) as u8 as f32, 1.0);
        }
        match self.kind(idx) {
            Kind::Tv => {
                let t = self.tv_changed.elapsed().as_secs_f32();
                if self.cfg.tv_on {
                    (1.0, (t / 1.3).min(1.0))
                } else {
                    ((1.0 - t / 0.35).max(0.0), 1.0)
                }
            }
            Kind::Monitors => (self.cfg.monitors_on as u8 as f32, 1.0),
            Kind::Hub => (self.cfg.hub_on as u8 as f32, 1.0),
            _ => (1.0, 1.0),
        }
    }

    /// Advances animations; returns true while anything is still moving.
    fn tick(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        if dt > 0.0 {
            self.fps = self.fps * 0.9 + (1.0 / dt) * 0.1;
        }
        let mut busy = false;

        if !self.spawns.is_empty() {
            self.spawns.retain(|_, s| now < s.start || s.start.elapsed().as_secs_f32() < SPAWN_SECS + GLOW_TAIL);
            busy = true;
        }
        if let Some((_, until)) = self.scan {
            if until.is_some_and(|u| now > u) {
                self.scan = None;
            } else {
                busy = true;
            }
        }

        if let Some(a) = &self.cam_anim {
            let t = (a.start.elapsed().as_secs_f32() / a.secs).min(1.0);
            self.cam = a.from.lerp(&a.to, ease_out_cubic(t));
            if t >= 1.0 {
                self.cam_anim = None;
            } else {
                busy = true;
            }
        }

        self.follow_dusk();
        // Cross-fade the displayed light colours toward the bridge state.
        let k = 1.0 - (-dt * 7.0).exp();
        for dev in &self.light_devs {
            let target_color = {
                let c = self.device_color(dev.entity);
                let [r, g, b] = gpu::hsl_to_rgb(c.h, c.s, c.l);
                Vec3::new(gpu::srgb_to_linear(r), gpu::srgb_to_linear(g), gpu::srgb_to_linear(b))
            };
            let target_i = self.device_intensity(dev.entity);
            let s = self.shown.entry(dev.entity).or_insert(Shown { color: target_color, intensity: target_i });
            s.color = s.color.lerp(target_color, k);
            s.intensity += (target_i - s.intensity) * k;
            if (s.color - target_color).abs().max_element() > 0.002 || (s.intensity - target_i).abs() > 0.002 {
                busy = true;
            } else {
                s.color = target_color;
                s.intensity = target_i;
            }
        }

        let tv_t = self.tv_changed.elapsed().as_secs_f32();
        if tv_t < 1.4 {
            busy = true;
        }
        if self.studio.onboarding() {
            // A slow turntable of the room behind the onboarding cards.
            self.cam.yaw += dt * 0.07;
            busy = true;
        }
        if self.bench {
            // TWINHAUS_BENCH=1: orbit continuously and log frame timings.
            self.cam.yaw += dt * 0.35;
            self.bench_frames += 1;
            if let Some(s) = self.viewport.borrow().as_ref().and_then(|v| v.stats()) {
                self.bench_gpu += s.gpu_ms.unwrap_or(0.0);
                self.bench_cpu += s.cpu_ms;
            }
            if self.bench_frames == 120 {
                log::info!(
                    "bench: {:.1} fps · GPU {:.2} ms · CPU {:.2} ms (avg of 120 frames, viewport {}x{})",
                    self.fps,
                    self.bench_gpu / 120.0,
                    self.bench_cpu / 120.0,
                    self.win.x - self.panel_w,
                    self.win.y
                );
                self.bench_frames = 0;
                self.bench_gpu = 0.0;
                self.bench_cpu = 0.0;
            }
            busy = true;
        }
        busy
    }

    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    pub(crate) fn tick_for_tests(&mut self) {
        self.tick();
    }

    /// Records what an agent batch changed so it animates in, staggered.
    pub(crate) fn animate_changes(&mut self, before: &HashMap<String, Placement>, stagger: f32) {
        let now = Instant::now();
        let mut k = 0u32;
        for i in 0..self.layout.len() {
            let name = self.layout.meta.entities[i].name.clone();
            let p = self.layout.placements[i];
            let from = match before.get(&name) {
                None => None,
                Some(b) if (b.pos - p.pos).length() > 0.02 || (b.yaw - p.yaw).abs() > 0.01 => Some(*b),
                Some(_) => continue,
            };
            self.spawns.insert(name, Spawn { start: now + Duration::from_secs_f32(k as f32 * stagger), from });
            k += 1;
        }
    }

    /// After a build, ease the camera toward what changed, with a slight
    /// drift, unless the user is busy steering it.
    pub(crate) fn frame_changes(&mut self) {
        if self.last_view_input.elapsed() < Duration::from_secs(6) || self.selected.is_some() {
            return;
        }
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        let mut n = 0;
        for i in 0..self.layout.len() {
            if self.spawns.contains_key(&self.layout.meta.entities[i].name) {
                let (a, b) = self.layout.world_bounds(i);
                lo = lo.min(a);
                hi = hi.max(b);
                n += 1;
            }
        }
        if n == 0 {
            return;
        }
        let room = scene_meta::room();
        let mut to = self.default_camera();
        let center = (lo + hi) * 0.5;
        // Halfway between the room's centre and the changes: context stays in view.
        to.target = to.target.lerp(Vec3::new(center.x, center.y.min(room.y * 0.5), center.z), 0.55);
        to.yaw = self.cam.yaw + wrap_angle(to.yaw - self.cam.yaw) * 0.5 + 0.12;
        to.dist *= 0.86;
        self.animate_camera(to, 1.4);
    }

    /// Placements by entity name (taken before an agent batch).
    pub(crate) fn placements_by_name(&self) -> HashMap<String, Placement> {
        (0..self.layout.len()).map(|i| (self.layout.meta.entities[i].name.clone(), self.layout.placements[i])).collect()
    }

    /// Begins (or ends, letting the last sweep finish) the reading sweep.
    pub(crate) fn set_scanning(&mut self, on: bool) {
        let now = Instant::now();
        match (on, self.scan) {
            (true, _) => self.scan = Some((now, None)),
            (false, Some((start, None))) => {
                // Finish the current pass.
                let t = start.elapsed().as_secs_f32();
                let left = SCAN_SECS - t % SCAN_SECS;
                self.scan = Some((start, Some(now + Duration::from_secs_f32(left))));
            }
            _ => {}
        }
    }

    /// A soft band of light that sweeps left to right while the AI reads.
    fn scan_glow(&self, i: usize) -> f32 {
        let Some((start, _)) = self.scan else { return 0.0 };
        let room = scene_meta::room();
        let c = self.layout.center(i);
        let phase = (start.elapsed().as_secs_f32() % SCAN_SECS) / SCAN_SECS;
        let x = c.x / room.x.max(1.0) + c.z / room.z.max(1.0) * 0.25;
        let d = (x - (phase * 1.5 - 0.15)).abs();
        (1.0 - d / 0.14).max(0.0).powi(2) * 0.55
    }

    /// Model matrix and glow for an entity that may be animating in.
    fn spawn_frame(&self, i: usize) -> (Mat4, f32) {
        let p = self.layout.placements[i];
        let Some(s) = self.spawns.get(&self.layout.meta.entities[i].name) else { return (p.model(), 0.0) };
        let now = Instant::now();
        if now < s.start {
            return match s.from {
                Some(from) => (from.model(), 0.0),
                None => (p.model() * Mat4::from_scale(Vec3::splat(0.001)), 0.0),
            };
        }
        let t = s.start.elapsed().as_secs_f32() / SPAWN_SECS;
        let tail = ((SPAWN_SECS + GLOW_TAIL - s.start.elapsed().as_secs_f32()) / GLOW_TAIL).clamp(0.0, 1.0);
        if t >= 1.0 {
            return (p.model(), tail * if s.from.is_some() { 0.35 } else { 0.7 });
        }
        match s.from {
            None => {
                let k = ease_out_back(t).max(0.001);
                (p.model() * Mat4::from_scale(Vec3::splat(k)), 1.0)
            }
            Some(from) => {
                let e = ease_out_cubic(t);
                let q = Placement { pos: from.pos.lerp(p.pos, e), yaw: from.yaw + wrap_angle(p.yaw - from.yaw) * e };
                (q.model(), 0.5)
            }
        }
    }

    /// Every window in the room, as a patch of sky lighting it.
    fn window_lights(&self) -> Vec<gpu::WindowLight> {
        self.layout
            .meta
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == "window")
            .map(|(i, e)| {
                let model = self.layout.placements[i].model();
                // Inside the frame, matching the opening cut in the wall.
                let half = ((e.max - e.min) * 0.5 - Vec3::splat(0.08)).max(Vec3::splat(0.01));
                gpu::WindowLight {
                    center: model.transform_point3(Vec3::ZERO),
                    half_u: model.transform_vector3(Vec3::X * half.x),
                    half_v: model.transform_vector3(Vec3::Y * half.y),
                }
            })
            .collect()
    }

    pub(crate) fn frame_state(&self) -> FrameState {
        if let Some(hv) = &self.house_view {
            let lamps = self.house_lamps();
            let entities = (0..hv.layout.len())
                .map(|i| EntityFrame {
                    model: hv.layout.placements[i].model(),
                    glow: 0.0,
                    selected: false,
                    hover: false,
                    power: 1.0,
                    reveal: 1.0,
                    tint: if lamps > 0.0 && hv.layout.light(i).is_some() {
                        let [r, g, b] = crate::hero::LAMP;
                        [r, g, b, 2.4 + 4.0 * lamps]
                    } else {
                        [1.0, 0.85, 0.7, 0.02]
                    },
                })
                .collect();
            return FrameState {
                camera: self.cam,
                entities,
                lights: hv.lamps(lamps),
                windows: Vec::new(),
                boxes: hv.layout.ao_boxes(),
                selection: None,
                ring: None,
                ring_hot: false,
                hover: None,
                cutaway: self.cutaway,
                grid: false,
                exposure: EXPOSURE,
                time: 0.0,
                daylight: crate::daylight::for_mode(crate::daylight::Mode::parse(&self.cfg.daylight)),
            };
        }
        let entities = (0..self.layout.len())
            .map(|i| {
                let (power, reveal) = self.screen_power(i);
                let tint = match self.shown.get(&i) {
                    Some(sh) if sh.intensity > 0.004 => [sh.color.x, sh.color.y, sh.color.z, 2.4 + 4.0 * sh.intensity.clamp(0.0, 1.0)],
                    _ => [1.0, 0.85, 0.7, 0.02],
                };
                let (model, glow) = self.spawn_frame(i);
                let glow = glow.max(self.scan_glow(i));
                EntityFrame {
                    model,
                    glow,
                    selected: self.selected == Some(i),
                    hover: self.hover == Some(i) && self.selected != Some(i),
                    power,
                    reveal,
                    tint,
                }
            })
            .collect();
        let lights = self
            .light_devs
            .iter()
            .filter_map(|dev| {
                let (pos, axis) = self.layout.light(dev.entity)?;
                let shown = self.shown.get(&dev.entity).copied().unwrap_or(Shown { color: Vec3::splat(0.3), intensity: 0.0 });
                Some(FrameLight {
                    pos,
                    axis,
                    color: shown.color.to_array(),
                    on: shown.intensity > 0.004,
                    intensity: shown.intensity,
                    form: dev.form,
                })
            })
            .collect();
        let animating_selection = self.selected.is_some();
        FrameState {
            camera: self.cam,
            entities,
            lights,
            windows: self.window_lights(),
            boxes: self.layout.ao_boxes(),
            selection: self.selected.map(|i| self.layout.outline(i)),
            ring: self.selected.and_then(|i| self.layout.ring(i)),
            ring_hot: self.ring_hot || matches!(self.drag, Some(Drag::Rotate { .. })),
            hover: self.hover.filter(|h| Some(*h) != self.selected).map(|i| self.layout.outline(i)),
            cutaway: self.cutaway,
            grid: self.layout_mode,
            exposure: EXPOSURE,
            time: if animating_selection { self.started.elapsed().as_secs_f32() } else { 0.0 },
            daylight: crate::daylight::for_mode(crate::daylight::Mode::parse(&self.cfg.daylight)),
        }
    }

    // ---- sliders (shared by the panels) ------------------------------------------------

    pub fn slider(
        &self,
        id: &str,
        value: f32,
        fill: Hsla,
        gradient: Option<Vec<Hsla>>,
        set: impl Fn(&mut Self, f32, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key: SharedString = id.to_string().into();
        let label = match id.split('-').next().unwrap_or(id) {
            "master" => "All lights brightness",
            "bri" => "Brightness",
            "ct" => "Color temperature",
            "hue" => "Hue",
            "sat" => "Saturation",
            _ => id,
        };
        let setter: crate::kit_slider::Setter = Rc::new(set);
        let owner = cx.entity().downgrade();
        let slider = self
            .kit_sliders
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                cx.new(|cx| crate::kit_slider::KitSlider::new(label.to_string(), value, fill, gradient.clone(), setter.clone(), owner, cx))
            })
            .clone();
        slider.update(cx, |slider, cx| {
            let changed = slider.value != value || slider.fill != fill || slider.gradient != gradient;
            slider.sync_value(value.clamp(0.0, 1.0));
            slider.fill = fill;
            slider.gradient = gradient;
            slider.setter = setter;
            if changed {
                cx.notify();
            }
        });
        slider.into_any_element()
    }

    // ---- input mask (UI over the viewport must receive its clicks) ----------------------

    fn update_mask(&self, vp: Vec2, origin: Vec2) {
        if self.studio.onboarding() {
            // Onboarding sits over the whole 3D view: every click is UI.
            *self.mask.borrow_mut() = vec![[origin.x, origin.y, vp.x, vp.y]];
            return;
        }
        let mut rects = vec![
            // brand block
            [origin.x, origin.y, 300.0, 64.0],
            // top-right toolbar
            [origin.x + vp.x - 560.0, origin.y, 560.0, 64.0],
            // minimap card
            [origin.x + vp.x - 270.0, origin.y + vp.y - 200.0, 270.0, 200.0],
        ];
        if self.help_open {
            rects.push([origin.x + vp.x * 0.5 - 250.0, origin.y + vp.y * 0.5 - 340.0, 500.0, 680.0]);
        }
        rects.extend(self.house_label_rects());
        if self.toasts.iter().any(|t| t.undo.is_some()) {
            rects.push([origin.x + vp.x * 0.5 - 260.0, origin.y + vp.y - 170.0, 520.0, 120.0]);
        }
        if self.house_ui.sheet != crate::house_ui::Sheet::None || self.palette.is_some() || self.context_menu.is_some() {
            // An open sheet owns the view: a click outside closes it.
            rects = vec![[origin.x, origin.y, vp.x, vp.y]];
        }
        *self.mask.borrow_mut() = rects;
    }

    // ---- viewport + overlays ---------------------------------------------------------------

    fn scene_element(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let state = self.frame_state();
        let vp = self.viewport.clone();
        let canvas_el = canvas(
            move |bounds, window, _| {
                if let Some(viewport) = vp.borrow_mut().as_mut() {
                    viewport.present(bounds, window, &state);
                }
            },
            |_, _, _, _| {},
        )
        .size_full();

        let error = self.meta_error.clone().or_else(|| self.viewport.borrow().as_ref().and_then(|v| v.error().map(|s| s.to_string())));

        let mut root = div()
            .id("viewport")
            .relative()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .bg(rgb(BG))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                // Pictures dropped on the room hang on the wall under the cursor.
                let at = window.mouse_position();
                let at = Vec2::new(f32::from(at.x), f32::from(at.y));
                let (pics, rest): (Vec<_>, Vec<_>) = paths.paths().iter().cloned().partition(|p| crate::edit_ui::is_image(p));
                for p in pics.iter().take(6) {
                    this.place_picture(p, at, cx);
                }
                if !rest.is_empty() {
                    this.take_files(rest, cx);
                }
            }))
            .child(canvas_el);
        if let Some(error) = error {
            root = root.child(
                div().absolute().size_full().flex().items_center().justify_center().child(
                    card()
                        .max_w(px(520.0))
                        .child(div().text_size(px(T_LG)).text_color(rgb(TEXT)).child("3D view unavailable"))
                        .child(body(error))
                        .child(body("Reinstalling Twinhaus usually fixes this. Your lights and controls still work.")),
                ),
            );
        }
        if self.studio.onboarding() {
            return root.into_any_element();
        }
        let sheet = self.house_ui.sheet;
        let fade = self.room_fade(window);
        root.when_some(fade, |el, f| el.child(deferred(f).with_priority(16)))
            .child(deferred(self.top_bar(cx)).with_priority(20))
            .when(self.house_view.is_none(), |el| {
                el.child(deferred(self.minimap(cx)).with_priority(19)).child(deferred(self.hints()).with_priority(17))
            })
            .when_some(self.house_overlay(cx), |el, o| el.child(deferred(o).with_priority(19)))
            .child(deferred(self.toast_stack(cx)).with_priority(26))
            .when(self.help_open, |el| el.child(deferred(self.help_card(cx)).with_priority(22)))
            .when_some(self.status_pill(), |el, p| el.child(deferred(p).with_priority(18)))
            .when(sheet != crate::house_ui::Sheet::None, |el| el.child(deferred(self.kit_sheet(cx)).with_priority(24)))
            .into_any_element()
    }

    fn toolbar_button(&self, id: &'static str, text: &'static str, active: bool) -> gpui_kit::base::Button {
        ui::base_button(id)
            .accessibility_label(text)
            .selected(active)
            .aria_toggled(if active { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
            .line_height(gpui::relative(1.5))
            .hover(|s| s.bg(rgb(CARD_HI)))
            .active(|s| s.opacity(0.8))
            .flex()
            .items_center()
            .gap(px(7.0))
            .h(px(30.0))
            .px(px(11.0))
            .rounded(px(9.0))
            .when(active, |el| el.bg(rgb(ACCENT_SOFT)))
            .cursor_pointer()
            .child(div().text_size(px(T_SM)).text_color(if active { rgb(ACCENT_HI) } else { rgb(TEXT) }).child(text))
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let (status, color) = match &self.net {
            Net::Linked => (format!("Hue bridge · {} lights", self.light_names.len()), rgb(OK)),
            Net::Searching => ("Searching for bridge…".into(), rgb(WARN)),
            Net::Found(_) => ("Hue bridge found, not paired".into(), rgb(WARN)),
            Net::Pairing(_) => ("Press the link button".into(), rgb(WARN)),
            Net::NotFound => ("No Hue bridge".into(), rgb(DIM)),
            Net::Error(_) => ("Bridge error".into(), rgb(BAD)),
            Net::Idle => ("Offline".into(), rgb(DIM)),
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(64.0))
            .px(px(20.0))
            .flex()
            .items_center()
            .justify_between()
            // Keeps the names readable when a pale wall passes behind them.
            .bg(gpui::linear_gradient(
                180.0,
                gpui::linear_color_stop(hsla(0.07, 0.25, 0.035, 0.72), 0.0),
                gpui::linear_color_stop(hsla(0.07, 0.25, 0.035, 0.0), 1.0),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(ui::logo(26.0))
                    .child(div().font_family(ui::TITLE_FONT).text_size(px(23.0)).text_color(rgb(TEXT)).child("Twinhaus"))
                    .child(div().w(px(1.0)).h(px(26.0)).bg(rgb(LINE)).mx(px(2.0)))
                    .child(self.room_switcher(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    // No bridge is normal, not a problem to flag over the room.
                    .when(!matches!(self.net, Net::NotFound | Net::Idle), |el| el.child(pill(status, color.into())))
                    .child(self.toolbar_button("tb-house", "House", self.house_view.is_some()).on_click(cx.listener(|this, _, _, cx| {
                        crate::kit_gate::record_intent("app.rs:1");
                        this.toggle_house_view(cx)
                    })))
                    .child(self.toolbar_button("tb-layout", "Layout", self.layout_mode).on_click(cx.listener(|this, _, _, cx| {
                        crate::kit_gate::record_intent("app.rs:2");
                        {
                            this.layout_mode = !this.layout_mode;
                            cx.notify();
                        }
                    })))
                    .child(self.toolbar_button("tb-walls", if self.cutaway { "Show walls" } else { "Cutaway" }, !self.cutaway).on_click(
                        cx.listener(|this, _, _, cx| {
                            crate::kit_gate::record_intent("app.rs:1001");
                            this.cutaway = !this.cutaway;
                            cx.notify();
                        }),
                    ))
                    .child(self.toolbar_button("tb-history", "History", self.house_ui.sheet == crate::house_ui::Sheet::History).on_click(
                        cx.listener(|this, _, _, cx| {
                            crate::kit_gate::record_intent("app.rs:3");
                            this.open_sheet(crate::house_ui::Sheet::History, cx)
                        }),
                    ))
                    .child(self.toolbar_button("tb-reset", "Reset view", false).on_click(cx.listener(|this, _, _, cx| {
                        crate::kit_gate::record_intent("app.rs:4");
                        this.reset_view(cx)
                    })))
                    .child(self.toolbar_button("tb-help", "Keys", self.help_open).on_click(cx.listener(|this, _, _, cx| {
                        crate::kit_gate::record_intent("app.rs:5");
                        {
                            this.help_open = !this.help_open;
                            cx.notify();
                        }
                    }))),
            )
            .into_any_element()
    }

    fn hints(&self) -> AnyElement {
        let text: Vec<&str> = match (&self.drag, self.selected) {
            (Some(Drag::Move { .. }), _) => vec!["Release to place", "L snaps to the grid"],
            (Some(Drag::Rotate { .. }), _) => vec!["Move around the ring to turn", "L snaps to 15°"],
            (_, Some(_)) => {
                vec!["Drag to move", "Shift+drag to turn", "Right-click for more"]
            }
            _ => vec!["Drag to look around", "Scroll to zoom", "Click anything to edit it"],
        };
        div()
            .absolute()
            .left(px(20.0))
            .bottom(px(16.0))
            .flex()
            .gap(px(18.0))
            .children(text.into_iter().map(|t| div().text_size(px(T_SM)).text_color(rgb(MUTED)).child(t)))
            .into_any_element()
    }

    fn toast_stack(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .absolute()
            .bottom(px(54.0))
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
            .children(self.toasts.iter().map(|t| {
                let color = match t.kind {
                    ToastKind::Info => rgb(COOL),
                    ToastKind::Ok => rgb(OK),
                    ToastKind::Warn => rgb(WARN),
                };
                gpui_kit::base::Toast::new(SharedString::from(format!("toast-card-{}", t.id)))
                    .aria_label(t.text.clone())
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(14.0))
                    .py(px(8.0))
                    .rounded(px(10.0))
                    .bg(ui::glass(0.92))
                    .border_1()
                    .border_color(rgb(LINE))
                    .shadow(ui::soft_shadow())
                    .child(dot(color.into(), 7.0))
                    .child(div().text_size(px(T_SM)).text_color(rgb(TEXT)).child(t.text.clone()))
                    .when_some(t.undo, |el, rev| {
                        let id = t.id;
                        el.child(
                            ui::base_button(SharedString::from(format!("toast-undo-{id}")))
                                .accessibility_label("Undo change")
                                .ml(px(4.0))
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded(px(6.0))
                                .text_size(px(T_SM))
                                .text_color(rgb(ACCENT))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(ACCENT_SOFT)))
                                .child("Undo")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    crate::kit_gate::record_intent("app.rs:6");
                                    {
                                        this.focus_shell(window, cx);
                                        this.toasts.retain(|t| t.id != id);
                                        if this.restore_to(rev, "Undid a change", cx) {
                                            this.toast("Undone", ToastKind::Info, cx);
                                        }
                                    }
                                })),
                        )
                    })
                    .with_animation(
                        SharedString::from(format!("toast-{}", t.id)),
                        Animation::new(Duration::from_millis(220)).with_easing(gpui::ease_out_quint()),
                        |el, v| el.opacity(v).mt(px((1.0 - v) * 10.0)),
                    )
            }))
            .into_any_element()
    }

    fn kit_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        let surface = if self.house_ui.sheet == crate::house_ui::Sheet::Rooms { self.rooms_sheet(cx) } else { self.history_sheet(cx) };
        let viewport = self.viewport_size();
        gpui_kit::base::Sheet::new(cx)
            .focus_handle(self.sheet_focus.clone())
            .w(px(viewport.x))
            .h(px(viewport.y))
            .overlay(div().absolute().size_full())
            .surface(surface)
            .on_close(cx.listener(|this, _, _, cx| this.close_sheet(cx)))
            .into_any_element()
    }

    fn help_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows: [(&str, &str); 19] = [
            ("Ctrl+K", "go anywhere, or ask the AI"),
            ("Drag", "orbit · move objects"),
            ("Right-drag", "pan"),
            ("Shift+drag · ring", "rotate an object"),
            ("Double-click · F", "focus an object"),
            ("Q / E", "rotate 15°"),
            ("Arrows", "nudge (Shift = 0.5 ft)"),
            ("Del · right-click", "delete · more options"),
            ("Shift+Del", "reset the whole layout"),
            ("Ctrl+Z / Ctrl+Y", "undo / redo"),
            ("L", "layout mode: grid + snapping"),
            ("W", "walls / cutaway"),
            ("R", "reset view"),
            ("1–5 · [ ]", "scenes"),
            ("T", "TV power"),
            ("V", "the whole house"),
            ("H · Ctrl+PgUp/PgDn", "history · switch rooms"),
            ("Esc", "deselect · stop the AI"),
            ("?", "this card"),
        ];
        let content = div()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "tab" {
                    this.help_focus.focus(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                card()
                    .id("help")
                    .w(px(440.0))
                    .bg(ui::glass(0.96))
                    .shadow(ui::soft_shadow())
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(div().text_size(px(T_LG)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(TEXT)).child("Shortcuts"))
                            .child(button("help-close", "Close", Variant::Ghost).track_focus(&self.help_focus).on_click(cx.listener(
                                |this, _, _, cx| {
                                    crate::kit_gate::record_intent("app.rs:7");
                                    {
                                        this.help_open = false;
                                        cx.notify();
                                    }
                                },
                            ))),
                    )
                    .children(rows.iter().map(|(k, v)| {
                        div().flex().justify_between().child(kbd(*k)).child(div().text_size(px(T_SM)).text_color(rgb(MUTED)).child(*v))
                    }))
                    .with_animation("help-in", Animation::new(Duration::from_millis(180)).with_easing(gpui::ease_out_quint()), |el, v| {
                        el.opacity(v)
                    }),
            )
            .into_any_element();
        let viewport = self.viewport_size();
        gpui_kit::base::Dialog::new(cx)
            .layer(12, true)
            .w(px(viewport.x))
            .h(px(viewport.y))
            .close_on_backdrop_press(false)
            .on_close(cx.listener(|this, _, _, cx| {
                this.help_open = false;
                cx.notify();
            }))
            .popup(content)
            .into_any_element()
    }

    // ---- minimap -----------------------------------------------------------------------

    pub(crate) fn map_hit(&self, local: Vec2, w: f32, h: f32) -> Option<usize> {
        let s = ((w - 16.0) / scene_meta::room().x).min((h - 16.0) / scene_meta::room().z);
        let world = Vec2::new((local.x - 8.0) / s, (local.y - 8.0) / s);
        // Light dots first, then the smallest footprint under the cursor.
        for dev in &self.light_devs {
            if let Some((p, _)) = self.layout.light(dev.entity) {
                if Vec2::new(p.x, p.z).distance(world) * s < 8.0 {
                    return Some(dev.entity);
                }
            }
        }
        let mut best: Option<(usize, f32)> = None;
        for i in 0..self.layout.len() {
            let (lo, hi) = self.layout.world_bounds(i);
            if world.x >= lo.x && world.x <= hi.x && world.y >= lo.z && world.y <= hi.z {
                let area = (hi.x - lo.x) * (hi.z - lo.z);
                if best.is_none_or(|(_, a)| area < a) {
                    best = Some((i, area));
                }
            }
        }
        best.map(|(i, _)| i)
    }

    fn map_drag(&mut self, idx: usize, local: Vec2, w: f32, h: f32) {
        let s = ((w - 16.0) / scene_meta::room().x).min((h - 16.0) / scene_meta::room().z);
        let world = Vec2::new((local.x - 8.0) / s, (local.y - 8.0) / s);
        let p = self.layout.placements[idx];
        match self.layout.meta.entities[idx].mount {
            Mount::Floor | Mount::Ceiling => self.layout.drag_floor(idx, world.x, world.y, self.layout_mode),
            Mount::WallX => self.layout.drag_wall(idx, world.y, p.pos.y, self.layout_mode),
            Mount::WallZ => self.layout.drag_wall(idx, world.x, p.pos.y, self.layout_mode),
        }
    }

    fn minimap(&self, cx: &mut Context<Self>) -> AnyElement {
        let w = 236.0;
        let h = 156.0;
        let s = ((w - 16.0) / scene_meta::room().x).min((h - 16.0) / scene_meta::room().z);
        let mut map = div()
            .id("minimap")
            .relative()
            .w(px(w))
            .h(px(h))
            .rounded(px(12.0))
            .border_1()
            .border_color(rgb(LINE))
            .bg(ui::glass(0.88))
            .shadow(ui::soft_shadow())
            .overflow_hidden()
            .cursor_pointer();
        map = map.child(
            div()
                .absolute()
                .left(px(8.0))
                .top(px(8.0))
                .w(px(scene_meta::room().x * s))
                .h(px(scene_meta::room().z * s))
                .rounded(px(3.0))
                .bg(rgb(0x1c1814))
                .border_1()
                .border_color(rgb(0x3a332c)),
        );
        let mut order: Vec<usize> = (0..self.layout.len()).collect();
        let area = |i: usize| {
            let (lo, hi) = self.layout.world_bounds(i);
            (hi.x - lo.x) * (hi.z - lo.z)
        };
        order.sort_by(|a, b| area(*b).partial_cmp(&area(*a)).unwrap_or(std::cmp::Ordering::Equal));
        for i in order {
            if self.kind(i) == Kind::Light {
                continue;
            }
            let (lo, hi) = self.layout.world_bounds(i);
            let sel = self.selected == Some(i);
            let hov = self.hover == Some(i);
            let fill = match self.kind(i) {
                Kind::Furniture => hsla(0.07, 0.16, if self.name(i) == "rug" { 0.17 } else { 0.27 }, 1.0),
                _ => hsla(0.08, 0.10, 0.38, 1.0),
            };
            map = map.child(
                div()
                    .absolute()
                    .left(px(8.0 + lo.x * s))
                    .top(px(8.0 + lo.z * s))
                    .w(px(((hi.x - lo.x) * s).max(3.0)))
                    .h(px(((hi.z - lo.z) * s).max(3.0)))
                    .rounded(px(2.0))
                    .bg(fill)
                    .border_1()
                    .border_color(if sel {
                        rgb(ACCENT)
                    } else if hov {
                        rgb(COOL)
                    } else {
                        gpui::rgba(0x00000000)
                    }),
            );
        }
        for dev in &self.light_devs {
            if let Some((p, _)) = self.layout.light(dev.entity) {
                let c = self.device_color(dev.entity);
                let on = self.light_on(dev.entity);
                let sel = self.selected == Some(dev.entity);
                let size = if sel { 11.0 } else { 8.0 };
                map = map.child(
                    div()
                        .absolute()
                        .left(px(8.0 + p.x * s - size / 2.0))
                        .top(px(8.0 + p.z * s - size / 2.0))
                        .w(px(size))
                        .h(px(size))
                        .rounded_full()
                        .bg(if on { hsla(c.h, c.s.min(0.9), 0.62, 1.0) } else { hsla(0.0, 0.0, 0.35, 1.0) })
                        .border_1()
                        .border_color(if sel { rgb(0xffffff) } else { rgb(0x0c0b0a) })
                        .when(on, |el| el.shadow(ui::glow(hsla(c.h, c.s, 0.55, 0.7)))),
                );
            }
        }
        // Camera direction marker.
        let eye = self.cam.eye();
        let ex = (8.0 + eye.x.clamp(-1.0, scene_meta::room().x + 1.0) * s).clamp(4.0, w - 10.0);
        let ez = (8.0 + eye.z.clamp(-1.0, scene_meta::room().z + 1.0) * s).clamp(4.0, h - 10.0);
        map = map.child(div().absolute().left(px(ex)).top(px(ez)).w(px(6.0)).h(px(6.0)).rounded_full().bg(rgb(COOL)).opacity(0.7));

        let rect = self.map_rect.get();
        let local = move |pos: gpui::Point<gpui::Pixels>| Vec2::new(f32::from(pos.x) - rect[0], f32::from(pos.y) - rect[1]);
        let map = map
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    let p = local(ev.position);
                    match this.map_hit(p, w, h) {
                        Some(i) => {
                            this.select(Some(i), cx);
                            if ev.click_count >= 2 {
                                this.focus_on(i, cx);
                            } else {
                                this.minimap_drag = Some((i, this.layout.snapshot(), false));
                            }
                        }
                        None => {
                            // Click on the plan: look at that spot.
                            let world = Vec2::new((p.x - 8.0) / s, (p.y - 8.0) / s);
                            let mut to = this.cam;
                            to.target = Vec3::new(world.x.clamp(0.0, scene_meta::room().x), 2.0, world.y.clamp(0.0, scene_meta::room().z));
                            this.animate_camera(to, 0.45);
                        }
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                if let Some((i, before, _)) = this.minimap_drag.take() {
                    this.map_drag(i, local(ev.position), w, h);
                    this.minimap_drag = Some((i, before, true));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if let Some((_, before, true)) = this.minimap_drag.take() {
                        this.layout.commit(before);
                        this.persist_layout();
                    }
                    cx.notify();
                }),
            );

        div().absolute().right(px(18.0)).bottom(px(16.0)).flex().flex_col().items_end().gap(px(6.0)).child(map).into_any_element()
    }
}

fn plane_uv(mount: Mount, pivot: Vec3, hit: Vec3) -> (Vec2, Vec2) {
    match mount {
        Mount::Floor | Mount::Ceiling => (Vec2::new(pivot.x, pivot.z), Vec2::new(hit.x, hit.z)),
        Mount::WallX => (Vec2::new(pivot.z, pivot.y), Vec2::new(hit.z, hit.y)),
        Mount::WallZ => (Vec2::new(pivot.x, pivot.y), Vec2::new(hit.x, hit.y)),
    }
}

fn round2(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

/// One Hue-bindable light per light fixture entity.
pub fn light_devs_for(meta: &SceneMeta) -> Vec<LightDev> {
    meta.entities
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let form = e.form?;
            Some(LightDev {
                entity: i,
                hint: match form {
                    LightForm::Desk => "desk",
                    LightForm::Floor => "floor",
                    LightForm::Strip => "strip",
                    LightForm::Ceiling => "ceiling",
                    LightForm::Bias => "tv",
                },
                hue_id: e.hue.clone(),
                form,
            })
        })
        .collect()
}

fn empty_meta() -> scene_meta::SceneMeta {
    scene_meta::SceneMeta { entities: Vec::new() }
}

/// Colour of a black body at `kelvin`, as sRGB (Tanner Helland's fit).
pub fn kelvin_rgb(kelvin: f32) -> [f32; 3] {
    let t = (kelvin / 100.0).clamp(10.0, 400.0);
    let r = if t <= 66.0 { 255.0 } else { 329.698_73 * (t - 60.0).powf(-0.133_204_76) };
    let g = if t <= 66.0 { 99.470_8 * t.ln() - 161.119_57 } else { 288.122_16 * (t - 60.0).powf(-0.075_514_85) };
    let b = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.517_73 * (t - 10.0).ln() - 305.044_8
    };
    [r, g, b].map(|v| (v / 255.0).clamp(0.0, 1.0))
}

/// UI/3D colour for a white-spectrum mired value.
pub fn ct_color(mired: u16) -> Hsla {
    let [r, g, b] = kelvin_rgb(1_000_000.0 / mired.clamp(153, 500) as f32);
    let c: Hsla = gpui::Rgba { r, g, b, a: 1.0 }.into();
    // Keep whites bright but readable on the dark UI.
    hsla(c.h, c.s, c.l.clamp(0.62, 0.80), 1.0)
}

pub fn light_color(st: &hue::LightState) -> Hsla {
    if st.mode == "ct" {
        ct_color(st.ct)
    } else {
        hsla(st.hue as f32 / 65535.0, (st.sat as f32 / 254.0 * 0.92).min(0.95), 0.58, 1.0)
    }
}

pub(crate) fn shell_owns_keys(focus: &FocusHandle, window: &Window, _cx: &gpui::App) -> bool {
    focus.is_focused(window) && !window.default_prevented()
}

impl Render for Twinhaus {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Logical focus also changes in nonactivating replay windows, where GPUI
        // suppresses platform Blur notifications.
        self.commit_name_blur(window, cx);
        let size = window.viewport_size();
        self.win = Vec2::new(f32::from(size.width), f32::from(size.height));
        self.panel_w = if self.studio.onboarding() {
            0.0
        } else if self.studio.tab == crate::studio::Tab::Studio {
            (self.win.x * 0.30).clamp(380.0, 540.0)
        } else {
            (self.win.x * 0.24).clamp(330.0, 440.0)
        };
        let vp = Vec2::new(self.win.x - self.panel_w, self.win.y);
        self.map_rect.set([vp.x - 18.0 - 236.0, self.win.y - 16.0 - 156.0, 236.0, 156.0]);
        self.update_mask(vp, Vec2::ZERO);

        if self.tick()
            || self.motions.take_animating()
            || (self.active_scene.is_some() && self.scene_changed.elapsed() < Duration::from_millis(900))
        {
            window.request_animation_frame();
        }
        self.upload_pictures(cx);
        let sheet_open = self.house_ui.sheet != crate::house_ui::Sheet::None;
        if sheet_open != self.sheet_was_open {
            if sheet_open {
                self.sheet_restore = if self.house_ui.editing.is_some() { Some(self.focus.clone()) } else { window.focused(cx) };
                if self.house_ui.editing.is_none() {
                    self.sheet_focus.focus(window, cx);
                }
            } else if let Some(focus) = self.sheet_restore.take() {
                if window.focused(cx).is_none() || self.sheet_focus.contains_focused(window, cx) {
                    focus.focus(window, cx);
                }
            }
            self.sheet_was_open = sheet_open;
        }
        if self.help_open != self.help_was_open {
            if self.help_open {
                self.help_restore = window.focused(cx);
                self.help_focus.focus(window, cx);
            } else if let Some(focus) = self.help_restore.take() {
                if window.focused(cx).is_none() || self.help_focus.contains_focused(window, cx) {
                    focus.focus(window, cx);
                }
            }
            self.help_was_open = self.help_open;
        }
        // A screen replacement removes its focused control. Restore a live
        // dispatch owner before Tab is used on the new screen.
        if self.rendered_screen != self.studio.screen {
            self.rendered_screen = self.studio.screen;
            let composer_survives = matches!(self.studio.screen, crate::studio::Screen::Create | crate::studio::Screen::Done)
                && self.studio.composer.as_ref().is_some_and(|composer| composer.read(cx).focus_handle().is_focused(window));
            if !composer_survives {
                self.focus.focus(window, cx);
            }
        }
        // Keep keyboard shortcuts alive without stealing focus from the composer.
        if window.focused(cx).is_none() {
            self.focus.focus(window, cx);
        }

        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                if this.palette.is_some() {
                    this.close_palette(window, cx);
                } else if this.house_ui.editing.take().is_some() {
                    this.restore_name_focus(window, cx);
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    if let Some(slider) = &this.slider_drag {
                        let (x0, w) = slider.track.get();
                        let v = ((f32::from(ev.position.x) - x0) / w.max(1.0)).clamp(0.0, 1.0);
                        let set = slider.set.clone();
                        set(this, v, cx);
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    this.slider_drag = None;
                }),
            )
            .flex()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font_family(ui::SANS)
            .child(self.scene_element(window, cx))
            .when(!self.studio.onboarding(), |el| el.child(self.side_panel(cx)))
            .when(self.studio.onboarding(), |el| el.child(deferred(self.onboarding(cx)).with_priority(40)))
            .when_some(self.palette_view(cx), |el, p| el.child(deferred(p).with_priority(60)))
            .when_some(self.context_menu_view(cx), |el, m| el.child(deferred(m).with_priority(70)))
            .when_some(self.kit_gate.clone(), |el, gate| el.child(deferred(gate).with_priority(80)))
    }
}

/// Isolated, interactive local Home Assistant fixture.
pub(crate) fn manual_fixture() -> bool {
    std::env::var_os("TWINHAUS_MANUAL_FIXTURE").is_some_and(|value| value == "1")
}
