//! Twinhaus visual language: a warm, dark palette that matches the room's
//! lamp-lit foil walls, and the small stateless widgets the panels share.

use gpui::prelude::*;
use gpui::{div, hsla, px, rgb, rgba, AnyElement, BoxShadow, Div, FontWeight, Hsla, SharedString};

pub const BG: u32 = 0x0c0b0a;
pub const PANEL: u32 = 0x12100e;
pub const CARD: u32 = 0x1a1714;
pub const CARD_HI: u32 = 0x231f1b;
pub const CARD_HOVER: u32 = 0x2a2520;
pub const LINE: u32 = 0x2a2521;
pub const LINE_SOFT: u32 = 0x1f1b18;
pub const TEXT: u32 = 0xf1e9de;
pub const MUTED: u32 = 0xb1a596;
pub const DIM: u32 = 0x7c7165;
pub const ACCENT: u32 = 0xf3a35c;
pub const ACCENT_HI: u32 = 0xffbd7f;
pub const ACCENT_SOFT: u32 = 0x3a2716;
pub const OK: u32 = 0x86d3a0;
pub const WARN: u32 = 0xe9b35f;
pub const BAD: u32 = 0xe8826a;
pub const COOL: u32 = 0x9cc2ff;

/// IBM Plex Sans Medium, using its Windows family name.
pub const TITLE_FONT: &str = "IBM Plex Sans Medm";
/// Interface: Geist (OFL).
pub const SANS: &str = "Geist";

/// Project the existing palette into both Kit layers before opening windows.
pub fn init_kit_theme(cx: &mut gpui::App) {
    use gpui_kit::component::{Theme, ThemeMode};
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = SANS.into();
        theme.font_size = px(T_SM);
        theme.radius = px(8.0);
        theme.radius_lg = px(12.0);
        theme.colors.background = rgb(BG).into();
        theme.colors.foreground = rgb(TEXT).into();
        theme.colors.border = rgb(LINE).into();
        theme.colors.input = rgb(CARD).into();
        theme.colors.primary = rgb(ACCENT).into();
        theme.colors.primary_foreground = rgb(0x1d1206).into();
        theme.colors.ring = rgb(ACCENT).into();
        theme.colors.muted = rgb(CARD_HI).into();
        theme.colors.muted_foreground = rgb(DIM).into();
        theme.colors.secondary = rgb(CARD_HI).into();
        theme.colors.secondary_foreground = rgb(TEXT).into();
        theme.colors.accent = rgb(ACCENT_SOFT).into();
        theme.colors.accent_foreground = rgb(TEXT).into();
        theme.colors.popover = rgb(PANEL).into();
        theme.colors.popover_foreground = rgb(TEXT).into();
        theme.colors.primary_hover = rgb(ACCENT_HI).into();
        theme.colors.primary_active = rgb(ACCENT).into();
        theme.colors.button = rgb(CARD_HI).into();
        theme.colors.button_foreground = rgb(TEXT).into();
        theme.colors.button_hover = rgb(CARD_HOVER).into();
        theme.colors.button_primary = rgb(ACCENT).into();
        theme.colors.button_primary_foreground = rgb(0x1d1206).into();
        theme.colors.button_primary_hover = rgb(ACCENT_HI).into();
        theme.colors.danger = rgb(BAD).into();
        theme.colors.success = rgb(OK).into();
        theme.colors.warning = rgb(WARN).into();
        theme.colors.info = rgb(COOL).into();
        theme.colors.caret = rgb(ACCENT).into();
        theme.colors.selection = input_selection();
        theme.colors.list = rgb(CARD).into();
        theme.colors.list_hover = rgb(CARD_HI).into();
        theme.colors.list_active = rgb(ACCENT_SOFT).into();
        theme.colors.sidebar = rgb(PANEL).into();
        theme.colors.sidebar_foreground = rgb(TEXT).into();
        theme.colors.slider_bar = rgb(ACCENT).into();
        theme.colors.slider_thumb = rgb(ACCENT_HI).into();
        theme.colors.switch = rgb(CARD_HOVER).into();
        theme.colors.switch_thumb = rgb(TEXT).into();
        theme.colors.tab = rgb(PANEL).into();
        theme.colors.tab_bar = rgb(PANEL).into();
        theme.colors.tab_active = rgb(CARD_HI).into();
        theme.colors.tab_foreground = rgb(MUTED).into();
        theme.colors.tab_active_foreground = rgb(TEXT).into();
    });
}

pub fn input_selection() -> Hsla {
    let mut color: Hsla = rgb(ACCENT).into();
    color.a = 0.32;
    color
}

pub const S2: f32 = 8.0;
pub const S3: f32 = 12.0;

pub const T_XS: f32 = 11.0;
pub const T_SM: f32 = 12.0;
pub const T_MD: f32 = 13.0;
pub const T_LG: f32 = 15.5;

pub fn glass(alpha: f32) -> Hsla {
    hsla(0.07, 0.12, 0.06, alpha)
}

pub fn soft_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: hsla(0.0, 0.0, 0.0, 0.45),
        offset: gpui::point(px(0.0), px(6.0)),
        blur_radius: px(22.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

pub fn glow(color: Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow { color, offset: gpui::point(px(0.0), px(0.0)), blur_radius: px(14.0), spread_radius: px(0.0), inset: false }]
}

/// Section label in sentence case ("SCENES · 1-5" reads as "Scenes · 1-5").
pub fn label(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div().text_size(px(T_XS)).font_weight(FontWeight::MEDIUM).text_color(rgb(DIM)).child(sentence_case(&text))
}

/// Lowercases shouting words but keeps acronyms and names.
pub fn sentence_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut first = true;
    for (i, word) in s.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let letters: String = word.chars().filter(|c| c.is_alphabetic()).collect();
        let shouting = letters.len() > 1 && letters.chars().all(|c| c.is_uppercase());
        let w = if !shouting {
            word.to_string()
        } else {
            match letters.as_str() {
                "TV" | "PC" | "AI" | "HDR" | "LED" | "MCP" | "OK" | "ADB" | "USB" | "IP" => word.to_string(),
                "HUE" => word.replace("HUE", "Hue"),
                "WINDOWS" => word.replace("WINDOWS", "Windows"),
                "ASSISTANT" => word.replace("ASSISTANT", "Assistant"),
                "TWIN" => word.replace("TWIN", "Twin"),
                _ => {
                    let lower = word.to_lowercase();
                    if first {
                        let mut c = lower.chars();
                        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
                    } else {
                        lower
                    }
                }
            }
        };
        if !letters.is_empty() {
            first = false;
        }
        out.push_str(&w);
    }
    out
}

pub fn body(text: impl Into<SharedString>) -> Div {
    div().text_size(px(T_SM)).text_color(rgb(MUTED)).line_height(px(17.0)).child(text.into())
}

pub fn value(text: impl Into<SharedString>) -> Div {
    div().text_size(px(T_SM)).text_color(rgb(TEXT)).child(text.into())
}

pub fn dot(color: Hsla, size: f32) -> Div {
    div().w(px(size)).h(px(size)).flex_none().rounded_full().bg(color)
}

pub fn card() -> Div {
    div().flex().flex_col().gap(px(S2 + 2.0)).p(px(S3 + 4.0)).rounded(px(12.0)).bg(rgb(CARD))
}

pub use crate::icons::icon;

/// The Twinhaus logo, `size` px square. Compiled in, so it cannot go missing.
pub fn logo(size: f32) -> gpui::Img {
    static MARK: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    let mark = MARK.get_or_init(|| {
        let png = include_bytes!("../assets/brand/twinhaus-mark-52.png");
        std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png.to_vec()))
    });
    gpui::img(mark.clone()).w(px(size)).h(px(size)).flex_none()
}

pub fn section(title: impl Into<SharedString>) -> Div {
    div().flex().flex_col().gap(px(S2)).child(label(title))
}

pub fn kbd(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(CARD_HI))
        .text_size(px(9.5))
        .text_color(rgb(MUTED))
        .child(text.into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

/// Kit owns activation and accessibility; this adapter gates visual states too.
#[derive(gpui::IntoElement)]
pub struct ShellButton {
    inner: gpui_kit::base::Button,
    disabled: bool,
    hover: gpui::Rgba,
}
impl ShellButton {
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    pub fn on_click(mut self, handler: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static) -> Self {
        self.inner = self.inner.on_click(handler);
        self
    }
}
impl gpui::Styled for ShellButton {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        self.inner.style()
    }
}
impl gpui::ParentElement for ShellButton {
    fn extend(&mut self, elements: impl IntoIterator<Item = gpui::AnyElement>) {
        self.inner.extend(elements);
    }
}
impl gpui::InteractiveElement for ShellButton {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.inner.interactivity()
    }
    fn track_focus(mut self, focus: &gpui::FocusHandle) -> Self {
        self.inner = self.inner.track_focus(focus);
        self
    }
}
impl gpui::StatefulInteractiveElement for ShellButton {}
impl gpui::RenderOnce for ShellButton {
    fn render(self, _: &mut gpui::Window, _: &mut gpui::App) -> impl IntoElement {
        let Self { inner, disabled, hover } = self;
        inner.disabled(disabled).when(!disabled, |button| button.hover(move |s| s.bg(hover)).active(|s| s.opacity(0.82)))
    }
}

pub fn button(id: impl Into<SharedString>, text: impl Into<SharedString>, variant: Variant) -> ShellButton {
    let (bg, fg, border, hover) = match variant {
        Variant::Primary => (rgb(ACCENT), rgb(0x1d1206), rgb(ACCENT), rgb(ACCENT_HI)),
        Variant::Secondary => (rgb(CARD_HI), rgb(TEXT), rgb(LINE), rgb(CARD_HOVER)),
        Variant::Ghost => (rgba(0x00000000), rgb(MUTED), rgb(LINE), rgb(CARD_HI)),
        Variant::Danger => (rgb(0x3a1d17), rgb(0xffb4a2), rgb(0x5a2a20), rgb(0x4a241c)),
    };
    let id: SharedString = id.into();
    let text: SharedString = text.into();
    let inner = base_button(id)
        .styles(|styles| styles.disabled(|s| s.opacity(0.5)))
        .accessibility_label(text.clone())
        .child(div().text_size(px(T_SM)).child(text))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .h(px(30.0))
        .px(px(S3))
        .rounded(px(8.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(T_SM))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .cursor_pointer();
    ShellButton { inner, disabled: false, hover }
}

#[derive(gpui::IntoElement)]
pub struct PowerSwitch(gpui_kit::base::Switch);
impl PowerSwitch {
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.0 = self.0.accessibility_label(label);
        self
    }
    pub fn on_click(self, handler: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static) -> Self {
        Self(self.0.on_change(move |_, event, window, cx| handler(event, window, cx)))
    }
}
impl gpui::RenderOnce for PowerSwitch {
    fn render(self, _: &mut gpui::Window, _: &mut gpui::App) -> impl IntoElement {
        self.0
    }
}
pub fn toggle(id: impl Into<SharedString>, on: bool) -> PowerSwitch {
    let id: SharedString = id.into();
    let name = match id.as_ref() {
        "master-power" => "All lights",
        "device-power" => "Device power",
        "tv-power" => "TV power",
        "hub-power" => "Hub power",
        "mon-power" => "Monitor power",
        "mirror" => "Mirror monitors",
        _ => "Power",
    };
    PowerSwitch(
        gpui_kit::base::Switch::new(id)
            .focus_visible(keyboard_focus)
            .checked(on)
            .accessibility_label(name)
            .w(px(40.0))
            .h(px(22.0))
            .rounded_full()
            .relative()
            .bg(if on { rgb(ACCENT) } else { rgb(CARD_HOVER) })
            .border_1()
            .border_color(if on { rgb(ACCENT_HI) } else { rgb(LINE) })
            .child(
                gpui_kit::base::SwitchThumb::new(on)
                    .absolute()
                    .top(px(2.0))
                    .left(px(if on { 20.0 } else { 2.0 }))
                    .size(px(16.0))
                    .rounded_full()
                    .bg(if on { rgb(0x241507) } else { rgb(0x8d8377) }),
            ),
    )
}

pub fn keyboard_focus(s: gpui::StyleRefinement) -> gpui::StyleRefinement {
    // The dark inner shadow provides an offset gap and masks the filled
    // drop-shadow core beneath transparent text actions.
    s.shadow(vec![
        BoxShadow {
            color: rgb(ACCENT).into(),
            offset: gpui::point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(4.0),
            inset: false,
        },
        BoxShadow {
            color: rgb(BG).into(),
            offset: gpui::point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(2.0),
            inset: false,
        },
    ])
}
pub fn base_button(id: impl Into<SharedString>) -> gpui_kit::base::Button {
    gpui_kit::base::Button::new(id.into()).line_height(gpui::phi()).focus_visible(keyboard_focus)
}

pub fn row(id: impl Into<SharedString>, selected: bool) -> gpui_kit::base::Button {
    let id: SharedString = id.into();
    base_button(id)
        .selected(selected)
        .aria_selected(selected)
        .min_h(px(53.0))
        .line_height(gpui::phi())
        .flex()
        .items_center()
        .gap(px(S3 - 2.0))
        .px(px(S3 - 2.0))
        .py(px(S2))
        .rounded(px(10.0))
        .bg(if selected { rgb(ACCENT_SOFT) } else { rgb(CARD) })
        .cursor_pointer()
        .hover(|s| s.bg(rgb(CARD_HI)))
}

pub fn stat(name: &str, val: impl Into<SharedString>) -> AnyElement {
    div()
        .flex()
        .justify_between()
        .items_center()
        .child(div().text_size(px(T_SM)).text_color(rgb(DIM)).child(name.to_string()))
        .child(value(val))
        .into_any_element()
}

pub fn pill(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .h(px(26.0))
        .px(px(10.0))
        .rounded_full()
        .bg(glass(0.78))
        .child(dot(color, 7.0))
        .child(div().text_size(px(T_XS + 0.5)).text_color(rgb(MUTED)).child(text.into()))
}

/// Kit owns wheel gestures; the existing handle still drives layout and follow-tail.
/// Its unstyled boundary wrapper requests the child's exact layout. Clamp on
/// Windows as before, without adding scrollbar chrome or displacement.
pub fn scroll_area(id: &'static str, handle: &gpui::ScrollHandle, child: impl gpui::IntoElement) -> gpui_kit::base::ScrollBounce {
    gpui_kit::base::ScrollBounce::new(id, handle, child).enabled(false)
}
