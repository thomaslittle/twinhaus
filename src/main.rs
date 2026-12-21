//! Twinhaus: a 3D model of your home that you rearrange by hand or by asking.
//!
//! The 3D room fills the window with the studio and controls docked on the
//! right. `twinhaus mcp` instead runs a stdio bridge to a running instance's
//! MCP server. See `docs/architecture.md` for the module map.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod app;
#[allow(dead_code)]
#[cfg(windows)]
mod capture;
#[allow(dead_code)]
#[cfg(not(windows))]
#[path = "capture_stub.rs"]
mod capture;
mod chat;
pub mod creds;
mod daylight;
mod demo;
mod devices;
#[allow(dead_code)]
mod displays;
mod e2e;
mod e2e_ai;
mod edit_ui;
#[allow(dead_code)]
mod floorplan;
mod gpu;
mod gpu_scene;
mod gpu_textures;
pub mod ha_ui;
mod hero;
mod home;
pub mod homeassistant;
mod house;
mod house_ui;
mod house_view;
mod hue;
mod icons;
mod kit_composer;
mod kit_gate;
#[cfg(feature = "kit-replay")]
mod kit_matrix;
mod kit_slider;
mod layout;
mod live;
mod live_ui;
mod materials;
mod math;
mod mcp;
mod motion;
mod palette;
mod panels;
mod plans;
mod prefabs;
mod presets;
mod scan;
mod scene_meta;
mod selftest;
mod studio;
#[cfg(test)]
mod tests;
mod text_input;
#[allow(dead_code)]
mod tv;
mod ui;
#[cfg(test)]
mod view_tests;
pub mod voice;
pub mod voice_worker;

use gpui::{px, size, App, AppContext as _, Bounds, TitlebarOptions, WindowBounds, WindowOptions};
use gpui_platform::application;

fn main() {
    // `twinhaus mcp`: stdio bridge so external agents (Claude Code, Codex,
    // Cursor…) can drive a running Twinhaus through the same tools.
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        if let Err(e) = mcp::stdio_bridge() {
            eprintln!("twinhaus mcp: {e:#}");
            std::process::exit(1);
        }
        return;
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("twinhaus=info,wgpu_core=warn,wgpu_hal=error")).init();
    // The end-to-end suite never runs against the user's real house.
    if std::env::var_os("TWINHAUS_SELFTEST").is_some_and(|v| !v.is_empty()) && std::env::var_os("TWINHAUS_DATA").is_none() {
        let dir = std::env::temp_dir().join(format!("twinhaus-e2e-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: set before any other thread starts.
        unsafe { std::env::set_var("TWINHAUS_DATA", &dir) };
        log::info!("E2E data dir {}", dir.display());
    }
    if app::manual_fixture() {
        let data = std::env::var_os("TWINHAUS_DATA").map(std::path::PathBuf::from).and_then(|p| p.canonicalize().ok());
        let temp = std::env::temp_dir().canonicalize().ok();
        if !data.as_ref().zip(temp.as_ref()).is_some_and(|(data, temp)| {
            data.starts_with(temp) && data.file_name().is_some_and(|name| name.to_string_lossy().starts_with("twinhaus-manual-fixture-"))
        }) {
            eprintln!("Manual fixture requires an isolated temporary data directory");
            std::process::exit(1);
        }
        homeassistant::save_token(&homeassistant::Token { access: "fixture-token".into(), ..Default::default() }).expect("fixture token");
    }
    application().with_assets(icons::AppAssets).run(|cx: &mut App| {
        gpui_kit::init(cx);
        ui::init_kit_theme(cx);
        // IBM Plex Sans Medium for titles, Geist for the interface (both OFL).
        let fonts: Vec<std::borrow::Cow<'static, [u8]>> = vec![
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf")),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Geist-Regular.ttf")),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Geist-Medium.ttf")),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Geist-SemiBold.ttf")),
        ];
        if let Err(e) = cx.text_system().add_fonts(fonts) {
            log::warn!("bundled fonts unavailable: {e:#}");
        }
        // Screenshot/e2e windows must not interrupt the shared desktop.
        let unattended = app::manual_fixture()
            || kit_gate::replay_enabled()
            || ["TWINHAUS_SHOW", "TWINHAUS_SELFTEST"].iter().any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()));
        let bounds = Bounds::centered(None, size(px(1560.0), px(940.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(if app::manual_fixture() { "Twinhaus (voice fixture)" } else { "Twinhaus" }.into()),
                    ..Default::default()
                }),
                focus: !unattended,
                ..Default::default()
            },
            |window, cx| {
                #[cfg(target_os = "windows")]
                match_title_bar(window);
                let shell = cx.new(|cx| app::Twinhaus::new(window, cx));
                cx.new(|cx| gpui_kit::base::Root::new(shell, window, cx))
            },
        )
        .expect("failed to open the Twinhaus window");
        if !unattended {
            cx.activate(true);
        }
    });
}

/// Paints the title bar in the app's own near-black, so the window reads as
/// one surface. Windows 10 does not support this and keeps its own colour.
#[cfg(target_os = "windows")]
fn match_title_bar(window: &gpui::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{Foundation, Graphics::Dwm};
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    let hwnd = Foundation::HWND(handle.hwnd.get() as *mut _);
    // 0x00BBGGRR
    let colour = 0x0c0e11u32;
    // SAFETY: the window is alive for this call, and the value is the u32 the attribute expects.
    let set = unsafe { Dwm::DwmSetWindowAttribute(hwnd, Dwm::DWMWA_CAPTION_COLOR, (&raw const colour).cast(), 4) };
    if let Err(e) = set {
        log::debug!("title bar colour: {e}");
    }
}
