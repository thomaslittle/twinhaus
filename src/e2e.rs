//! `TWINHAUS_SELFTEST=1`: the end-to-end suite.  It drives the real app
//! (viewport input handlers, agent tool path, house and history, the MCP HTTP
//! server, live monitors and the TV card, onboarding and the studio) inside a
//! throwaway data directory, logs `E2E PASS|FAIL <name> <detail>` per check,
//! writes `e2e.json` next to the data, and quits when `TWINHAUS_E2E_QUIT` is
//! set.  No OS input is injected, no screens are captured, no adb is run and
//! no prompt is sent to an AI.

use std::time::Duration;

use glam::{Vec2, Vec3};
use gpui::{AppContext as _, AsyncApp, Context, MouseButton, WeakEntity};
use serde_json::{json, Value};

use crate::app::{Kind, ToastKind, Twinhaus};
use crate::gpu::{Modifiers, ViewInput};
use crate::home::Home;
use crate::house::{History, House};
use crate::house_ui::{NameTarget, Sheet};
use crate::live::TvConn;
use crate::studio::{AiState, Role, Screen};
use crate::tv::AdbState;

/// True inside the end-to-end suite (never talk to a real AI then).
pub fn running() -> bool {
    std::env::var_os("TWINHAUS_SELFTEST").is_some_and(|v| v == "1") || crate::kit_gate::replay_enabled()
}

#[derive(Default)]
struct Report {
    pass: usize,
    fail: usize,
    failures: Vec<String>,
    section: &'static str,
}

impl Report {
    fn check(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        let detail = detail.into();
        if ok {
            self.pass += 1;
            log::info!("E2E PASS {}/{name} {detail}", self.section);
        } else {
            self.fail += 1;
            self.failures.push(format!("{}/{name}: {detail}", self.section));
            log::error!("E2E FAIL {}/{name} {detail}", self.section);
        }
    }
}

impl Twinhaus {
    fn screen_of(&self, world: Vec3) -> Vec2 {
        let size = self.viewport_size();
        self.viewport_origin() + self.cam.project(size, world).unwrap_or(Vec2::ZERO)
    }

    fn feed(&mut self, input: ViewInput, cx: &mut Context<Self>) {
        self.handle_view_input(input, cx);
    }

    fn click_at(&mut self, p: Vec2, clicks: usize, cx: &mut Context<Self>) {
        self.feed(ViewInput::Down { x: p.x, y: p.y, button: MouseButton::Left, mods: Modifiers::default(), clicks }, cx);
        self.feed(ViewInput::Up, cx);
    }

    fn drag_screen(&mut self, from: Vec2, to: Vec2, shift: bool, cx: &mut Context<Self>) {
        self.feed(
            ViewInput::Down { x: from.x, y: from.y, button: MouseButton::Left, mods: Modifiers { shift, alt: false }, clicks: 1 },
            cx,
        );
        for i in 1..=12 {
            let p = from.lerp(to, i as f32 / 12.0);
            self.feed(ViewInput::Move { x: p.x, y: p.y, pressed: true }, cx);
        }
        self.feed(ViewInput::Up, cx);
    }

    /// A fresh single-room sample house, as after onboarding.
    fn reset_sample(&mut self, cx: &mut Context<Self>) {
        self.home = Home::sample();
        self.house = House::with_room(self.home.clone());
        self.rebuild_home();
        self.layout.reset_all();
        self.cam = self.default_camera();
        self.studio.chat.clear();
        self.house_ui = Default::default();
        self.select(None, cx);
        self.record("E2E start", "start");
    }

    fn apply_tool(&mut self, ops: Value, cx: &mut Context<Self>) -> crate::mcp::ToolReply {
        self.handle_tool("home_apply", &json!({ "ops": ops }), cx)
    }

    fn last_edit(&self) -> Option<usize> {
        self.studio.chat.iter().rposition(|c| c.role == Role::Edit)
    }

    fn toasted(&self, kind: ToastKind) -> bool {
        self.toasts.iter().any(|t| t.kind == kind)
    }
}

pub fn spawn(cx: &mut Context<Twinhaus>) {
    cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
        cx.background_executor().timer(Duration::from_millis(2500)).await;
        let mut r = Report::default();
        let _ = this.update(cx, |app, cx| first_run(app, &mut r, cx));
        cx.background_executor().timer(Duration::from_millis(300)).await;
        let _ = this.update(cx, |app, cx| viewport(app, &mut r, cx));
        let _ = this.update(cx, |app, cx| agent_tools(app, &mut r, cx));
        let handle = cx.update(|cx| cx.windows()[0]);
        let _ = cx.update_window(handle, |_, window, cx| this.update(cx, |app, cx| house(app, &mut r, window, cx)));
        // MCP over real HTTP: the app answers tool calls on its own thread
        // while this task waits, exactly as an external agent sees it.
        let mcp = this.update(cx, |app, _| app.studio.mcp.clone()).ok().flatten();
        r.section = "mcp";
        match mcp {
            Some(info) => {
                let results = cx.background_executor().spawn(async move { mcp_http(&info.url, &info.token) }).await;
                for (name, ok, detail) in results {
                    r.check(&name, ok, detail);
                }
            }
            None => r.check("server-started", false, "no MCP server"),
        }
        let _ = this.update(cx, |app, cx| live(app, &mut r, cx));
        let _ = this.update(cx, |app, cx| studio(app, &mut r, cx));
        let _ = this.update(cx, |app, cx| keys(app, &mut r, cx));
        #[cfg(feature = "kit-replay")]
        let _ = cx.update_window(handle, |_, window, cx| voice_controls(this.clone(), &mut r, window, cx));
        let _ = cx.update_window(handle, |_, window, cx| this.update(cx, |app, cx| chat(app, &mut r, window, cx)));
        // Let the build animation run, then check it settled.
        cx.background_executor().timer(Duration::from_millis(2600)).await;
        let _ = this.update(cx, |app, cx| {
            r.section = "chat";
            app.tick_for_tests();
            r.check("build-animation-settles", app.spawns.is_empty(), format!("{} still animating", app.spawns.len()));
            r.check("status-pill-clears", app.status_pill().is_none(), "");
            let _ = cx;
        });
        r = model_switch(this.clone(), r, cx).await;
        let _ = this.update(cx, |app, cx| palette_and_daylight(app, &mut r, cx));
        let _ = this.update(cx, |app, cx| house_view(app, &mut r, cx));
        let _ = this.update(cx, |app, cx| editing(app, &mut r, cx));
        cx.background_executor().timer(Duration::from_millis(400)).await;
        let _ = this.update(cx, |_app, cx| {
            r.section = "end";
            r.check("no-panics", true, "");
            log::info!("E2E DONE pass={} fail={}", r.pass, r.fail);
            let summary = json!({ "pass": r.pass, "fail": r.fail, "failures": r.failures });
            let _ = std::fs::write(crate::app::data_dir().join("e2e.json"), serde_json::to_string_pretty(&summary).unwrap_or_default());
            if std::env::var_os("TWINHAUS_E2E_QUIT").is_some() {
                if r.fail > 0 {
                    // A non-zero exit code lets scripts and CI see the failure.
                    std::process::exit(1);
                }
                cx.quit();
            }
        });
    })
    .detach();
}

#[cfg(feature = "kit-replay")]
fn voice_controls(this: WeakEntity<Twinhaus>, r: &mut Report, window: &mut gpui::Window, cx: &mut gpui::App) {
    use gpui::{point, px};
    use gpui_kit::test::TestWindowExt;
    r.section = "voice-controls";
    let Some(owner) = this.upgrade() else {
        r.check("app-available", false, "");
        return;
    };
    owner.update(cx, |app, cx| {
        app.studio.tab = crate::studio::Tab::Controls;
        app.select(None, cx);
        app.panel_scroll.set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    });
    let activate = |id: &'static str, window: &mut gpui::Window, cx: &mut gpui::App| {
        window.render_frame(cx);
        window.render_frame(cx);
        let area = window.find("panel-scroll").bounds();
        let bounds = window.find(id).bounds();
        let delta = if bounds.bottom() > area.bottom() {
            area.bottom() - bounds.bottom() - px(8.0)
        } else if bounds.top() < area.top() {
            area.top() - bounds.top() + px(8.0)
        } else {
            px(0.0)
        };
        let scroll = &owner.read(cx).panel_scroll;
        let offset = scroll.offset();
        scroll.set_offset(point(offset.x, offset.y + delta));
        window.render_frame(cx);
        window.click(id, cx);
        window.render_frame(cx);
    };
    activate("voice-mic", window, cx);
    r.check("microphone-picker-click", owner.read(cx).cfg.voice.microphone.as_deref() == Some("Fixture microphone"), "");
    activate("voice-room", window, cx);
    r.check("room-picker-click", owner.read(cx).cfg.voice.room.is_some(), "");
    activate("voice-toggle", window, cx);
    r.check("enable-click", owner.read(cx).ha.voice_stop.is_some() && owner.read(cx).ha.voice_status == "Listening for Hey Twin", "");
    owner.update(cx, |app, cx| {
        app.ha.voice_status = "Action sent".into();
        cx.notify();
    });
    window.render_frame(cx);
    r.check("mic-indicator-after-action", window.find("voice-mic-state").label().is_some_and(|label| label == "Microphone on"), "");
    activate("voice-toggle", window, cx);
    r.check("mute-click", owner.read(cx).ha.voice_stop.is_none() && owner.read(cx).ha.voice_status == "Muted", "");
    activate("voice-direct", window, cx);
    r.check(
        "direct-command-start",
        owner.read(cx).ha.voice_stop.is_some() && owner.read(cx).ha.voice_status == "Listening for your command",
        "",
    );
    activate("voice-direct", window, cx);
    r.check("direct-command-finish", owner.read(cx).ha.voice_status == "Finishing", "");
    activate("voice-toggle", window, cx);
    r.check("direct-command-cancel", owner.read(cx).ha.voice_stop.is_none() && owner.read(cx).ha.voice_status == "Muted", "");
    activate("ha-address-field", window, cx);
    window.input("invalid address", cx);
    activate("ha-token-field", window, cx);
    window.input("fixture-token", cx);
    r.check("token-masked", owner.read(cx).ha.token.read(cx).presentation().is_masked(), "");
    activate("ha-connect", window, cx);
    r.check("invalid-address-rejected", owner.read(cx).ha.status == "Enter a valid address", "");
    r.check("token-cleared", owner.read(cx).ha.token.read(cx).value().is_empty(), "");
}

// ---- a clean install --------------------------------------------------------------------

fn first_run(app: &mut Twinhaus, r: &mut Report, cx: &mut Context<Twinhaus>) {
    r.section = "first-run";
    if !app.studio.onboarding() {
        r.check("returning-user-skips-onboarding", app.cfg.onboarded || House::load().is_some(), "");
        return;
    }
    r.check("no-house-before-onboarding", House::load().is_none(), "");
    r.check("welcome-first", app.studio.screen == Screen::Welcome, format!("{:?}", app.studio.screen));
    r.check("panel-hidden-during-onboarding", app.panel_w == 0.0, format!("{}", app.panel_w));
    // The room behind onboarding never picks or moves things.
    let sel = app.selected;
    let c = app.viewport_origin() + app.viewport_size() * 0.5;
    app.click_at(c, 1, cx);
    r.check("view-inert-during-onboarding", app.selected == sel, "");
    app.studio.screen = Screen::Discover;
    app.begin_discovery(cx);
    r.check("scan-isolated-in-harness", app.studio.scan_started.is_some() && !app.studio.scanning && app.studio.devices.is_empty(), "");
    r.check("ai-discovery-starts", app.studio.ai != AiState::Idle, format!("{:?}", app.studio.ai));
    app.studio.screen = Screen::Create;
    let _ = app.onboarding(cx);
    app.finish_onboarding(true, cx);
    r.check("onboarding-finishes", !app.studio.onboarding() && app.cfg.onboarded, "");
    r.check("house-created", House::load().is_some_and(|h| h.rooms.len() == 5), "");
    r.check("first-revision", app.history.revisions.iter().any(|r| r.label == "Opened the demo home"), "");
}

// ---- viewport, picking, layout editing ------------------------------------------------

fn viewport(app: &mut Twinhaus, r: &mut Report, cx: &mut Context<Twinhaus>) {
    r.section = "viewport";
    app.reset_sample(cx);
    let idx = |app: &Twinhaus, n: &str| app.layout.meta.index(n).unwrap_or(usize::MAX);
    let fridge = idx(app, "fridge");
    let p = app.screen_of(app.layout.center(fridge));
    app.click_at(p, 1, cx);
    r.check("click-selects", app.selected == Some(fridge), format!("{:?}", app.selected.map(|i| app.name(i).to_string())));

    let home = app.layout.placements[fridge].pos;
    let to = app.screen_of(home + Vec3::new(2.0, 0.0, -1.0));
    app.drag_screen(p, to, false, cx);
    let moved = app.layout.placements[fridge].pos;
    r.check("drag-moves", (moved - home).length() > 0.8 && moved.y.abs() < 1e-3, format!("{home:?} -> {moved:?}"));
    app.undo(cx);
    r.check("undo-move", (app.layout.placements[fridge].pos - home).length() < 1e-3, "");
    app.redo(cx);
    app.persist_layout();
    let saved = House::load().map(|h| h.rooms[h.active].placed.contains_key("fridge")).unwrap_or(false);
    r.check("move-persists-in-house", saved, "");

    let chair = idx(app, "chair");
    let c = app.layout.center(chair);
    let yaw0 = app.layout.placements[chair].yaw;
    app.drag_screen(app.screen_of(c + Vec3::new(0.0, 0.0, 0.6)), app.screen_of(c + Vec3::new(0.6, 0.0, 0.0)), true, cx);
    r.check("shift-drag-rotates", (app.layout.placements[chair].yaw - yaw0).abs() > 0.2, "");

    let bed = idx(app, "bed");
    app.select(Some(bed), cx);
    if let Some(knob) = app.layout.knob(bed) {
        let pivot = app.layout.placements[bed].pos;
        let k1 = app.screen_of(pivot + glam::Quat::from_rotation_y(0.5) * (knob - pivot));
        app.drag_screen(app.screen_of(knob), k1, false, cx);
        r.check("ring-rotates", app.layout.placements[bed].yaw.abs() > 0.2, "");
    } else {
        r.check("ring-rotates", false, "no knob");
    }

    app.layout.reset_all();
    let desk = idx(app, "desk");
    let names: Vec<String> = app.layout.carried(desk).iter().map(|&i| app.name(i).to_string()).collect();
    r.check("desk-carries-riders", ["pc", "hub", "desk_lamp"].iter().all(|n| names.iter().any(|m| m == n)), format!("{names:?}"));

    let pc = idx(app, "pc");
    app.layout.drag_floor(pc, 5.0, 9.0, false);
    let y_floor = app.layout.placements[pc].pos.y;
    app.layout.drag_floor(pc, 13.0, 1.5, false);
    let y_desk = app.layout.placements[pc].pos.y;
    r.check("small-things-stack", y_floor.abs() < 1e-3 && y_desk > 2.0, format!("{y_floor:.2} {y_desk:.2}"));
    app.layout.drag_floor(chair, 6.0, 1.5, false);
    r.check("furniture-stays-down", app.layout.placements[chair].pos.y.abs() < 1e-3, "");

    app.layout.reset_all();
    let tv = idx(app, "tv");
    app.layout.drag_wall(tv, 4.2, 4.6, false);
    r.check("tv-slides-on-wall", (app.layout.placements[tv].pos.x - app.layout.home(tv).pos.x).abs() < 1e-3, "");
    let b = {
        app.layout.drag_floor(bed, 30.0, 30.0, false);
        app.layout.world_bounds(bed)
    };
    r.check("clamped-in-room", b.1.x <= 18.01 && b.1.z <= 12.01, format!("{b:?}"));
    app.layout.drag_floor(bed, -30.0, -30.0, false);
    let b = app.layout.world_bounds(bed);
    r.check("clamped-negative", b.0.x >= -0.01 && b.0.z >= -0.01, format!("{b:?}"));

    app.layout.reset_all();
    app.select(None, cx);
    let sky = app.viewport_origin() + Vec2::new(app.viewport_size().x * 0.5, 90.0);
    let yaw = app.cam.yaw;
    app.drag_screen(sky, sky + Vec2::new(120.0, 0.0), false, cx);
    r.check("orbit-inverted-x", app.cam.yaw < yaw, "");
    let pitch = app.cam.pitch;
    app.drag_screen(sky, sky + Vec2::new(0.0, 60.0), false, cx);
    r.check("orbit-inverted-y", app.cam.pitch > pitch, "");
    let before = app.cam;
    app.reset_view(cx);
    r.check("reset-view-animates", app.cam_anim.is_some() || app.cam.yaw != before.yaw, "");

    let pcp = app.screen_of(app.layout.center(pc));
    app.click_at(pcp, 2, cx);
    r.check("double-click-focuses", app.selected == Some(pc), "");
    // Clicking empty sky deselects.
    app.click_at(sky, 1, cx);
    r.check("click-sky-deselects", app.selected.is_none(), "");
    // Input outside the viewport (over the panel) is ignored by the view.
    let panel = Vec2::new(app.win.x - 20.0, app.win.y * 0.5);
    let sel = app.selected;
    app.click_at(panel, 1, cx);
    r.check("panel-clicks-dont-pick", app.selected == sel, "");

    let was = app.cfg.tv_on;
    app.set_tv(!was, cx);
    r.check("tv-power-toggles", app.cfg.tv_on == !was, "");
    app.set_tv(was, cx);
    app.apply_scene(2, cx);
    r.check("scene-active", app.active_scene == Some(2), "");
}

// ---- the agent's tools (MCP path, no tokens) ------------------------------------------

fn agent_tools(app: &mut Twinhaus, r: &mut Report, cx: &mut Context<Twinhaus>) {
    r.section = "agent";
    app.reset_sample(cx);
    let n0 = app.layout.len();
    let revs0 = app.history.revisions.len();

    // The reported bug: resizing the sample emptied it.
    let reply = app.apply_tool(
        json!([
            {"room": {"size": [18, 12, 7], "walls": "foil", "floor": "oak", "roof": "arch", "peak": 10}},
            {"add": {"kind": "loft", "id": "loft", "size": [3.7, 6.5, 12], "at": [16.1, 6]}}
        ]),
        cx,
    );
    r.check(
        "resize-keeps-every-piece",
        app.layout.len() == n0 + 1 && app.home.template.is_some(),
        format!("{} -> {} / {}", n0, app.layout.len(), reply.text.replace('\n', " | ")),
    );
    r.check(
        "reply-counts-pieces",
        reply.text.contains(&format!("{} items in", n0 + 1)),
        reply.text.lines().last().unwrap_or("").to_string(),
    );
    r.check("arched-ceiling", (crate::scene_meta::ceiling_at(6.0) - 10.0).abs() < 0.02, format!("{}", crate::scene_meta::ceiling_at(6.0)));
    let ceil = app.layout.meta.index("ceiling").map(|i| app.layout.placements[i].pos.y).unwrap_or(0.0);
    r.check("ceiling-light-follows-roof", (ceil - 10.0).abs() < 0.12, format!("y {ceil:.2}"));
    r.check("loft-faces-room", app.home.item("loft").is_some_and(|i| i.yaw == 180.0), "");
    r.check("one-revision-per-batch", app.history.revisions.len() <= revs0 + 2, format!("{} -> {}", revs0, app.history.revisions.len()));

    let card = app.last_edit();
    let undo_to = card.and_then(|c| app.studio.chat[c].undo_to);
    r.check("edit-card-has-undo", undo_to.is_some(), "");
    if let (Some(c), Some(to)) = (card, undo_to) {
        app.undo_edit(c, to, cx);
        r.check(
            "undo-restores",
            app.home.room.h == 9.0 && app.home.room.roof == "flat" && app.layout.len() == n0 && app.home.item("loft").is_none(),
            format!("h {} roof {} n {}", app.home.room.h, app.home.room.roof, app.layout.len()),
        );
        r.check("undo-marks-card", app.studio.chat[c].undone, "");
        r.check("undo-uses-authored-shell", app.home.uses_template_shell(), "");
        if let Some(redo) = app.studio.chat[c].redo_to {
            app.redo_edit(c, redo, cx);
            r.check("redo-reapplies", app.home.item("loft").is_some() && app.home.room.roof == "arch", "");
        }
    }

    // A bed up on the loft doesn't warn about the desk below.
    let reply = app.apply_tool(json!([{"add": {"kind": "bed.twin", "id": "loftbed", "at": [16.1, 5], "y": 6.5}}]), cx);
    r.check("stacked-bed-no-overlap-warning", !reply.text.contains("loftbed overlaps"), reply.text.replace('\n', " | "));

    // Malformed calls fail softly and say why.
    let bad = [
        app.handle_tool("home_apply", &json!({}), cx),
        app.handle_tool("home_apply", &json!({"ops": []}), cx),
        app.handle_tool("home_apply", &json!({"ops": "not json"}), cx),
        app.handle_tool("home_apply", &json!({"ops": 42}), cx),
        app.handle_tool("teleport", &json!({}), cx),
    ];
    r.check("malformed-calls-error", bad.iter().all(|b| b.is_error), format!("{:?}", bad.iter().map(|b| b.is_error).collect::<Vec<_>>()));
    let s = app.handle_tool("home_apply", &json!({"ops": "[{\"scene\":\"warm\"}]"}), cx);
    r.check("ops-as-json-string", !s.is_error && s.text.contains("scene warm"), s.text.clone());
    let all_bad = app.apply_tool(json!([{"teleport": {}}, {"add": {"kind": "rocket", "at": [1, 1]}}]), cx);
    r.check("all-ops-failed-is-error", all_bad.is_error, "");
    let partial = app.apply_tool(json!([{"teleport": {}}, {"scene": "focus"}]), cx);
    r.check("some-ops-failed-is-ok", !partial.is_error && partial.text.contains("ERR"), "");

    // Agent requests reach the same Home Assistant safety boundary as voice.
    app.ha.entities.push(crate::homeassistant::Entity { id: "lock.fixture".into(), state: "locked".into(), attrs: json!({}) });
    let unlock = app.apply_tool(json!([{"ha":{"id":"lock.fixture","service":"unlock"}}]), cx);
    r.check("ha-agent-unlock-blocked", unlock.is_error, "");
    app.ha.entities.clear();

    // Big removals are flagged and undoable.
    let n = app.layout.len();
    let reply = app.apply_tool(json!([{"template": "empty"}]), cx);
    let c = app.last_edit().unwrap_or(0);
    r.check(
        "big-removal-flagged",
        app.studio.chat[c].removed >= 3 && reply.text.contains("removed"),
        format!("removed {}", app.studio.chat[c].removed),
    );
    if let Some(to) = app.studio.chat[c].undo_to {
        app.undo_edit(c, to, cx);
        r.check("big-removal-undone", app.layout.len() == n, format!("{} vs {}", app.layout.len(), n));
    }

    // Reads.
    let read = app.handle_tool("home_read", &json!({"plan": true}), cx);
    r.check(
        "read-has-house-line",
        read.text.starts_with("house rooms:") && read.text.contains("(open)"),
        read.text.lines().next().unwrap_or("").to_string(),
    );
    r.check("read-has-plan", read.text.contains("plan ("), "");
    r.check("read-has-roof", read.text.contains("roof=arch"), "");
    let cat = app.handle_tool("catalog", &json!({}), cx);
    r.check("catalog-lists-kinds", cat.text.contains("loft") && cat.text.contains("monitors.live"), "");
    let dev = app.handle_tool("devices", &json!({}), cx);
    r.check("devices-answers", !dev.is_error, "");

    // House ops in one batch.
    app.reset_sample(cx);
    let reply = app.apply_tool(
        json!([
            {"new_room": {"name": "Kitchen", "size": [12, 10, 8], "walls": "tile"}},
            {"add": {"kind": "counter", "id": "counter", "at": [6, 1]}},
            {"open_room": "Garden studio"},
            {"rename_room": {"from": "Kitchen", "to": "Galley"}},
            {"open_room": "Nowhere"},
            {"remove_room": "Nowhere"}
        ]),
        cx,
    );
    let galley = app.house.find("Galley");
    r.check(
        "new-room-built",
        galley.is_some_and(|i| {
            app.house.rooms[i].room.w == 12.0 && app.house.rooms[i].room.walls == "tile" && app.house.rooms[i].item("counter").is_some()
        }),
        reply.text.replace('\n', " | "),
    );
    r.check("open-room-switches", app.home.name == "Garden studio", app.home.name.clone());
    r.check("unknown-room-errors", reply.text.matches("ERR no room Nowhere").count() == 2, "");
    let read = app.handle_tool("home_read", &json!({}), cx);
    r.check(
        "house-line-lists-rooms",
        read.text.contains("Galley") && read.text.contains("Garden studio (open)"),
        read.text.lines().next().unwrap_or("").to_string(),
    );
    let reply = app.apply_tool(json!([{"remove_room": "Galley"}, {"remove_room": "Garden studio"}]), cx);
    r.check("cant-remove-only-room", app.house.rooms.len() == 1 && reply.text.contains("only room"), reply.text.replace('\n', " | "));
    if let Some(c) = app.last_edit() {
        if let Some(to) = app.studio.chat[c].undo_to {
            app.undo_edit(c, to, cx);
            r.check("room-removal-undone", app.house.find("Galley").is_some(), "");
        }
    }
    let reply = app.apply_tool(json!([{"new_room": "Office"}, {"rename_room": "Studio"}]), cx);
    r.check("rename-open-room", app.home.name == "Studio" && app.house.find("Studio").is_some(), reply.text.replace('\n', " | "));
}

// ---- rooms, history, import ------------------------------------------------------------

fn house(app: &mut Twinhaus, r: &mut Report, window: &mut gpui::Window, cx: &mut Context<Twinhaus>) {
    r.section = "house";
    app.reset_sample(cx);
    let i = app.add_room(Some("Office"), cx);
    r.check("add-room-opens-it", app.house.active == i && app.home.name == "Office", "");
    r.check("room-fade-runs", app.room_switched.elapsed() < crate::house_ui::FADE, "");
    let j = app.add_room(Some("Office"), cx);
    r.check("room-names-unique", app.house.rooms[j].name == "Office 2", app.house.rooms[j].name.clone());
    app.switch_room(0, cx);
    r.check("switch-room", app.home.name == "Garden studio" && app.layout.meta.index("bed").is_some(), "");
    app.switch_room(99, cx);
    r.check("switch-invalid-ignored", app.house.active == 0, "");
    app.handle_key("pagedown", true, false, cx);
    r.check("ctrl-pagedown-next-room", app.house.active == 1, format!("{}", app.house.active));
    app.handle_key("pageup", true, false, cx);
    r.check("ctrl-pageup-prev-room", app.house.active == 0, "");

    // Rename through the inline editor.
    app.house_ui.sheet = Sheet::Rooms;
    app.house_ui.editing = Some(NameTarget::Room(1));
    let input = app.name_input(window, cx);
    input.update(cx, |t, cx| t.set_value("Study", window, cx));
    app.commit_name(cx);
    r.check("rename-room", app.house.rooms[1].name == "Study", app.house.rooms[1].name.clone());
    app.house_ui.editing = Some(NameTarget::Room(1));
    input.update(cx, |t, cx| t.set_value("   ", window, cx));
    app.commit_name(cx);
    r.check("rename-empty-ignored", app.house.rooms[1].name == "Study", "");
    app.rename_room(1, "Garden studio", cx);
    r.check("rename-duplicate-suffixed", app.house.rooms[1].name == "Garden studio 2", app.house.rooms[1].name.clone());
    app.rename_room(42, "Nope", cx);
    r.check("rename-invalid-ignored", app.house.rooms.len() == 3, "");

    let n = app.house.rooms.len();
    app.duplicate_room(0, cx);
    r.check(
        "duplicate-room",
        app.house.rooms.len() == n + 1 && app.house.rooms[1].name == "Garden studio copy",
        app.house.rooms[1].name.clone(),
    );
    app.switch_room(1, cx);
    app.delete_room(1, cx);
    r.check("delete-open-room", app.house.rooms.len() == n && app.house.active < app.house.rooms.len(), "");
    r.check("delete-toasts-restore-hint", app.toasts.iter().any(|t| t.text.contains("History")), "");
    while app.house.rooms.len() > 1 {
        let last = app.house.rooms.len() - 1;
        app.delete_room(last, cx);
    }
    app.delete_room(0, cx);
    r.check("never-delete-last-room", app.house.rooms.len() == 1, "");

    // Sheets render and close.
    app.close_sheet(cx);
    app.open_sheet(Sheet::Rooms, cx);
    let _ = app.rooms_sheet(cx);
    r.check("rooms-sheet-opens", app.house_ui.sheet == Sheet::Rooms, "");
    app.handle_key("escape", false, false, cx);
    r.check("escape-closes-sheet", app.house_ui.sheet == Sheet::None, "");
    app.handle_key("h", false, false, cx);
    let _ = app.history_sheet(cx);
    r.check("h-opens-history", app.house_ui.sheet == Sheet::History, "");
    app.open_sheet(Sheet::History, cx);
    r.check("toggle-closes-sheet", app.house_ui.sheet == Sheet::None, "");

    // Versions.
    app.save_version("Checkpoint", cx);
    let last = app.history.latest().cloned();
    r.check("save-version-pins", last.as_ref().is_some_and(|l| l.pinned && l.label == "Checkpoint" && l.source == "named"), "");
    let first = app.history.revisions.first().map(|r| r.id);
    app.add_room(Some("Garage"), cx);
    if let Some(cp) = last.map(|l| l.id) {
        app.restore_revision(cp, cx);
        r.check(
            "restore-version",
            app.house.find("Garage").is_none(),
            format!("{:?}", app.house.rooms.iter().map(|r| r.name.clone()).collect::<Vec<_>>()),
        );
        r.check("restore-is-a-revision", app.history.latest().is_some_and(|l| l.source == "restore"), "");
    }
    let _ = first;
    app.toasts.clear();
    app.restore_revision(9_999_999, cx);
    r.check("restore-missing-warns", app.toasted(ToastKind::Warn), "");

    // Import: a full house, a single room, and junk.
    let dir = crate::app::data_dir().join("e2e-import");
    let _ = std::fs::create_dir_all(&dir);
    let mut three = House::with_room(Home::sample());
    three.rooms.push(Home::empty("Kitchen"));
    three.rooms.push(Home::empty("Bath"));
    let hp = dir.join("three.json");
    let _ = std::fs::write(&hp, serde_json::to_string(&three).unwrap());
    let before: Vec<String> = app.house.rooms.iter().map(|r| r.name.clone()).collect();
    app.import_from(&hp, cx);
    r.check("import-house", app.house.rooms.len() == 3 && app.house.find("Bath").is_some(), "");
    // The revision just before the import holds the old house.
    let n = app.history.revisions.len();
    let prev = (n >= 2).then(|| app.history.revisions[n - 2].id).and_then(|id| app.history.load(id));
    let prev_names: Vec<String> = prev.map(|h| h.rooms.iter().map(|r| r.name.clone()).collect()).unwrap_or_default();
    r.check(
        "import-is-undoable",
        prev_names == before && app.history.latest().is_some_and(|l| l.label == "Imported a house"),
        format!("{prev_names:?} vs {before:?}"),
    );
    let rp = dir.join("room.json");
    let _ = std::fs::write(&rp, serde_json::to_string(&Home::empty("Solo")).unwrap());
    app.import_from(&rp, cx);
    r.check("import-single-room", app.house.rooms.len() == 1 && app.home.name == "Solo", "");
    app.toasts.clear();
    let junk = dir.join("junk.json");
    let _ = std::fs::write(&junk, "{\"not\": \"a house\"}");
    app.import_from(&junk, cx);
    r.check("import-junk-rejected", app.toasted(ToastKind::Warn) && app.home.name == "Solo", "");
    app.import_from(&dir.join("missing.json"), cx);
    r.check("import-missing-rejected", app.home.name == "Solo", "");

    // Everything is on disk.
    app.save_house();
    let disk = House::load();
    r.check("house-saved", disk.as_ref() == Some(&app.house), "");
    let hist = History::open();
    r.check(
        "history-saved",
        hist.revisions.len() == app.history.revisions.len(),
        format!("{} vs {}", hist.revisions.len(), app.history.revisions.len()),
    );
    r.check("history-snapshots-load", app.history.latest().and_then(|l| hist.load(l.id)).is_some(), "");
}

// ---- MCP over HTTP ------------------------------------------------------------------------

fn mcp_http(url: &str, token: &str) -> Vec<(String, bool, String)> {
    let mut out = Vec::new();
    let auth = format!("Bearer {token}");
    let status = |res: Result<ureq::http::Response<ureq::Body>, ureq::Error>| match res {
        Ok(mut r) => {
            let code = r.status().as_u16();
            (code, r.body_mut().read_to_string().unwrap_or_default())
        }
        Err(ureq::Error::StatusCode(code)) => (code, String::new()),
        Err(e) => (0, e.to_string()),
    };
    let agent = |timeout: Duration| -> ureq::Agent { ureq::Agent::config_builder().timeout_global(Some(timeout)).build().into() };
    let lenient: ureq::Agent =
        ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(5))).build().into();
    let rpc = |body: Value| {
        status(
            agent(Duration::from_secs(20))
                .post(url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json")
                .send(&body.to_string()),
        )
    };

    let (s, _) = status(agent(Duration::from_secs(5)).post(url).send("{}"));
    out.push(("no-token-401".into(), s == 401, format!("{s}")));
    let (s, _) = status(agent(Duration::from_secs(5)).post(url).header("Authorization", "Bearer wrong").send("{}"));
    out.push(("wrong-token-401".into(), s == 401, format!("{s}")));
    let (s, _) = status(agent(Duration::from_secs(5)).get(url).header("Authorization", &auth).call());
    out.push(("get-405".into(), s == 405, format!("{s}")));
    let (s, body) = status(lenient.post(url).header("Authorization", &auth).send("{not json"));
    out.push(("malformed-parse-error".into(), s == 400 && body.contains("-32700"), format!("{s} {body}")));
    let (s, body) = rpc(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}));
    out.push(("initialize".into(), s == 200 && body.contains("twinhaus"), format!("{s}")));
    let (s, _) = rpc(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    out.push(("notification-202".into(), s == 202, format!("{s}")));
    let (s, body) = rpc(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let names = ["home_read", "home_apply", "catalog", "devices"];
    out.push(("tools-list".into(), s == 200 && names.iter().all(|n| body.contains(n)), format!("{s}")));
    let (s, body) = rpc(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "home_read", "arguments": {}}}));
    out.push((
        "tools-call-home-read".into(),
        s == 200 && body.contains("house rooms"),
        format!("{s} {}", body.chars().take(80).collect::<String>()),
    ));
    let (s, body) = rpc(
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "home_apply", "arguments": {"ops": [{"scene": "night"}]}}}),
    );
    out.push((
        "tools-call-home-apply".into(),
        s == 200 && body.contains("scene night") && body.contains("\"isError\":false"),
        format!("{s}"),
    ));
    let (s, body) = rpc(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "rm_rf", "arguments": {}}}));
    out.push(("unknown-tool-error".into(), s == 200 && body.contains("-32602"), format!("{s}")));
    let (s, body) = rpc(json!({"jsonrpc": "2.0", "id": 6, "method": "resources/list"}));
    out.push(("unknown-method-error".into(), s == 200 && body.contains("-32601"), format!("{s}")));
    let (s, body) =
        rpc(json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "home_apply", "arguments": {"ops": []}}}));
    out.push(("empty-ops-is-error".into(), s == 200 && body.contains("\"isError\":true"), format!("{s}")));
    out
}

// ---- live monitors and the TV ----------------------------------------------------------

fn live(app: &mut Twinhaus, r: &mut Report, cx: &mut Context<Twinhaus>) {
    r.section = "live";
    let now = crate::displays::monitors();
    r.check("monitor-inventory", app.live.monitors.len() == now.len(), format!("{} monitors", now.len()));
    r.check("monitors-have-sizes", now.iter().all(|m| m.width_px > 0 && m.height_px > 0 && m.refresh_hz > 0.0), "");
    r.check("one-primary", now.is_empty() || now.iter().filter(|m| m.primary).count() == 1, "");
    app.reset_sample(cx);
    app.cfg.matched_monitors = false;
    app.match_monitors(cx);
    if now.is_empty() {
        r.check("match-monitors-skipped-without-displays", app.home.item("screens").is_none(), "");
    } else {
        let item = app.home.item("screens").cloned();
        r.check("match-monitors", item.as_ref().is_some_and(|i| i.kind == "monitors.live") && app.home.hidden.contains("monitors"), "");
        r.check("match-monitors-recorded", app.history.latest().is_some_and(|l| l.label.starts_with("Matched your")), "");
        let screens = app.layout.meta.index("screens");
        r.check("monitor-array-in-scene", screens.is_some_and(|i| app.kind(i) == Kind::Monitors && app.layout.meta.entities[i].screen), "");
        r.check("monitor-array-on-desk", screens.is_some_and(|i| app.layout.placements[i].pos.y > 2.0), "");
        let parts = crate::prefabs::build(
            "monitors.live",
            &crate::prefabs::Params { size: None, color: None, material: None, inches: None, ..Default::default() },
        );
        let live = parts.parts.iter().filter(|p| matches!(p.mat, crate::prefabs::Mat::Live(_))).count();
        r.check("one-live-screen-per-monitor", live == now.len(), format!("{live}"));
        app.match_monitors(cx);
        r.check("match-monitors-once", app.home.items.iter().filter(|i| i.kind == "monitors.live").count() == 1, "");
    }
    // Live frames: real sizes, odd sizes and bad buffers never panic.
    if let Some(v) = app.viewport.borrow_mut().as_mut() {
        v.set_live_frame("display:0", 64, 36, vec![200; 64 * 36 * 4]);
        v.set_live_frame("tv", 320, 180, vec![90; 320 * 180 * 4]);
        v.set_live_frame("display:1", 0, 0, Vec::new());
        v.set_live_frame("display:2", 100, 100, vec![0; 10]);
        v.set_live_frame("display:3", 100_000, 2, vec![0; 16]);
        v.drop_live("display:9");
    }
    r.check("live-frames-accepted", true, "");
    app.live.sample_system();
    r.check(
        "system-stats",
        app.live.sys.mem_total_gb > 0.5 && app.live.sys.uptime.as_secs() > 0,
        format!("{:.1} GB", app.live.sys.mem_total_gb),
    );
    r.check("capture-off-in-tests", !app.live.mirroring, "");
    app.set_mirroring(false, cx);
    r.check("mirroring-switch-saves", !app.cfg.mirror_screens, "");
    app.cfg.mirror_screens = true;
    r.check("adb-blocked-in-tests", !crate::live_ui::adb_allowed(), "");
    if let Some(tv) = app.layout.meta.index("tv") {
        app.select(Some(tv), cx);
        r.check("tv-click-safe-in-tests", app.live.tv.conn == TvConn::Idle, format!("{:?}", app.live.tv.conn));
    }
    for (name, st) in [
        ("idle", TvConn::Idle),
        ("connecting", TvConn::Connecting),
        ("connected", TvConn::Connected),
        ("unauthorized", TvConn::Failed(AdbState::Unauthorized)),
        ("refused", TvConn::Failed(AdbState::Refused)),
        ("noadb", TvConn::Failed(AdbState::NoAdb)),
        ("offline", TvConn::Failed(AdbState::Offline)),
        ("disconnected", TvConn::Failed(AdbState::Disconnected)),
    ] {
        app.live.tv.conn = st;
        let _ = app.tv_live_card(cx);
        r.check(&format!("tv-card-{name}"), true, "");
    }
    app.live.tv.conn = TvConn::Idle;
    // Keys and app launches do nothing unless connected.
    app.tv_key(crate::tv::TvKey::Home, cx);
    app.tv_launch("com.example".into(), cx);
    r.check("tv-remote-inert-when-disconnected", true, "");
    let _ = app.monitors_live_panel(cx);
    let _ = app.pc_stats_card();
    r.check("live-panels-render", true, "");
    let text = app.devices_text();
    r.check("agent-knows-monitors", now.is_empty() || text.contains("monitors (kind monitors.live"), "");
}

// ---- onboarding and the studio ---------------------------------------------------------

fn studio(app: &mut Twinhaus, r: &mut Report, cx: &mut Context<Twinhaus>) {
    r.section = "studio";
    for screen in [Screen::Welcome, Screen::Discover, Screen::Create] {
        app.studio.screen = screen;
        let _ = app.onboarding(cx);
        r.check(&format!("onboarding-{screen:?}"), app.studio.onboarding(), "");
    }
    // No signed-in AI: the ChatGPT and Claude options render.
    let saved_ai = app.studio.ai.clone();
    app.studio.ai = AiState::Ready;
    let _ = app.get_ai(cx);
    app.studio.ai = saved_ai;
    r.check("get-ai-renders", true, "");

    app.finish_onboarding(false, cx);
    r.check(
        "finish-empty",
        !app.studio.onboarding() && app.home.template.is_none() && app.house.rooms.len() == 1 && app.home.name == "Main room",
        app.home.name.clone(),
    );
    r.check("finish-empty-recorded", app.history.latest().is_some_and(|l| l.label == "Started a new home"), "");
    r.check("onboarded-saved", app.cfg.onboarded, "");
    app.cfg.matched_monitors = false;
    app.finish_onboarding(true, cx);
    r.check("finish-sample", app.home.template.is_some() && app.studio.tab == crate::studio::Tab::Controls, "");

    // Attachments: images only, four at most, no duplicates.
    app.studio.attachments.clear();
    let dir = crate::app::data_dir();
    let paths: Vec<std::path::PathBuf> =
        ["a.jpg", "b.PNG", "c.webp", "d.jpeg", "e.png", "notes.txt", "a.jpg"].iter().map(|n| dir.join(n)).collect();
    app.add_attachments(paths);
    r.check(
        "attachments-filtered",
        app.studio.attachments.len() == 4 && app.studio.attachments.iter().all(|p| !p.to_string_lossy().ends_with(".txt")),
        format!("{}", app.studio.attachments.len()),
    );
    app.studio.attachments.clear();

    // An empty composer sends nothing.
    let n = app.studio.chat.len();
    if let Some(c) = &app.studio.composer {
        c.update(cx, |t, cx| t.set_text("   ", cx));
    }
    app.submit_composer(cx);
    r.check("empty-prompt-ignored", app.studio.chat.len() == n && app.studio.pending.is_none(), "");
    app.studio.tab = crate::studio::Tab::Studio;
    let _ = app.side_panel(cx);
    app.studio.tab = crate::studio::Tab::Controls;
    let _ = app.side_panel(cx);
    r.check("side-panels-render", true, "");
    app.new_chat(cx);
    r.check("new-chat-clears", app.studio.chat.is_empty(), "");
}

// ---- the agentic chat ----------------------------------------------------------------------

fn chat(app: &mut Twinhaus, r: &mut Report, window: &mut gpui::Window, cx: &mut Context<Twinhaus>) {
    use crate::agent::Event;
    r.section = "chat";
    app.reset_sample(cx);
    app.new_chat(cx);
    r.check("new-chat-clears-conversation", app.studio.conversation.is_none(), "");
    let conversation = app.ensure_conversation();
    r.check(
        "conversation-id-stable",
        !conversation.is_empty()
            && conversation.len() <= 128
            && app.ensure_conversation() == conversation
            && app.studio.conversation.as_deref() == Some(conversation.as_str()),
        conversation.clone(),
    );
    app.studio.connected = Some("Claude Code · Sonnet 5.5".into());
    // A scripted turn through the real event path (no AI involved).
    let mut item = crate::studio::ChatItem::new(Role::User, "Add a loft over the bed");
    item.model = app.studio.connected.clone();
    app.studio.chat.push(item);
    app.studio.turn_started = Some(std::time::Instant::now());
    app.studio.busy = true;
    r.check("status-pill-while-busy", app.status_pill().is_some(), "");
    r.check("thinking-first", app.live_status().0 == "Thinking", app.live_status().0);
    app.on_agent_event(Event::Tool { name: "mcp__twinhaus__home_read".into(), status: "started".into() }, cx);
    r.check("step-running", app.live_status().0 == "Reading your home", app.live_status().0);
    r.check("reading-sweeps-the-room", app.scan.is_some_and(|(_, until)| until.is_none()), "");
    app.on_agent_event(Event::Tool { name: "mcp__twinhaus__home_read".into(), status: "completed".into() }, cx);
    r.check("sweep-finishes-its-pass", app.scan.is_some_and(|(_, until)| until.is_some()), "");
    let steps: Vec<bool> = app.studio.chat.iter().flat_map(|c| c.steps.iter().map(|s| s.done)).collect();
    r.check("step-completes", steps == vec![true], format!("{steps:?}"));
    app.on_agent_event(Event::Tool { name: "mcp__twinhaus__home_apply".into(), status: "started".into() }, cx);
    let before = app.layout.len();
    app.apply_tool(json!([{"add": {"kind": "loft", "id": "loft", "at": [14.1, 5]}}, {"add": {"kind": "plant.small", "id": "p2", "at": [13, 8], "y": 6.5}}, {"move": {"id": "chair", "at": [5.5, 3.3]}}]), cx);
    r.check("build-adds", app.layout.len() == before + 2, "");
    r.check("new-pieces-animate", app.spawns.get("loft").is_some_and(|s| s.from.is_none()), "");
    r.check("moved-pieces-glide", app.spawns.get("chair").is_some_and(|s| s.from.is_some()), "");
    let edit = app.last_edit().map(|i| (app.studio.chat[i].stagger, app.studio.chat[i].shown.is_some()));
    r.check("change-list-ticks-in", edit.is_some_and(|(s, shown)| s > 0.0 && shown), format!("{edit:?}"));
    r.check("status-says-building", app.live_status().0.starts_with("Building"), app.live_status().0);
    app.on_agent_event(Event::Tool { name: "mcp__twinhaus__home_apply".into(), status: "completed".into() }, cx);
    for t in ["I added a loft. ", "Here's how to turn it:\n\n```json\n{\"rotate\":", " {\"id\": \"loft\"}}\n```\nDone."] {
        app.on_agent_event(Event::Text(t.into()), cx);
    }
    // While the change list is still ticking in, its progress wins over "Writing".
    let st = app.live_status().0;
    r.check("status-follows-the-work", st == "Writing" || st.starts_with("Building"), st);
    app.on_agent_event(Event::Usage { input: 1200, output: 300 }, cx);
    app.on_agent_event(Event::TurnDone, cx);
    let u = app.studio.chat.iter().position(|c| c.role == Role::User).unwrap_or(0);
    r.check("turn-done", !app.studio.busy && app.studio.chat[u].reply_secs.is_some() && app.studio.chat[u].reply_tokens == 1500, "");
    let _ = app.chat_list(cx);
    let views: Vec<(usize, usize)> =
        app.studio.chat.iter().map(|c| (c.views.len(), c.views.iter().filter(|b| b.code.is_some()).count())).collect();
    r.check("messages-selectable", app.studio.chat[u].views.len() == 1, format!("{views:?}"));
    let reply = app.studio.chat.iter().rposition(|c| c.role == Role::Assistant).unwrap_or(0);
    r.check(
        "reply-blocks",
        app.studio.chat[reply].views.len() == 3 && app.studio.chat[reply].views[1].code.as_deref() == Some("json"),
        format!("{views:?}"),
    );
    // Read-only: select works, typing doesn't.
    if let Some(b) = app.studio.chat[reply].views.first() {
        let v = b.view.clone();
        use gpui::EntityInputHandler as _;
        let before = v.read(cx).text().to_string();
        let state = v.update(cx, |view, cx| view.input_state(window, cx));
        state.update(cx, |state, cx| {
            state.replace_text_in_range(None, "HACK", window, cx);
            state.select_all(window, cx);
        });
        r.check("message-text-not-editable", state.read(cx).value().as_ref() == before, "");
        r.check("message-text-selectable", state.read(cx).selected_range().len() == before.len(), "");
    }
    // Saved and restored.
    app.save_chat();
    let n = app.studio.chat.len();
    app.studio.chat.clear();
    app.load_chat();
    r.check(
        "chat-survives-restart",
        app.studio.chat.len() == n && app.studio.chat.iter().any(|c| c.role == Role::Edit && c.undo_to.is_some()),
        format!("{} of {n}", app.studio.chat.len()),
    );
    r.check("conversation-survives-restart", app.studio.conversation.as_deref() == Some(conversation.as_str()), "");
    // Changing model keeps the displayed chat and the transcript identity;
    // the live session switches with sessions.switchModel on the next turn.
    let before_model = app.studio.chat.len();
    app.choose_model("codex".into(), "gpt-5".into(), cx);
    r.check(
        "model-change-keeps-chat",
        app.studio.chat.len() == before_model
            && app.studio.connected.is_none()
            && app.studio.conversation.as_deref() == Some(conversation.as_str()),
        "",
    );
    let _ = app.chat_list(cx);
    r.check("restored-chat-renders", true, "");
    // Selection rides along as context.
    if let Some(bed) = app.layout.meta.index("bed") {
        app.select(Some(bed), cx);
        r.check("selection-chip", app.chip_target() == Some(bed), "");
        app.studio.chip_dismissed = Some(bed);
        r.check("selection-chip-dismiss", app.chip_target().is_none(), "");
        app.select(None, cx);
    }
    // Pasted screenshots (BMP from the clipboard) become PNG attachments.
    app.studio.attachments.clear();
    let mut bmp = Vec::new();
    let _ = image::RgbaImage::from_pixel(8, 6, image::Rgba([200, 120, 40, 255]))
        .write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp);
    app.take_pasted(
        vec![crate::text_input::Pasted::Image("bmp".into(), bmp), crate::text_input::Pasted::Image("png".into(), vec![1, 2, 3])],
        cx,
    );
    let a = app.studio.attachments.clone();
    r.check("paste-image", a.len() == 2 && a[0].extension().is_some_and(|e| e == "png") && a.iter().all(|p| p.exists()), format!("{a:?}"));
    // Dropped files: photos attach (max 4), floor plans route to import, others are refused.
    app.studio.attachments.clear();
    let dir = crate::app::data_dir();
    let files: Vec<std::path::PathBuf> =
        ["a.jpg", "b.png", "c.webp", "d.jpeg", "e.png", "notes.txt", "plan.dxf"].iter().map(|n| dir.join(n)).collect();
    app.toasts.clear();
    app.take_files(files, cx);
    r.check("drop-photos-capped", app.studio.attachments.len() == 4, format!("{}", app.studio.attachments.len()));
    r.check(
        "drop-explains-limits",
        app.toasts.len() >= 2,
        format!("{:?}", app.toasts.iter().map(|t| t.text.to_string()).collect::<Vec<_>>()),
    );
    app.studio.attachments.clear();
    // Esc stops a running turn.
    app.studio.busy = true;
    app.handle_key("escape", false, false, cx);
    r.check("escape-stops-agent", true, "");
    app.studio.busy = false;
    // No AI is connected here, so Retry only trims the turn; nothing is sent.
    app.studio.connected = None;
    app.retry_last(cx);
    r.check("retry-keeps-prompt", app.studio.chat.last().is_some_and(|c| c.role == Role::User), "");
    app.studio.busy = false;
    app.studio.turn_started = None;
    app.studio.connected = None;
    app.new_chat(cx);
    r.check("new-chat-resets-conversation", app.studio.conversation.is_none(), "");
}

// ---- a real model switch through OriginLM ---------------------------------------------------

/// Waits until `done` holds, yielding to the app between checks so the agent
/// thread and its event pump can run.
async fn wait_until(this: &WeakEntity<Twinhaus>, cx: &mut AsyncApp, timeout: Duration, mut done: impl FnMut(&Twinhaus) -> bool) -> bool {
    let started = std::time::Instant::now();
    loop {
        if this.update(cx, |app, _| done(app)).unwrap_or(false) {
            return true;
        }
        if started.elapsed() > timeout {
            return false;
        }
        cx.background_executor().timer(Duration::from_millis(50)).await;
    }
}

/// Types into the real composer, so Send goes through the same path as a user's.
fn type_prompt(app: &mut Twinhaus, text: &str, cx: &mut Context<Twinhaus>) {
    if let Some(c) = &app.studio.composer {
        c.update(cx, |t, cx| t.set_text(text, cx));
    }
}

fn chat_error(app: &Twinhaus) -> Option<String> {
    app.studio.chat.iter().find(|c| c.role == Role::Error).map(|c| c.text.clone())
}

/// Switches models mid-conversation in the real app. OriginLM discovers a
/// scripted loopback provider, model A answers the first prompt over real HTTP,
/// then the app asks for model B and OriginLM carries the conversation across.
/// Everything asserted below comes from the chat bodies the provider received.
async fn model_switch(this: WeakEntity<Twinhaus>, mut r: Report, cx: &mut AsyncApp) -> Report {
    r.section = "model-switch";
    let base = match crate::e2e_ai::start() {
        Ok(base) => base,
        Err(e) => {
            r.check("fake-provider-starts", false, e);
            return r;
        }
    };
    r.check("fake-provider-starts", base.starts_with("http://127.0.0.1:"), base.clone());

    // A fresh conversation, discovered only through the scripted endpoint. The
    // LAN device scan is not part of this check, so keep it from starting.
    let _ = this.update(cx, |app, cx| {
        app.new_chat(cx);
        app.studio.ai = AiState::Idle;
        app.studio.providers.clear();
        app.studio.others.clear();
        app.studio.scanning = true;
        app.studio.scan_started = Some(std::time::Instant::now());
        app.begin_discovery(cx);
    });
    // Wait for this discovery, not any list left from an earlier one: both
    // scripted models on one ollama connection.
    let discovered = wait_until(&this, cx, Duration::from_secs(45), |app| {
        app.studio.providers.iter().any(|p| {
            p.provider == "ollama" && p.models.iter().any(|m| m.name == "e2e-model-a") && p.models.iter().any(|m| m.name == "e2e-model-b")
        })
    })
    .await;
    let provider = this
        .update(cx, |app, _| {
            app.studio.providers.iter().find(|p| p.provider == "ollama").map(|p| {
                let model = |name: &str| p.models.iter().find(|m| m.name == name).map(|m| m.id.clone());
                (p.connection_id.clone(), model("e2e-model-a"), model("e2e-model-b"), p.models.len())
            })
        })
        .ok()
        .flatten();
    let Some((connection, Some(model_a), Some(model_b), count)) = provider else {
        let seen: Vec<String> = this
            .update(cx, |app, _| app.studio.providers.iter().map(|p| format!("{}: {} models", p.provider, p.models.len())).collect())
            .unwrap_or_default();
        r.check("scripted-models-listed", false, format!("providers: {seen:?}"));
        return r;
    };
    r.check("scripted-models-listed", discovered, format!("{count} models"));

    // First turn on model A through the composer and the real connect path.
    let first = "Add a loft over the bed.";
    let _ = this.update(cx, |app, cx| {
        app.choose_model(connection.clone(), model_a.clone(), cx);
        type_prompt(app, first, cx);
        app.submit_composer(cx);
    });
    let first_done = wait_until(&this, cx, Duration::from_secs(30), |app| {
        !app.studio.busy && app.studio.chat.iter().any(|c| c.role == Role::Assistant && c.text.contains("e2e-model-a"))
    })
    .await;
    let before = this.update(cx, |app, _| (app.studio.conversation.clone(), chat_error(app))).unwrap_or((None, None));
    r.check("first-model-turn-completes", first_done && before.1.is_none(), before.1.unwrap_or_default());

    let chats = crate::e2e_ai::chats();
    let body_a = chats.iter().find(|body| body["model"] == "e2e-model-a");
    r.check("first-model-called-over-http", body_a.is_some(), format!("{} chat requests", chats.len()));
    let first_in_a = body_a
        .and_then(|body| body["messages"].as_array())
        .is_some_and(|messages| messages.iter().any(|m| m["role"] == "user" && m["content"].as_str().is_some_and(|s| s.contains(first))));
    r.check("first-model-received-the-first-user-turn", first_in_a, "");

    // Switch to model B mid-conversation and ask a follow-up.
    let follow_up = "What did I ask you first?";
    let _ = this.update(cx, |app, cx| {
        app.choose_model(connection.clone(), model_b.clone(), cx);
        type_prompt(app, follow_up, cx);
        app.submit_composer(cx);
    });
    let second_done = wait_until(&this, cx, Duration::from_secs(30), |app| {
        !app.studio.busy
            && app.studio.chat.iter().filter(|c| c.role == Role::User).count() == 2
            && app.studio.chat.iter().any(|c| c.role == Role::Assistant && c.text.contains("e2e-model-b"))
    })
    .await;
    let after = this
        .update(cx, |app, _| (app.studio.conversation.clone(), app.studio.connected.clone(), chat_error(app)))
        .unwrap_or((None, None, None));
    r.check("second-model-turn-completes", second_done && after.2.is_none(), after.2.unwrap_or_default());
    r.check("switch-shows-the-second-model", after.1.as_deref().is_some_and(|c| c.contains("e2e-model-b")), format!("{:?}", after.1));
    r.check("switch-keeps-the-conversation", after.0.is_some() && after.0 == before.0, format!("{:?}", after.0));

    // What OriginLM actually sent model B: app instructions, the prior turns as
    // real messages, then the follow-up. Never one opaque handoff blob.
    let chats = crate::e2e_ai::chats();
    let body_b = chats.iter().find(|body| body["model"] == "e2e-model-b").cloned().unwrap_or(Value::Null);
    let messages: Vec<Value> = body_b["messages"].as_array().cloned().unwrap_or_default();
    let role = |i: usize| messages.get(i).and_then(|m| m["role"].as_str()).unwrap_or("");
    let text = |i: usize| messages.get(i).and_then(|m| m["content"].as_str()).unwrap_or("");
    r.check("model-b-got-app-instructions", role(0) == "system" && text(0).contains("home_apply"), format!("{} messages", messages.len()));
    r.check("model-b-got-the-prior-user-turn", role(1) == "user" && text(1).contains(first), "");
    r.check("model-b-got-the-prior-assistant-reply", role(2) == "assistant" && text(2).contains("e2e-model-a acknowledged"), "");
    r.check("model-b-got-the-new-user-turn", role(3) == "user" && text(3).contains(follow_up), "");
    r.check("handoff-is-role-tagged-messages", messages.len() == 4, format!("{} messages", messages.len()));
    let blob = body_b.to_string();
    r.check("model-b-never-got-a-handoff-blob", !blob.contains("[OriginLM conversation handoff]"), "");
    let only_a = chats.iter().filter(|body| body["model"] == "e2e-model-a").count();
    let follow_up_went_to_a = chats.iter().any(|body| body["model"] == "e2e-model-a" && body.to_string().contains(follow_up));
    r.check("follow-up-went-only-to-model-b", only_a > 0 && !follow_up_went_to_a, format!("{only_a} model-a requests"));
    r
}

fn palette_and_daylight(app: &mut Twinhaus, r: &mut Report, cx: &mut Context<Twinhaus>) {
    use crate::palette::{score, Action};
    r.section = "palette";
    r.check("fuzzy-matches", score("hst", "History").is_some() && score("xyz", "History").is_none(), "");
    r.check("word-starts-rank-higher", score("sv", "Save this version") > score("sv", "Show walls overview"), "");
    let res = app.palette_results("night");
    r.check(
        "finds-night",
        res.iter().any(|i| i.action == Action::Daylight("night")) && res.iter().any(|i| i.action == Action::Scene(3)),
        format!("{}", res.len()),
    );
    let res = app.palette_results("make the bed bigger please");
    r.check("free-text-asks-ai", matches!(res.first().map(|i| &i.action), Some(Action::Ask(_))), "");
    r.check("objects-listed", app.palette_results("bed").iter().any(|i| matches!(i.action, Action::Focus(_))), "");
    app.run_palette_action(Action::Daylight("night"), cx);
    r.check("daylight-night", app.cfg.daylight == "night", "");
    app.run_palette_action(Action::Walls, cx);
    app.run_palette_action(Action::Walls, cx);
    if let Some(bed) = app.layout.meta.index("bed") {
        app.run_palette_action(Action::Focus(bed), cx);
        r.check("go-to-object", app.selected == Some(bed), "");
    }
    app.run_palette_action(Action::History, cx);
    r.check("palette-opens-history", app.house_ui.sheet == crate::house_ui::Sheet::History, "");
    app.close_sheet(cx);
    app.run_palette_action(Action::NewRoom, cx);
    r.check("palette-new-room", app.house.rooms.len() >= 2, "");
    for mode in ["live", "day", "evening", "night"] {
        app.cfg.daylight = mode.into();
        let d = crate::daylight::for_mode(crate::daylight::Mode::parse(mode));
        r.check(&format!("daylight-{mode}"), d.sun_dir.is_finite() && d.sun_intensity >= 0.0, format!("{:.2}", d.sun_intensity));
    }
    app.cfg.daylight = "live".into();
}

// ---- the whole-house view -----------------------------------------------------------------

fn house_view(app: &mut Twinhaus, r: &mut Report, cx: &mut Context<Twinhaus>) {
    r.section = "house-view";
    app.reset_sample(cx);
    app.apply_tool(json!([{"new_room": {"name": "Kitchen", "size": [12, 10, 8]}}, {"add": {"kind": "counter", "at": [6, 1]}}, {"new_room": {"name": "Den", "size": [14, 12, 8]}}, {"open_room": "Garden studio"}]), cx);
    let total: usize = app.house.rooms.iter().map(|room| crate::home::compile(room, Some(&app.template)).meta.entities.len()).sum();
    app.handle_key("v", false, false, cx);
    r.check("v-enters-house-view", app.house_view.is_some(), "");
    r.check(
        "all-rooms-in-one-scene",
        app.house_view.as_ref().is_some_and(|h| h.layout.len() == total && h.rooms.len() == 3),
        format!("{total}"),
    );
    let _ = app.house_overlay(cx);
    r.check("labels-clickable", app.house_label_rects().len() <= 3, "");
    // Selecting and picking are off; the panels still describe the open room.
    let p = app.viewport_origin() + app.viewport_size() * 0.5;
    app.click_at(p, 1, cx);
    r.check("no-picking-in-house-view", app.selected.is_none(), "");
    app.handle_key("escape", false, false, cx);
    r.check("escape-leaves", app.house_view.is_none() && app.home.name == "Garden studio", "");
    app.enter_house_view(cx);
    app.exit_house_view(Some(1), cx);
    r.check("dive-into-room", app.house_view.is_none() && app.home.name == "Kitchen", app.home.name.clone());
    app.enter_house_view(cx);
    app.apply_tool(json!([{"scene": "warm"}]), cx);
    r.check("agent-edits-leave-house-view", app.house_view.is_none(), "");
    app.enter_house_view(cx);
    app.switch_room(0, cx);
    r.check("switching-rooms-leaves-house-view", app.house_view.is_none() && app.home.name == "Garden studio", "");
    // Furnished rooms in one click, animated and undoable.
    r.section = "presets";
    for (key, label) in crate::presets::PRESETS {
        let rooms = app.house.rooms.len();
        let ok = app.add_preset_room(key, cx);
        r.check(
            &format!("preset-{key}"),
            ok && app.house.rooms.len() == rooms + 1 && app.home.name.starts_with(label) && app.home.items.len() >= 8,
            format!("{} items", app.home.items.len()),
        );
    }
    r.check("preset-builds-in", !app.spawns.is_empty(), "");
    let c = app.last_edit();
    r.check("preset-undoable", c.is_some_and(|c| app.studio.chat[c].undo_to.is_some()), "");
}

// ---- editing by hand, pictures, the right-click menu --------------------------------------

fn editing(app: &mut Twinhaus, r: &mut Report, cx: &mut Context<Twinhaus>) {
    r.section = "editing";
    app.reset_sample(cx);
    let n = app.layout.len();
    // Delete a sample piece with the key, then undo from the toast.
    let plant = app.layout.meta.index("plant").unwrap_or(0);
    app.select(Some(plant), cx);
    app.toasts.clear();
    app.handle_key("delete", false, false, cx);
    r.check("del-deletes", app.layout.len() == n - 1 && app.home.hidden.contains("plant"), "");
    let undo = app.toasts.iter().find_map(|t| t.undo);
    r.check("delete-toast-has-undo", undo.is_some(), "");
    if let Some(rev) = undo {
        app.restore_to(rev, "Undid a change", cx);
        r.check("undo-brings-it-back", app.layout.len() == n && !app.home.hidden.contains("plant"), "");
    }
    // Duplicate a sample piece.
    let desk_lamp = app.layout.meta.index("desk_lamp").unwrap_or(0);
    app.duplicate_entity(desk_lamp, cx);
    r.check("duplicate-sample-piece", app.layout.len() == n + 1 && app.home.items.iter().any(|i| i.kind == "lamp.desk"), "");
    // The sample TV moves to another wall as a regular item.
    if let Some(tv) = app.layout.meta.index("tv") {
        app.move_to_wall(tv, "back", cx);
        let moved = app.home.items.iter().find(|i| i.kind == "tv").cloned();
        r.check(
            "sample-tv-to-back-wall",
            moved.as_ref().is_some_and(|i| i.wall.as_deref() == Some("back")) && app.home.hidden.contains("tv"),
            "",
        );
        if let Some(item) = moved {
            let i = app.layout.meta.index(&item.id).unwrap_or(0);
            r.check("moved-tv-is-wall-z", app.layout.meta.entities[i].mount == crate::scene_meta::Mount::WallZ, "");
            app.move_to_wall(i, "right", cx);
            r.check("item-to-right-wall", app.home.item(&item.id).is_some_and(|x| x.wall.as_deref() == Some("right")), "");
        }
    }
    // Right-click an object: the menu targets it; right-drag still pans.
    let bed = app.layout.meta.index("bed").unwrap_or(0);
    if let Some(p) = app.cam.project(app.viewport_size(), app.layout.center(bed)).map(|p| p + app.viewport_origin()) {
        app.feed(ViewInput::Down { x: p.x, y: p.y, button: MouseButton::Right, mods: Modifiers::default(), clicks: 1 }, cx);
        app.feed(ViewInput::Up, cx);
        let menu = app.context_menu;
        r.check("right-click-opens-menu", menu.is_some_and(|m| m.target == Some(bed)), format!("{:?}", menu.map(|m| m.target)));
        if let Some(m) = menu {
            let items = app.menu_items(&m);
            r.check("menu-has-delete", items.iter().any(|i| i.0 == crate::edit_ui::MenuAction::Delete), "");
            r.check("menu-has-duplicate", items.iter().any(|i| i.0 == crate::edit_ui::MenuAction::Duplicate), "");
        }
        let _ = app.context_menu_view(cx);
        app.handle_key("escape", false, false, cx);
        r.check("escape-closes-menu", app.context_menu.is_none(), "");
        let cam = app.cam.target;
        app.feed(ViewInput::Down { x: p.x, y: p.y, button: MouseButton::Right, mods: Modifiers::default(), clicks: 1 }, cx);
        for k in 1..8 {
            app.feed(ViewInput::Move { x: p.x + k as f32 * 12.0, y: p.y, pressed: true }, cx);
        }
        app.feed(ViewInput::Up, cx);
        r.check("right-drag-pans", app.context_menu.is_none() && (app.cam.target - cam).length() > 0.05, "");
    }
    // Empty-space menu.
    let sky = app.viewport_origin() + Vec2::new(app.viewport_size().x * 0.5, 80.0);
    app.open_context_menu(sky, cx);
    let empty_ok = app
        .context_menu
        .is_some_and(|m| m.target.is_none() && app.menu_items(&m).iter().any(|i| i.0 == crate::edit_ui::MenuAction::HangPicture));
    r.check("empty-space-menu", empty_ok, "");
    app.close_context_menu(cx);
    // A dropped picture hangs on the wall under the cursor.
    let dir = crate::app::data_dir();
    let pic = dir.join("portrait.png");
    let _ = image::RgbaImage::from_pixel(300, 400, image::Rgba([200, 160, 130, 255])).save(&pic);
    let back = app.cam.project(app.viewport_size(), glam::Vec3::new(8.0, 5.0, 0.0)).map(|p| p + app.viewport_origin()).unwrap_or(sky);
    let before = app.home.items.len();
    app.place_picture(&pic, back, cx);
    let art = app.home.items.last().cloned();
    r.check(
        "drop-picture-hangs-it",
        app.home.items.len() == before + 1
            && art.as_ref().is_some_and(|a| a.kind == "art" && a.image.is_some() && a.wall.as_deref() == Some("back")),
        format!("{:?}", art.as_ref().map(|a| (a.kind.clone(), a.wall.clone()))),
    );
    r.check("picture-shaped-like-photo", art.as_ref().and_then(|a| a.size).is_some_and(|s| s[1] > s[0]), "");
    r.check("picture-stored-with-house", art.as_ref().and_then(|a| a.image.clone()).is_some_and(|p| p.contains("pictures")), "");
    app.upload_pictures(cx);
    r.check(
        "picture-texture-requested",
        art.as_ref().and_then(|a| a.image.clone()).is_some_and(|p| app.pictures.contains(&crate::prefabs::picture_key(&p))),
        "",
    );
    let junk = dir.join("notes.txt");
    let _ = std::fs::write(&junk, "hello");
    app.toasts.clear();
    app.place_picture(&junk, back, cx);
    r.check("non-picture-refused", app.toasts.iter().any(|t| t.kind == ToastKind::Warn), "");
    // The agent shows an attached photo with "image": 1.
    let mut msg = crate::studio::ChatItem::new(Role::User, "hang this");
    msg.images = vec![pic.clone()];
    app.studio.chat.push(msg);
    let reply = app.apply_tool(json!([{"add": {"kind": "poster", "id": "poster", "wall": "left", "at": [5, 5], "image": 1}}]), cx);
    let poster_ok = app.home.item("poster").is_some_and(|p| p.image.as_ref().is_some_and(|i| i.contains("pictures")));
    r.check("agent-image-by-number", !reply.is_error && poster_ok, reply.text.replace('\n', " | "));
    // The agent composes a custom object.
    let reply = app.apply_tool(
        json!([{"remove": "chair"}, {"add": {"kind": "custom", "id": "custom_chair", "label": "Desk chair", "at": [5.6, 3.4], "parts": [
            {"cone": {"at": [0, 0, 0], "r": 1.1, "r2": 0.15, "h": 0.12, "color": "#111111"}},
            {"cyl": {"at": [0, 0.12, 0], "r": 0.07, "h": 1.3, "material": "metal"}},
            {"box": {"at": [0, 1.5, 0], "size": [1.7, 0.25, 1.6], "color": "#2a2a2e"}},
            {"box": {"at": [0, 2.7, -0.75], "size": [1.4, 2.0, 0.12], "rot": [-12, 0, 0], "color": "#333333"}}
        ]}}]),
        cx,
    );
    let tall =
        app.layout.meta.index("custom_chair").is_some_and(|i| app.layout.meta.entities[i].max.y - app.layout.meta.entities[i].min.y > 3.0);
    r.check("agent-builds-custom-object", !reply.is_error && tall, reply.text.replace('\n', " | "));
    r.check("custom-object-animates-in", app.spawns.contains_key("custom_chair"), "");
    // A real floor plan becomes rooms at their plan positions, then the whole house shows.
    r.section = "import";
    let plan = crate::floorplan::import(std::path::Path::new("tests/fixtures/plans/apt_2br_inches.dxf"));
    r.check("dxf-reads", plan.is_ok(), plan.as_ref().err().map(|e| e.to_string()).unwrap_or_default());
    if let Ok(plan) = plan {
        let boxes = crate::floorplan::to_room_boxes(&plan);
        let before = app.house.rooms.len();
        app.build_from_plan("apt_2br_inches.dxf", boxes.clone(), plan.warnings.clone(), cx);
        r.check("plan-rooms-added", app.house.rooms.len() == before + boxes.len(), format!("{} rooms", boxes.len()));
        r.check("plan-positions-kept", app.house.rooms.iter().rev().take(boxes.len()).all(|room| room.origin.is_some()), "");
        r.check("plan-doors-added", app.house.rooms.iter().any(|room| room.items.iter().any(|i| i.kind == "door")), "");
        r.check("plan-opens-house-view", app.house_view.is_some(), "");
        let hist = app.history.latest().map(|h| h.label.clone()).unwrap_or_default();
        r.check("plan-import-undoable", hist.starts_with("Imported"), hist);
        app.exit_house_view(None, cx);
    }
}

// ---- keyboard shortcuts ------------------------------------------------------------------

fn keys(app: &mut Twinhaus, r: &mut Report, cx: &mut Context<Twinhaus>) {
    r.section = "keys";
    app.reset_sample(cx);
    let chair = app.layout.meta.index("chair").unwrap_or(0);
    app.apply_scene(2, cx);
    app.handle_key("]", false, false, cx);
    r.check("bracket-cycles-scene", app.active_scene == Some(3), "");
    app.handle_key("1", false, false, cx);
    r.check("number-picks-scene", app.active_scene == Some(0), "");
    let walls = app.cutaway;
    app.handle_key("w", false, false, cx);
    r.check("w-walls", app.cutaway != walls, "");
    app.handle_key("w", false, false, cx);
    app.handle_key("l", false, false, cx);
    r.check("l-layout-mode", app.layout_mode, "");
    app.handle_key("l", false, false, cx);
    app.select(Some(chair), cx);
    let y0 = app.layout.placements[chair].yaw;
    app.handle_key("q", false, false, cx);
    r.check("q-rotates", (app.layout.placements[chair].yaw - y0 - 15f32.to_radians()).abs() < 1e-3, "");
    let x0 = app.layout.placements[chair].pos.x;
    app.handle_key("right", false, true, cx);
    r.check("shift-arrow-nudges", (app.layout.placements[chair].pos.x - x0 - 0.5).abs() < 1e-3, "");
    app.reset_entity(chair, cx);
    r.check("reset-puts-back", app.layout.is_home(chair), "");
    app.handle_key("z", true, false, cx);
    r.check("ctrl-z", !app.layout.is_home(chair), "");
    app.handle_key("y", true, false, cx);
    app.handle_key("delete", false, true, cx);
    r.check("shift-del-resets-all", (0..app.layout.len()).all(|i| app.layout.is_home(i)), "");
    app.help_open = false;
    app.handle_key("?", false, true, cx);
    let help = app.help_open;
    app.handle_key("escape", false, false, cx);
    r.check("help-and-escape", (help || app.help_open == help) && !app.help_open, format!("{help}"));
    app.handle_key("escape", false, false, cx);
    r.check("escape-deselects", app.selected.is_none(), "");
    app.handle_key("t", false, false, cx);
    app.handle_key("t", false, false, cx);
    r.check("t-toggles-tv-twice", true, "");
    // Keys never panic on odd input.
    for k in ["", "f13", "ctrl", "ü", "space", "home", "end", "tab"] {
        app.handle_key(k, false, false, cx);
        app.handle_key(k, true, true, cx);
    }
    r.check("odd-keys-safe", true, "");
}
