//! Home Assistant connection controls and saved credentials.

use crate::app::Twinhaus;
use crate::homeassistant::{self, Entity as HaEntity};
use crate::ui::*;
use futures::StreamExt;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, Context, Entity, Window};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::{Input, InputState};
use serde_json::{json, Value};

pub struct HaUi {
    pub(crate) address: Entity<InputState>,
    pub(crate) token: Entity<InputState>,
    pub status: String,
    pub entities: Vec<HaEntity>,
    stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub(crate) voice_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    voice_finish: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    voice_gate: Option<std::sync::Arc<crate::voice_worker::DispatchGate>>,
    pub(crate) voice_status: String,
    voice_transcript: String,
}

impl HaUi {
    pub fn new(window: &mut Window, cx: &mut Context<Twinhaus>) -> Self {
        let address = cx.new(|cx| InputState::new(window, cx).placeholder("Home Assistant address"));
        let token = cx.new(|cx| InputState::new(window, cx).placeholder("Long-lived access token").masked(true));
        Self {
            address,
            token,
            status: String::new(),
            entities: Vec::new(),
            stop: None,
            voice_stop: None,
            voice_finish: None,
            voice_gate: None,
            voice_status: "Muted".into(),
            voice_transcript: String::new(),
        }
    }
}

/// Things already in the room, as world boxes (min, max), for finding space.
pub type Obstacles = Vec<([f32; 3], [f32; 3])>;

fn hits(obstacles: &Obstacles, lo: [f32; 3], hi: [f32; 3]) -> bool {
    obstacles.iter().any(|(a, b)| (0..3).all(|k| lo[k] < b[k] && hi[k] > a[k]))
}

/// A free spot on the floor for a small device: near the walls first.
fn floor_spot(obstacles: &Obstacles, w: f32, d: f32) -> Option<[f32; 2]> {
    let mut cands = Vec::new();
    let mut x = 0.8;
    while x < w - 0.6 {
        cands.push([x, 0.8]);
        cands.push([x, d - 0.8]);
        x += 0.9;
    }
    let mut z = 1.7;
    while z < d - 1.5 {
        cands.push([0.8, z]);
        cands.push([w - 0.8, z]);
        z += 0.9;
    }
    cands.into_iter().find(|[x, z]| !hits(obstacles, [x - 0.45, 0.0, z - 0.45], [x + 0.45, 1.0, z + 0.45]))
}

/// A free spot on a wall at height `y`: (wall, along).
fn wall_spot(obstacles: &Obstacles, w: f32, d: f32, y: f32) -> Option<(&'static str, f32)> {
    for (wall, len) in [("left", d), ("back", w), ("right", d)] {
        let mut a = 1.0;
        while a < len - 0.8 {
            let (lo, hi) = match wall {
                "left" => ([0.0, y - 0.6, a - 0.5], [0.7, y + 0.6, a + 0.5]),
                "right" => ([w - 0.7, y - 0.6, a - 0.5], [w, y + 0.6, a + 0.5]),
                _ => ([a - 0.5, y - 0.6, 0.0], [a + 0.5, y + 0.6, 0.7]),
            };
            if !hits(obstacles, lo, hi) {
                return Some((wall, a));
            }
            a += 0.7;
        }
    }
    None
}

/// Where the import puts things, and what each becomes: an `add` op. Each
/// device takes a free spot (and blocks it for the next).
pub fn import_ops(entities: &[&HaEntity], room_w: f32, room_d: f32, taken: &dyn Fn(&str) -> bool, mut obstacles: Obstacles) -> Vec<Value> {
    let mut ops = Vec::new();
    for e in entities.iter().take(40) {
        let Some(kind) = e.kind() else { continue };
        let mut id: String =
            e.id.split('.').nth(1).unwrap_or("device").chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        while taken(&id) || ops.iter().any(|o: &Value| o["add"]["id"].as_str() == Some(&id)) {
            id.push('_');
        }
        let mut add = json!({"kind": kind, "id": id, "label": e.name(), "device": format!("ha:{}", e.id)});
        if kind == "lamp.table" {
            add["hue"] = json!(format!("ha:{}", e.id));
        }
        if matches!(kind, "thermostat" | "lock") {
            // On a free stretch of wall at switch height.
            let y = if kind == "lock" { 3.5 } else { 5.0 };
            let (wall, along) = wall_spot(&obstacles, room_w, room_d, y).unwrap_or(("left", room_d * 0.5));
            add["wall"] = json!(wall);
            add["at"] = json!([along, y]);
            let (lo, hi) = match wall {
                "left" => ([0.0, y - 0.6, along - 0.5], [0.7, y + 0.6, along + 0.5]),
                "right" => ([room_w - 0.7, y - 0.6, along - 0.5], [room_w, y + 0.6, along + 0.5]),
                _ => ([along - 0.5, y - 0.6, 0.0], [along + 0.5, y + 0.6, 0.7]),
            };
            obstacles.push((lo, hi));
        } else {
            let [x, z] = floor_spot(&obstacles, room_w, room_d).unwrap_or([room_w * 0.5, room_d * 0.5]);
            add["at"] = json!([x, z]);
            obstacles.push(([x - 0.45, 0.0, z - 0.45], [x + 0.45, 1.0, z + 0.45]));
        }
        ops.push(json!({ "add": add }));
    }
    ops
}

impl Twinhaus {
    pub(crate) fn start_ha(&mut self, cx: &mut Context<Self>) {
        if crate::e2e::running() || std::env::var_os("TWINHAUS_SHOW").is_some_and(|value| !value.is_empty()) {
            return;
        }
        self.start_ha_live(cx);
    }

    fn start_ha_live(&mut self, cx: &mut Context<Self>) {
        use std::sync::atomic::Ordering;
        if let Some(stop) = self.ha.stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        let Some(base) = self.cfg.ha_url.clone() else { return };
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.ha.stop = Some(stop.clone());
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        homeassistant::run_live(base, tx, stop.clone());
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                if this
                    .update(cx, |this, cx| {
                        match event {
                            homeassistant::Event::Snapshot(entities) => {
                                this.ha.status = format!("Connected: {} devices", entities.len());
                                this.ha.entities = entities;
                                this.sync_ha_lights();
                            }
                            homeassistant::Event::Changed(entity) => {
                                if let Some(old) = this.ha.entities.iter_mut().find(|old| old.id == entity.id) {
                                    *old = entity;
                                } else {
                                    this.ha.entities.push(entity);
                                }
                                this.sync_ha_lights();
                            }
                            homeassistant::Event::Disconnected => this.ha.status = "Reconnecting".into(),
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
            stop.store(true, Ordering::Relaxed);
        })
        .detach();
    }

    fn sync_ha_lights(&mut self) {
        self.lights.retain(|id, _| !id.starts_with("ha:"));
        self.light_names.retain(|id, _| !id.starts_with("ha:"));
        for entity in &self.ha.entities {
            if let Some(state) = entity.light_state() {
                let key = format!("ha:{}", entity.id);
                self.lights.insert(key.clone(), state);
                self.light_names.insert(key, entity.name());
            }
        }
    }

    pub(crate) fn ha_op(&mut self, value: &Value, cx: &mut Context<Self>) -> crate::home::OpOutcome {
        let fail = |text: &str| crate::home::OpOutcome { ok: false, text: text.into() };
        let Some(target) = value["id"].as_str() else { return fail("Home Assistant needs a device id") };
        let id = self
            .home
            .item(target)
            .and_then(|item| item.device.as_deref())
            .and_then(|device| device.strip_prefix("ha:"))
            .unwrap_or(target)
            .to_string();
        if !self.ha.entities.iter().any(|entity| entity.id == id) {
            return fail("Home Assistant device not found");
        }
        let domain = id.split('.').next().unwrap_or("").to_string();
        let service = value["service"].as_str().unwrap_or("toggle").to_string();
        if let Err(text) = homeassistant::agent_may(&domain, &service) {
            return crate::home::OpOutcome { ok: false, text };
        }
        let Some(base) = self.cfg.ha_url.clone() else { return fail("Home Assistant is not connected") };
        let mut data = value.get("data").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
        if let Some(object) = data.as_object_mut() {
            for key in ["entity_id", "device_id", "area_id", "floor_id", "label_id", "target"] {
                object.remove(key);
            }
        }
        data["entity_id"] = json!(id);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let token = homeassistant::access_token()?;
                    homeassistant::call_service(&base, &token, &domain, &service, &data)
                })
                .await;
            if result.is_err() {
                let _ = this.update(cx, |this, cx| {
                    this.toast("Home Assistant didn't do that. Check it's still running.", crate::app::ToastKind::Warn, cx)
                });
            }
        })
        .detach();
        crate::home::OpOutcome { ok: true, text: "Home Assistant action queued".into() }
    }

    fn start_voice(&mut self, cx: &mut Context<Self>) {
        self.start_voice_mode(false, cx);
    }

    fn start_dictation(&mut self, cx: &mut Context<Self>) {
        use std::sync::atomic::Ordering;
        if let Some(finish) = &self.ha.voice_finish {
            finish.store(true, Ordering::SeqCst);
            self.ha.voice_status = "Finishing".into();
            cx.notify();
            return;
        }
        if let Some(gate) = self.ha.voice_gate.take() {
            gate.cancel();
        }
        if let Some(stop) = self.ha.voice_stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        self.start_voice_mode(true, cx);
    }

    fn start_voice_mode(&mut self, direct: bool, cx: &mut Context<Self>) {
        use std::sync::atomic::Ordering;
        if let Some(stop) = self.ha.voice_stop.take() {
            if let Some(gate) = self.ha.voice_gate.take() {
                gate.cancel();
            }
            stop.store(true, Ordering::SeqCst);
            self.ha.voice_status = "Muted".into();
            self.ha.voice_finish = None;
            self.ha.voice_transcript.clear();
            cx.notify();
            return;
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.ha.voice_stop = Some(stop.clone());
        let gate = std::sync::Arc::new(crate::voice_worker::DispatchGate::default());
        self.ha.voice_gate = Some(gate.clone());
        let finish = direct.then(|| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        self.ha.voice_finish = finish.clone();
        if crate::e2e::running() {
            self.ha.voice_status =
                if direct { "Listening for your command".into() } else { format!("Listening for {}", self.cfg.voice.wake_phrase()) };
            cx.notify();
            return;
        }
        self.ha.voice_status = "Starting".into();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        if let Some(finish) = finish {
            crate::voice_worker::start_dictation(self.cfg.voice.clone(), stop.clone(), finish, tx);
        } else {
            crate::voice_worker::start(self.cfg.voice.clone(), stop.clone(), tx);
        }
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if this
                    .update(cx, |this, cx| {
                        if !this.ha.voice_stop.as_ref().is_some_and(|current| std::sync::Arc::ptr_eq(current, &stop))
                            || stop.load(Ordering::SeqCst)
                        {
                            return;
                        }
                        match event {
                            crate::voice_worker::Event::Listening => {
                                this.ha.voice_status = if direct {
                                    "Listening for your command".into()
                                } else {
                                    format!("Listening for {}", this.cfg.voice.wake_phrase())
                                }
                            }
                            crate::voice_worker::Event::Awake => {
                                this.ha.voice_status = if direct { "Transcribing" } else { "Listening for your request" }.into()
                            }
                            crate::voice_worker::Event::Error(error) => {
                                this.ha.voice_status = error;
                                this.ha.voice_stop = None;
                                this.ha.voice_finish = None;
                                if let Some(gate) = this.ha.voice_gate.take() {
                                    gate.cancel();
                                }
                                stop.store(true, Ordering::SeqCst);
                            }
                            crate::voice_worker::Event::Transcript { text, asr_ms, wake_at } => {
                                this.ha.voice_transcript = text.clone();
                                let mut targets = Vec::new();
                                for room in this.house.rooms.iter().enumerate() {
                                    let room = if room.0 == this.house.active { &this.home } else { room.1 };
                                    for item in &room.items {
                                        if let Some(id) = item.device.as_deref().and_then(|id| id.strip_prefix("ha:")) {
                                            if let Some(entity) = this.ha.entities.iter().find(|entity| entity.id == id) {
                                                targets.push(crate::voice::Target {
                                                    entity_id: id.into(),
                                                    name: entity.name(),
                                                    room: room.name.clone(),
                                                });
                                            }
                                        }
                                    }
                                }
                                for (id, room) in &this.cfg.voice.room_entities {
                                    if !targets.iter().any(|target| &target.entity_id == id) {
                                        if let Some(entity) = this.ha.entities.iter().find(|entity| &entity.id == id) {
                                            targets.push(crate::voice::Target {
                                                entity_id: id.clone(),
                                                name: entity.name(),
                                                room: room.clone(),
                                            });
                                        }
                                    }
                                }
                                match crate::voice::parse(&text, &targets, this.cfg.voice.room.as_deref()) {
                                    Ok(action) => {
                                        if let Some(base) = this.cfg.ha_url.clone() {
                                            let description = format!("{} {}", action.domain, action.service);
                                            this.ha.voice_status = format!("Sending {description}");
                                            let running = stop.clone();
                                            let generation = stop.clone();
                                            let action_gate = gate.clone();
                                            cx.spawn(async move |this, cx| {
                                                let result = cx
                                                    .background_executor()
                                                    .spawn(async move {
                                                        if running.load(Ordering::SeqCst) {
                                                            anyhow::bail!("Muted");
                                                        }
                                                        let token = homeassistant::access_token()?;
                                                        let _permit = action_gate.commit().ok_or_else(|| anyhow::anyhow!("Muted"))?;
                                                        homeassistant::call_service(
                                                            &base,
                                                            &token,
                                                            &action.domain,
                                                            &action.service,
                                                            &action.data,
                                                        )
                                                    })
                                                    .await;
                                                let _ = this.update(cx, |this, cx| {
                                                    if this
                                                        .ha
                                                        .voice_stop
                                                        .as_ref()
                                                        .is_some_and(|current| std::sync::Arc::ptr_eq(current, &generation))
                                                        && !generation.load(Ordering::SeqCst)
                                                    {
                                                        if result.is_ok() && crate::app::manual_fixture() {
                                                            let response_ms = wake_at.elapsed().as_millis();
                                                            let timing =
                                                                if direct { "finish_to_response_ms" } else { "wake_to_response_ms" };
                                                            let metrics = json!({"speech_ms": asr_ms, (timing): response_ms});
                                                            let _ = std::fs::write(
                                                                crate::app::data_dir().join("voice-metrics.json"),
                                                                metrics.to_string(),
                                                            );
                                                        }
                                                        this.ha.voice_status = if result.is_ok() {
                                                            let timing = if direct { "finish to action" } else { "wake to action" };
                                                            format!(
                                                                "Sent {description} (speech {asr_ms} ms, {timing} {} ms)",
                                                                wake_at.elapsed().as_millis()
                                                            )
                                                        } else {
                                                            "Action failed".into()
                                                        };
                                                        if direct {
                                                            this.ha.voice_stop = None;
                                                            this.ha.voice_finish = None;
                                                            if let Some(gate) = this.ha.voice_gate.take() {
                                                                gate.cancel();
                                                            }
                                                        }
                                                        cx.notify();
                                                    }
                                                });
                                            })
                                            .detach();
                                        } else {
                                            this.ha.voice_status = "Connect Home Assistant first".into();
                                            if direct {
                                                this.ha.voice_stop = None;
                                                this.ha.voice_finish = None;
                                            }
                                        }
                                    }
                                    Err(message) => {
                                        this.ha.voice_status = message.into();
                                        if direct {
                                            this.ha.voice_stop = None;
                                            this.ha.voice_finish = None;
                                        }
                                    }
                                }
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
            if !direct {
                stop.store(true, Ordering::SeqCst);
            }
        })
        .detach();
        cx.notify();
    }

    /// Voice needs speech models the user installs, so its controls stay out of
    /// the panel until those are set up (see docs/hey-twin.md).
    pub(crate) fn voice_available(&self) -> bool {
        !self.cfg.voice.asr_encoder.is_empty() || crate::e2e::running() || crate::app::manual_fixture()
    }

    pub(crate) fn voice_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let active = self.ha.voice_stop.is_some();
        let mic_state = if !active {
            "Microphone muted"
        } else if self.ha.voice_status == "Starting" {
            "Preparing microphone"
        } else if self.ha.voice_finish.is_some() && (self.ha.voice_status == "Transcribing" || self.ha.voice_status.starts_with("Sending"))
        {
            "Microphone off"
        } else {
            "Microphone on"
        };
        let microphone = self.cfg.voice.microphone.clone().unwrap_or_else(|| "Default microphone".into());
        let room = self.cfg.voice.room.clone().unwrap_or_else(|| "Choose microphone room".into());
        section(self.cfg.voice.wake_phrase().to_uppercase())
            .child(div().id("voice-mic-state").aria_label(mic_state).test_support().text_size(px(T_SM)).child(mic_state))
            .child(div().text_size(px(T_SM)).child(self.ha.voice_status.clone()))
            .child(div().text_size(px(T_SM)).child(self.ha.voice_transcript.clone()))
            .child(button("voice-mic", microphone, Variant::Secondary).disabled(active).on_click(cx.listener(|this, _, _, cx| {
                let devices = crate::voice_worker::microphones();
                this.cfg.voice.microphone =
                    match this.cfg.voice.microphone.as_ref().and_then(|name| devices.iter().position(|device| device == name)) {
                        None => devices.first().cloned(),
                        Some(index) => devices.get(index + 1).cloned(),
                    };
                this.cfg.save();
                cx.notify();
            })))
            .child(button("voice-room", room, Variant::Secondary).disabled(active).on_click(cx.listener(|this, _, _, cx| {
                let rooms: Vec<String> = this.house.rooms.iter().map(|room| room.name.clone()).collect();
                this.cfg.voice.room = match this.cfg.voice.room.as_ref().and_then(|name| rooms.iter().position(|room| room == name)) {
                    None => rooms.first().cloned(),
                    Some(index) => rooms.get(index + 1).cloned(),
                };
                this.cfg.save();
                cx.notify();
            })))
            .child(
                button(
                    "voice-direct",
                    if self.ha.voice_finish.is_some() { "Finish command" } else { "Speak a command" },
                    Variant::Secondary,
                )
                .disabled(
                    self.ha
                        .voice_finish
                        .as_ref()
                        .is_some_and(|finish| self.ha.voice_status == "Starting" || finish.load(std::sync::atomic::Ordering::SeqCst)),
                )
                .on_click(cx.listener(|this, _, _, cx| this.start_dictation(cx))),
            )
            .child(
                button(
                    "voice-toggle",
                    if active { "Mute".to_string() } else { format!("Enable {}", self.cfg.voice.wake_phrase()) },
                    Variant::Secondary,
                )
                .on_click(cx.listener(|this, _, _, cx| this.start_voice(cx))),
            )
            .into_any_element()
    }

    pub(crate) fn ha_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let detail = if self.ha.status.is_empty() {
            "Bring in the lights and sensors you already have.".to_string()
        } else {
            self.ha.status.clone()
        };
        let fixture_brightness = crate::app::manual_fixture().then(|| {
            self.ha
                .entities
                .iter()
                .find(|entity| entity.id == "light.office")
                .and_then(|entity| entity.attrs["brightness"].as_f64())
                .map(|value| format!("Fixture light brightness: {}%", (value * 100.0 / 255.0).round() as u32))
                .unwrap_or_else(|| "Fixture light connecting".into())
        });
        section("HOME ASSISTANT")
            .child(div().text_size(px(T_SM)).child(detail))
            .children(fixture_brightness.map(|value| div().text_size(px(T_SM)).child(value)))
            .child(div().id("ha-address-field").test_support().child(Input::new(&self.ha.address).aria_label("Home Assistant address")))
            .when(!self.ha.entities.is_empty(), |el| {
                el.child(button("ha-import", "Add devices to room", Variant::Primary).on_click(cx.listener(|this, _, _, cx| {
                    let existing: Vec<String> = this.home.items.iter().filter_map(|item| item.device.clone()).collect();
                    let candidates: Vec<&HaEntity> =
                        this.ha.entities.iter().filter(|entity| !existing.contains(&format!("ha:{}", entity.id))).collect();
                    let obstacles = this
                        .home
                        .items
                        .iter()
                        .map(|item| {
                            let size = item.size.or_else(|| crate::prefabs::info(&item.kind).map(|info| info.size)).unwrap_or([1.0; 3]);
                            (
                                [item.pos[0] - size[0] * 0.5, item.pos[1], item.pos[2] - size[2] * 0.5],
                                [item.pos[0] + size[0] * 0.5, item.pos[1] + size[1], item.pos[2] + size[2] * 0.5],
                            )
                        })
                        .collect();
                    let ops = import_ops(&candidates, this.home.room.w, this.home.room.d, &|id| this.home.item(id).is_some(), obstacles);
                    if !ops.is_empty() {
                        this.user_ops(json!(ops), "Added Home Assistant devices", cx);
                    }
                })))
            })
            .child(button("ha-oauth", "Sign in with Home Assistant", Variant::Secondary).on_click(cx.listener(|this, _, _, cx| {
                let address = this.ha.address.read(cx).value().to_string();
                let Ok(base) = homeassistant::normalize_address(&address) else {
                    this.ha.status = "Enter a valid address".into();
                    cx.notify();
                    return;
                };
                this.ha.status = "Complete sign-in in your browser".into();
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let address = base.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let token = homeassistant::sign_in(&address)?;
                            let entities = homeassistant::states(&address, &token.access)?;
                            homeassistant::save_token(&token)?;
                            Ok::<_, anyhow::Error>(entities)
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        match result {
                            Ok(entities) => {
                                this.cfg.ha_url = Some(base);
                                this.cfg.save();
                                this.ha.status = format!("Connected: {} devices", entities.len());
                                this.ha.entities = entities;
                                this.start_ha_live(cx);
                            }
                            Err(_) => this.ha.status = "Could not complete sign-in".into(),
                        }
                        cx.notify();
                    });
                })
                .detach();
            })))
            .child(body("Or paste a long-lived access token:"))
            .child(div().id("ha-token-field").test_support().child(Input::new(&self.ha.token).aria_label("Home Assistant access token")))
            .child(button("ha-connect", "Connect with token", Variant::Secondary).on_click(cx.listener(|this, _, window, cx| {
                let address = this.ha.address.read(cx).value().to_string();
                let token = this.ha.token.read(cx).value().to_string();
                this.ha.token.update(cx, |input, cx| input.set_value("", window, cx));
                let base = match homeassistant::normalize_address(&address) {
                    Ok(base)
                        if !(crate::e2e::running() || std::env::var_os("TWINHAUS_SHOW").is_some_and(|value| !value.is_empty()))
                            || base.starts_with("http://127.0.0.1:") =>
                    {
                        base
                    }
                    _ => {
                        this.ha.status = "Enter a valid address".into();
                        cx.notify();
                        return;
                    }
                };
                if token.is_empty() {
                    this.ha.status = "Enter an access token".into();
                    cx.notify();
                    return;
                }
                this.ha.status = "Connecting".into();
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let base_copy = base.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let entities = homeassistant::states(&base_copy, &token)?;
                            homeassistant::save_token(&homeassistant::Token { access: token, ..Default::default() })?;
                            Ok::<_, anyhow::Error>(entities)
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        match result {
                            Ok(entities) => {
                                this.cfg.ha_url = Some(base);
                                this.cfg.save();
                                this.ha.status = format!("Connected: {} devices", entities.len());
                                this.ha.entities = entities;
                                this.start_ha_live(cx);
                            }
                            Err(_) => this.ha.status = "Could not connect. Check the address and token".into(),
                        }
                        cx.notify();
                    });
                })
                .detach();
            })))
            .into_any_element()
    }
}
