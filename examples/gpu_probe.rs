//! Milestone 1 architecture probe.
//!
//! The probe demonstrates the Windows integration path (GPUI Fast window ->
//! DirectComposition visual -> wgpu 30 DX12 surface). On other platforms it
//! builds and exits with a note, so `cargo test` and CI can compile every
//! example on Linux too.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
#[path = "gpu_probe_win.rs"]
mod win;

#[cfg(windows)]
fn main() {
    win::main();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("gpu_probe needs Windows: it demonstrates DirectComposition");
}
