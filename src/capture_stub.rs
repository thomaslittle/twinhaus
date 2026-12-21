//! Screen capture is Windows-only.
//!
//! The Linux build (used for logic and view tests) keeps the same small
//! surface as `capture.rs` so `live.rs` compiles without a desktop capture
//! backend. Starting a hub returns an error, which the live view already
//! handles by leaving mirroring off.

use anyhow::{bail, Result};

#[derive(Clone, Copy, Debug)]
pub struct CaptureOptions {
    pub max_width: u32,
    pub fps: f32,
}

pub struct Frame {
    pub monitor_id: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct CaptureHub;

impl CaptureHub {
    pub fn start(opts: CaptureOptions, _on_frame: impl Fn(Frame) + Send + 'static) -> Result<Self> {
        let _ = (opts.max_width, opts.fps);
        bail!("screen capturing needs Windows")
    }

    pub fn stop(self) {}
}
