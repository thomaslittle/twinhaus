//! One Kit input mounted in the real shell for the foundation ownership gate.

use gpui::prelude::*;
use gpui::{div, px, Context, Entity, Render, Window};
use gpui_kit::component::input::{Input, InputState};

pub fn replay_enabled() -> bool {
    cfg!(feature = "kit-replay") && std::env::var("TWINHAUS_KIT_REPLAY").as_deref() == Ok("1")
}

// Native replay records UI intents at the OS/device boundary. Production never
// intercepts effects; confirmation and enablement gates run before this sink.
#[cfg(feature = "kit-replay")]
static EFFECTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
pub fn intercept_effect(effect: &str) -> bool {
    #[cfg(feature = "kit-replay")]
    if replay_enabled() {
        EFFECTS.lock().unwrap().push(effect.into());
        return true;
    }
    let _ = effect;
    false
}
#[cfg(feature = "kit-replay")]
pub fn take_effects() -> Vec<String> {
    std::mem::take(&mut *EFFECTS.lock().unwrap())
}

#[cfg(feature = "kit-replay")]
static INTENTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
pub fn record_intent(intent: &str) {
    #[cfg(feature = "kit-replay")]
    if replay_enabled() {
        INTENTS.lock().unwrap().push(intent.into());
    }
    let _ = intent;
}
#[cfg(feature = "kit-replay")]
pub fn take_intents() -> Vec<String> {
    std::mem::take(&mut *INTENTS.lock().unwrap())
}

pub fn probe_enabled() -> bool {
    cfg!(feature = "kit-replay") && std::env::var("TWINHAUS_KIT_GATE").as_deref() == Ok("1")
}

#[cfg(feature = "kit-replay")]
fn clipboard_text(expected: &str, cx: &mut gpui::App) -> Option<String> {
    let mut copied = cx.read_from_clipboard().and_then(|item| item.text());
    for _ in 0..20 {
        if copied.as_deref() == Some(expected) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        copied = cx.read_from_clipboard().and_then(|item| item.text());
    }
    copied
}

pub struct KitGate {
    input: Entity<InputState>,
    restore: Option<gpui::FocusHandle>,
    clicks: usize,
    test_disabled: bool,
    switched: bool,
    hidden: bool,
    slider: Option<Entity<crate::kit_slider::KitSlider>>,
}

impl KitGate {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, _owner: Option<gpui::WeakEntity<crate::app::Twinhaus>>) -> Self {
        let slider_writes = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let slider_counter = slider_writes.clone();
        let slider = _owner.clone().map(|owner| {
            cx.new(|cx| {
                crate::kit_slider::KitSlider::new(
                    "Gate slider".into(),
                    0.25,
                    gpui::rgb(crate::ui::ACCENT).into(),
                    None,
                    std::rc::Rc::new(move |_, _, _| slider_counter.set(slider_counter.get() + 1)),
                    owner,
                    cx,
                )
            })
        });
        #[cfg(feature = "kit-replay")]
        if std::env::var("TWINHAUS_KIT_REPLAY").is_ok_and(|v| v == "1") {
            let handle = window.window_handle();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                let (clipboard, before) = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let gate = this.upgrade().expect("gate remains mounted");
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    let snapshot = |cx: &gpui::App| {
                        let app = owner.read(cx);
                        (app.cutaway, app.layout_mode, app.cfg.tv_on, app.selected, serde_json::to_string(&app.home).unwrap())
                    };
                    let before = snapshot(cx);
                    window.click("kit-gate-input", cx);
                    for character in "wr room".chars() {
                        window.input(&character.to_string(), cx);
                        use gpui::Focusable;
                        log::info!(
                            "KIT TRACE key={character:?} focused={} value={:?}",
                            gate.read(cx).input.focus_handle(cx).is_focused(window),
                            gate.read(cx).input.read(cx).value()
                        );
                    }
                    assert_eq!(gate.read(cx).input.read(cx).value().as_ref(), "wr room");
                    window.press("ctrl-a", cx);
                    window.input("replacement", cx);
                    assert_eq!(gate.read(cx).input.read(cx).value().as_ref(), "replacement");
                    window.press("ctrl-z", cx);
                    assert_eq!(gate.read(cx).input.read(cx).value().as_ref(), "r");
                    window.press("ctrl-z", cx);
                    assert_eq!(gate.read(cx).input.read(cx).value().as_ref(), "wr room");
                    window.press("ctrl-a", cx);
                    let clipboard = cx.read_from_clipboard();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string("pasted gate".into()));
                    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("pasted gate"), "native clipboard payload must be available before paste replay");
                    (clipboard, before)
                }).expect("gate window available");
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    window.press("ctrl-v", cx);
                }).expect("gate window available for paste");
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let result = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let gate = this.upgrade().expect("gate remains mounted");
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    let snapshot = |cx: &gpui::App| {
                        let app = owner.read(cx);
                        (app.cutaway, app.layout_mode, app.cfg.tv_on, app.selected, serde_json::to_string(&app.home).unwrap())
                    };
                    cx.write_to_clipboard(clipboard.unwrap_or_else(|| gpui::ClipboardItem::new_string(String::new())));
                    assert_eq!(gate.read(cx).input.read(cx).value().as_ref(), "pasted gate");
                    window.press("ctrl-z", cx);
                    assert_eq!(gate.read(cx).input.read(cx).value().as_ref(), "wr room");
                    window.press("tab", cx);
                    assert_eq!(window.find("kit-gate-next").focused(), Some(true));
                    window.press("shift-tab", cx);
                    use gpui::Focusable;
                    assert!(gate.read(cx).input.focus_handle(cx).is_focused(window));
                    window.press("escape", cx);
                    assert_eq!(gate.read(cx).input.read(cx).value().as_ref(), "");
                    assert!(gate.read(cx).restore.as_ref().unwrap().is_focused(window));
                    assert_eq!(snapshot(cx), before, "editing must not invoke room shortcuts or document undo");
                    window.press("w", cx);
                    assert_ne!(owner.read(cx).cutaway, before.0, "shell focus re-enables room shortcuts");
                    window.press("w", cx);
                    assert_eq!(owner.read(cx).cutaway, before.0);
                    window.click("kit-test-button", cx);
                    for _ in 0..100 {
                        if window.find("kit-test-button").focused() == Some(true) {
                            break;
                        }
                        window.press("tab", cx);
                    }
                    assert_eq!(window.find("kit-test-button").focused(), Some(true), "button is reachable through Tab");
                    window.press("space", cx);
                    window.press("enter", cx);
                    assert_eq!(gate.read(cx).clicks, 3, "pointer, Space and Enter activate Kit button");
                    gate.update(cx, |gate, cx| { gate.test_disabled = true; cx.notify(); });
                    window.render_frame(cx);
                    window.press("space", cx);
                    window.press("enter", cx);
                    assert_eq!(gate.read(cx).clicks, 3, "a disabled focused button rejects Space and Enter");
                    gate.update(cx, |gate, cx| { gate.test_disabled = false; cx.notify(); });
                    window.render_frame(cx);
                    window.click("kit-disabled-button", cx);
                    window.press("tab", cx);
                    assert_ne!(window.find("kit-disabled-button").focused(), Some(true));
                    assert_eq!(gate.read(cx).clicks, 3, "disabled pointer rejected");
                    window.click("kit-test-switch", cx);
                    assert!(gate.read(cx).switched, "pointer toggles switch");
                    for _ in 0..100 {
                        if window.find("kit-test-switch").focused() == Some(true) {
                            break;
                        }
                        window.press("tab", cx);
                    }
                    assert_eq!(window.find("kit-test-switch").focused(), Some(true));
                    window.press("space", cx);
                    assert!(!gate.read(cx).switched, "Space toggles switch");
                    use gpui_kit::test::{TestQueryExt, TestEventExt};
                    let bounds = window.find_by_label("Gate slider").bounds();
                    let position = gpui::point(bounds.left() + bounds.size.width * 0.75, bounds.center().y);
                    window.pointer_down(position, gpui::MouseButton::Left, cx);
                    window.pointer_up(position, gpui::MouseButton::Left, cx);
                    assert!(gate.read(cx).slider.as_ref().unwrap().read(cx).current_value(cx) > 0.5, "slider pointer changes value");
                    window.press("home", cx);
                    assert_eq!(gate.read(cx).slider.as_ref().unwrap().read(cx).current_value(cx), 0.0);
                    window.press("right", cx);
                    assert_eq!(gate.read(cx).slider.as_ref().unwrap().read(cx).current_value(cx), 0.01);
                    // The probe must not cover real shell targets after its own checks.
                    gate.update(cx, |gate, cx| { gate.hidden = true; cx.notify(); });
                    owner.update(cx, |app, cx| app.focus_shell(window, cx));
                    window.render_frame(cx);
                    let layout_before = owner.read(cx).layout_mode;
                    window.click("tb-layout", cx);
                    assert_ne!(owner.read(cx).layout_mode, layout_before, "toolbar pointer activates real shell action");
                    assert_eq!(window.find("tb-layout").checked(), Some(owner.read(cx).layout_mode), "toolbar exposes its pressed state");
                    window.click("tb-layout", cx);
                    assert_eq!(owner.read(cx).layout_mode, layout_before);
                    for activation in ["pointer", "space", "enter"] {
                        for id in ["tb-layout", "tb-walls"] {
                            let before = (owner.read(cx).layout_mode, owner.read(cx).cutaway);
                            if activation == "pointer" { window.click(id, cx); }
                            else {
                                for _ in 0..100 {
                                    if window.find(id).focused() == Some(true) { break; }
                                    window.press("tab", cx);
                                }
                                assert_eq!(window.find(id).focused(), Some(true), "toolbar control must be Tab reachable");
                                window.press(activation, cx);
                            }
                            let after = (owner.read(cx).layout_mode, owner.read(cx).cutaway);
                            if id == "tb-layout" { assert_ne!(after.0, before.0); assert_eq!(after.1, before.1); }
                            else { assert_ne!(after.1, before.1); assert_eq!(after.0, before.0); }
                            window.click(id, cx);
                            assert_eq!((owner.read(cx).layout_mode, owner.read(cx).cutaway), before);
                        }
                        for (id, tab) in [("tab-controls", crate::studio::Tab::Controls), ("tab-studio", crate::studio::Tab::Studio)] {
                            if activation == "pointer" { window.click(id, cx); }
                            else {
                                for _ in 0..100 {
                                    if window.find(id).focused() == Some(true) { break; }
                                    window.press("tab", cx);
                                }
                                assert_eq!(window.find(id).focused(), Some(true));
                                window.press(activation, cx);
                            }
                            assert!(owner.read(cx).studio.tab == tab);
                            assert_eq!(window.find(id).selected(), Some(true), "selected tab must be exposed to accessibility");
                        }
                    }
                    log::info!("KIT REPLAY PASS actual toolbar Layout Walls and Studio Controls tabs pointer Space Enter");
                    let (selected_before, tab_before, bed) = owner.update(cx, |app, cx| {
                        let bed = app.layout.meta.index("bed").expect("fixture bed");
                        let previous = (app.selected, app.studio.tab, bed);
                        app.studio.tab = crate::studio::Tab::Controls;
                        app.select(Some(bed), cx);
                        previous
                    });
                    window.render_frame(cx);
                    for activation in ["pointer", "space", "enter"] {
                        for (id, delta) in [("rot-l", -15.0_f32), ("rot-r", 15.0_f32)] {
                            let before = owner.read(cx).layout.placements[bed].yaw;
                            assert_eq!(window.find(id).role(), Some(gpui::Role::Button));
                            if activation == "pointer" { window.click(id, cx); }
                            else {
                                for _ in 0..100 {
                                    if window.find(id).focused() == Some(true) { break; }
                                    window.press("tab", cx);
                                }
                                assert_eq!(window.find(id).focused(), Some(true));
                                window.press(activation, cx);
                            }
                            let after = owner.read(cx).layout.placements[bed].yaw;
                            assert!((after - before - delta.to_radians()).abs() < 0.0001, "furniture rotation must activate exactly once");
                        }
                    }
                    owner.update(cx, |app, cx| { app.studio.tab = tab_before; app.select(selected_before, cx); });
                    window.render_frame(cx);
                    log::info!("KIT REPLAY PASS furniture Rotate left right pointer Space Enter exactly once");

                    window.click("tab-controls", cx);
                    assert!(owner.read(cx).studio.tab == crate::studio::Tab::Controls);
                    window.click("tab-studio", cx);
                    assert!(owner.read(cx).studio.tab == crate::studio::Tab::Studio);
                    window.click_at("ai-pill", gpui::point(px(8.0), px(14.0)), cx);
                    assert!(owner.read(cx).studio.model_menu, "Kit model popover opens");
                    window.press("escape", cx);
                    assert!(!owner.read(cx).studio.model_menu, "Kit model popover dismisses with Escape");
                    let previous = owner.update(cx, |app, _| (app.studio.providers.clone(), app.studio.chosen.clone(), app.studio.ai.clone(), app.cfg.ai.clone()));
                    for activation in ["pointer", "space", "enter"] {
                        owner.update(cx, |app, cx| {
                            app.studio.providers = vec![crate::selftest::fixture_provider()];
                            app.studio.ai = crate::studio::AiState::Ready;
                            app.studio.chosen = Some(("ui-fixture".into(), "balanced".into()));
                            cx.notify();
                        });
                        window.render_frame(cx);
                        window.click_at("ai-pill", gpui::point(px(8.0), px(14.0)), cx);
                        window.render_frame(cx);
                        window.render_frame(cx);
                        assert_eq!(window.find("model-extended").role(), Some(gpui::Role::Button));
                        if activation == "pointer" { window.click("model-extended", cx); }
                        else {
                            for _ in 0..100 {
                                if window.find("model-extended").focused() == Some(true) { break; }
                                window.press("tab", cx);
                            }
                            assert_eq!(window.find("model-extended").focused(), Some(true));
                            window.press(activation, cx);
                        }
                        assert_eq!(owner.read(cx).studio.chosen, Some(("ui-fixture".into(), "extended".into())));
                        assert!(!owner.read(cx).studio.model_menu);
                    }
                    owner.update(cx, |app, cx| { (app.studio.providers, app.studio.chosen, app.studio.ai, app.cfg.ai) = previous; app.cfg.save(); cx.notify(); });
                    log::info!("KIT REPLAY PASS model choice pointer Space Enter with fixture-only data");
                    owner.update(cx, |app, cx| app.open_context_menu(glam::Vec2::new(100.0, 100.0), cx));
                    // A newly mounted Kit Popup captures its anchor on the first frame.
                    // Its deferred content is laid out on the following frame.
                    window.render_frame(cx);
                    window.render_frame(cx);
                    for _ in 0..100 {
                        if window.find("ctx-0").focused() == Some(true) { break; }
                        window.press("tab", cx);
                    }
                    assert_eq!(window.find("ctx-0").focused(), Some(true), "menu item is keyboard reachable");
                    window.press("escape", cx);
                    assert!(owner.read(cx).context_menu.is_none(), "Escape dismisses a menu with child focus");
                    for activation in ["pointer", "space", "enter"] {
                        let (index, cutaway) = owner.update(cx, |app, cx| {
                            app.open_context_menu(glam::Vec2::new(100.0, 100.0), cx);
                            app.context_menu.as_mut().unwrap().target = None;
                            let index = app.menu_items(app.context_menu.as_ref().unwrap()).iter().position(|(action, _)| action == &crate::edit_ui::MenuAction::Walls).unwrap();
                            (index, app.cutaway)
                        });
                        window.render_frame(cx);
                        window.render_frame(cx);
                        let id = gpui::SharedString::from(format!("ctx-{index}"));
                        if activation == "pointer" { window.click(id, cx); }
                        else {
                            for _ in 0..100 {
                                if window.find(id.clone()).focused() == Some(true) { break; }
                                window.press("tab", cx);
                            }
                            assert_eq!(window.find(id).focused(), Some(true));
                            window.press(activation, cx);
                        }
                        assert!(owner.read(cx).context_menu.is_none());
                        assert_ne!(owner.read(cx).cutaway, cutaway, "context action activates");
                        window.press("w", cx);
                        assert_eq!(owner.read(cx).cutaway, cutaway, "menu activation restores shell focus");
                    }
                    log::info!("KIT REPLAY PASS context pointer Space Enter focus restoration");
                    owner.update(cx, |app, cx| { app.help_open = true; cx.notify(); });
                    window.render_frame(cx);
                    window.press("tab", cx);
                    window.press("escape", cx);
                    assert!(!owner.read(cx).help_open, "Kit help dialog closes with Escape");
                    for activation in ["pointer", "space", "enter"] {
                        for (trigger, close) in [("tb-help", Some("help-close")), ("tb-history", Some("history-close")), ("room-switcher", None)] {
                            owner.update(cx, |app, cx| app.focus_shell(window, cx));
                            window.render_frame(cx);
                            if activation == "pointer" { window.click(trigger, cx); }
                            else {
                                for _ in 0..100 {
                                    if window.find(trigger).focused() == Some(true) { break; }
                                    window.press("tab", cx);
                                }
                                assert_eq!(window.find(trigger).focused(), Some(true));
                                window.press(activation, cx);
                            }
                            window.render_frame(cx);
                            if trigger == "tb-help" { assert!(owner.read(cx).help_open); }
                            else { assert!(owner.read(cx).house_ui.sheet != crate::house_ui::Sheet::None); }
                            if let Some(close) = close {
                                if activation == "pointer" { window.click(close, cx); }
                                else {
                                    for _ in 0..100 {
                                        if window.find(close).focused() == Some(true) { break; }
                                        window.press("tab", cx);
                                    }
                                    assert_eq!(window.find(close).focused(), Some(true));
                                    window.press(activation, cx);
                                }
                            } else { window.press("escape", cx); }
                            window.render_frame(cx);
                            assert!(!owner.read(cx).help_open);
                            assert!(owner.read(cx).house_ui.sheet == crate::house_ui::Sheet::None);
                            assert_eq!(window.find(trigger).focused(), Some(true), "overlay restores its invoking control");
                            owner.update(cx, |app, cx| app.focus_shell(window, cx));
                            let cutaway = owner.read(cx).cutaway;
                            window.press("w", cx);
                            assert_ne!(owner.read(cx).cutaway, cutaway, "shell shortcuts work after explicitly restoring shell ownership");
                            window.press("w", cx);
                        }
                    }
                    log::info!("KIT REPLAY PASS Help History Rooms triggers and close actions pointer Space Enter focus restoration");

                    owner.update(cx, |app, cx| app.open_sheet(crate::house_ui::Sheet::History, cx));
                    window.render_frame(cx);
                    window.press("escape", cx);
                    assert!(owner.read(cx).house_ui.sheet == crate::house_ui::Sheet::None, "Kit sheet closes with Escape");
                    owner.update(cx, |app, cx| app.open_sheet(crate::house_ui::Sheet::Rooms, cx));
                    window.render_frame(cx);
                    for _ in 0..100 {
                        if window.find("room-rename-0").focused() == Some(true) { break; }
                        window.press("tab", cx);
                    }
                    assert_eq!(window.find("room-rename-0").focused(), Some(true), "room Rename is keyboard reachable");
                    window.press("enter", cx);
                    assert!(owner.read(cx).house_ui.editing.is_some(), "Enter invokes room Rename");
                    window.press("escape", cx);
                    assert!(owner.read(cx).house_ui.editing.is_none());
                    log::info!("KIT REPLAY PASS room Rename Tab Enter Escape");
                    log::info!("KIT REPLAY PASS typing selection replacement undo paste tab escape focus-restoration button-pointer-space-enter disabled-pointer-keyboard switch-pointer-space slider-pointer-home-right");
                    owner.update(cx, |app, cx| {
                        app.house_ui.sheet = crate::house_ui::Sheet::Rooms;
                        app.begin_name(crate::house_ui::NameTarget::Room(app.house.active), window, cx);
                    });
                    window.render_frame(cx);
                    window.input("Discard this name", cx);
                    window.press("escape", cx);
                    assert!(owner.read(cx).house_ui.editing.is_none(), "Escape cancels room naming");
                    assert_ne!(owner.read(cx).home.name, "Discard this name");
                    owner.update(cx, |app, cx| app.begin_name(crate::house_ui::NameTarget::Room(app.house.active), window, cx));
                    window.render_frame(cx);
                    window.input("Gate renamed", cx);
                    window.press("enter", cx);
                });
                if let Err(error) = result {
                    log::error!("KIT REPLAY FAIL {error}");
                }
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    assert_eq!(owner.read(cx).home.name, "Gate renamed", "Enter commits the real naming field");
                    window.render_frame(cx);
                    assert!(owner.read(cx).sheet_contains_focus(window, cx), "Enter restores focus inside the open naming sheet");
                    owner.update(cx, |app, cx| app.begin_name(crate::house_ui::NameTarget::Room(app.house.active), window, cx));
                    window.render_frame(cx);
                    window.input("Blur renamed", cx);
                    window.press("tab", cx);
                    log::info!("KIT REPLAY PASS room-name Escape-discard Enter-commit");
                });
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let _ = cx.update_window(handle, |_, window, cx| {
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    assert_eq!(owner.read(cx).home.name, "Blur renamed", "Tab blur commits room naming");
                    assert!(owner.read(cx).house_ui.editing.is_none());
                    assert!(owner.read(cx).sheet_contains_focus(window, cx), "blur preserves a live sheet focus owner");
                    log::info!("KIT REPLAY PASS room-name blur commit and focus restoration");
                });
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    let count = owner.read(cx).history.revisions.len();
                    owner.update(cx, |app, cx| {
                        app.open_sheet(crate::house_ui::Sheet::History, cx);
                        app.begin_name(crate::house_ui::NameTarget::Version, window, cx);
                    });
                    window.render_frame(cx);
                    window.input("Discarded version", cx);
                    window.press("escape", cx);
                    assert!(owner.read(cx).house_ui.editing.is_none());
                    assert_eq!(owner.read(cx).history.revisions.len(), count);
                    owner.update(cx, |app, cx| app.begin_name(crate::house_ui::NameTarget::Version, window, cx));
                    window.render_frame(cx);
                    window.input("Native version", cx);
                    window.press("enter", cx);
                });
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    assert_eq!(owner.read(cx).history.latest().unwrap().label, "Native version");
                    assert!(owner.read(cx).sheet_contains_focus(window, cx));
                    owner.update(cx, |app, cx| app.begin_name(crate::house_ui::NameTarget::Version, window, cx));
                    window.render_frame(cx);
                    window.input("Blur version", cx);
                    window.press("tab", cx);
                });
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let _ = cx.update_window(handle, |_, window, cx| {
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    assert_eq!(owner.read(cx).history.latest().unwrap().label, "Blur version");
                    assert!(owner.read(cx).house_ui.editing.is_none());
                    assert!(owner.read(cx).sheet_contains_focus(window, cx));
                    log::info!("KIT REPLAY PASS version name Escape discard Enter and blur commit focus restoration");
                });
                let version_count = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    for activation in ["pointer", "space", "enter"] {
                        window.render_frame(cx);
                        if activation == "pointer" { window.click("version-new", cx); }
                        else {
                            for _ in 0..100 {
                                if window.find("version-new").focused() == Some(true) { break; }
                                window.press("tab", cx);
                            }
                            assert_eq!(window.find("version-new").focused(), Some(true));
                            window.press(activation, cx);
                        }
                        assert!(owner.read(cx).house_ui.editing == Some(crate::house_ui::NameTarget::Version));
                        window.press("escape", cx);
                    }
                    let count = owner.read(cx).history.revisions.len();
                    window.click("version-new", cx);
                    window.input("Pointer saved version", cx);
                    window.click("version-save", cx);
                    count
                }).unwrap();
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    assert_eq!(owner.read(cx).history.revisions.len(), version_count + 1, "Save creates exactly one named revision");
                    assert_eq!(owner.read(cx).history.latest().unwrap().label, "Pointer saved version");
                    assert!(owner.read(cx).house_ui.editing.is_none());
                    assert!(owner.read(cx).sheet_contains_focus(window, cx));
                    let room = owner.read(cx).house.active;
                    owner.update(cx, |app, cx| {
                        app.open_sheet(crate::house_ui::Sheet::Rooms, cx);
                        app.begin_name(crate::house_ui::NameTarget::Room(room), window, cx);
                    });
                    window.render_frame(cx);
                    window.input("Pointer saved room", cx);
                    window.click(gpui::SharedString::from(format!("room-save-{room}")), cx);
                });
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let _ = cx.update_window(handle, |_, window, cx| {
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    assert_eq!(owner.read(cx).home.name, "Pointer saved room");
                    assert!(owner.read(cx).house_ui.editing.is_none());
                    assert!(owner.read(cx).sheet_contains_focus(window, cx));
                    log::info!("KIT REPLAY PASS version-new pointer Space Enter and room/version Save pointer exactly once focus restoration");
                });
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::{TestEventExt, TestWindowExt};
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    for mode in ["pointer", "space", "enter"] {
                        let activate = |id: &str, window: &mut Window, cx: &mut gpui::App| {
                            log::info!("KIT ROOM ACTION mode={mode} target={id}");
                            let id = gpui::SharedString::from(id.to_string());
                            window.render_frame(cx);
                            if mode == "pointer" {
                                let center = window.find(id.clone()).bounds().center();
                                window.pointer_move(center, None, cx);
                                window.click(id, cx);
                            } else {
                                for _ in 0..150 {
                                    if window.find(id.clone()).focused() == Some(true) { break; }
                                    window.press("tab", cx);
                                }
                                assert_eq!(window.find(id.clone()).focused(), Some(true), "room action {id} must be Tab reachable for {mode}");
                                window.press(mode, cx);
                            }
                        };
                        let count = owner.read(cx).house.rooms.len();
                        assert_eq!(count, 1, "room fixture starts with one room");
                        activate("room-dup-0", window, cx);
                        assert_eq!(owner.read(cx).house.rooms.len(), count + 1);
                        activate("room-open-1", window, cx);
                        assert_eq!(owner.read(cx).house.active, 1);
                        assert!(owner.read(cx).house_ui.sheet == crate::house_ui::Sheet::None);
                        activate("room-switcher", window, cx);
                        activate("room-open-0", window, cx);
                        assert_eq!(owner.read(cx).house.active, 0);
                        assert!(owner.read(cx).house_ui.sheet == crate::house_ui::Sheet::None);
                        activate("room-switcher", window, cx);
                        activate("room-del-1", window, cx);
                        assert_eq!(owner.read(cx).house_ui.confirm_delete, Some(1));
                        assert_eq!(owner.read(cx).house.rooms.len(), count + 1, "first Delete only asks for confirmation");
                        activate("room-keep-1", window, cx);
                        assert!(owner.read(cx).house_ui.confirm_delete.is_none());
                        assert_eq!(owner.read(cx).house.rooms.len(), count + 1);
                        activate("room-del-1", window, cx);
                        activate("room-del-yes-1", window, cx);
                        assert_eq!(owner.read(cx).house.rooms.len(), count);
                        activate("room-new", window, cx);
                        assert_eq!(owner.read(cx).house.rooms.len(), count + 1);
                        assert!(owner.read(cx).house_ui.editing.is_some());
                        window.press("escape", cx);
                        assert!(owner.read(cx).house_ui.editing.is_none());
                        // Delete the extra throwaway room after New room was verified.
                        owner.update(cx, |app, cx| app.delete_room(1, cx));
                        window.render_frame(cx);
                    }
                    log::info!("KIT REPLAY PASS Rooms duplicate open Delete Keep confirm and New pointer Space Enter");
                });
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    let (tab, selected, bed) = owner.update(cx, |app, cx| {
                        let bed = app.layout.meta.index("bed").unwrap();
                        let previous = (app.studio.tab, app.selected, bed);
                        app.close_sheet(cx);
                        app.studio.tab = crate::studio::Tab::Controls;
                        app.select(Some(bed), cx);
                        previous
                    });
                    window.render_frame(cx);
                    for mode in ["pointer", "space", "enter"] {
                        let before = owner.read(cx).layout.placements[bed].yaw;
                        owner.update(cx, |app, cx| app.rotate_by(bed, 15.0, cx));
                        window.render_frame(cx);
                        let after = owner.read(cx).layout.placements[bed].yaw;
                        assert_eq!(window.find("redo").disabled(), Some(true));
                        window.click("redo", cx);
                        assert_eq!(owner.read(cx).layout.placements[bed].yaw, after, "disabled Redo rejects pointer");
                        for id in ["undo", "redo"] {
                            if mode == "pointer" { window.click(id, cx); }
                            else {
                                for _ in 0..100 {
                                    if window.find(id).focused() == Some(true) { break; }
                                    window.press("tab", cx);
                                }
                                assert_eq!(window.find(id).focused(), Some(true));
                                window.press(mode, cx);
                            }
                            let expected = if id == "undo" { before } else { after };
                            assert!((owner.read(cx).layout.placements[bed].yaw - expected).abs() < 0.0001);
                        }
                        assert_eq!(window.find("redo").disabled(), Some(true));
                        window.press("space", cx);
                        window.press("enter", cx);
                        assert_eq!(owner.read(cx).layout.placements[bed].yaw, after, "focused disabled Redo rejects keyboard");
                        window.click("undo", cx);
                        assert!((owner.read(cx).layout.placements[bed].yaw - before).abs() < 0.0001);
                    }
                    owner.update(cx, |app, cx| { app.studio.tab = tab; app.select(selected, cx); });
                    log::info!("KIT REPLAY PASS actual Undo Redo pointer Space Enter and disabled Redo rejection");
                });
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    let previous = owner.update(cx, |app, cx| {
                        assert!(app.light_devs.iter().all(|light| light.hue_id.is_none()), "scene replay must have no bound device targets");
                        let previous = (app.studio.tab, app.selected, app.active_scene, app.cfg.daylight.clone());
                        app.close_sheet(cx);
                        app.studio.tab = crate::studio::Tab::Controls;
                        app.select(None, cx);
                        app.panel_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
                        previous
                    });
                    window.render_frame(cx);
                    for mode in ["pointer", "space", "enter"] {
                        let activate = |id: &str, window: &mut Window, cx: &mut gpui::App| {
                            let id = gpui::SharedString::from(id.to_string());
                            window.render_frame(cx);
                            assert_eq!(window.find(id.clone()).role(), Some(gpui::Role::Button));
                            assert!(window.find(id.clone()).label().is_some_and(|label| !label.is_empty()));
                            if mode == "pointer" { window.click(id.clone(), cx); }
                            else {
                                for _ in 0..150 {
                                    if window.find(id.clone()).focused() == Some(true) { break; }
                                    window.press("tab", cx);
                                }
                                assert_eq!(window.find(id.clone()).focused(), Some(true), "chip {id} Tab reachability");
                                window.press(mode, cx);
                            }
                            window.render_frame(cx);
                            if mode != "pointer" {
                                assert_eq!(window.find(id).focused(), Some(true), "chip focus survives selected animation");
                            }
                        };
                        for (index, scene) in crate::app::SCENES.iter().enumerate() {
                            activate(scene.key, window, cx);
                            assert_eq!(owner.read(cx).active_scene, Some(index));
                            for other in crate::app::SCENES {
                                assert_eq!(window.find(other.key).checked(), Some(other.key == scene.key));
                            }
                        }
                        for key in ["day", "evening", "night", "live"] {
                            activate(&format!("daylight-{key}"), window, cx);
                            assert_eq!(owner.read(cx).cfg.daylight, key);
                            for other in ["day", "evening", "night", "live"] {
                                assert_eq!(window.find(gpui::SharedString::from(format!("daylight-{other}"))).checked(), Some(other == key));
                            }
                        }
                    }
                    owner.update(cx, |app, cx| {
                        app.studio.tab = previous.0;
                        app.select(previous.1, cx);
                        app.active_scene = previous.2;
                        app.cfg.daylight = previous.3;
                        app.cfg.save();
                        cx.notify();
                    });
                    log::info!("KIT REPLAY PASS scene and daylight chips pointer Space Enter Tab selected states without device targets");
                });
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    let previous = owner.update(cx, |app, cx| {
                        let previous = (app.studio.tab, app.selected, app.cfg.tv_on, app.live.tv.conn, app.live.tv.apps.clone());
                        app.close_sheet(cx);
                        app.studio.tab = crate::studio::Tab::Controls;
                        let tv = app.layout.meta.index("tv").unwrap();
                        app.select(Some(tv), cx);
                        assert!(app.live.tv.tv.is_none(), "scroll fixture has no device transport");
                        app.cfg.tv_on = true;
                        app.live.tv.conn = crate::live::TvConn::Connected;
                        app.live.tv.apps = (0..30).map(|i| crate::tv::App {
                            package: format!("fixture.app.{i}"), label: Some(format!("Scroll fixture app {i}")),
                        }).collect();
                        app.panel_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
                        app.cam_anim = None;
                        app.focus_shell(window, cx);
                        previous
                    });
                    window.render_frame(cx);
                    window.render_frame(cx);
                    assert_eq!(window.find("panel-scroll").role(), Some(gpui::Role::ScrollView));
                    assert_eq!(window.find("panel-scroll").label(), Some("Controls"));
                    let camera = owner.read(cx).cam.dist;
                    assert!(owner.read(cx).panel_scroll.max_offset().y > px(0.0), "Controls fixture overflows");
                    let focus = window.focused(cx).unwrap();
                    window.scroll("panel-scroll", gpui::ScrollDelta::Lines(gpui::point(0.0, -8.0)), cx);
                    assert!(owner.read(cx).panel_scroll.offset().y < px(0.0), "wheel scrolls Controls");
                    assert!(focus.is_focused(window), "wheel preserves keyboard focus");
                    window.scroll("panel-scroll", gpui::ScrollDelta::Lines(gpui::point(0.0, 1000.0)), cx);
                    assert_eq!(owner.read(cx).panel_scroll.offset().y, px(0.0), "Controls clamps at top");
                    assert_eq!(owner.read(cx).cam.dist, camera, "panel wheel never zooms viewport");
                    owner.update(cx, |app, cx| {
                        for i in 0..40 { app.history.record(&app.house, format!("Scroll fixture {i}"), "named"); }
                        app.open_sheet(crate::house_ui::Sheet::History, cx);
                    });
                    window.render_frame(cx);
                    window.render_frame(cx);
                    assert_eq!(window.find("history-scroll").role(), Some(gpui::Role::ScrollView));
                    assert_eq!(window.find("history-scroll").label(), Some("Saved versions"));
                    assert!(owner.read(cx).history_scroll.max_offset().y > px(0.0), "History fixture overflows");
                    window.scroll("history-scroll", gpui::ScrollDelta::Lines(gpui::point(0.0, -8.0)), cx);
                    assert!(owner.read(cx).history_scroll.offset().y < px(0.0), "wheel scrolls History");
                    window.scroll("history-scroll", gpui::ScrollDelta::Lines(gpui::point(0.0, 1000.0)), cx);
                    assert_eq!(owner.read(cx).history_scroll.offset().y, px(0.0));
                    assert_eq!(owner.read(cx).cam.dist, camera, "History wheel never zooms viewport");
                    let (chat, ai) = owner.update(cx, |app, cx| {
                        app.close_sheet(cx);
                        app.studio.tab = crate::studio::Tab::Studio;
                        let chat = std::mem::take(&mut app.studio.chat);
                        let ai = app.studio.ai.clone();
                        app.studio.ai = crate::studio::AiState::Ready;
                        app.studio.chat = (0..80).map(|i| crate::studio::ChatItem::new(crate::studio::Role::Note, format!("Scroll fixture note {i}"))).collect();
                        cx.notify();
                        (chat, ai)
                    });
                    window.render_frame(cx);
                    window.render_frame(cx);
                    assert_eq!(window.find("chat-scroll").role(), Some(gpui::Role::ScrollView));
                    assert_eq!(window.find("chat-scroll").label(), Some("Conversation history"));
                    let scroll = owner.read(cx).studio.scroll.clone();
                    assert!(scroll.max_offset().y > px(0.0), "chat fixture overflows");
                    scroll.scroll_to_bottom();
                    window.render_frame(cx);
                    window.render_frame(cx);
                    assert!(crate::studio::near_bottom(&scroll));
                    for mode in ["pointer", "space", "enter"] {
                        window.scroll("chat-scroll", gpui::ScrollDelta::Lines(gpui::point(0.0, 30.0)), cx);
                        assert!(!crate::studio::near_bottom(&scroll), "wheel reads older messages");
                        let at = scroll.offset();
                        crate::studio::follow(&scroll);
                        assert_eq!(scroll.offset(), at, "follow-tail does not pull reader off older messages");
                        window.render_frame(cx);
                        assert_eq!(window.find("jump-latest").role(), Some(gpui::Role::Button));
                        assert_eq!(window.find("jump-latest").label(), Some("Jump to latest"));
                        if mode == "pointer" { window.click("jump-latest", cx); }
                        else {
                            for _ in 0..150 {
                                if window.find("jump-latest").focused() == Some(true) { break; }
                                window.press("tab", cx);
                            }
                            assert_eq!(window.find("jump-latest").focused(), Some(true));
                            window.press(mode, cx);
                        }
                        window.render_frame(cx);
                        assert!(crate::studio::near_bottom(&scroll), "Jump to latest uses the existing shared handle");
                    }
                    owner.update(cx, |app, cx| {
                        app.studio.chat = chat; app.studio.ai = ai;
                        (app.studio.tab, app.selected, app.cfg.tv_on, app.live.tv.conn, app.live.tv.apps) = previous;
                        cx.notify();
                    });
                    log::info!("KIT REPLAY PASS Controls History chat wheel boundaries focus preservation and follow-tail shared handles");
                });
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::{TestEventExt, TestWindowExt};
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    let clipboard = cx.read_from_clipboard();
                    let previous = owner.update(cx, |app, cx| {
                        let previous = (
                            std::mem::take(&mut app.studio.chat), std::mem::take(&mut app.studio.expanded),
                            std::mem::replace(&mut app.studio.ai, crate::studio::AiState::Ready),
                            app.studio.tab, app.studio.busy, app.studio.copied.clone(),
                            app.studio.composer.as_ref().map(|composer| composer.read(cx).text().to_string()),
                        );
                        app.close_sheet(cx);
                        app.studio.tab = crate::studio::Tab::Studio;
                        app.studio.busy = false;
                        let mut reply = crate::studio::ChatItem::new(crate::studio::Role::Assistant, "Kit local reply\n```json\n{\"fixture\":true}\n```");
                        reply.steps.push(crate::chat::Step { tool: "home_read".into(), done: true, failed: false, secs: 0.1, started: None });
                        app.studio.chat = vec![crate::studio::ChatItem::new(crate::studio::Role::User, "Kit local prompt"), reply];
                        app.sync_chat_views(cx);
                        app.studio.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
                        cx.notify();
                        previous
                    });
                    window.render_frame(cx);
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        // Read-only Kit Editor is the desktop-selectable counterpart.
                        let reader = owner.read(cx).studio.chat[0].views[0].view.clone();
                        let (id, state) = reader.read(cx).replay_state();
                        window.render_frame(cx);
                        window.render_frame(cx);
                        let frame = window.find(id.clone()).bounds();
                        let bounds = window.within(id).find_by_label("Message text").bounds();
                        log::info!("KIT READONLY bounds={bounds:?} bytes={}", state.read(cx).value().len());
                        assert!(bounds.size.width >= px(50.0) && bounds.size.height >= px(20.0), "read-only text has usable bounds: {bounds:?}");
                        let start = gpui::point(frame.left() + px(2.0), frame.top() + px(10.0));
                        let end = gpui::point(frame.left() + px(50.0), frame.top() + px(10.0));
                        window.pointer_move(start, None, cx);
                        window.pointer_down(start, gpui::MouseButton::Left, cx);
                        use gpui::Focusable;
                        assert!(state.focus_handle(cx).is_focused(window), "pointer down focuses read-only text");
                        window.pointer_move(end, Some(gpui::MouseButton::Left), cx);
                        window.pointer_up(end, gpui::MouseButton::Left, cx);
                        assert!(!state.read(cx).selected_range().is_empty(), "pointer drag selects chat text");
                        window.press("ctrl-a", cx);
                        assert_eq!(state.read(cx).selected_range(), 0.."Kit local prompt".len());
                        window.press("ctrl-c", cx);
                        assert_eq!(clipboard_text("Kit local prompt", cx).as_deref(), Some("Kit local prompt"));
                        let cutaway = owner.read(cx).cutaway;
                        window.press("w", cx);
                        window.input("wr", cx);
                        window.press("backspace", cx);
                        window.press("delete", cx);
                        window.press("ctrl-v", cx);
                        window.press("ctrl-x", cx);
                        assert_eq!(state.read(cx).value().as_ref(), "Kit local prompt");
                        assert_eq!(owner.read(cx).cutaway, cutaway, "read-only selection does not trigger room keys");
                        log::info!("KIT REPLAY PASS read-only Kit text drag CtrlA CtrlC rejects typing paste cut delete and room shortcuts");
                    for mode in ["pointer", "space", "enter"] {
                        let activate = |id: &'static str, window: &mut Window, cx: &mut gpui::App| {
                            window.render_frame(cx);
                            log::info!("KIT CHAT ACTION mode={mode} target={id} bounds={:?}", window.find(id).bounds());
                            assert_eq!(window.find(id).role(), Some(gpui::Role::Button));
                            assert!(window.find(id).label().is_some_and(|label| !label.is_empty()));
                            if mode == "pointer" {
                                let center = window.find(id).bounds().center();
                                window.pointer_move(center, None, cx);
                                assert!(window.find(id).visible(), "pointer entry reveals chat action {id}");
                                window.click(id, cx);
                            }
                            else {
                                for _ in 0..150 {
                                    if window.find(id).focused() == Some(true) { break; }
                                    window.press("tab", cx);
                                }
                                assert_eq!(window.find(id).focused(), Some(true), "chat action {id} Tab reachability");
                                window.press(mode, cx);
                            }
                            window.render_frame(cx);
                        };
                        for (id, expected) in [("copy-u0", "Kit local prompt"), ("copy-t0", "Kit local reply\n```json\n{\"fixture\":true}\n```"), ("code-1-1", "{\"fixture\":true}")] {
                            activate(id, window, cx);
                            assert_eq!(owner.read(cx).studio.copied.as_ref().map(|copied| copied.0.as_str()), Some(id), "Copy callback {mode} {id}");
                            assert_eq!(clipboard_text(expected, cx).as_deref(), Some(expected), "clipboard payload {mode} {id}");
                        }
                        activate("fold-0", window, cx);
                        assert!(owner.read(cx).studio.expanded.contains(&0), "fold opens with {mode}");
                        activate("fold-btn-0", window, cx);
                        assert!(!owner.read(cx).studio.expanded.contains(&0));
                        activate("edit-u0", window, cx);
                        let composer = owner.read(cx).studio.composer.as_ref().unwrap();
                        assert_eq!(composer.read(cx).text(), "Kit local prompt");
                        assert!(composer.read(cx).focus_handle().is_focused(window));
                        assert_eq!(owner.read(cx).studio.chat.len(), 2, "Edit only stages a draft, without sending a prompt");
                    }
                    }));
                    owner.update(cx, |app, cx| {
                        app.studio.chat = previous.0; app.studio.expanded = previous.1;
                        app.studio.ai = previous.2; app.studio.tab = previous.3;
                        app.studio.busy = previous.4; app.studio.copied = previous.5;
                        if let (Some(composer), Some(text)) = (&app.studio.composer, previous.6) { composer.update(cx, |composer, cx| composer.set_text(text, cx)); }
                        cx.notify();
                    });
                    cx.write_to_clipboard(clipboard.unwrap_or_else(|| gpui::ClipboardItem::new_string(String::new())));
                    if let Err(error) = outcome { std::panic::resume_unwind(error); }
                    log::info!("KIT REPLAY PASS chat user reply code Copy Edit fold unfold pointer Space Enter without prompts");
                });
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::{TestEventExt, TestWindowExt};
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    let previous = (owner.read(cx).studio.tab, owner.read(cx).selected);
                    let light = owner.read(cx).light_devs.first().expect("sample light row").entity;
                    let pc = owner.read(cx).layout.meta.index("pc").unwrap();
                    let bed = owner.read(cx).layout.meta.index("bed").unwrap();
                    for mode in ["pointer", "space", "enter"] {
                        for (id, target) in [(format!("light-{light}"), light), (format!("dev-{pc}"), pc), (format!("furn-{bed}"), bed)] {
                            owner.update(cx, |app, cx| {
                                app.studio.tab = crate::studio::Tab::Controls;
                                app.select(None, cx);
                                app.focus_shell(window, cx);
                                app.panel_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
                            });
                            let activate = |id: &str, window: &mut Window, cx: &mut gpui::App| {
                                let id = gpui::SharedString::from(id.to_string());
                                window.render_frame(cx);
                                window.render_frame(cx);
                                if id.as_ref() != "back" {
                                    let area = window.find("panel-scroll").bounds();
                                    let bounds = window.find(id.clone()).bounds();
                                    let delta = if bounds.bottom() > area.bottom() { area.bottom() - bounds.bottom() - px(8.0) }
                                        else if bounds.top() < area.top() { area.top() - bounds.top() + px(8.0) } else { px(0.0) };
                                    let scroll = &owner.read(cx).panel_scroll;
                                    let offset = scroll.offset();
                                    scroll.set_offset(gpui::point(offset.x, offset.y + delta));
                                    window.render_frame(cx);
                                }
                                log::info!("KIT ROW ACTION mode={mode} target={id}");
                                assert_eq!(window.find(id.clone()).role(), Some(gpui::Role::Button));
                                assert!(window.find(id.clone()).label().is_some_and(|name| !name.is_empty()));
                                assert!(window.find(id.clone()).visible());
                                if mode == "pointer" {
                                    let center = window.find(id.clone()).bounds().center();
                                    window.pointer_move(center, None, cx);
                                    window.click(id, cx);
                                } else {
                                    for _ in 0..150 {
                                        if window.find(id.clone()).focused() == Some(true) { break; }
                                        window.press("tab", cx);
                                    }
                                    assert_eq!(window.find(id.clone()).focused(), Some(true), "row {id} Tab reachability");
                                    window.press(mode, cx);
                                }
                                window.render_frame(cx);
                            };
                            activate(&id, window, cx);
                            assert_eq!(owner.read(cx).selected, Some(target), "row selects its own entity");
                            let cutaway = owner.read(cx).cutaway;
                            window.press("w", cx);
                            assert_ne!(owner.read(cx).cutaway, cutaway, "selection restores live shell focus");
                            window.press("w", cx);
                            activate("back", window, cx);
                            assert!(owner.read(cx).selected.is_none());
                            let cutaway = owner.read(cx).cutaway;
                            window.press("w", cx);
                            assert_ne!(owner.read(cx).cutaway, cutaway, "Back restores live shell focus");
                            window.press("w", cx);
                        }
                    }
                    owner.update(cx, |app, cx| { app.studio.tab = previous.0; app.select(previous.1, cx); });
                    log::info!("KIT REPLAY PASS light device furniture rows and Back pointer Space Enter selection and focus restoration");
                });
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    use gpui::Focusable;
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    owner.update(cx, |app, cx| { app.close_sheet(cx); app.open_palette(window, cx); });
                    window.render_frame(cx);
                    window.input("daylight", cx);
                    assert_eq!(owner.read(cx).palette.as_ref().unwrap().input.read(cx).value().as_ref(), "daylight");
                    window.press("tab", cx);
                    assert_eq!(window.find("pal-0").focused(), Some(true), "Tab reaches the first palette result");
                    window.press("shift-tab", cx);
                    assert!(owner.read(cx).palette.as_ref().unwrap().input.focus_handle(cx).is_focused(window), "Shift+Tab restores palette input focus");
                    window.press("tab", cx);
                    assert_eq!(window.find("pal-0").focused(), Some(true));
                    window.press("escape", cx);
                    assert!(owner.read(cx).palette.is_none(), "Escape closes the Kit palette editor from a result");
                    let cutaway = owner.read(cx).cutaway;
                    window.press("w", cx);
                    assert_ne!(owner.read(cx).cutaway, cutaway, "palette dismissal restores shell shortcut focus");
                    window.press("w", cx);
                    log::info!("KIT REPLAY PASS palette typing Tab ShiftTab Escape");
                    for activation in ["pointer", "space", "enter"] {
                        let (before, toast_id) = owner.update(cx, |app, cx| {
                            // user_ops records the normalized persisted layout. Compare
                            // that same representation, not transient discovery floats.
                            app.sync_layout();
                            let before = serde_json::to_string(&app.home).unwrap();
                            app.user_ops(serde_json::json!([{ "rotate": { "id": "bed", "yaw": 45 } }]), "Kit fixture rotation", cx);
                            let toast = app.toasts.last().expect("local edit produces a toast");
                            assert!(toast.undo.is_some());
                            (before, toast.id)
                        });
                        window.render_frame(cx);
                        let card = gpui::SharedString::from(format!("toast-card-{toast_id}"));
                        let undo = gpui::SharedString::from(format!("toast-undo-{toast_id}"));
                        assert_eq!(window.find(card.clone()).role(), Some(gpui::Role::Alert));
                        assert_eq!(window.find(card).label(), Some("Kit fixture rotation"));
                        if activation == "pointer" { window.click(undo, cx); }
                        else {
                            for _ in 0..100 {
                                if window.find(undo.clone()).focused() == Some(true) { break; }
                                window.press("tab", cx);
                            }
                            assert_eq!(window.find(undo).focused(), Some(true));
                            window.press(activation, cx);
                        }
                        assert_eq!(serde_json::to_string(&owner.read(cx).home).unwrap(), before, "toast Undo restores the local fixture edit");
                        assert!(owner.read(cx).toasts.iter().all(|toast| toast.id != toast_id));
                        let cutaway = owner.read(cx).cutaway;
                        window.press("w", cx);
                        assert_ne!(owner.read(cx).cutaway, cutaway, "removing focused Undo restores shell shortcuts");
                        window.press("w", cx);
                    }
                    log::info!("KIT REPLAY PASS Toast Alert name Undo pointer Space Enter restoration");
                    let composer = owner.read(cx).studio.composer.clone().unwrap();
                    composer.read(cx).focus_handle().focus(window, cx);
                    window.render_frame(cx);
                    window.input("native draft", cx);
                    window.press("shift-enter", cx);
                    window.input("second line", cx);
                });
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let writes_before = cx.update_window(handle, |_, window, cx| {
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    let composer = owner.read(cx).studio.composer.clone().unwrap();
                    assert_eq!(composer.read(cx).text(), "native draft\nsecond line");
                    assert!(!owner.read(cx).studio.busy, "Shift+Enter must not dispatch a prompt");
                    log::info!("KIT REPLAY PASS composer native multiline draft without submit");
                    use gpui_kit::test::TestWindowExt;
                    owner.update(cx, |app, cx| { app.studio.screen = crate::studio::Screen::Discover; cx.notify(); });
                    window.render_frame(cx);
                    window.click("disc-back", cx);
                    assert!(owner.read(cx).studio.screen == crate::studio::Screen::Welcome, "discovery Back pointer activation");
                    owner.update(cx, |app, cx| { app.studio.screen = crate::studio::Screen::Discover; cx.notify(); });
                    window.render_frame(cx);
                    for _ in 0..100 {
                        if window.find("disc-back").focused() == Some(true) { break; }
                        window.press("tab", cx);
                    }
                    assert_eq!(window.find("disc-back").focused(), Some(true));
                    window.press("enter", cx);
                    assert!(owner.read(cx).studio.screen == crate::studio::Screen::Welcome, "discovery Back keyboard activation");
                    log::info!("KIT REPLAY PASS discovery Back pointer Tab Enter");
                    let writes_before = slider_writes.get();
                    let slider = this.upgrade().unwrap().read(cx).slider.clone().unwrap();
                    slider.update(cx, |slider, cx| slider.replay_accessibility_value(0.6, window, cx));
                    writes_before
                }).unwrap();
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let (expired_id, cutaway) = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    assert_eq!(slider_writes.get(), writes_before + 1, "accessibility-style slider value change invokes app callback once");
                    log::info!("KIT REPLAY PASS slider accessibility state callback");
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    let id = owner.update(cx, |app, cx| {
                        app.studio.screen = crate::studio::Screen::Done;
                        let revision = app.record("Expiry fixture", "test");
                        app.toast_undo("Expiry fixture", revision, cx);
                        app.toasts.last().unwrap().id
                    });
                    window.render_frame(cx);
                    let target = gpui::SharedString::from(format!("toast-undo-{id}"));
                    for _ in 0..100 {
                        if window.find(target.clone()).focused() == Some(true) { break; }
                        window.press("tab", cx);
                    }
                    assert_eq!(window.find(target).focused(), Some(true));
                    (id, owner.read(cx).cutaway)
                }).unwrap();
                cx.background_executor().timer(std::time::Duration::from_millis(3400)).await;
                let _ = cx.update_window(handle, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt;
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    assert!(owner.read(cx).toasts.iter().all(|toast| toast.id != expired_id));
                    window.press("w", cx);
                    assert_ne!(owner.read(cx).cutaway, cutaway, "expired focused Toast restores shell shortcuts");
                    window.press("w", cx);
                    log::info!("KIT REPLAY PASS focused Toast expiry restores shell focus");
                    let owner = _owner.as_ref().unwrap().upgrade().unwrap();
                    if std::env::var("TWINHAUS_KIT_CORE_ONLY").as_deref() == Ok("1") {
                        log::info!("KIT CORE PASS (full actual-control matrix intentionally excluded)");
                    } else {
                        crate::kit_matrix::run(&owner, window, cx);
                    }
                    log::info!("KIT REPLAY COMPLETE");
                    cx.quit();
                });
            })
            .detach();
        }
        Self {
            input: cx.new(|cx| InputState::new(window, cx).placeholder("Kit input gate")),
            restore: window.focused(cx),
            clicks: 0,
            test_disabled: false,
            switched: false,
            hidden: false,
            slider,
        }
    }
}

impl Render for KitGate {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.hidden {
            return div();
        }
        div()
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                this.input.update(cx, |input, cx| input.set_value("", window, cx));
                if let Some(focus) = &this.restore {
                    focus.focus(window, cx);
                }
                cx.stop_propagation();
            }))
            .absolute()
            .right(px(24.0))
            .top(px(100.0))
            .w(px(280.0))
            .child(Input::new(&self.input).id("kit-gate-input").aria_label("Kit input gate"))
            .child(gpui_kit::component::button::Button::new("kit-gate-next").label("Next"))
            .when_some(self.slider.clone(), |el, slider| el.child(slider))
            .child(crate::ui::toggle("kit-test-switch", self.switched).on_click(cx.listener(|this, _, _, cx| {
                this.switched = !this.switched;
                cx.notify();
            })))
            .child(crate::ui::button("kit-test-button", "Test button", crate::ui::Variant::Primary).disabled(self.test_disabled).on_click(
                cx.listener(|this, _, _, cx| {
                    this.clicks += 1;
                    cx.notify();
                }),
            ))
            .child(crate::ui::button("kit-disabled-button", "Disabled button", crate::ui::Variant::Secondary).disabled(true).on_click(
                cx.listener(|this, _, _, cx| {
                    this.clicks += 100;
                    cx.notify();
                }),
            ))
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, Focusable, TestAppContext};
    use gpui_kit::test::TestWindowExt;

    #[gpui::test]
    fn child_input_owns_keys_before_default_is_prevented(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, gate) = cx.update(|cx| {
            gpui_kit::open_window(Default::default(), cx, |window, cx| cx.new(|cx| super::KitGate::new(window, cx, None))).unwrap()
        });
        cx.update_window(window, |_, window, cx| {
            let shell_focus = cx.focus_handle();
            gate.read(cx).input.focus_handle(cx).focus(window, cx);
            window.render_frame(cx);
            assert!(!crate::app::shell_owns_keys(&shell_focus, window, cx), "an editor owns keys even before it prevents default");
            shell_focus.focus(window, cx);
            assert!(shell_focus.is_focused(window), "room focus is restored");
        })
        .unwrap();
    }
}
