//! Kit-backed selectable chat text and shared composer events.
use gpui::prelude::*;
use gpui::{div, px, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, Render, SharedString, Window};
use gpui_kit::base::input::{
    Editor, EditorState, InputAccessibility, InputEditorStyle, InputEvent, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
};
use gpui_kit::base::TestSupportExt as _;

/// Events shared by the Kit-backed composer and chat text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextInputEvent {
    /// Enter (or Ctrl+Enter) was pressed. The text is left untouched; call
    /// the composer clear method from the handler if it should empty.
    Submit,
    /// The text changed (typing, IME, paste, cut, delete, undo, `set_text`, `clear`).
    Changed,
    /// Ctrl+V brought images or files; the composer exposes the pasted entries.
    Pasted,
    /// Up arrow in an empty editor (hosts use it to recall the last message).
    RecallLast,
}

/// Something pasted that isn't text.
#[derive(Clone, Debug)]
pub enum Pasted {
    /// Image bytes with a file extension ("png", "jpg", "bmp"...).
    Image(String, Vec<u8>),
    /// Files copied in Explorer.
    Files(Vec<std::path::PathBuf>),
}

/// Chat prose/code: Kit owns selection, keyboard navigation, copy and wrapping.
pub struct TextInput {
    state: Option<Entity<EditorState>>,
    selection_paint: Option<RangeDecorationCollection>,
    focus: FocusHandle,
    id: SharedString,
    content: String,
    pending: Option<String>,
    text_size: f32,
    color: Hsla,
    read_only: bool,
}
impl EventEmitter<TextInputEvent> for TextInput {}
impl TextInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: None,
            selection_paint: None,
            focus: cx.focus_handle(),
            id: format!("chat-readonly-{:?}", cx.entity_id()).into(),
            content: String::new(),
            pending: None,
            text_size: 13.5,
            color: gpui::rgb(crate::ui::TEXT).into(),
            read_only: false,
        }
    }
    pub fn text(&self) -> &str {
        &self.content
    }
    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.content = text.into().replace("\r\n", "\n").replace('\r', "\n");
        self.pending = Some(self.content.clone());
        cx.notify();
    }
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }
    pub fn set_text_size(&mut self, size: f32) {
        self.text_size = size;
    }
    pub fn set_text_color(&mut self, color: Hsla) {
        self.color = color;
    }
    #[cfg(feature = "kit-replay")]
    pub(crate) fn replay_state(&self) -> (SharedString, Entity<EditorState>) {
        (self.id.clone(), self.state.clone().expect("chat text has rendered"))
    }
}
impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl TextInput {
    pub(crate) fn input_state(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<EditorState> {
        if self.state.is_none() {
            let state = cx.new(|cx| {
                let mut state = EditorState::new(window, cx).searchable(false).context_menu(false).scroll_beyond_last_line(Some(0));
                state.set_line_number(false, window, cx);
                state.set_folding(false, window, cx);
                state.set_indent_guides(false, window, cx);
                state
            });
            self.selection_paint = Some(state.update(cx, |state, cx| state.create_range_decorations_collection(Vec::new(), cx)));
            cx.observe(&state, |_, _, cx| cx.notify()).detach();
            cx.observe_window_activation(window, |_, _, cx| cx.notify()).detach();
            cx.subscribe(&state, |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.content = state.read(cx).value().to_string();
                    cx.emit(TextInputEvent::Changed);
                }
                cx.notify();
            })
            .detach();
            let focused = self.focus.is_focused(window);
            self.focus = state.focus_handle(cx);
            if focused {
                self.focus.focus(window, cx);
            }
            self.state = Some(state);
        }
        let state = self.state.as_ref().unwrap().clone();
        let pending = self.pending.take();
        state.update(cx, |state, cx| {
            if let Some(value) = pending {
                state.set_value(value, window, cx);
            }
            state.set_readonly(self.read_only, cx);
            state.set_editor_paddings(Default::default());
            state.set_editor_style(InputEditorStyle {
                foreground: self.color,
                muted_foreground: gpui::rgb(crate::ui::DIM).into(),
                selection: crate::ui::input_selection(),
                caret: if self.read_only { gpui::rgba(0).into() } else { gpui::rgb(crate::ui::ACCENT).into() },
                ..Default::default()
            });
            state.set_accessibility(InputAccessibility::new(Some(gpui::Role::MultilineTextInput)).with_label(Some("Message text".into())));
        });
        // Kit suppresses its normal selection paint in an inactive window.
        // A public Editor range fill preserves the shipped retained highlight;
        // Kit still supplies the selection range, geometry, input and copying.
        let range = state.read(cx).selected_range();
        let native_selection = window.is_window_active() && state.read(cx).has_selection_focus(window, cx);
        let decorations = if self.read_only && !native_selection && !range.is_empty() {
            let mut color = crate::ui::input_selection();
            if !self.focus.is_focused(window) {
                color.a *= 0.5;
            }
            vec![RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(color)]
        } else {
            Vec::new()
        };
        self.selection_paint.as_ref().unwrap().set(decorations, cx);
        state
    }
}
fn traverse(window: &mut Window, cx: &mut App, backwards: bool) {
    let trap = gpui_kit::base::active_focus_trap(window, cx);
    let mut visited = Vec::new();
    loop {
        if backwards {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        let Some(trap) = &trap else {
            break;
        };
        if trap.contains_focused(window, cx) {
            break;
        }
        let focus = window.focused(cx);
        if visited.contains(&focus) {
            trap.focus(window, cx);
            break;
        }
        visited.push(focus);
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.input_state(window, cx);
        div()
            .id(self.id.clone())
            .test_support()
            // A readonly Editor has no indentation to perform. Preserve the
            // shell's Tab traversal and any active Kit focus trap instead.
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::IndentInline, window, cx| {
                if this.read_only {
                    traverse(window, cx, false);
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::OutdentInline, window, cx| {
                if this.read_only {
                    traverse(window, cx, true);
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .relative()
            .w_full()
            .overflow_hidden()
            .text_size(px(self.text_size))
            .line_height(px((self.text_size * 1.5).round()))
            // Hidden static text supplies the original intrinsic size and wraps.
            // Only Kit paints, selects and handles input; the sizing text has no
            // paint, hitbox or accessibility node because it is invisible.
            .child(div().invisible().child(SharedString::from(self.content.clone())))
            // Keep the empty gutter/end margin outside the original text box.
            // Preserve two pixels for overhanging glyph ink at the left clip;
            // the total extra width stays 18px, so wrapping is unchanged.
            .child(div().absolute().top_0().left(px(-6.0)).right(px(-12.0)).bottom_0().flex().flex_col().child(Editor::new(&state)))
    }
}
