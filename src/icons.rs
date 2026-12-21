//! The app's own icons: a 16 px grid, 1.5 px lines, drawn to sit beside the
//! logo. They are compiled in and take the colour they are given.

use std::borrow::Cow;

use gpui::{px, svg, AssetSource, Rgba, SharedString, Styled as _, Svg};

const PREFIX: &str = "twinhaus/";

/// Path data by name.
const ICONS: [(&str, &str); 13] = [
    ("undo", "M6 3 2.75 6.25 6 9.5M3 6.25h6.5a3.5 3.5 0 0 1 0 7H7"),
    ("redo", "M10 3l3.25 3.25L10 9.5M13 6.25H6.5a3.5 3.5 0 0 0 0 7H9"),
    ("down", "M4 6.25 8 10.25l4-4"),
    ("up", "M4 9.75 8 5.75l4 4"),
    ("right", "M6 4l4 4-4 4"),
    ("move", "M2.75 8h10.5M9.5 4.25 13.25 8 9.5 11.75"),
    ("turn", "M13 8a5 5 0 1 1-1.6-3.67M13.25 2.25v3h-3"),
    ("edit", "M3 13l.6-2.9 7.3-7.3 2.3 2.3-7.3 7.3L3 13Z"),
    ("add", "M8 3.25v9.5M3.25 8h9.5"),
    ("remove", "M3.25 8h9.5"),
    ("close", "M4.25 4.25l7.5 7.5M11.75 4.25l-7.5 7.5"),
    ("check", "M3.5 8.5l3 3 6-6.75"),
    ("room", "M3 13V6.75L8 2.75l5 4V13H3ZM8 13V8.75"),
];

pub fn icon(name: &'static str, size: f32, color: Rgba) -> Svg {
    svg().path(SharedString::from(format!("{PREFIX}{name}.svg"))).w(px(size)).h(px(size)).flex_none().text_color(color)
}

/// GPUI Kit's assets, plus the icons above.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let Some(name) = path.strip_prefix(PREFIX).and_then(|p| p.strip_suffix(".svg")) else {
            return gpui_kit::assets::Assets.load(path);
        };
        Ok(ICONS.iter().find(|(n, _)| *n == name).map(|(_, d)| {
            let svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="{d}" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##
            );
            Cow::Owned(svg.into_bytes())
        }))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}
