//! The live side of the twin in the app: mirrored screens, the real monitor
//! layout, the TV over adb (live view, remote, apps) and PC stats.

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{div, hsla, px, rgb, AnimationExt as _, AnyElement, Context, SharedString};

use crate::app::{Kind, ToastKind, Twinhaus};
use crate::live::{self, TvConn};
use crate::tv::{AdbState, Tv, TvKey};
use crate::ui::*;

/// Test runs never touch the user's TV or capture their screens unless asked.
fn harness() -> bool {
    ["TWINHAUS_SELFTEST", "TWINHAUS_SHOW"].iter().any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

fn flag(k: &str) -> bool {
    std::env::var_os(k).is_some_and(|v| !v.is_empty() && v != "0")
}

pub fn adb_allowed() -> bool {
    !crate::app::manual_fixture() && (!harness() || flag("TWINHAUS_ALLOW_ADB"))
}

fn capture_allowed() -> bool {
    !crate::app::manual_fixture() && (!harness() || flag("TWINHAUS_ALLOW_CAPTURE"))
}

static FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Twinhaus {
    /// Reads the monitors and starts mirroring; runs the polling loop.
    pub fn start_live(&mut self, cx: &mut Context<Self>) {
        if self.cfg.mirror_screens && capture_allowed() {
            self.live.start_mirroring();
        }
        cx.spawn(async move |this, cx| {
            let mut last_sys = Instant::now() - Duration::from_secs(5);
            let mut last_sun = Instant::now();
            let mut last_mon = Instant::now();
            loop {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                let alive = this
                    .update(cx, |app, cx| {
                        let frames = app.live.take_frames();
                        let mut changed = !frames.is_empty();
                        if changed && !FIRST.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            let keys: Vec<&str> = frames.iter().map(|f| f.0.as_str()).collect();
                            log::info!("live: first frames for {}", keys.join(", "));
                        }
                        if changed {
                            if let Some(v) = app.viewport.borrow_mut().as_mut() {
                                for (key, w, h, rgba) in frames {
                                    v.set_live_frame(&key, w, h, rgba);
                                }
                            }
                        }
                        if last_sys.elapsed() >= Duration::from_secs(1) {
                            last_sys = Instant::now();
                            app.live.sample_system();
                            changed |= app.selected.is_some_and(|i| app.kind(i) == Kind::Pc);
                        }
                        // Live daylight creeps along with the clock.
                        if last_sun.elapsed() >= Duration::from_secs(30) {
                            last_sun = Instant::now();
                            changed |= app.cfg.daylight == "live";
                        }
                        // Hot-plug: a monitor added, removed or rearranged.
                        if last_mon.elapsed() >= Duration::from_secs(5) {
                            last_mon = Instant::now();
                            let now = crate::displays::monitors();
                            if now != app.live.monitors {
                                app.live.refresh_monitors();
                                if app.home.items.iter().any(|i| i.kind == "monitors.live") {
                                    app.rebuild_home();
                                }
                                changed = true;
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// One time per home: swap the sample's three generic monitors for the
    /// user's real ones.  Undoable from History like any other change.
    pub fn match_monitors(&mut self, cx: &mut Context<Self>) {
        if self.cfg.matched_monitors || self.live.monitors.is_empty() || self.home.template.is_none() {
            return;
        }
        if self.home.hidden.contains("monitors") || self.home.items.iter().any(|i| i.kind == "monitors.live") {
            return;
        }
        let Some(t) = self.template.index("monitors") else { return };
        let pivot = self.template.entities[t].pivot;
        let surface = self.template.entities[t].min.y.max(0.0) + 0.18;
        let ops = serde_json::json!([
            {"remove": "monitors"},
            {"add": {"kind": "monitors.live", "id": "screens", "label": "Your monitors", "at": [pivot.x, pivot.z + 0.15], "y": surface.max(pivot.y)}}
        ]);
        let template = self.template.clone();
        let (out, _) = crate::home::apply(&mut self.home, ops.as_array().unwrap(), &template);
        if out.iter().all(|o| o.ok) {
            self.rebuild_home();
            let n = self.live.monitors.len();
            self.record(format!("Matched your {n} {}", if n == 1 { "monitor" } else { "monitors" }), "you");
        }
        self.cfg.matched_monitors = true;
        self.cfg.save();
        cx.notify();
    }

    pub fn set_mirroring(&mut self, on: bool, cx: &mut Context<Self>) {
        self.cfg.mirror_screens = on;
        self.cfg.save();
        if on && capture_allowed() {
            self.live.start_mirroring();
        } else {
            self.live.stop_mirroring();
            if let Some(v) = self.viewport.borrow_mut().as_mut() {
                for i in 0..self.live.monitors.len() {
                    v.drop_live(&format!("display:{i}"));
                }
            }
        }
        cx.notify();
    }

    // ---- the TV -------------------------------------------------------------------

    /// The TV's address: the one the network scan found, else config.
    pub fn tv_ip(&self) -> Option<String> {
        if let Some(ip) = self.cfg.tv_ip.clone() {
            return Some(ip);
        }
        self.studio
            .devices
            .iter()
            .find(|d| d.kind == crate::scan::DeviceKind::Tv && d.ip.as_deref().is_some_and(|ip| ip.contains('.')))
            .and_then(|d| d.ip.clone())
    }

    /// The scanned TV's name and model, if the scan found one.
    pub fn tv_found_name(&self) -> Option<String> {
        self.studio
            .devices
            .iter()
            .find(|d| d.kind == crate::scan::DeviceKind::Tv)
            .map(|d| d.model.clone().filter(|m| !m.is_empty()).map(|m| format!("{} ({m})", d.name)).unwrap_or_else(|| d.name.clone()))
    }

    pub fn tv_name(&self) -> String {
        self.tv_found_name().unwrap_or_else(|| "Your TV".into())
    }

    /// One `adb connect` attempt, off the UI thread.
    pub fn connect_tv(&mut self, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("tv:connect") {
            return;
        }
        if self.live.tv.conn == TvConn::Connecting || !adb_allowed() {
            return;
        }
        let Some(ip) = self.tv_ip() else {
            self.live.tv.conn = TvConn::Failed(AdbState::Disconnected);
            self.live.tv.detail = "No TV address yet. The network scan hasn't found one.".into();
            cx.notify();
            return;
        };
        self.live.tv.ip = Some(ip.clone());
        self.live.tv.conn = TvConn::Connecting;
        cx.notify();
        let task = cx.background_executor().spawn(async move { Tv::connect_verbose(&ip) });
        cx.spawn(async move |this, cx| {
            let (state, tv, msg) = task.await;
            let _ = this.update(cx, |app, cx| {
                log::info!("tv adb: {state:?} ({msg})");
                app.live.tv.detail = msg;
                app.live.tv.tv = tv;
                app.on_tv_state(state, cx);
            });
        })
        .detach();
    }

    /// Re-reads the adb state without reconnecting (after "Allow" on the TV).
    pub fn recheck_tv(&mut self, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("tv:recheck") {
            return;
        }
        let Some(tv) = self.live.tv.tv.clone() else {
            self.connect_tv(cx);
            return;
        };
        self.live.tv.conn = TvConn::Connecting;
        cx.notify();
        let task = cx.background_executor().spawn(async move { tv.state() });
        cx.spawn(async move |this, cx| {
            let state = task.await;
            let _ = this.update(cx, |app, cx| app.on_tv_state(state, cx));
        })
        .detach();
    }

    fn on_tv_state(&mut self, state: AdbState, cx: &mut Context<Self>) {
        if state != AdbState::Connected {
            self.live.tv.conn = TvConn::Failed(state);
            self.live.stop_tv_live();
            cx.notify();
            return;
        }
        self.live.tv.conn = TvConn::Connected;
        self.live.start_tv_live();
        self.toast(format!("Connected to {}", self.tv_name()), ToastKind::Ok, cx);
        // Model, Android version, what's on, and the app list.
        if let Some(tv) = self.live.tv.tv.clone() {
            let task = cx.background_executor().spawn(async move { (tv.info(), tv.apps()) });
            cx.spawn(async move |this, cx| {
                let (info, apps) = task.await;
                let _ = this.update(cx, |app, cx| {
                    app.live.tv.info = Some(info);
                    app.live.tv.apps = apps;
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub fn disconnect_tv(&mut self, cx: &mut Context<Self>) {
        self.live.stop_tv_live();
        self.live.tv.conn = TvConn::Idle;
        if let Some(v) = self.viewport.borrow_mut().as_mut() {
            v.drop_live("tv");
        }
        cx.notify();
    }

    pub fn tv_key(&mut self, key: TvKey, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect(&format!("tv:key:{key:?}")) {
            return;
        }
        let Some(tv) = self.live.tv.tv.clone().filter(|_| self.live.tv.conn == TvConn::Connected) else { return };
        let task = cx.background_executor().spawn(async move { tv.key(key) });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                let _ = this.update(cx, |app, cx| app.toast(format!("The TV ignored that: {e}"), ToastKind::Warn, cx));
            }
        })
        .detach();
    }

    pub fn tv_launch(&mut self, package: String, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect(&format!("tv:app:{package}")) {
            return;
        }
        let Some(tv) = self.live.tv.tv.clone().filter(|_| self.live.tv.conn == TvConn::Connected) else { return };
        let task = cx.background_executor().spawn(async move { tv.launch(&package) });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                let _ = this.update(cx, |app, cx| app.toast(format!("Couldn't open that app: {e}"), ToastKind::Warn, cx));
            }
        })
        .detach();
    }

    /// Remotif's page, from `"remotif_url"` in config.json.
    fn open_remotif(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = self.cfg.remotif_url.clone() {
            if !crate::kit_gate::intercept_effect(&format!("url:{url}")) {
                cx.open_url(&url);
            }
        }
    }

    // ---- panels -------------------------------------------------------------------

    /// The live connection card at the top of the TV panel.
    pub fn tv_live_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let name = self.tv_found_name().unwrap_or_else(|| "your TV".into());
        let ip = self.live.tv.ip.clone().or_else(|| self.tv_ip());
        let conn = self.live.tv.conn;
        let pitch = matches!(conn, TvConn::Failed(AdbState::Refused | AdbState::NoAdb | AdbState::Disconnected));
        let (title, text): (String, String) = match conn {
            TvConn::Idle => (format!("Connect to {name}"), "See what's on the TV right here and use Twinhaus as its remote. This needs network debugging turned on in the TV's developer options.".into()),
            TvConn::Connecting => ("Connecting".into(), format!("Reaching the TV at {}.", ip.clone().unwrap_or_default())),
            TvConn::Connected => (self.tv_name(), String::new()),
            TvConn::Failed(AdbState::Unauthorized) => ("Allow this PC on the TV".into(), "Your TV is showing an Allow debugging prompt. Choose Allow and tick Always allow from this computer, then check again.".into()),
            TvConn::Failed(AdbState::Refused) => ("Network debugging is off".into(), "On the TV, open Settings > System > About and select the build number seven times. Then turn on USB debugging (and Network debugging, if listed) under Developer options.".into()),
            TvConn::Failed(AdbState::Offline) => ("The TV is asleep".into(), "Wake it with the remote, then try again.".into()),
            TvConn::Failed(AdbState::NoAdb) => ("Android platform tools needed".into(), "Twinhaus talks to Android TVs through adb, which isn't on this PC yet. Install it with: winget install Google.PlatformTools".into()),
            TvConn::Failed(_) => (format!("Couldn't reach {name}"), format!("Nothing answered at {}. Check the TV is on and on this network.", ip.clone().unwrap_or_else(|| "its address".into()))),
        };
        let mut card_el = card().child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(match conn {
                    TvConn::Connected => dot(rgb(OK).into(), 7.0).into_any_element(),
                    TvConn::Connecting => dot(rgb(ACCENT).into(), 7.0)
                        .with_animation("tv-connecting", gpui::Animation::new(Duration::from_millis(900)).repeat(), |el, v| {
                            el.opacity(0.3 + 0.7 * (v * std::f32::consts::PI).sin())
                        })
                        .into_any_element(),
                    TvConn::Failed(AdbState::Unauthorized) => dot(rgb(WARN).into(), 7.0).into_any_element(),
                    TvConn::Failed(_) => dot(rgb(DIM).into(), 7.0).into_any_element(),
                    TvConn::Idle => dot(rgb(LINE).into(), 7.0).into_any_element(),
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(T_MD))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(TEXT))
                        .truncate()
                        .child(title),
                ),
        );
        if !text.is_empty() {
            card_el = card_el.child(body(text));
        }
        if conn == TvConn::Connected {
            let info = self.live.tv.info.clone().unwrap_or_default();
            let fresh = self.live.tv.last_frame.is_some_and(|t| t.elapsed() < Duration::from_secs(4));
            let live_line = if !self.live.tv_mirroring() {
                "Not mirroring".to_string()
            } else if fresh {
                "Live on the 3D screen".to_string()
            } else if self.live.tv.frames == 0 {
                "Waiting for the first picture".to_string()
            } else {
                "Live (no changes on screen)".to_string()
            };
            card_el = card_el
                .child(stat("Picture", live_line))
                .when_some(info.foreground_app.clone(), |el, pkg| {
                    let label = crate::tv::known_app_label(&pkg).map(str::to_string).unwrap_or(pkg);
                    el.child(stat("Now showing", label))
                })
                .when_some(info.model.clone(), |el, m| {
                    el.child(stat("Model", format!("{}{m}", info.manufacturer.clone().map(|x| format!("{x} ")).unwrap_or_default())))
                })
                .when_some(info.android.clone(), |el, a| el.child(stat("Android TV", a)))
                .when_some(info.resolution, |el, (w, h)| el.child(stat("Resolution", format!("{w} × {h}"))))
                .child(
                    div()
                        .text_size(px(T_XS))
                        .text_color(rgb(DIM))
                        .child("Streaming apps and HDMI inputs show black: the TV blocks capture of protected video."),
                );
        }
        let actions = div().flex().gap(px(6.0)).flex_wrap();
        let actions = match conn {
            TvConn::Idle => actions.child(button("tv-connect", "Connect", Variant::Primary).on_click(cx.listener(|this, _, _, cx| {
                crate::kit_gate::record_intent("live_ui.rs:1");
                this.connect_tv(cx)
            }))),
            TvConn::Connecting => actions,
            TvConn::Connected => actions
                .child(if self.live.tv_mirroring() {
                    button("tv-mirror", "Pause picture", Variant::Secondary).on_click(cx.listener(|this, _, _, cx| {
                        crate::kit_gate::record_intent("live_ui.rs:2");
                        {
                            this.live.stop_tv_live();
                            cx.notify();
                        }
                    }))
                } else {
                    button("tv-mirror", "Show picture", Variant::Secondary).on_click(cx.listener(|this, _, _, cx| {
                        crate::kit_gate::record_intent("live_ui.rs:3");
                        {
                            this.live.start_tv_live();
                            cx.notify();
                        }
                    }))
                })
                .child(button("tv-disconnect", "Disconnect", Variant::Ghost).on_click(cx.listener(|this, _, _, cx| {
                    crate::kit_gate::record_intent("live_ui.rs:4");
                    this.disconnect_tv(cx)
                }))),
            TvConn::Failed(AdbState::Unauthorized) => {
                actions.child(button("tv-recheck", "Check again", Variant::Primary).on_click(cx.listener(|this, _, _, cx| {
                    crate::kit_gate::record_intent("live_ui.rs:5");
                    this.recheck_tv(cx)
                })))
            }
            TvConn::Failed(AdbState::NoAdb) => actions
                .child(button("tv-copy-adb", "Copy install command", Variant::Secondary).on_click(cx.listener(|this, _, _, cx| {
                    crate::kit_gate::record_intent("live_ui.rs:6");
                    {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string("winget install Google.PlatformTools".into()));
                        this.toast("Copied. Paste it in a terminal.", ToastKind::Ok, cx);
                    }
                })))
                .child(button("tv-retry", "Try again", Variant::Ghost).on_click(cx.listener(|this, _, _, cx| {
                    crate::kit_gate::record_intent("live_ui.rs:7");
                    this.connect_tv(cx)
                }))),
            TvConn::Failed(_) => {
                actions.child(button("tv-retry", "Try again", Variant::Secondary).on_click(cx.listener(|this, _, _, cx| {
                    crate::kit_gate::record_intent("live_ui.rs:8");
                    this.connect_tv(cx)
                })))
            }
        };
        card_el = card_el.child(actions);
        let mut col = div().flex().flex_col().gap(px(12.0)).child(card_el);
        if conn == TvConn::Connected {
            col = col.child(self.tv_remote(cx));
            if !self.live.tv.apps.is_empty() {
                col = col.child(self.tv_apps(cx));
            }
        }
        if pitch {
            col = col.child(self.remotif_card(cx));
        }
        col.into_any_element()
    }

    fn remotif_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(16.0))
            .rounded(px(12.0))
            .bg(gpui::linear_gradient(160.0, gpui::linear_color_stop(hsla(0.07, 0.35, 0.13, 1.0), 0.0), gpui::linear_color_stop(hsla(0.07, 0.15, 0.08, 1.0), 1.0)))
            .child(div().font_family(TITLE_FONT).text_size(px(22.0)).text_color(rgb(TEXT)).child("Make this TV yours"))
            .child(body("Remotif opens up your Android TV: no ads or sponsored rows, less clutter, a faster home screen, and a layout you choose. It also turns on network debugging, so Twinhaus can show the TV's screen live here."))
            .when(self.cfg.remotif_url.is_some(), |el| {
                el.child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(button("remotif-get", "Get Remotif", Variant::Primary).on_click(cx.listener(|this, _, _, cx| { crate::kit_gate::record_intent("live_ui.rs:9"); this.open_remotif(cx) }))),
                )
            })
            .into_any_element()
    }

    fn tv_remote(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let key = |id: &'static str, label: &'static str, k: TvKey, cx: &mut Context<Self>| {
            crate::ui::base_button(id)
                .accessibility_label(match k {
                    TvKey::Up => "TV up",
                    TvKey::Down => "TV down",
                    TvKey::Left => "TV left",
                    TvKey::Right => "TV right",
                    TvKey::Center => "TV select",
                    TvKey::Back => "TV back",
                    TvKey::Home => "TV home",
                    TvKey::PlayPause => "TV play or pause",
                    TvKey::VolumeDown => "TV volume down",
                    TvKey::VolumeUp => "TV volume up",
                    TvKey::Mute => "TV mute",
                    TvKey::Power => "TV power",
                    _ => label,
                })
                .line_height(gpui::phi())
                .hover(|s| s.bg(rgb(CARD_HOVER)).text_color(rgb(TEXT)))
                .flex()
                .items_center()
                .justify_center()
                .h(px(34.0))
                .min_w(px(42.0))
                .px(px(10.0))
                .rounded(px(9.0))
                .bg(rgb(CARD_HI))
                .text_size(px(T_SM))
                .text_color(rgb(MUTED))
                .cursor_pointer()
                .child(div().text_size(px(T_SM)).child(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::kit_gate::record_intent("live_ui.rs:10");
                    this.tv_key(k, cx)
                }))
        };
        let dpad = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.0))
            .child(key("tvk-up", "▲", TvKey::Up, cx))
            .child(
                div()
                    .flex()
                    .gap(px(4.0))
                    .child(key("tvk-left", "◀", TvKey::Left, cx))
                    .child(key("tvk-ok", "OK", TvKey::Center, cx))
                    .child(key("tvk-right", "▶", TvKey::Right, cx)),
            )
            .child(key("tvk-down", "▼", TvKey::Down, cx));
        let side = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(div().flex().gap(px(4.0)).child(key("tvk-back", "Back", TvKey::Back, cx)).child(key(
                "tvk-home",
                "Home",
                TvKey::Home,
                cx,
            )))
            .child(div().flex().gap(px(4.0)).child(key("tvk-play", "Play/Pause", TvKey::PlayPause, cx)))
            .child(
                div()
                    .flex()
                    .gap(px(4.0))
                    .child(key("tvk-vdown", "Vol −", TvKey::VolumeDown, cx))
                    .child(key("tvk-vup", "Vol +", TvKey::VolumeUp, cx))
                    .child(key("tvk-mute", "Mute", TvKey::Mute, cx)),
            );
        section("REMOTE")
            .child(div().flex().items_center().justify_between().gap(px(12.0)).child(dpad).child(side))
            .child(div().flex().child(key("tvk-power", "Power", TvKey::Power, cx)))
            .into_any_element()
    }

    fn tv_apps(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut chips = div().flex().flex_wrap().gap(px(5.0));
        let mut apps = self.live.tv.apps.clone();
        apps.sort_by_key(|a| (a.label.is_none(), a.label.clone().unwrap_or_else(|| a.package.clone())));
        for (k, a) in apps.into_iter().take(16).enumerate() {
            let pkg = a.package.clone();
            let label = a.label.clone().unwrap_or_else(|| a.package.rsplit('.').next().unwrap_or(&a.package).to_string());
            chips = chips.child(
                crate::ui::base_button(SharedString::from(format!("tv-app-{k}")))
                    .accessibility_label(format!("Open {label}"))
                    .line_height(gpui::phi())
                    .hover(|s| s.bg(rgb(CARD_HOVER)).text_color(rgb(TEXT)))
                    .px(px(9.0))
                    .py(px(5.0))
                    .rounded(px(7.0))
                    .bg(rgb(CARD_HI))
                    .text_size(px(T_XS))
                    .text_color(rgb(MUTED))
                    .cursor_pointer()
                    .child(div().text_size(px(T_XS)).child(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        crate::kit_gate::record_intent("live_ui.rs:11");
                        this.tv_launch(pkg.clone(), cx)
                    })),
            );
        }
        section("APPS").child(chips).into_any_element()
    }

    /// Real monitors: a to-scale sketch of the Windows arrangement, details,
    /// and the mirroring switch.
    pub fn monitors_live_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mons = self.live.monitors.clone();
        let on = self.cfg.monitors_on;
        let mirroring = self.cfg.mirror_screens;
        // Sketch: desktop rectangles scaled into 260 x 120.
        let mut sketch = div().relative().w(px(260.0)).h(px(120.0));
        if !mons.is_empty() {
            let x0 = mons.iter().map(|m| m.x).min().unwrap_or(0) as f32;
            let y0 = mons.iter().map(|m| m.y).min().unwrap_or(0) as f32;
            let x1 = mons.iter().map(|m| m.x + m.width_px as i32).max().unwrap_or(1) as f32;
            let y1 = mons.iter().map(|m| m.y + m.height_px as i32).max().unwrap_or(1) as f32;
            let s = (260.0 / (x1 - x0)).min(120.0 / (y1 - y0));
            let ox = (260.0 - (x1 - x0) * s) / 2.0;
            for (k, m) in mons.iter().enumerate() {
                let fresh = self.live.last_frame.get(&m.id).is_some_and(|t| t.elapsed() < Duration::from_secs(5));
                sketch = sketch.child(
                    div()
                        .absolute()
                        .left(px(ox + (m.x as f32 - x0) * s + 1.5))
                        .top(px((m.y as f32 - y0) * s + 1.5))
                        .w(px(m.width_px as f32 * s - 3.0))
                        .h(px(m.height_px as f32 * s - 3.0))
                        .rounded(px(4.0))
                        .bg(if on { rgb(0x1d2633) } else { rgb(0x121314) })
                        .border_1()
                        .border_color(if m.primary { rgb(ACCENT) } else { rgb(LINE) })
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(rgb(MUTED))
                                .child(m.diagonal_in.map(|d| format!("{d:.0}\"")).unwrap_or_else(|| format!("{}", k + 1))),
                        )
                        .when(mirroring && fresh, |el| el.child(div().text_size(px(9.0)).text_color(rgb(OK)).child("live"))),
                );
            }
        }
        let mut list = card();
        if mons.is_empty() {
            list = list.child(body("Windows didn't report any monitors."));
        }
        for m in &mons {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(value(live::display_name(m)))
                            .when(m.primary, |el| el.child(div().text_size(px(T_XS)).text_color(rgb(ACCENT)).child("main"))),
                    )
                    .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(live::describe(m))),
            );
        }
        let has_live_item = self.home.items.iter().any(|i| i.kind == "monitors.live");
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                card()
                    .child(div().flex().justify_between().items_center().child(value(if on { "Screens on" } else { "Screens off" })).child(
                        toggle("mon-power", on).on_click(cx.listener(move |this, _, _, cx| {
                            crate::kit_gate::record_intent("live_ui.rs:12");
                            this.set_screens(Kind::Monitors, !on, cx)
                        })),
                    ))
                    .child(div().flex().justify_center().py(px(4.0)).child(sketch))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .gap(px(12.0))
                            .child(div().flex().flex_col().flex_1().min_w(px(0.0)).child(value("Mirror my screens")).child(
                                div().text_size(px(T_XS)).text_color(rgb(DIM)).child(
                                    "What's on each monitor, a few times a second. Stays on this PC; never saved or sent to the AI.",
                                ),
                            ))
                            .child(toggle("mirror", mirroring).on_click(cx.listener(move |this, _, _, cx| {
                                crate::kit_gate::record_intent("live_ui.rs:13");
                                this.set_mirroring(!mirroring, cx)
                            }))),
                    ),
            )
            .child(list)
            .when(!has_live_item && self.home.template.is_some(), |el| {
                el.child(button("match-monitors", "Use my real monitors here", Variant::Secondary).on_click(cx.listener(
                    |this, _, _, cx| {
                        crate::kit_gate::record_intent("live_ui.rs:14");
                        {
                            this.cfg.matched_monitors = false;
                            this.match_monitors(cx);
                        }
                    },
                )))
            })
            .into_any_element()
    }

    /// CPU, memory and uptime for the PC panel.
    pub fn pc_stats_card(&self) -> AnyElement {
        let s = self.live.sys;
        let up = s.uptime.as_secs();
        let uptime = if up >= 86_400 {
            format!("{} d {} h", up / 86_400, (up % 86_400) / 3600)
        } else {
            format!("{} h {} min", up / 3600, (up % 3600) / 60)
        };
        let bar = |v: f32| {
            div()
                .h(px(4.0))
                .w_full()
                .rounded_full()
                .bg(rgb(CARD_HI))
                .child(div().h_full().rounded_full().w(gpui::relative(v.clamp(0.0, 1.0))).bg(rgb(if v > 0.85 { WARN } else { ACCENT })))
        };
        card()
            .child(stat("Processor", format!("{:.0}% busy", s.cpu * 100.0)))
            .child(bar(s.cpu))
            .child(stat("Memory", format!("{:.1} of {:.0} GB", s.mem_used_gb, s.mem_total_gb.round())))
            .child(bar(if s.mem_total_gb > 0.0 { s.mem_used_gb / s.mem_total_gb } else { 0.0 }))
            .child(stat("Up for", uptime))
            .child(stat("Monitors", format!("{}", self.live.monitors.len())))
            .into_any_element()
    }

    /// One line per monitor for the agent (helps it lay out desks).
    pub fn monitors_text(&self) -> String {
        if self.live.monitors.is_empty() {
            return String::new();
        }
        let v: Vec<String> = self
            .live
            .monitors
            .iter()
            .map(|m| {
                format!(
                    "{} {}x{}{}{}",
                    live::display_name(m),
                    m.width_px,
                    m.height_px,
                    m.diagonal_in.map(|d| format!(" {d:.0}in")).unwrap_or_default(),
                    if m.primary { " main" } else { "" }
                )
            })
            .collect();
        format!("monitors (kind monitors.live builds these): {}\n", v.join("; "))
    }
}
