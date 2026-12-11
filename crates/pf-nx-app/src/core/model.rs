//! Plain domain data. No I/O — persistence lives in `crate::services`. The consoles' shared
//! model is `pf_console_app`'s; what follows is the Switch's own.
pub use pf_console_app::core::model::*;

/// Which sensor turns pad 0 while the console is played handheld.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HandheldGyro {
    /// The console's own sensor, at the middle of what the player turns.
    #[default]
    Console,
    /// The attached right Joy-Con's, at the console's edge.
    Controller,
}

/// The dial's Controller type step on this console: Automatic, the two Nintendo kinds its pads
/// are, then the shared order ([`GamepadType::next_on_dial`]), which names no Nintendo kind.
pub fn nx_next_on_dial(kind: GamepadType) -> GamepadType {
    match kind {
        GamepadType::Auto => GamepadType::JoyConPair,
        GamepadType::JoyConPair => GamepadType::SwitchPro,
        GamepadType::SwitchPro => GamepadType::Auto.next_on_dial(),
        other => other.next_on_dial(),
    }
}

/// Automatic bitrate's ceiling where `PyroWave` decodes, handed to `punktfunk_core::abr` through
/// `run` (`PUNKTFUNK_ABR_MAX_MBPS`). It binds every codec, so it sits above Automatic `PyroWave`'s
/// quality floor (0.5 bit/pixel), below which core clamps a `PyroWave` session to that floor.
pub const BITRATE_MAX_KBPS: u32 = 650_000;

/// Automatic bitrate's ceiling where only NVDEC decodes: the rate a pinned stream ran clean at,
/// handheld at stock clocks. Core finds the link's edge by crossing it, and its climbs to
/// 22-25 Mb/s preceded every 60-110 ms delay spike (2026-10-31). Under the ceiling it still cuts
/// for a dock or a weak Wi-Fi. A raised CPU clock is what would carry more.
pub const NVDEC_BITRATE_MAX_KBPS: u32 = 20_000;

/// Automatic bitrate's ceiling for a title whose video lane can or cannot decode `PyroWave`.
/// On the console the receive path bounds every codec, and the ceiling is read once at start,
/// before a codec is negotiated: a `PyroWave` lane there must not lift HEVC's ceiling. How core
/// weighs this ceiling against `PyroWave`'s quality floor is unchecked, so the console measures
/// `PyroWave` at a pinned rate, which the ceiling does not bind.
pub const fn bitrate_max_kbps(pyrowave: bool) -> u32 {
    if pyrowave && !cfg!(target_os = "horizon") {
        BITRATE_MAX_KBPS
    } else {
        NVDEC_BITRATE_MAX_KBPS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dial steps the Nintendo kinds, then the shared order over this client's rows.
    #[test]
    fn the_dial_steps_the_types_this_client_offers() {
        let mut seen = vec![GamepadType::Auto];
        let mut kind = nx_next_on_dial(GamepadType::Auto);
        while kind != GamepadType::Auto {
            seen.push(kind);
            kind = nx_next_on_dial(kind);
        }
        assert_eq!(
            seen,
            [
                GamepadType::Auto,
                GamepadType::JoyConPair,
                GamepadType::SwitchPro,
                GamepadType::XboxOne,
                GamepadType::DualSense,
                GamepadType::DualShock4
            ]
        );
    }
}
