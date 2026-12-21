//! Shell slider: Kit interaction and application-owned track styling.
use crate::app::Twinhaus;
use gpui::prelude::*;
use gpui::{div, px, rgb, Context, Entity, Hsla, Render, WeakEntity, Window};
use gpui_kit::base::{Slider, SliderIndicator, SliderThumb, SliderTrack};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use std::rc::Rc;
pub type Setter = Rc<dyn Fn(&mut Twinhaus, f32, &mut Context<Twinhaus>)>;
pub struct KitSlider {
    state: Entity<SliderState>,
    pub value: f32,
    source_value: f32,
    reported_value: f32,
    pending: Option<f32>,
    pub fill: Hsla,
    pub gradient: Option<Vec<Hsla>>,
    pub setter: Setter,
    name: String,
    focus: gpui::FocusHandle,
    owner: WeakEntity<Twinhaus>,
}
impl KitSlider {
    pub fn new(
        name: String,
        value: f32,
        fill: Hsla,
        gradient: Option<Vec<Hsla>>,
        setter: Setter,
        owner: WeakEntity<Twinhaus>,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|_| SliderState::new().min(0.0).max(1.0).step(0.01).default_value(value));
        cx.subscribe(&state, move |this, _, event: &SliderEvent, cx| {
            if let SliderEvent::Change(value) = event {
                this.report_value(value.end(), cx);
            }
        })
        .detach();
        // Accessibility changes notify state without emitting SliderEvent::Change.
        // Observing both paths preserves app semantics; reported_value deduplicates them.
        cx.observe(&state, |this, state, cx| this.report_value(state.read(cx).value().end(), cx)).detach();
        Self {
            state,
            value,
            source_value: value,
            reported_value: value,
            pending: None,
            fill,
            gradient,
            setter,
            name,
            focus: cx.focus_handle(),
            owner,
        }
    }
    fn report_value(&mut self, value: f32, cx: &mut Context<Self>) {
        if self.reported_value == value {
            return;
        }
        self.reported_value = value;
        self.value = value;
        let setter = self.setter.clone();
        let _ = self.owner.update(cx, |app, cx| setter(app, value, cx));
        cx.notify();
    }
    pub fn sync_value(&mut self, value: f32) {
        if self.source_value != value {
            self.source_value = value;
            self.pending = Some(value);
        }
    }
    #[cfg(feature = "kit-replay")]
    pub fn replay_accessibility_value(&mut self, value: f32, window: &mut Window, cx: &mut Context<Self>) {
        // Base Slider's accessibility handlers use set_value without a Change event.
        self.state.update(cx, |state, cx| state.set_value(value, window, cx));
    }
    #[cfg(feature = "kit-replay")]
    pub fn current_value(&self, cx: &gpui::App) -> f32 {
        self.state.read(cx).value().end()
    }
}
impl Render for KitSlider {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(value) = self.pending.take() {
            // Source synchronization is not a user edit.
            self.reported_value = value;
            self.state.update(cx, |state, cx| state.set_value(value, window, cx));
        }
        self.value = self.state.read(cx).value().end();
        let bar = if let Some(colors) = &self.gradient {
            div()
                .flex()
                .w_full()
                .h(px(10.0))
                .rounded_full()
                .overflow_hidden()
                .children(colors.iter().map(|color| div().flex_1().h_full().bg(*color)))
                .into_any_element()
        } else {
            div()
                .relative()
                .w_full()
                .h(px(6.0))
                .rounded_full()
                .bg(rgb(0x2e2823))
                .child(div().absolute().left_0().top_0().h_full().w(gpui::relative(self.value)).rounded_full().bg(self.fill))
                .into_any_element()
        };
        let focus = self.focus.clone();
        div()
            .id("kit-slider-frame")
            .track_focus(&self.focus)
            .focus_visible(crate::ui::keyboard_focus)
            .w_full()
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| focus.focus(window, cx))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                this.value = this.state.read(cx).value().end();
                let next = match event.keystroke.key.as_str() {
                    "left" | "down" => this.value - 0.01,
                    "right" | "up" => this.value + 0.01,
                    "home" => 0.0,
                    "end" => 1.0,
                    _ => return,
                }
                .clamp(0.0, 1.0);
                this.state.update(cx, |state, cx| state.set_value(next, window, cx));
                this.report_value(next, cx);
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                Slider::new(&self.state)
                    .accessibility_label(self.name.clone())
                    .w_full()
                    .h(px(22.0))
                    .relative()
                    .child(
                        SliderTrack::new(&self.state)
                            .w_full()
                            .h_full()
                            .flex()
                            .items_center()
                            .child(SliderIndicator::new(&self.state).w_full().h_full().flex().items_center().child(bar)),
                    )
                    .child(
                        SliderThumb::new(&self.state)
                            .absolute()
                            .left(gpui::relative(self.value))
                            .ml(px(-8.0))
                            .top(px(3.0))
                            .size(px(16.0))
                            .rounded_full()
                            .bg(rgb(0xf6efe4))
                            .border_2()
                            .border_color(rgb(0x1a1612)),
                    ),
            )
    }
}
