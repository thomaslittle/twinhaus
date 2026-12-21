//! `TWINHAUS_SHOW=...`: stages app states for screenshots (see `e2e.rs` for
//! the end-to-end suite).

use std::time::Duration;

#[cfg(feature = "kit-replay")]
use gpui::AppContext;
use gpui::{AsyncApp, Context, WeakEntity};

use crate::app::Twinhaus;

/// `TWINHAUS_SHOW=select=bed,grid,help,tvoff,walls`: stage a state for screenshots.
pub fn show(spec: String, cx: &mut Context<Twinhaus>) {
    cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
        cx.background_executor().timer(Duration::from_millis(1800)).await;
        let _ = this.update(cx, |app, cx| {
            let sep = if spec.contains('|') { '|' } else { ',' };
            for part in spec.split(sep) {
                let (k, v) = part.split_once('=').unwrap_or((part, ""));
                match k {
                    "select" => {
                        let i = app.layout.meta.index(v);
                        app.select(i, cx);
                    }
                    "hover" => app.hover = app.layout.meta.index(v),
                    "grid" => app.layout_mode = true,
                    "help" => app.help_open = true,
                    "walls" => app.cutaway = false,
                    "tvoff" => app.cfg.tv_on = false,
                    "tvon" => {
                        // Power the TV on after `v` ms (to capture the warm-up).
                        app.cfg.tv_on = false;
                        let ms: u64 = v.parse().unwrap_or(1000);
                        cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
                            cx.background_executor().timer(Duration::from_millis(ms)).await;
                            let _ = this.update(cx, |app, cx| app.set_tv(true, cx));
                        })
                        .detach();
                    }
                    "scene" => app.apply_scene(v.parse().unwrap_or(0), cx),
                    "focus" => {
                        if let Some(i) = app.layout.meta.index(v) {
                            app.focus_on(i, cx);
                        }
                    }
                    "yaw" => app.cam.yaw = v.parse().unwrap_or(app.cam.yaw),
                    "pitch" => app.cam.pitch = v.parse().unwrap_or(app.cam.pitch),
                    "dist" => app.cam.dist = v.parse().unwrap_or(app.cam.dist),
                    "toast" => app.toast(v.replace('_', " "), crate::app::ToastKind::Ok, cx),
                    "screen" => {
                        use crate::studio::Screen;
                        app.studio.screen = match v {
                            "welcome" => Screen::Welcome,
                            "discover" => Screen::Discover,
                            "create" => Screen::Create,
                            _ => Screen::Done,
                        };
                        if app.studio.screen != Screen::Welcome {
                            app.begin_discovery(cx);
                        }
                    }
                    "tab" => {
                        app.studio.tab = if v == "studio" { crate::studio::Tab::Studio } else { crate::studio::Tab::Controls };
                        if v == "studio" {
                            app.begin_discovery(cx);
                        }
                    }
                    "prompt" => {
                        if let Some(c) = &app.studio.composer {
                            let text = v.replace('_', " ");
                            c.update(cx, |c, cx| c.set_text(text, cx));
                        }
                    }
                    "submit" => app.submit_composer(cx),
                    // Runs an agent batch exactly as the MCP tool would.
                    "ops" => {
                        let ops: serde_json::Value = serde_json::from_str(v).unwrap_or_default();
                        let reply = app.handle_tool("home_apply", &serde_json::json!({ "ops": ops }), cx);
                        log::info!("SHOW ops -> {}", reply.text.replace('\n', " / "));
                    }
                    // Synthetic live frames (no screen capture): a coloured field
                    // with a white block in the top-left corner, to check upload,
                    // orientation and colour on every live screen.
                    "pattern" => {
                        let mut keys: Vec<String> = (0..app.live.monitors.len().max(1)).map(|i| format!("display:{i}")).collect();
                        keys.push("tv".into());
                        if let Some(vp) = app.viewport.borrow_mut().as_mut() {
                            for (k, key) in keys.iter().enumerate() {
                                let (w, h) = (320u32, 180u32);
                                let hue = k as f32 / keys.len() as f32;
                                let base = gpui::hsla(hue, 0.7, 0.45, 1.0).to_rgb();
                                let mut rgba = Vec::with_capacity((w * h * 4) as usize);
                                for y in 0..h {
                                    for x in 0..w {
                                        let corner = x < 90 && y < 50;
                                        let stripe = (x / 20) % 2 == 0 && y > 150;
                                        let c = if corner || stripe {
                                            [255, 255, 255]
                                        } else {
                                            [(base.r * 255.0) as u8, (base.g * 255.0) as u8, (base.b * 255.0) as u8]
                                        };
                                        rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
                                    }
                                }
                                vp.set_live_frame(key, w, h, rgba);
                            }
                        }
                    }
                    // Stage a TV connection state without touching a real TV.
                    "tvstate" => {
                        use crate::live::TvConn;
                        use crate::tv::AdbState;
                        app.live.tv.ip = Some("192.168.1.50".into());
                        app.live.tv.conn = match v {
                            "idle" => TvConn::Idle,
                            "connecting" => TvConn::Connecting,
                            "unauthorized" => TvConn::Failed(AdbState::Unauthorized),
                            "refused" => TvConn::Failed(AdbState::Refused),
                            "noadb" => TvConn::Failed(AdbState::NoAdb),
                            "offline" => TvConn::Failed(AdbState::Offline),
                            _ => TvConn::Failed(AdbState::Disconnected),
                        };
                    }
                    // Pretend no AI is signed in (after discovery finishes).
                    "noai" => {
                        cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
                            cx.background_executor().timer(Duration::from_millis(6000)).await;
                            let _ = this.update(cx, |app, cx| {
                                for p in &mut app.studio.providers {
                                    p.signed_in = false;
                                }
                                app.studio.providers.retain(|p| p.name.to_lowercase().contains("codex"));
                                app.studio.ai = crate::studio::AiState::Ready;
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    // A whole agent turn through the real event path, no tokens:
                    // thinking, reading, building (with the 3D animation), writing.
                    "faketurn" => {
                        let prompt = if v.is_empty() {
                            "Make the studio feel like a cabin: a pitched roof, more windows, and a reading spot by the armchair.".to_string()
                        } else {
                            v.replace('_', " ")
                        };
                        app.studio.connected = Some("Claude Code · Sonnet 5.5".into());
                        // Straight into the chat; nothing is sent to a real AI.
                        let mut item = crate::studio::ChatItem::new(crate::studio::Role::User, prompt);
                        item.model = app.studio.connected.clone();
                        app.studio.chat.push(item);
                        app.studio.tab = crate::studio::Tab::Studio;
                        app.studio.turn_started = Some(std::time::Instant::now());
                        app.studio.busy = true;
                        fake_turn(spec.contains("chat-selection"), cx);
                    }
                    "chat-selection" => {
                        let code = v == "code";
                        cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
                            use gpui::Focusable;
                            let mut ready = false;
                            for _ in 0..200 {
                                ready = this.update(cx, |app, _| !app.studio.busy && app.studio.chat.iter().any(|item| !item.views.is_empty())).unwrap_or(false);
                                if ready { break; }
                                cx.background_executor().timer(Duration::from_millis(100)).await;
                            }
                            assert!(ready, "chat selection fixture must finish its local turn");
                            let _ = this.update_in(cx, |app, window, cx| {
                                app.sync_chat_views(cx);
                                let view = app.studio.chat.iter().rev()
                                    .filter(|item| item.role == if code { crate::studio::Role::Assistant } else { crate::studio::Role::User })
                                    .flat_map(|item| item.views.iter()).find(|block| block.code.is_some() == code)
                                    .map(|block| block.view.clone()).expect("selection fixture text");
                                let state = view.update(cx, |view, cx| view.input_state(window, cx));
                                state.focus_handle(cx).focus(window, cx);
                                state.update(cx, |state, cx| state.select_all(window, cx));
                                log::info!("CHAT SELECTION READY code={code}");
                                cx.notify();
                            });
                        }).detach();
                    }
                    "palette" => {
                        let q = v.replace('_', " ");
                        cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
                            let _ = this.update_in(cx, |app, window, cx| {
                                app.open_palette(window, cx);
                                if let Some(p) = &app.palette {
                                    p.input.update(cx, |t, cx| t.set_value(q, window, cx));
                                }
                            });
                        })
                        .detach();
                    }
                    #[cfg(feature = "kit-replay")]
                    "kit-state" => {
                        let spec = v.to_string();
                        cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
                            let Ok(handle) = this.update_in(cx, |_, window, _| window.window_handle()) else {
                                return;
                            };
                            cx.background_executor().timer(Duration::from_millis(600)).await;
                            let mut ready = false;
                            for _ in 0..200 {
                                ready = this.update(cx, |app, _| !app.studio.busy).unwrap_or(false);
                                if ready { break; }
                                cx.background_executor().timer(Duration::from_millis(100)).await;
                            }
                            assert!(ready, "interactive-state capture waits for its local fixture turn");
                            let _ = cx.update_window(handle, |_, window, cx| {
                                use gpui_kit::test::{TestEventExt, TestWindowExt};
                                let (mode, id) = spec.split_once(':').expect("kit-state=mode:id");
                                let id = gpui::SharedString::from(id.to_string());
                                window.render_frame(cx);
                                window.render_frame(cx);
                                if ["light-", "dev-", "furn-"].iter().any(|prefix| id.as_ref().starts_with(prefix)) {
                                    let area = window.find("panel-scroll").bounds();
                                    let bounds = window.find(id.clone()).bounds();
                                    let delta = area.center().y - bounds.center().y;
                                    let owner = this.upgrade().expect("capture shell remains mounted");
                                    let scroll = &owner.read(cx).panel_scroll;
                                    let offset = scroll.offset();
                                    scroll.set_offset(gpui::point(offset.x, offset.y + delta));
                                    window.render_frame(cx);
                                }
                                if id.as_ref().starts_with("fold-btn-") {
                                    window.click(gpui::SharedString::from(id.as_ref().replacen("fold-btn-", "fold-", 1)), cx);
                                    window.render_frame(cx);
                                }
                                match mode {
                                    "hover" | "pressed" => {
                                        // Hover-only actions are initially transparent. Moving to
                                        // their laid-out bounds reveals their row's action group.
                                        let center = window.find(id.clone()).bounds().center();
                                        window.pointer_move(center, None, cx);
                                        window.render_frame(cx);
                                        let center = window.find(id.clone()).bounds().center();
                                        window.pointer_move(center, None, cx);
                                        window.render_frame(cx);
                                        assert!(window.find(id.clone()).visible(), "hover must reveal the capture target");
                                        if mode == "pressed" {
                                            let center = window.find(id.clone()).bounds().center();
                                            log::info!("KIT CAPTURE HELD target={id} center={center:?}");
                                            window.pointer_down(center, gpui::MouseButton::Left, cx);
                                        }
                                    }
                                    "focus" => {
                                        for _ in 0..200 {
                                            if window.find(id.clone()).focused() == Some(true) {
                                                break;
                                            }
                                            window.press("tab", cx);
                                        }
                                        assert_eq!(
                                            window.find(id.clone()).focused(),
                                            Some(true),
                                            "capture target must receive keyboard focus"
                                        );
                                    }
                                    _ => panic!("unknown Kit capture state"),
                                }
                                if mode == "focus" && ["light-", "dev-", "furn-"].iter().any(|prefix| id.as_ref().starts_with(prefix)) {
                                    let area = window.find("panel-scroll").bounds();
                                    let bounds = window.find(id.clone()).bounds();
                                    let owner = this.upgrade().expect("capture shell remains mounted");
                                    let scroll = &owner.read(cx).panel_scroll;
                                    let offset = scroll.offset();
                                    scroll.set_offset(gpui::point(offset.x, offset.y + area.center().y - bounds.center().y));
                                }
                                window.render_frame(cx);
                                let snapshot = window.find(id.clone());
                                assert_eq!(snapshot.role(), Some(gpui::Role::Button));
                                assert!(snapshot.label().is_some_and(|label| !label.is_empty()));
                                log::info!(
                                    "KIT CAPTURE STATE {mode} {id} role={:?} name={:?} disabled={:?} focused={:?}",
                                    snapshot.role(),
                                    snapshot.label(),
                                    snapshot.disabled(),
                                    snapshot.focused()
                                );
                            });
                        })
                        .detach();
                    }
                    #[cfg(feature = "kit-replay")]
                    "kit-audit" => {
                        let delay = v.parse::<u64>().unwrap_or(700);
                        cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
                            use gpui::AppContext;
                            let Ok(handle) = this.update_in(cx, |_, window, _| window.window_handle()) else { return; };
                            cx.background_executor().timer(Duration::from_millis(delay)).await;
                            let _ = cx.update_window(handle, |_, window, cx| {
                                use gpui_kit::test::{TestQueryExt, TestWindowExt};
                                window.render_frame(cx);
                                window.render_frame(cx);
                                let mut controls = Vec::new();
                                for item in window.elements() {
                                    if !matches!(item.role(), Some(gpui::Role::Button | gpui::Role::MenuItem | gpui::Role::Switch | gpui::Role::Slider | gpui::Role::Tab | gpui::Role::TextInput | gpui::Role::MultilineTextInput | gpui::Role::ScrollView)) { continue; }
                                    let bounds = item.bounds();
                                    if bounds.size.width <= gpui::px(0.0) || bounds.size.height <= gpui::px(0.0) { continue; }
                                    assert!(item.label().is_some_and(|label| !label.trim().is_empty()), "native control has no accessible name: {:?}", item.path());
                                    controls.push(serde_json::json!({
                                        "path": format!("{:?}", item.path()), "role": format!("{:?}", item.role()),
                                        "name": item.label(), "visible": item.visible(), "disabled": item.disabled(),
                                        "focused": item.focused(), "checked": item.checked(), "selected": item.selected(),
                                        "bounds": [f32::from(bounds.left()), f32::from(bounds.top()), f32::from(bounds.size.width), f32::from(bounds.size.height)],
                                    }));
                                }
                                assert!(!controls.is_empty());
                                let path = std::env::var("TWINHAUS_KIT_AUDIT_FILE").expect("audit output path");
                                std::fs::write(path, serde_json::to_vec_pretty(&controls).unwrap()).unwrap();
                                log::info!("KIT AUDIT PASS {} named native controls", controls.len());
                            });
                        }).detach();
                    }
                    "modelmenu" => {
                        app.studio.tab = crate::studio::Tab::Studio;
                        app.studio.ai = crate::studio::AiState::Ready;
                        app.studio.providers = vec![fixture_provider()];
                        app.studio.chosen = Some(("ui-fixture".into(), "balanced".into()));
                        app.studio.model_menu = true;
                    }
                    "tvfixture" => {
                        app.studio.tab = crate::studio::Tab::Controls;
                        let tv = app.layout.meta.index("tv");
                        app.select(tv, cx);
                        app.cfg.tv_on = true;
                        app.live.tv.conn = crate::live::TvConn::Connected;
                        app.live.tv.tv = None;
                        app.live.tv.ip = Some("127.0.0.1".into());
                        app.live.tv.apps = vec![
                            crate::tv::App { package: "test.player".into(), label: Some("Test player".into()) },
                            crate::tv::App { package: "test.long.application".into(), label: Some("A longer application label".into()) },
                        ];
                    }
                    "namefixture" => {
                        let version = v == "version";
                        app.house_ui.sheet = if version { crate::house_ui::Sheet::History } else { crate::house_ui::Sheet::Rooms };
                        cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
                            cx.background_executor().timer(Duration::from_millis(200)).await;
                            let _ = this.update_in(cx, |app, window, cx| {
                                let target = if version {
                                    crate::house_ui::NameTarget::Version
                                } else {
                                    crate::house_ui::NameTarget::Room(app.house.active)
                                };
                                app.begin_name(target, window, cx);
                                if !version {
                                    if let Some(input) = &app.house_ui.input {
                                        input.update(cx, |input, cx| input.set_value("", window, cx));
                                    }
                                }
                            });
                        })
                        .detach();
                    }
                    "toastfixture" => {
                        let mode = v.to_string();
                        cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
                            cx.background_executor().timer(Duration::from_millis(3000)).await;
                            let Ok((handle, id)) = this.update_in(cx, |app, window, cx| {
                                let revision = app.record("Fixture baseline", "test");
                                app.toast_undo("Moved the bed", revision, cx);
                                (window.window_handle(), app.toasts.last().unwrap().id)
                            }) else { return; };
                            #[cfg(not(feature = "kit-replay"))]
                            let _ = (mode, handle, id);
                            #[cfg(feature = "kit-replay")]
                            if !mode.is_empty() {
                                cx.background_executor().timer(Duration::from_millis(300)).await;
                                let _ = cx.update_window(handle, |_, window, cx| {
                                    use gpui_kit::test::{TestEventExt, TestWindowExt};
                                    let id = gpui::SharedString::from(format!("toast-undo-{id}"));
                                    window.render_frame(cx);
                                    window.render_frame(cx);
                                    match mode.as_str() {
                                        "hover" => window.hover(id.clone(), cx),
                                        "pressed" => {
                                            // Hover resolves current painted bounds across the Toast's
                                            // enter animation; pointer_move itself renders more frames.
                                            window.hover(id.clone(), cx);
                                            let center = window.find(id.clone()).bounds().center();
                                            let before = this.update(cx, |app, _| (app.selected, serde_json::to_string(&app.home).unwrap())).unwrap();
                                            log::info!("KIT TOAST PRESS target={:?} center={center:?}", window.find(id.clone()).bounds());
                                            window.pointer_down(center, gpui::MouseButton::Left, cx);
                                            let after = this.update(cx, |app, _| (app.selected, serde_json::to_string(&app.home).unwrap())).unwrap();
                                            assert_eq!(after, before, "Toast press must not select or edit the viewport");
                                            assert_eq!(window.find(id.clone()).focused(), Some(true), "held press must focus the Undo button");
                                        }
                                        "focus" => {
                                            for _ in 0..100 {
                                                if window.find(id.clone()).focused() == Some(true) { break; }
                                                window.press("tab", cx);
                                            }
                                            assert_eq!(window.find(id.clone()).focused(), Some(true));
                                        }
                                        _ => panic!("unknown Toast capture state"),
                                    }
                                    assert_eq!(window.find(id).role(), Some(gpui::Role::Button));
                                    log::info!("KIT TOAST STATE PASS {mode}");
                                });
                            }
                        }).detach();
                    }
                    "roomfixture" => {
                        app.duplicate_room(0, cx);
                        app.house_ui.sheet = crate::house_ui::Sheet::Rooms;
                        if v == "confirm" { app.house_ui.confirm_delete = Some(1); }
                    }
                    "daylight" => app.cfg.daylight = v.to_string(),
                    // The locked realism cameras: renders them off-screen and quits.
                    "hero" | "film" => {
                        let set = v.to_string();
                        let film = k == "film";
                        cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
                            cx.background_executor().timer(Duration::from_millis(5000)).await;
                            let _ = this.update(cx, |app, cx| if film { app.run_film(&set, cx) } else { app.run_hero(&set, cx) });
                        })
                        .detach();
                    }
                    "house" => app.enter_house_view(cx),
                    "plan" => app.import_plan(std::path::PathBuf::from(v), cx),
                    "picture" => {
                        let at = app
                            .cam
                            .project(app.viewport_size(), glam::Vec3::new(7.0, 5.2, 0.0))
                            .map(|p| p + app.viewport_origin())
                            .unwrap_or_default();
                        app.place_picture(std::path::Path::new(v), at, cx);
                    }
                    "ctx" => {
                        if let Some(i) = app.layout.meta.index(v) {
                            if let Some(p) = app.cam.project(app.viewport_size(), app.layout.center(i)) {
                                let at = p + app.viewport_origin();
                                app.open_context_menu(at, cx);
                            }
                        }
                    }
                    // A PC with no smart lights, which is how most people start.
                    "nobridge" => {
                        app.bridge = None;
                        app.net = crate::app::Net::NotFound;
                    }
                    "demo" => app.open_demo(cx),
                    "preset" => {
                        app.add_preset_room(v, cx);
                    }
                    "sheet" => {
                        use crate::house_ui::Sheet;
                        app.house_ui.sheet = match v {
                            "rooms" => Sheet::Rooms,
                            "history" => Sheet::History,
                            _ => Sheet::None,
                        };
                    }
                    "addroom" => {
                        app.add_room(Some(&v.replace('_', " ")), cx);
                    }
                    "openroom" => {
                        if let Some(i) = app.house.find(&v.replace('_', " ")) {
                            if app.house_view.is_some() {
                                app.exit_house_view(Some(i), cx);
                            } else {
                                app.switch_room(i, cx);
                            }
                        }
                    }
                    "saveversion" => app.save_version(&v.replace('_', " "), cx),
                    "undo" | "redo" => {
                        let want_undo = k == "undo";
                        let hit = app.studio.chat.iter().enumerate().rev().find_map(|(i, c)| {
                            let to = if want_undo { c.undo_to.filter(|_| !c.undone) } else { c.redo_to.filter(|_| c.undone) };
                            to.map(|t| (i, t))
                        });
                        if let Some((i, to)) = hit {
                            if want_undo {
                                app.undo_edit(i, to, cx);
                            } else {
                                app.redo_edit(i, to, cx);
                            }
                        }
                    }
                    _ => {}
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// Plays a scripted agent turn through `on_agent_event` and `handle_tool`.
fn fake_turn(with_code: bool, cx: &mut Context<Twinhaus>) {
    use crate::agent::Event;
    cx.spawn(async move |this: WeakEntity<Twinhaus>, cx: &mut AsyncApp| {
        let wait = |ms: u64| Duration::from_millis(ms);
        let ev = |e: Event| move |app: &mut Twinhaus, cx: &mut Context<Twinhaus>| app.on_agent_event(e, cx);
        cx.background_executor().timer(wait(1400)).await;
        let _ = this.update(cx, ev(Event::Tool { name: "mcp__twinhaus__home_read".into(), status: "started".into() }));
        cx.background_executor().timer(wait(900)).await;
        let _ = this.update(cx, ev(Event::Tool { name: "mcp__twinhaus__home_read".into(), status: "completed".into() }));
        cx.background_executor().timer(wait(700)).await;
        let _ = this.update(cx, ev(Event::Tool { name: "mcp__twinhaus__home_apply".into(), status: "started".into() }));
        let _ = this.update(cx, |app, cx| {
            let ops = serde_json::json!([
                {"room": {"size": [18, 12, 8], "roof": "gable", "peak": 12.5}},
                {"add": {"kind": "window", "id": "side_window", "wall": "left", "at": [3.4, 5.2], "size": [4, 4, 0.3]}},
                {"add": {"kind": "window", "id": "back_window", "wall": "back", "at": [8.5, 5.6], "size": [2.4, 3, 0.3]}},
                {"add": {"kind": "lamp.floor", "id": "reading_lamp", "label": "Reading lamp", "at": [15.0, 6.8]}},
                {"move": {"id": "plant", "at": [16.6, 5.4]}}
            ]);
            app.handle_tool("home_apply", &serde_json::json!({ "ops": ops }), cx);
        });
        cx.background_executor().timer(wait(1600)).await;
        let _ = this.update(cx, ev(Event::Tool { name: "mcp__twinhaus__home_apply".into(), status: "completed".into() }));
        let reply = "The studio now has a gable roof (8 ft walls, 12.5 ft at the ridge) with a window beside the bed and another over the fridge. A reading lamp now stands by the armchair.";
        let reply = if with_code { format!("{reply}

If you want the shelf turned to face the desk:

```json
{{\"rotate\": {{\"id\": \"books\", \"yaw\": 180}}}}
```") } else { reply.to_string() };
        for chunk in reply.as_bytes().chunks(14) {
            let t = String::from_utf8_lossy(chunk).to_string();
            let _ = this.update(cx, ev(Event::Text(t)));
            cx.background_executor().timer(wait(35)).await;
        }
        let _ = this.update(cx, ev(Event::Usage { input: 1480, output: 312 }));
        let _ = this.update(cx, ev(Event::TurnDone));
    })
    .detach();
}

/// UI-only model choices; no OriginLM transport or prompt is created.
pub(crate) fn fixture_provider() -> crate::agent::Provider {
    crate::agent::Provider {
        connection_id: "ui-fixture".into(),
        route_id: "ui-fixture".into(),
        provider: "fixture".into(),
        name: "Fixture AI".into(),
        plan: Some("Fixture plan".into()),
        signed_in: true,
        subscription: true,
        models: vec![
            crate::agent::ModelInfo {
                id: "balanced".into(),
                name: "Fixture balanced model".into(),
                revision: "1".into(),
                is_default: true,
            },
            crate::agent::ModelInfo {
                id: "extended".into(),
                name: "Fixture extended reasoning model with a deliberately longer accessibility and display label".into(),
                revision: "1".into(),
                is_default: false,
            },
        ],
    }
}
