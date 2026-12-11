//! Which sensor turns pad 0 while the console is played handheld, and where the player says so.
//! Pure: the pads read it once a stream starts.

use pf_console_app::services::store::Settings;

/// Which sensor turns pad 0 while the console is played handheld.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HandheldGyro {
    /// The console's own sensor, at the middle of what the player turns.
    #[default]
    Console,
    /// The attached right Joy-Con's, at the console's edge.
    Controller,
}

/// The row in the settings document that picks the handheld gyro, under the console-only `nx.`
/// prefix of `extra`: `"console"` (the default) or `"controller"`. No screen sets it yet.
pub const HANDHELD_GYRO_KEY: &str = "nx.handheld_gyro";

/// A file by this name in the app's data directory picks the Joy-Con's gyro whatever the
/// setting says, until a screen sets [`HANDHELD_GYRO_KEY`].
pub const GYRO_CONTROLLER_KEY: &str = "gyro_controller";

impl HandheldGyro {
    /// The Joy-Con's when `key_file` ([`GYRO_CONTROLLER_KEY`]) is there, else
    /// [`HANDHELD_GYRO_KEY`]'s pick; an unknown name reads as the default.
    pub fn pick(settings: &Settings, key_file: bool) -> Self {
        if key_file {
            return Self::Controller;
        }
        match settings.extra.get(HANDHELD_GYRO_KEY).and_then(|v| v.as_str()) {
            Some("controller") => Self::Controller,
            _ => Self::Console,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_handheld_gyro_is_the_console_unless_picked_or_keyed() {
        let mut s = Settings::default();
        assert_eq!(HandheldGyro::pick(&s, false), HandheldGyro::Console);
        assert_eq!(
            HandheldGyro::pick(&s, true),
            HandheldGyro::Controller,
            "the key file wins"
        );
        s.extra.insert(HANDHELD_GYRO_KEY.into(), "controller".into());
        let back: Settings = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(HandheldGyro::pick(&back, false), HandheldGyro::Controller);
        s.extra.insert(HANDHELD_GYRO_KEY.into(), "sideways".into());
        assert_eq!(HandheldGyro::pick(&s, false), HandheldGyro::Console);
    }
}
