//! In-process view tests for the desktop composer and buttons.
//!
//! These run through GPUI's test platform: no window server, no GPU and no OS
//! input. They build the same widgets the studio panel uses (`TextInput` and
//! `ui::button`), type into them, click them and advance the fake clock, so a
//! regression in the shared desktop controls fails in `cargo test` instead of
//! only in the full app.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{div, px, rgb, Context, Entity, Modifiers, Render, TestAppContext, Window};

use crate::kit_composer::KitComposer as TextInput;
use crate::text_input::TextInputEvent;
use crate::ui::{self, button, label, Variant};

/// A miniature studio panel: a title, the composer, a send button and a
/// secondary button. Every widget here is the one the real panel renders.
struct ComposerHarness {
    input: Entity<TextInput>,
    sent: Vec<String>,
    clicks: usize,
    cleared: usize,
}

impl ComposerHarness {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new(window, cx));
        cx.subscribe(&input, |this, input, event: &TextInputEvent, cx| {
            if *event == TextInputEvent::Submit {
                let text = input.read(cx).text().trim().to_string();
                this.sent.push(text);
                input.update(cx, |input, cx| input.clear(cx));
            }
            cx.notify();
        })
        .detach();
        Self { input, sent: Vec::new(), clicks: 0, cleared: 0 }
    }
}

impl Render for ComposerHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = self.input.clone();
        let status = format!("{} sent, {} clicks, {} cleared", self.sent.len(), self.clicks, self.cleared);
        div()
            .size_full()
            .p(px(24.0))
            .bg(rgb(ui::BG))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(label("Studio composer"))
            .child(
                div()
                    .id("composer-box")
                    .p(px(10.0))
                    .bg(rgb(ui::CARD))
                    .border_1()
                    .border_color(rgb(ui::LINE))
                    .rounded(px(10.0))
                    .child(input),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(button("test-send", "Send", Variant::Primary).debug_selector(|| "test-send".to_string()).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.clicks += 1;
                            let text = this.input.read(cx).text().trim().to_string();
                            this.sent.push(text);
                            this.input.update(cx, |input, cx| input.clear(cx));
                            cx.notify();
                        },
                    )))
                    .child(button("test-clear", "Clear", Variant::Ghost).debug_selector(|| "test-clear".to_string()).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.cleared += 1;
                            this.input.update(cx, |input, cx| input.clear(cx));
                            cx.notify();
                        }),
                    )),
            )
            .child(div().text_size(px(ui::T_XS)).text_color(rgb(ui::MUTED)).child(status))
    }
}

/// Opens the harness, focuses the composer and returns the view.
fn open(cx: &mut TestAppContext) -> (Entity<ComposerHarness>, &mut gpui::VisualTestContext) {
    cx.update(gpui_kit::init);
    let mut content = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let harness = cx.new(|cx| ComposerHarness::new(window, cx));
        let focus = harness.read(cx).input.read(cx).focus_handle();
        window.focus(&focus, cx);
        content = Some(harness.clone());
        gpui_kit::base::Root::new(harness, window, cx)
    });
    (content.unwrap(), cx)
}

#[gpui::test]
fn composer_types_and_enter_submits(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.run_until_parked();

    cx.simulate_input("make it cozy");
    cx.read_entity(&view, |harness, cx| assert_eq!(harness.input.read(cx).text(), "make it cozy"));

    cx.simulate_keystrokes("enter");
    cx.read_entity(&view, |harness, cx| {
        assert_eq!(harness.sent, vec!["make it cozy".to_string()]);
        assert_eq!(harness.input.read(cx).text(), "", "submit clears the composer");
    });

    // The caret blink runs on a fake timer: it must not submit again, and
    // advancing the clock must not require a real sleep.
    cx.executor().advance_clock(Duration::from_millis(700));
    cx.run_until_parked();
    cx.read_entity(&view, |harness, _| assert_eq!(harness.sent.len(), 1));
}

#[gpui::test]
fn buttons_send_and_clear_with_simulated_clicks(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.run_until_parked();

    cx.simulate_input("a reading nook");
    let send = cx.debug_bounds("test-send").expect("send button was laid out");
    cx.simulate_click(send.center(), Modifiers::default());
    cx.read_entity(&view, |harness, cx| {
        assert_eq!(harness.clicks, 1);
        assert_eq!(harness.sent, vec!["a reading nook".to_string()]);
        assert_eq!(harness.input.read(cx).text(), "");
    });

    cx.simulate_input("draft");
    let clear = cx.debug_bounds("test-clear").expect("clear button was laid out");
    cx.simulate_click(clear.center(), Modifiers::default());
    cx.read_entity(&view, |harness, cx| {
        assert_eq!(harness.cleared, 1);
        assert_eq!(harness.input.read(cx).text(), "");
        assert_eq!(harness.sent.len(), 1, "clearing does not send");
    });
}

#[gpui::test]
fn kit_composer_multiline_paste_and_shift_enter_keep_a_draft(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.run_until_parked();
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("first\nsecond".into())));
    cx.simulate_keystrokes("ctrl-v");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("third");
    cx.read_entity(&view, |harness, cx| {
        assert_eq!(harness.input.read(cx).text(), "first\nsecond\nthird");
        assert!(harness.sent.is_empty(), "Shift+Enter must not submit");
    });
}

struct ReadonlyHarness {
    input: Entity<crate::text_input::TextInput>,
}
impl Render for ReadonlyHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .items_start()
            .child(div().w(px(240.0)).debug_selector(|| "readonly-chat-box".to_string()).child(self.input.clone()))
            .child(crate::ui::base_button("readonly-next").accessibility_label("After message").child("After message"))
    }
}

#[gpui::test]
fn readonly_chat_select_all_copy_rejects_edits_and_keeps_line_height(cx: &mut TestAppContext) {
    use gpui::Focusable;
    cx.update(gpui_kit::init);
    let mut harness = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| ReadonlyHarness {
            input: cx.new(|cx| {
                let mut input = crate::text_input::TextInput::new(cx);
                input.set_read_only(true);
                input.set_text_size(13.5);
                input.set_text("First line\nSecond line", cx);
                input
            }),
        });
        harness = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let harness = harness.unwrap();
    cx.run_until_parked();
    cx.update(|window, cx| harness.read(cx).input.focus_handle(cx).focus(window, cx));
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    cx.update(|_, cx| assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("First line\nSecond line")));
    cx.simulate_input("must not replace");
    cx.simulate_keystrokes("backspace delete ctrl-x ctrl-v ctrl-z");
    cx.read_entity(&harness, |view, cx| assert_eq!(view.input.read(cx).text(), "First line\nSecond line"));
    assert_eq!(cx.debug_bounds("readonly-chat-box").unwrap().size.height, px(40.0));
    cx.update(|window, cx| {
        let input = harness.read(cx).input.clone();
        let state = input.update(cx, |input, cx| input.input_state(window, cx));
        assert_eq!(state.read(cx).display_map().wrap_row_count(), 2, "Kit wrapping agrees with the measured text");
    });
}

struct ReadonlyBubbleHarness {
    input: Entity<crate::text_input::TextInput>,
}

#[gpui::test]
fn readonly_chat_soft_wrap_matches_its_intrinsic_height(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut harness = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| ReadonlyHarness {
            input: cx.new(|cx| {
                let mut input = crate::text_input::TextInput::new(cx);
                input.set_read_only(true);
                input.set_text("A long message wraps naturally inside the chat column, keeping every line visible without adding a second scroll area.", cx);
                input
            }),
        });
        harness = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let harness = harness.unwrap();
    cx.run_until_parked();
    let height = cx.debug_bounds("readonly-chat-box").unwrap().size.height;
    cx.update(|window, cx| {
        let input = harness.read(cx).input.clone();
        let state = input.update(cx, |input, cx| input.input_state(window, cx));
        let rows = state.read(cx).display_map().wrap_row_count();
        assert!(rows > 1, "fixture must exercise soft wrapping");
        assert_eq!(height, px(rows as f32 * 20.0), "Kit's soft wraps must fit the original sizing text exactly");
    });
}
impl Render for ReadonlyBubbleHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(240.0)).flex().justify_end().child(
            div()
                .w_full()
                .max_w(px(140.0))
                .px(px(13.0))
                .py(px(9.0))
                .debug_selector(|| "readonly-bubble".to_string())
                .child(self.input.clone()),
        )
    }
}
#[gpui::test]
fn readonly_chat_keeps_original_bubble_width_for_short_text(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| ReadonlyBubbleHarness {
            input: cx.new(|cx| {
                let mut input = crate::text_input::TextInput::new(cx);
                input.set_read_only(true);
                input.set_text("Short", cx);
                input
            }),
        });
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("readonly-bubble").unwrap();
    assert_eq!(bounds.size.width, px(140.0), "short text keeps the original bubble width");
    assert_eq!(bounds.size.height, px(38.0));
}

#[gpui::test]
fn readonly_chat_tab_traverses_out_and_back(cx: &mut TestAppContext) {
    use gpui::Focusable;
    use gpui_kit::test::TestWindowExt;
    cx.update(gpui_kit::init);
    let mut harness = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| ReadonlyHarness {
            input: cx.new(|cx| {
                let mut input = crate::text_input::TextInput::new(cx);
                input.set_read_only(true);
                input.set_text("Message", cx);
                input
            }),
        });
        harness = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let harness = harness.unwrap();
    cx.run_until_parked();
    cx.update(|window, cx| harness.read(cx).input.focus_handle(cx).focus(window, cx));
    cx.simulate_keystrokes("tab");
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("readonly-next").focused(), Some(true));
    });
    cx.simulate_keystrokes("shift-tab");
    cx.update(|window, cx| assert!(harness.read(cx).input.focus_handle(cx).is_focused(window)));
}
