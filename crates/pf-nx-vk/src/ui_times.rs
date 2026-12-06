//! What the UI layer costs the CPU while a stream shows: the app's draw (layout and Skia's
//! recording) and Skia's submit, each frame the layer is on, and apart from those the first frame
//! after the layer turns on. Both run before the vblank wait; a frame whose work there outlasts
//! the refresh finds its vblank already past and repeats one (`present[10s]` counts those).
//!
//! `ui[10s]` logs a window in which the layer was on at least once.

use std::time::{Duration, Instant};

use crate::pacing::{push, spread, SAMPLES, WINDOW};

#[derive(Default)]
pub(crate) struct UiTimes {
    since: Option<Instant>,
    /// The layer was on in the last frame noted.
    on: bool,
    /// Frames the layer was drawn in, and those that kept the last drawing.
    frames: u32,
    kept: u32,
    /// Times the layer turned on.
    opened: u32,
    /// µs each.
    draw: Vec<u32>,
    submit: Vec<u32>,
    /// Draw plus submit of each frame right after the layer turned on.
    first: Vec<u32>,
}

impl UiTimes {
    pub fn new() -> Self {
        let samples = || Vec::with_capacity(SAMPLES);
        Self {
            draw: samples(),
            submit: samples(),
            first: samples(),
            ..Self::default()
        }
    }

    /// A frame that drew the layer in `draw` and sent it in `submit`.
    pub fn drawn(&mut self, draw: Duration, submit: Duration) {
        if !std::mem::replace(&mut self.on, true) {
            self.opened += 1;
            push(&mut self.first, draw + submit);
        }
        self.frames += 1;
        push(&mut self.draw, draw);
        push(&mut self.submit, submit);
    }

    /// A frame that kept the layer's last drawing.
    pub fn kept(&mut self) {
        self.kept += 1;
    }

    /// A frame without the layer.
    pub fn off(&mut self) {
        self.on = false;
    }

    /// The stream ended: its next frame with the layer counts as an opening.
    pub fn reset(&mut self) {
        self.on = false;
    }

    /// The window's line once it has run [`WINDOW`] with the layer drawn in it, and a fresh
    /// window.
    pub fn close(&mut self, now: Instant) -> Option<String> {
        let since = *self.since.get_or_insert(now);
        if now.duration_since(since) < WINDOW {
            return None;
        }
        self.since = Some(now);
        let line = (self.frames + self.kept > 0).then(|| {
            format!(
                "ui[{}s]: {} frames drew the layer, {} kept it, {} openings; draw {}; submit {}; first frame after an \
                 opening {}",
                WINDOW.as_secs(),
                self.frames,
                self.kept,
                self.opened,
                spread(&mut self.draw),
                spread(&mut self.submit),
                spread(&mut self.first),
            )
        });
        self.frames = 0;
        self.kept = 0;
        self.opened = 0;
        self.draw.clear();
        self.submit.clear();
        self.first.clear();
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// The first frame after the layer turns on is kept apart, once per opening.
    #[test]
    fn an_opening_keeps_its_first_frame() {
        let mut t = UiTimes::new();
        t.drawn(MS * 12, MS * 3);
        t.drawn(MS, MS);
        t.off();
        t.drawn(MS * 8, MS);
        assert_eq!(t.frames, 3);
        assert_eq!(t.opened, 2);
        assert_eq!(t.first, vec![15_000, 9_000]);
        assert_eq!(t.draw, vec![12_000, 1_000, 8_000]);
    }

    /// A window logs once it has run its length, only when the layer was drawn in it, and starts
    /// empty after.
    #[test]
    fn a_window_logs_only_with_the_layer() {
        let start = Instant::now();
        let mut t = UiTimes::new();
        assert_eq!(t.close(start), None);
        t.drawn(MS * 2, MS);
        assert_eq!(t.close(start + MS), None);
        let line = t.close(start + WINDOW).expect("a window with the layer logs");
        assert!(line.starts_with("ui[10s]: 1 frames drew the layer, 0 kept it, 1 openings; draw p50 2.0"));
        assert!(t.draw.is_empty() && t.frames == 0);
        t.kept();
        assert!(t
            .close(start + WINDOW * 2)
            .is_some_and(|l| l.contains("0 frames drew the layer, 1 kept it")));
        assert_eq!(t.close(start + WINDOW * 3), None, "no layer, no line");
    }

    /// A layer still on across windows is no new opening; one after the stream ends is.
    #[test]
    fn a_layer_left_on_opens_once() {
        let mut t = UiTimes::new();
        t.drawn(MS, MS);
        t.drawn(MS, MS);
        assert_eq!(t.opened, 1);
        t.reset();
        t.drawn(MS, MS);
        assert_eq!(t.opened, 2);
    }
}
