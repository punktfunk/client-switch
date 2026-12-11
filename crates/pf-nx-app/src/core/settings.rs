//! The consoles' typed view of the shared settings document is `pf_console_app`'s
//! ([`ConsoleSettings`]). What follows is the Switch's own: its smoothness rule, and the one row
//! only this console has, kept in `extra` under an `nx.` prefix as `nx.handheld_gyro`.

use pf_client_core::trust::{PresentPriority, Settings};

pub use pf_console_app::core::settings::*;

use crate::core::model::HandheldGyro;

/// The console-only row picking the handheld gyro: `"console"` (the default) or `"controller"`.
/// No screen sets it yet; the shared settings screen is to grow a row writing these names.
pub const HANDHELD_GYRO_KEY: &str = "nx.handheld_gyro";

/// A file by this name in the app's data directory picks the Joy-Con's gyro whatever the
/// setting says, until a screen sets [`HANDHELD_GYRO_KEY`].
pub const GYRO_CONTROLLER_KEY: &str = "gyro_controller";

fn gyro_name(g: HandheldGyro) -> &'static str {
    match g {
        HandheldGyro::Console => "console",
        HandheldGyro::Controller => "controller",
    }
}

/// The reads and writes only the Switch makes on the shared document.
pub trait NxSettings {
    /// The shared rule, but an Automatic smoothness buffer is one frame here, not two: on the
    /// console one frame presents as many pictures as two, a refresh sooner. A picked buffer
    /// stands.
    fn nx_present_priority(&self) -> PresentPriority;
    /// The handheld gyro: the Joy-Con's when `key_file` ([`GYRO_CONTROLLER_KEY`]) is there,
    /// else [`HANDHELD_GYRO_KEY`]'s pick; an unknown name reads as the default.
    fn handheld_gyro(&self, key_file: bool) -> HandheldGyro;
    fn set_handheld_gyro(&mut self, gyro: HandheldGyro);
}

impl NxSettings for Settings {
    fn nx_present_priority(&self) -> PresentPriority {
        match self.present_priority() {
            // The shared rule replaces a buffer it reads as Automatic.
            PresentPriority::Smooth { buffer } if buffer != self.smooth_buffer => PresentPriority::Smooth { buffer: 1 },
            shared => shared,
        }
    }

    fn handheld_gyro(&self, key_file: bool) -> HandheldGyro {
        if key_file {
            return HandheldGyro::Controller;
        }
        match self.extra.get(HANDHELD_GYRO_KEY).and_then(|v| v.as_str()) {
            Some(name) if name == gyro_name(HandheldGyro::Controller) => HandheldGyro::Controller,
            _ => HandheldGyro::Console,
        }
    }

    fn set_handheld_gyro(&mut self, gyro: HandheldGyro) {
        self.extra.insert(HANDHELD_GYRO_KEY.into(), gyro_name(gyro).into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_handheld_gyro_is_the_console_unless_picked_or_keyed() {
        let mut s = default_document();
        assert_eq!(s.handheld_gyro(false), HandheldGyro::Console);
        assert_eq!(s.handheld_gyro(true), HandheldGyro::Controller, "the key file wins");
        s.set_handheld_gyro(HandheldGyro::Controller);
        assert_eq!(s.extra[HANDHELD_GYRO_KEY], "controller");
        let back: Settings = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(back.handheld_gyro(false), HandheldGyro::Controller);
        s.extra.insert(HANDHELD_GYRO_KEY.into(), "sideways".into());
        assert_eq!(s.handheld_gyro(false), HandheldGyro::Console);
    }

    #[test]
    fn automatic_smoothness_takes_one_frame() {
        let mut s = default_document();
        s.present_priority = "smooth".into();
        for automatic in [0, 4] {
            s.smooth_buffer = automatic;
            assert_eq!(s.nx_present_priority(), PresentPriority::Smooth { buffer: 1 });
        }
        for buffer in 1..=3 {
            s.smooth_buffer = buffer;
            assert_eq!(s.nx_present_priority(), PresentPriority::Smooth { buffer });
        }
        s.present_priority = "latency".into();
        s.smooth_buffer = 0;
        assert_eq!(s.nx_present_priority(), PresentPriority::Latency);
    }
}
