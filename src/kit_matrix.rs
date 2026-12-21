//! Consolidated actual-control replay. OS effects are intercepted at UI boundaries.
use crate::{
    app::{Config, Net, Twinhaus},
    home::Home,
    house::{House, Revision},
    live::TvConn,
    studio::{AiState, ChatItem, Role, Screen, Tab},
    tv::AdbState,
};
use gpui::{px, App, ElementId, Entity, SharedString, Window};
use gpui_kit::test::{TestEventExt, TestQueryExt, TestWindowExt};

#[derive(Clone, Copy, Debug)]
enum Fixture {
    Overview,
    Linked,
    Furniture,
    Picture,
    Moved,
    Tv,
    TvIdle,
    TvUnauthorized,
    TvMissing,
    TvRefused,
    Hub,
    Pc,
    Monitors,
    LegacyMonitors,
    Light,
    White,
    Rooms,
    History,
    Welcome,
    Discover,
    Pair,
    NoAi,
    InstalledAi,
    Create,
    EmptyChat,
    Chat,
    Expanded,
    Scrolled,
    Undone,
    Busy,
    Models,
    Context,
    EmptyContext,
}
struct Base {
    home: Home,
    home_json: serde_json::Value,
    house: House,
    cfg: Config,
    revisions: Vec<Revision>,
    lights: Vec<crate::hue::HueLight>,
    bridge: crate::hue::Creds,
}
// These families are exercised by the explicit core gates in kit_gate.rs.
// Keep this independent of checkbox state so completed documentation never
// silently removes the matrix's regression coverage.
const CORE_FAMILIES: &[&str] = &[
    "help-close",
    "tb-help",
    "tb-history",
    "tb-layout",
    "tb-walls",
    "toast-undo-{id}",
    "object-context-menu",
    "history-close",
    "room-del-yes-{i}",
    "room-del-{i}",
    "room-dup-{i}",
    "room-keep-{i}",
    "room-new",
    "room-open-{i}",
    "room-rename-{i}",
    "room-save-{i}",
    "room-switcher",
    "version-new",
    "version-save",
    "pal-{k}",
    "undo",
    "redo",
    "daylight-{}",
    "warm",
    "movie",
    "night",
    "party",
    "rot-l",
    "rot-r",
    "ai-pill",
    "model-picker",
    "model-{}",
    "studio-tabs",
    "tab-controls",
    "tab-studio",
    "panel-scroll",
    "chat-scroll",
    "history-scroll",
];
fn patterns() -> Vec<String> {
    include_str!("../tests/fixtures/control-ids.txt")
        .lines()
        .map(str::to_owned)
        .filter(|p| p != "context-anchor" && !p.starts_with("chat-readonly-") && !CORE_FAMILIES.contains(&p.as_str()))
        .collect()
}
fn matches(pattern: &str, id: &str) -> bool {
    let Some((prefix, tail)) = pattern.split_once('{') else {
        return pattern == id;
    };
    let Some(id) = id.strip_prefix(prefix) else { return false };
    let Some((parameter, suffix)) = tail.split_once('}') else { return false };
    // Some families contain two placeholders, such as code-{k}-{b}.
    id.char_indices().map(|(i, _)| i).chain(std::iter::once(id.len())).any(|end| {
        let value = &id[..end];
        !value.is_empty()
            && (!["i", "k", "user", "b"].contains(&parameter) || value.parse::<usize>().is_ok())
            && matches(suffix, &id[end..])
    })
}

fn setup(owner: &Entity<Twinhaus>, fixture: Fixture, base: &Base, window: &mut Window, cx: &mut App) {
    owner.update(cx, |app, cx| {
        let rebuild = app.house_view.is_some() || app.house != base.house || serde_json::to_value(&app.home).unwrap() != base.home_json;
        app.toasts.clear();
        app.spawns.clear();
        app.selected = None;
        app.context_menu = None;
        app.house_view = None;
        app.close_sheet(cx);
        app.help_open = false;
        app.home = base.home.clone();
        app.house = base.house.clone();
        app.cfg = base.cfg.clone();
        app.history.revisions = base.revisions.clone();
        for dev in &mut app.light_devs {
            dev.hue_id = None;
        }
        if rebuild {
            app.rebuild_home();
        }
        app.cam_anim = None;
        app.lights.clear();
        app.light_names.clear();
        app.bridge = None;
        app.net = Net::Error("Fixture bridge".into());
        app.studio.screen = Screen::Done;
        app.studio.tab = Tab::Controls;
        app.studio.ai = AiState::Ready;
        app.studio.providers = vec![crate::selftest::fixture_provider()];
        app.studio.chosen = Some(("ui-fixture".into(), "balanced".into()));
        app.studio.connected = Some("Fixture AI".into());
        app.studio.connecting = false;
        app.confirm = None;
        app.studio.copied = None;
        app.studio.pending = None;
        app.studio.busy = false;
        app.studio.model_menu = false;
        app.studio.scanning = false;
        app.studio.scan_started = None;
        app.studio.signin_started = None;
        app.studio.devices.clear();
        app.studio.chat.clear();
        app.studio.expanded.clear();
        app.studio.attachments.clear();
        app.studio.chip_dismissed = None;
        if let Some(input) = &app.studio.composer {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
        app.panel_scroll.set_offset(gpui::point(px(0.), px(0.)));
        app.history_scroll.set_offset(gpui::point(px(0.), px(0.)));
        app.studio.scroll.set_offset(gpui::point(px(0.), px(0.)));
        app.live.tv.tv = None;
        app.live.tv.conn = TvConn::Idle;
        app.live.tv.info = None;
        app.live.tv.apps = vec![crate::tv::App { package: "fixture.player".into(), label: Some("Fixture player".into()) }];
        app.live.tv.ip = Some("127.0.0.1".into());
        app.cfg.remotif_url = Some("https://example.invalid/fixture".into());
        let bed = app.layout.meta.index("bed").unwrap();
        match fixture {
            Fixture::Furniture | Fixture::Moved => {
                app.select(Some(bed), cx);
                if matches!(fixture, Fixture::Moved) {
                    app.rotate_by(bed, 15., cx);
                }
            }
            Fixture::Picture => {
                app.user_ops(serde_json::json!([{"add":{"id":"kit-art","kind":"art","wall":"back","at":[5,5]}}]), "Added fixture art", cx);
                let id = app.layout.meta.index("kit-art").unwrap();
                app.select(Some(id), cx);
            }
            Fixture::Tv | Fixture::TvIdle | Fixture::TvUnauthorized | Fixture::TvMissing | Fixture::TvRefused => {
                let tv = app.layout.meta.index("tv").unwrap();
                app.select(Some(tv), cx);
                app.cfg.tv_on = true;
                app.live.tv.conn = match fixture {
                    Fixture::Tv => TvConn::Connected,
                    Fixture::TvUnauthorized => TvConn::Failed(AdbState::Unauthorized),
                    Fixture::TvMissing => TvConn::Failed(AdbState::NoAdb),
                    Fixture::TvRefused => TvConn::Failed(AdbState::Refused),
                    _ => TvConn::Idle,
                };
                if matches!(fixture, Fixture::Tv) {
                    app.live.tv.info = Some(Default::default());
                }
            }
            Fixture::Hub => {
                let id = app.layout.meta.index("hub").unwrap();
                app.select(Some(id), cx);
            }
            Fixture::Pc => {
                let id = app.layout.meta.index("pc").unwrap();
                app.select(Some(id), cx);
            }
            Fixture::LegacyMonitors => {
                app.home = Home::sample();
                app.cfg.matched_monitors = false;
                app.rebuild_home();
                let id = app.layout.meta.index("monitors").unwrap();
                app.select(Some(id), cx);
            }
            Fixture::Monitors => {
                let id = app.layout.meta.index("screens").unwrap();
                app.select(Some(id), cx);
            }
            Fixture::Linked | Fixture::Light | Fixture::White => {
                app.bridge = Some(base.bridge.clone());
                app.net = Net::Linked;
                app.bind_lights(base.lights.clone());
                if !matches!(fixture, Fixture::Linked) {
                    let id = app.light_devs.first().unwrap().entity;
                    let hue = app.light_devs.first().unwrap().hue_id.clone().unwrap();
                    app.lights.get_mut(&hue).unwrap().mode = if matches!(fixture, Fixture::White) { "ct" } else { "hs" }.into();
                    app.select(Some(id), cx);
                }
            }
            Fixture::Rooms => app.open_sheet(crate::house_ui::Sheet::Rooms, cx),
            Fixture::History => app.open_sheet(crate::house_ui::Sheet::History, cx),
            Fixture::Welcome => app.studio.screen = Screen::Welcome,
            Fixture::Discover | Fixture::Pair | Fixture::NoAi | Fixture::InstalledAi => {
                app.studio.screen = Screen::Discover;
                if matches!(fixture, Fixture::Pair) {
                    app.net = Net::Found(base.bridge.ip.clone());
                    app.cfg.bridge_ip = None;
                    app.studio.devices.push(crate::scan::FoundDevice {
                        id: "fixture-bridge".into(),
                        kind: crate::scan::DeviceKind::HueBridge,
                        name: "Fixture bridge".into(),
                        ip: Some(base.bridge.ip.clone()),
                        vendor: None,
                        model: None,
                        source: "mdns",
                        service: None,
                    });
                }
                if matches!(fixture, Fixture::NoAi) {
                    app.studio.providers.clear();
                    app.studio.chosen = None;
                }
                if matches!(fixture, Fixture::InstalledAi) {
                    let p = &mut app.studio.providers[0];
                    p.signed_in = false;
                    p.provider = "codex".into();
                    p.name = "Codex".into();
                }
            }
            Fixture::Create => app.studio.screen = Screen::Create,
            Fixture::Models => {
                app.studio.tab = Tab::Studio;
                app.studio.model_menu = true;
            }
            Fixture::EmptyChat => app.studio.tab = Tab::Studio,
            Fixture::Chat | Fixture::Expanded | Fixture::Scrolled | Fixture::Undone | Fixture::Busy => {
                app.studio.tab = Tab::Studio;
                let prompt = ChatItem::new(Role::User, "Fixture prompt");
                let mut reply = ChatItem::new(Role::Assistant, "Fixture reply\n```json\n{\"fixture\":true}\n```");
                reply.steps.push(crate::chat::Step { tool: "home_read".into(), done: true, failed: false, secs: 0.1, started: None });
                let mut edits = ChatItem::new(Role::Edit, "Fixture changes");
                edits.lines = vec![(true, "moved chair".into())];
                edits.undo_to = base.revisions.first().map(|r| r.id);
                edits.redo_to = base.revisions.last().map(|r| r.id);
                edits.undone = matches!(fixture, Fixture::Undone);
                app.studio.chat = vec![prompt, reply, edits];
                if matches!(fixture, Fixture::Expanded) {
                    app.studio.expanded.insert(0);
                }
                if matches!(fixture, Fixture::Scrolled) {
                    for _ in 0..30 {
                        app.studio.chat.push(ChatItem::new(Role::Assistant, "Long fixture conversation. ".repeat(20)));
                    }
                }
                app.studio.busy = matches!(fixture, Fixture::Busy);
                app.sync_chat_views(cx);
                app.select(Some(bed), cx);
                app.studio.tab = Tab::Studio;
                let path = crate::app::data_dir().join("kit-attachment.png");
                if !path.exists() {
                    image::RgbaImage::new(1, 1).save(&path).unwrap();
                }
                app.studio.attachments.push(path);
            }
            Fixture::Context | Fixture::EmptyContext => {
                app.open_context_menu(glam::Vec2::new(200., 150.), cx);
                app.context_menu.as_mut().unwrap().target = if matches!(fixture, Fixture::Context) { Some(bed) } else { None };
            }
            Fixture::Overview => {}
        }
        app.focus_shell(window, cx);
        cx.notify();
    });
    window.render_frame(cx);
    window.render_frame(cx);
    if matches!(fixture, Fixture::Models | Fixture::Context | Fixture::EmptyContext) {
        window.render_frame(cx);
        window.render_frame(cx);
    }
}
fn reveal(owner: &Entity<Twinhaus>, id: &SharedString, window: &mut Window, cx: &mut App) {
    let app = owner.read(cx);
    let regions = [
        ("history-scroll", app.history_scroll.clone()),
        ("chat-scroll", app.studio.scroll.clone()),
        ("panel-scroll", app.panel_scroll.clone()),
    ];
    for (name, scroll) in regions {
        let Some(area) = window.try_find(name) else { continue };
        let bounds = window.find(id.clone()).bounds();
        let area = area.bounds();
        if bounds.center().x < area.left() || bounds.center().x > area.right() || id.as_ref() == "back" || id.as_ref().starts_with("tb-") {
            continue;
        }
        let delta = if bounds.bottom() > area.bottom() {
            area.bottom() - bounds.bottom() - px(10.)
        } else if bounds.top() < area.top() {
            area.top() - bounds.top() + px(10.)
        } else {
            px(0.)
        };
        let at = scroll.offset();
        scroll.set_offset(gpui::point(at.x, at.y + delta));
        window.render_frame(cx);
        break;
    }
    let center = window.find(id.clone()).bounds().center();
    window.pointer_move(center, None, cx);
    window.render_frame(cx);
}
fn activate(owner: &Entity<Twinhaus>, id: &SharedString, mode: &str, window: &mut Window, cx: &mut App) {
    reveal(owner, id, window, cx);
    assert!(window.find(id.clone()).visible(), "{id} is visible");
    if mode == "pointer" {
        window.click(id.clone(), cx);
    } else {
        let mut visited = std::collections::HashSet::new();
        for _ in 0..140 {
            if window.find(id.clone()).focused() == Some(true) {
                break;
            }
            let focus = window.focused(cx).map(|handle| format!("{handle:?}"));
            if !visited.insert(focus) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find(id.clone()).focused(), Some(true), "{id} is Tab reachable");
        window.press(mode, cx);
    }
    window.render_frame(cx);
}

fn sliders(
    owner: &Entity<Twinhaus>,
    fixture: Fixture,
    base: &Base,
    window: &mut Window,
    cx: &mut App,
    report: &mut Vec<serde_json::Value>,
    seen: &mut std::collections::BTreeSet<String>,
) {
    let light = owner.read(cx).light_devs.first().unwrap().entity;
    let fields: Vec<(String, &str)> = match fixture {
        Fixture::Linked => vec![("master-bri".into(), "All lights brightness")],
        Fixture::Light => {
            vec![(format!("bri-{light}"), "Brightness"), (format!("hue-{light}"), "Hue"), (format!("sat-{light}"), "Saturation")]
        }
        Fixture::White => vec![(format!("ct-{light}"), "Color temperature")],
        _ => Vec::new(),
    };
    for (id, label) in fields {
        setup(owner, fixture, base, window, cx);
        let bounds = window.find_by_label(label).bounds();
        let area = window.find("panel-scroll").bounds();
        if bounds.bottom() > area.bottom() {
            let scroll = &owner.read(cx).panel_scroll;
            let at = scroll.offset();
            scroll.set_offset(gpui::point(at.x, at.y + area.bottom() - bounds.bottom() - px(10.)));
            window.render_frame(cx);
        }
        let state = owner.read(cx).kit_sliders.borrow().get(&SharedString::from(id.clone())).unwrap().clone();
        let node = window.find_by_label(label);
        assert_eq!(node.role(), Some(gpui::Role::Slider));
        assert!(node.visible());
        let bounds = node.bounds();
        let at = gpui::point(bounds.left() + bounds.size.width * 0.75, bounds.center().y);
        window.pointer_move(at, None, cx);
        window.pointer_down(at, gpui::MouseButton::Left, cx);
        window.pointer_up(at, gpui::MouseButton::Left, cx);
        assert!(state.read(cx).current_value(cx) > 0.6, "{id} pointer edits actual slider");
        window.press("home", cx);
        assert!(state.read(cx).current_value(cx) <= 0.01, "{id} Home minimum");
        window.press("end", cx);
        assert!(state.read(cx).current_value(cx) >= 0.99, "{id} End maximum");
        if id == "master-bri" {
            assert!(owner.read(cx).lights.values().all(|light| light.bri == 254));
        } else {
            let app = owner.read(cx);
            let hue = app.light_devs.iter().find(|d| d.entity == light).unwrap().hue_id.as_ref().unwrap();
            let value = app.lights.get(hue).unwrap();
            if id.starts_with("bri-") {
                assert_eq!(value.bri, 254);
            } else if id.starts_with("ct-") {
                assert_eq!(value.ct, 500);
            } else if id.starts_with("hue-") {
                assert_eq!(value.hue, 65535);
            } else if id.starts_with("sat-") {
                assert_eq!(value.sat, 254);
            }
        }
        seen.insert(id.clone());
        report.push(serde_json::json!({"fixture":format!("{fixture:?}"),"id":id,"mode":"pointer/Home/End","role":"Slider","pass":true}));
    }
}

pub fn run(owner: &Entity<Twinhaus>, window: &mut Window, cx: &mut App) {
    assert!(crate::e2e::running(), "all replay AI dispatch must remain guarded");
    let address = std::env::var("TWINHAUS_KIT_MOCK_HUE").expect("loopback mock Hue server");
    assert!(address.starts_with("127.0.0.1:"));
    let bridge = crate::hue::Creds { ip: address, username: "test".into() };
    let lights = crate::hue::fetch_lights(&bridge).expect("tools/mock_bridge.py must answer on loopback");
    // The core scrolling gate already exercises a long history. Keep just
    // current + restorable here: every revision uses the same restore control.
    let mut revisions = owner.read(cx).history.revisions.clone();
    if revisions.len() > 2 {
        revisions.drain(..revisions.len() - 2);
    }
    let base = Base {
        home: owner.read(cx).home.clone(),
        home_json: serde_json::to_value(&owner.read(cx).home).unwrap(),
        house: owner.read(cx).house.clone(),
        cfg: owner.read(cx).cfg.clone(),
        revisions,
        lights,
        bridge,
    };
    let saved_clipboard = cx.read_from_clipboard();
    let patterns = patterns();
    let mut report = Vec::new();
    let mut failures = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for fixture in [
        Fixture::Overview,
        Fixture::Linked,
        Fixture::Furniture,
        Fixture::Picture,
        Fixture::Moved,
        Fixture::Tv,
        Fixture::TvIdle,
        Fixture::TvUnauthorized,
        Fixture::TvMissing,
        Fixture::TvRefused,
        Fixture::Hub,
        Fixture::Pc,
        Fixture::Monitors,
        Fixture::LegacyMonitors,
        Fixture::Light,
        Fixture::White,
        Fixture::Rooms,
        Fixture::History,
        Fixture::Welcome,
        Fixture::Discover,
        Fixture::Pair,
        Fixture::NoAi,
        Fixture::InstalledAi,
        Fixture::Create,
        Fixture::EmptyChat,
        Fixture::Chat,
        Fixture::Expanded,
        Fixture::Scrolled,
        Fixture::Undone,
        Fixture::Busy,
        Fixture::Models,
        Fixture::Context,
        Fixture::EmptyContext,
    ] {
        setup(owner, fixture, &base, window, cx);
        let mut targets = std::collections::BTreeSet::new();
        for node in window.elements() {
            if !matches!(node.role(), Some(gpui::Role::Button | gpui::Role::Switch | gpui::Role::Tab | gpui::Role::MenuItem)) {
                continue;
            }
            if node.bounds().size.width <= px(0.) || node.bounds().size.height <= px(0.) {
                continue;
            }
            if let Some(id) = node.path().iter().rev().find_map(|part| match part {
                ElementId::Name(id) if patterns.iter().any(|p| matches(p, id.as_ref())) => Some(id.to_string()),
                _ => None,
            }) {
                targets.insert(id);
            }
        }
        if let Err(error) =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sliders(owner, fixture, &base, window, cx, &mut report, &mut seen)))
        {
            let message = error.downcast_ref::<String>().cloned().unwrap_or_else(|| "slider assertion".into());
            failures.push(format!("{fixture:?}/sliders: {message}"));
        }
        for name in targets {
            // Shared chrome is present in nearly every fixture. Exercise each
            // enabled identifier once per activation mode, then spend replay
            // time on newly exposed controls and disabled/enabled transitions.
            let covered = name != "focus"
                && ["pointer", "space", "enter"]
                    .iter()
                    .all(|mode| report.iter().any(|row| row["id"] == name && row["mode"] == *mode && row["disabled"] == false));
            if covered && !matches!(fixture, Fixture::Linked) {
                continue;
            }
            for mode in ["pointer", "space", "enter"] {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    setup(owner, fixture, &base, window, cx);
                    let id = SharedString::from(name.clone());
                    let node = window.find(id.clone());
                    assert!(node.label().is_some_and(|s| !s.is_empty()), "{name} needs an accessible name");
                    let disabled = node.disabled() == Some(true);
                    let role = node.role();
                    let checked = node.checked();
                    let selected_wall = name.starts_with("wall-") && node.checked() == Some(true);
                    crate::kit_gate::take_intents();
                    crate::kit_gate::take_effects();
                    if disabled {
                        if mode != "pointer" {
                            return;
                        }
                        reveal(owner, &id, window, cx);
                        window.click(id.clone(), cx);
                        assert!(crate::kit_gate::take_intents().is_empty(), "disabled {name} rejects pointer callbacks");
                        assert!(crate::kit_gate::take_effects().is_empty());
                        let mut visited = std::collections::HashSet::new();
                        for _ in 0..140 {
                            assert_ne!(window.find(id.clone()).focused(), Some(true), "disabled {name} is excluded from Tab order");
                            if !visited.insert(window.focused(cx).map(|handle| format!("{handle:?}"))) {
                                break;
                            }
                            window.press("tab", cx);
                        }
                    } else {
                        activate(owner, &id, mode, window, cx);
                        let intents = crate::kit_gate::take_intents();
                        assert_eq!(intents.len(), usize::from(!selected_wall), "{name}/{mode} callback ownership: {intents:?}");
                        if selected_wall {
                            assert_eq!(window.find(id.clone()).checked(), Some(true), "current wall is an intentional selected no-op");
                        }
                        if role == Some(gpui::Role::Tab) {
                            assert_eq!(window.find(id.clone()).selected(), Some(true), "{name} exposes selected tab state");
                        }
                        if role == Some(gpui::Role::Switch) && !(name == "master-power" && matches!(fixture, Fixture::Overview)) {
                            assert_eq!(window.find(id.clone()).checked(), checked.map(|v| !v), "{name} publishes changed checked state");
                        }
                        if name == "sys-Sleep" || name == "sys-Displays off" {
                            assert!(crate::kit_gate::take_effects().is_empty(), "first activation only arms confirmation");
                            activate(owner, &id, mode, window, cx);
                            assert_eq!(crate::kit_gate::take_intents().len(), 1);
                            assert_eq!(crate::kit_gate::take_effects().len(), 1, "second activation confirms exactly once");
                        }
                    }
                    seen.insert(name.clone());
                    report.push(serde_json::json!({"fixture":format!("{fixture:?}"),"id":name,"mode":if disabled { "pointer+Tab exclusion" } else { mode },"disabled":disabled,"role":format!("{role:?}"),"pass":true}));
                }));
                if let Err(error) = result {
                    let message = error
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| error.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_else(|| "panic".into());
                    failures.push(format!("{fixture:?}/{name}/{mode}: {message}"));
                }
            }
        }
        let checkpoint = std::env::current_dir().unwrap().join("target/kit-replay-evidence/matrix-progress.json");
        std::fs::write(
            checkpoint,
            serde_json::to_vec_pretty(
                &serde_json::json!({"fixture":format!("{fixture:?}"),"controls":seen,"checks":report,"failures":failures}),
            )
            .unwrap(),
        )
        .unwrap();
    }
    setup(owner, Fixture::Overview, &base, window, cx);
    cx.write_to_clipboard(saved_clipboard.unwrap_or_else(|| gpui::ClipboardItem::new_string(String::new())));
    let missing: Vec<_> = patterns.iter().filter(|p| !seen.iter().any(|id| matches(p, id))).collect();
    let path = std::env::current_dir().unwrap().join("target/kit-replay-evidence/matrix.json");
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&serde_json::json!({"controls":seen,"checks":report,"failures":failures,"uncovered":missing})).unwrap(),
    )
    .unwrap();
    assert!(
        failures.is_empty(),
        "consolidated matrix failures: {} (full report {})",
        failures.iter().take(8).cloned().collect::<Vec<_>>().join("; "),
        path.display()
    );
    log::info!(
        "KIT MATRIX PASS {} actual control identifiers, {} activation checks; {} families await fixtures",
        seen.len(),
        report.len(),
        missing.len()
    );
}
