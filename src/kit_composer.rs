//! Studio composer adapter: Kit owns editing; the app owns draft and attachments.
use crate::text_input::{Pasted, TextInputEvent};
use gpui::prelude::*;
use gpui::{div, px, Context, Entity, EventEmitter, FocusHandle, Render, SharedString, Window};
use gpui_kit::base::input::{InputAccessibility, InputEditorStyle, InputEvent, Textarea, TextareaState};

pub struct KitComposer {
    state: Entity<TextareaState>,
    text: String,
    pending: Option<String>,
    pasted: Vec<Pasted>,
    text_size: f32,
    focus: FocusHandle,
    placeholder: Option<SharedString>,
    rows: Option<usize>,
}
impl EventEmitter<TextInputEvent> for KitComposer {}
impl KitComposer {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 8).submit_on_enter(true));
        cx.subscribe(&state, |this, state, event: &InputEvent, cx| {
            match event {
                InputEvent::Change => {
                    this.text = state.read(cx).value().to_string();
                    cx.emit(TextInputEvent::Changed);
                }
                InputEvent::PressEnter { shift: false, .. } => cx.emit(TextInputEvent::Submit),
                _ => {}
            }
            cx.notify();
        })
        .detach();
        use gpui::Focusable;
        let focus = state.focus_handle(cx);
        Self { state, focus, placeholder: None, rows: None, text: String::new(), pending: None, pasted: Vec::new(), text_size: 14.0 }
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.text = text.into();
        self.pending = Some(self.text.clone());
        cx.notify();
    }
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_text("", cx);
    }
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    pub fn set_placeholder(&mut self, text: impl Into<SharedString>) {
        self.placeholder = Some(text.into());
    }
    pub fn set_text_size(&mut self, size: f32) {
        self.text_size = size;
    }
    pub fn set_max_lines(&mut self, lines: usize) {
        self.rows = Some(lines);
    }
    pub fn take_pasted(&mut self) -> Vec<Pasted> {
        std::mem::take(&mut self.pasted)
    }
}
impl Render for KitComposer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(value) = self.pending.take() {
            self.state.update(cx, |state, cx| state.set_value(value, window, cx));
        }
        if let Some(value) = self.placeholder.take() {
            self.state.update(cx, |state, cx| state.set_placeholder(value, window, cx));
        }
        if let Some(rows) = self.rows.take() {
            self.state.update(cx, |state, cx| state.set_auto_grow(1, rows, cx));
        }
        self.state.update(cx, |state, _| {
            state.set_editor_paddings(Default::default());
            state.set_editor_style(InputEditorStyle {
                foreground: gpui::rgb(crate::ui::TEXT).into(),
                muted_foreground: gpui::rgb(crate::ui::DIM).into(),
                selection: crate::ui::input_selection(),
                caret: gpui::rgb(crate::ui::ACCENT).into(),
                ..Default::default()
            });
            state.set_accessibility(
                InputAccessibility::new(Some(gpui::Role::MultilineTextInput)).with_label(Some("Describe your room".into())),
            );
        });
        div()
            .text_size(px(self.text_size))
            .line_height(gpui::relative(1.5))
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "up" && this.text.is_empty() {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.emit(TextInputEvent::RecallLast);
                }
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::Paste, _, cx| {
                let Some(item) = cx.read_from_clipboard() else {
                    cx.propagate();
                    return;
                };
                for entry in item.entries() {
                    match entry {
                        gpui::ClipboardEntry::ExternalPaths(paths) => this.pasted.push(Pasted::Files(paths.paths().to_vec())),
                        gpui::ClipboardEntry::Image(image) => {
                            let ext = match image.format {
                                gpui::ImageFormat::Png => "png",
                                gpui::ImageFormat::Jpeg => "jpg",
                                gpui::ImageFormat::Webp => "webp",
                                gpui::ImageFormat::Gif => "gif",
                                gpui::ImageFormat::Bmp => "bmp",
                                gpui::ImageFormat::Tiff => "tiff",
                                _ => "img",
                            };
                            this.pasted.push(Pasted::Image(ext.into(), image.bytes.clone()));
                        }
                        _ => {}
                    }
                }
                if this.pasted.is_empty() {
                    cx.propagate();
                } else {
                    cx.emit(TextInputEvent::Pasted);
                    cx.stop_propagation();
                }
            }))
            .child(Textarea::new(&self.state))
    }
}
