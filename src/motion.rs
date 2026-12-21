//! Interruptible springs for the interface, from gpui-motion's portable core
//! (`gpui-ce-motion`). We keep one `MotionState` per animated thing, sample it
//! while rendering, and keep frames coming while anything is still moving.
//! Retargeting mid-flight continues from where it is, with its velocity.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_ce_motion::{Easing, Frame, Motion, MotionState, Spring, Target, Transition};

pub struct UiMotion {
    start: Instant,
    states: RefCell<HashMap<String, MotionState>>,
    animating: Cell<bool>,
}

impl Default for UiMotion {
    fn default() -> Self {
        Self { start: Instant::now(), states: RefCell::new(HashMap::new()), animating: Cell::new(false) }
    }
}

/// A short, slightly springy settle (menus, pills, sheets).
pub fn snappy() -> Transition {
    Spring::visual(Duration::from_millis(280), 0.16)
        .map(Transition::Spring)
        .unwrap_or(Transition::Tween(Duration::from_millis(200), Easing::default()))
}

/// A softer, slower spring (sliding indicators).
pub fn glide() -> Transition {
    Spring::visual(Duration::from_millis(420), 0.08)
        .map(Transition::Spring)
        .unwrap_or(Transition::Tween(Duration::from_millis(300), Easing::default()))
}

/// Fades and drops into place; leaves by fading up a little.
pub fn pop(present: bool) -> Motion {
    Motion::new(Target::default().opacity(1.0).y(0.0))
        .initial(Target::default().opacity(0.0).y(-8.0))
        .exit(Target::default().opacity(0.0).y(-6.0))
        .present(present)
        .transition(snappy())
}

/// Slides to an x position (tab indicators).
pub fn slide_to(x: f32) -> Motion {
    Motion::new(Target::default().x(x).opacity(1.0)).transition(glide())
}

impl UiMotion {
    pub fn now(&self) -> Duration {
        self.start.elapsed()
    }

    /// Samples the motion for `key`, remembering whether anything still moves.
    pub fn sample(&self, key: &str, motion: Motion) -> Frame {
        let mut states = self.states.borrow_mut();
        let state = states.entry(key.to_string()).or_default();
        let f = state.sample(motion, self.now(), false);
        if f.is_animating() {
            self.animating.set(true);
        }
        f
    }

    /// True if a sampled motion was still moving since the last call.
    pub fn take_animating(&self) -> bool {
        self.animating.replace(false)
    }

    /// Forgets a motion so its next appearance enters fresh.
    pub fn reset(&self, key: &str) {
        self.states.borrow_mut().remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn springs_settle_and_retarget() {
        let mut s = MotionState::default();
        let f0 = s.sample(pop(true), Duration::ZERO, false);
        assert!(f0.is_animating() && f0.target().alpha() < 0.01);
        let f1 = s.sample(pop(true), Duration::from_secs(3), false);
        assert!(!f1.is_animating() && (f1.target().alpha() - 1.0).abs() < 1e-3);
        // Exit keeps it mounted until the exit finishes.
        let e0 = s.sample(pop(false), Duration::from_secs(3), false);
        assert!(e0.is_mounted());
        let e1 = s.sample(pop(false), Duration::from_secs(6), false);
        assert!(!e1.is_mounted());
        // Slides retarget from wherever they are.
        let mut t = MotionState::default();
        t.sample(slide_to(0.0), Duration::ZERO, false);
        t.sample(slide_to(100.0), Duration::from_secs(1), false);
        let mid = t.sample(slide_to(100.0), Duration::from_millis(1100), false);
        assert!(mid.target().x_px() > 0.0 && mid.target().x_px() < 100.0 && mid.is_animating());
    }
}
