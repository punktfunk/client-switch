//! What the shared run loop reads of this title from its [`Title`]: names, shell, face buttons,
//! own pads and Automatic bitrate's ceiling. Pure, so the console and the dev box hand it the
//! same facts.

use std::ops::RangeInclusive;
use std::path::Path;

use pf_console_app::core::model::GamepadType;
use pf_console_app::platform::Title;
use punktfunk_core::input::gamepad::{BTN_A, BTN_B, BTN_X, BTN_Y};

/// The wire bits under the labels A, B, X and Y. The wire is positional and Nintendo's A sits
/// east, so it is `BTN_B`; X sits north. A confirms and B backs, as everywhere on the console.
const FACE: [u32; 4] = [BTN_B, BTN_A, BTN_Y, BTN_X];

/// The Controller type the dial offers after Automatic: the two kinds this console's pads are.
const OWN_PADS: &[GamepadType] = &[GamepadType::JoyConPair, GamepadType::SwitchPro];

/// Automatic bitrate's ceiling where `PyroWave` decodes. It binds every codec, so it sits above
/// Automatic `PyroWave`'s quality floor (0.5 bit/pixel), below which core clamps a `PyroWave`
/// session to that floor.
const BITRATE_MAX_KBPS: u32 = 650_000;

/// Automatic bitrate's ceiling where only NVDEC decodes: the rate a pinned stream ran clean at,
/// handheld at stock clocks. Core finds the link's edge by crossing it, and its climbs to
/// 22-25 Mb/s preceded every 60-110 ms delay spike. A raised CPU clock is what would carry more.
const NVDEC_BITRATE_MAX_KBPS: u32 = 20_000;

/// Automatic bitrate's ceiling for a title whose video lane can or cannot decode `PyroWave`.
/// On the console the receive path bounds every codec and the ceiling is read once, before a
/// codec is negotiated: a `PyroWave` lane there must not lift HEVC's ceiling. The console
/// measures `PyroWave` at a pinned rate, which the ceiling does not bind.
const fn bitrate_max_kbps(pyrowave: bool) -> u32 {
    if pyrowave && !cfg!(target_os = "horizon") {
        BITRATE_MAX_KBPS
    } else {
        NVDEC_BITRATE_MAX_KBPS
    }
}

/// A file of this name in the data directory holds megabits a second: Automatic bitrate's
/// ceiling for this run, for the A/B. Outside [`CEILING_MBPS`] it is ignored. Past 20 is for a
/// console whose CPU runs above stock, where a datagram costs the system less.
const CEILING_MARKER: &str = "teto-mbps";
const CEILING_MBPS: RangeInclusive<u32> = 5..=40;

/// The ceiling marker's megabits a second, when its content is a whole number in range.
fn marker_mbps(content: &str) -> Option<u32> {
    content.trim().parse().ok().filter(|m| CEILING_MBPS.contains(m))
}

/// Automatic bitrate's ceiling in Mbit/s: the marker's, else the lane's.
fn ceiling_mbps(data_dir: &Path, pyrowave: bool) -> u32 {
    let marker = std::fs::read_to_string(data_dir.join(CEILING_MARKER)).ok();
    let pinned = marker.as_deref().and_then(marker_mbps);
    if let (None, Some(content)) = (pinned, &marker) {
        // No logger exists yet; nxlink's stdout is the only witness.
        println!(
            "punktfunk: bitrate ceiling marker ignored: {CEILING_MARKER} holds {:?}, not whole Mb/s from 5 to 40",
            content.trim()
        );
    }
    pinned.unwrap_or(bitrate_max_kbps(pyrowave) / 1_000)
}

/// This title's facts. `data_dir` holds the ceiling marker; `pyrowave` is whether the video
/// lane decodes `PyroWave`.
pub fn title(data_dir: &Path, pyrowave: bool) -> Title {
    Title {
        app: "punktfunk-switch",
        version: pf_nx_app::core::VERSION,
        build: pf_nx_app::core::build_id(),
        shell: pf_console_ui::Platform::Switch,
        shortcuts: pf_client_core::shortcuts::Client::Switch,
        name: "Nintendo Switch",
        label: "Switch",
        // The title is installed to the data folder.
        install_dir: None,
        notices: pf_nx_app::NOTICES,
        face: FACE,
        own_pads: OWN_PADS,
        abr_max_mbps: Some(ceiling_mbps(data_dir, pyrowave)),
        // The capacity probe's burst keeps core's own size, twice the stream's cap: a burst
        // far past what the console drains measures its backlog and leaves a wall far under
        // the link.
        abr_probe_kbps: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ceiling_marker_takes_whole_megabits_from_5_to_40() {
        assert_eq!(marker_mbps("12\n"), Some(12));
        assert_eq!(marker_mbps(" 5 "), Some(5));
        assert_eq!(marker_mbps("40"), Some(40));
        for ignored in ["4", "41", "", "12.5", "12 Mb/s", "-12"] {
            assert_eq!(marker_mbps(ignored), None, "{ignored:?}");
        }
    }

    #[test]
    fn a_marker_in_the_data_folder_sets_the_ceiling_and_a_bad_one_does_not() {
        let dir = std::env::temp_dir().join(format!("pf-nx-title-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ceiling = || title(&dir, false).abr_max_mbps;
        let lane = Some(NVDEC_BITRATE_MAX_KBPS / 1_000);
        assert_eq!(ceiling(), lane, "no marker");
        std::fs::write(dir.join(CEILING_MARKER), "12\n").unwrap();
        assert_eq!(ceiling(), Some(12));
        std::fs::write(dir.join(CEILING_MARKER), "41").unwrap();
        assert_eq!(ceiling(), lane, "out of range");
        let _ = std::fs::remove_dir_all(dir);
    }
}
