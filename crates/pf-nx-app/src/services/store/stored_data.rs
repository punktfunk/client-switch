//! What a player's SD card holds: `settings.json` as a release wrote it, and the four identity
//! PEM files beside it.
//!
//! Each test copies a fixture into a temporary app folder and runs the store's own loaders and
//! savers on it. Whatever replaces the store has to read the same files and write the same bytes.
//!
//! `fixtures/settings.json` is a release 1.4.0 document with the settings keys a save writes now;
//! `fixtures/settings-added-addresses.json` is the same one whose record lists the addresses the
//! player gave it. `fixtures/settings-twin-records.json` is 1.4.0's own file, keys included, from
//! records an older build saved one per address. The PEM files in
//! `fixtures/test-identity-not-real-keys/` are throwaway keys, never a console's.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use pf_client_core::presets::{SettingsOverlay, StreamPreset};
use pf_client_core::profiles::ProfilePick;
use pf_client_core::trust::{self, AddedAddr, AudioOutput, PresentPriority, StatsVerbosity};
use pf_console_app::core::caps::VideoCaps;
use pf_console_app::core::model::{CodecPref, ExitAction, GamepadType, KnownHost, Persisted};
use pf_console_app::core::settings::ConsoleSettings;
use pf_console_app::services::paths::{self, AppFacts};
use pf_console_app::services::store::{load, load_or_create_identity, load_or_create_pq_identity, save, Settings};
use pf_console_app::session::timeline::queued_present_priority;

use crate::VERSION;

const SAVED: &str = include_str!("fixtures/settings.json");
const WITH_ADDED_ADDRESSES: &str = include_str!("fixtures/settings-added-addresses.json");
const TWIN_RECORDS: &str = include_str!("fixtures/settings-twin-records.json");

/// The four identity files under the names the store reads, with the test keys in them.
const IDENTITY: [(&str, &str); 4] = [
    (
        "client-cert.pem",
        include_str!("fixtures/test-identity-not-real-keys/client-cert.pem"),
    ),
    (
        "client-key.pem",
        include_str!("fixtures/test-identity-not-real-keys/client-key.pem"),
    ),
    (
        "client-mldsa87-cert.pem",
        include_str!("fixtures/test-identity-not-real-keys/client-mldsa87-cert.pem"),
    ),
    (
        "client-mldsa87-key.pem",
        include_str!("fixtures/test-identity-not-real-keys/client-mldsa87-key.pem"),
    ),
];

/// The app folder every test here uses. The store reads one process-wide folder that is set
/// once, so the tests take turns and each starts from an empty folder.
struct AppFolder {
    dir: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

static TURN: Mutex<()> = Mutex::new(());
static DIR: OnceLock<PathBuf> = OnceLock::new();

impl AppFolder {
    fn empty() -> Self {
        let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = DIR.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("pf-nx-stored-data-{}", std::process::id()));
            paths::install(AppFacts {
                dir: dir.clone(),
                version: VERSION,
                caps: VideoCaps::SWITCH,
                defaults: Settings::default(),
            });
            dir
        });
        assert_eq!(&paths::app_dir(), dir, "another test set the app folder first");
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        Self {
            dir: dir.clone(),
            _turn: turn,
        }
    }

    fn put(&self, name: &str, text: &str) {
        std::fs::write(self.dir.join(name), text).unwrap();
    }

    fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap()
    }
}

impl Drop for AppFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The Switch's own row in the document: which gyro a handheld session sends.
const HANDHELD_GYRO_KEY: &str = "nx.handheld_gyro";

const PORT: u16 = 47_990;
const DESK_ID: &str = "530e5c84-9f29-525c-99ff-740369266d65";
const DESK_PIN: &str = "446c5d77e0454ab1238e59d238219dccbdec7034974da272f50f2e65de82de2a";
const DESK_PQ_PIN: &str = "7551220014a1955c4f6907fb43da27573afcb15cf5f93186822840df967ab975";

/// Settings off their defaults in every group the console keeps: video, smoothness, audio,
/// input, library, and the one row only the console has.
fn settings() -> Settings {
    let mut settings = Settings {
        width: 1920,
        height: 1080,
        refresh_hz: 60,
        bitrate_kbps: 24_000,
        present_priority: "smooth".into(),
        smooth_buffer: 2,
        audio_format: "lossless48".into(),
        keep_host_audio: true,
        touch_mode: "touch".into(),
        mouse_mode: "desktop".into(),
        invert_scroll: true,
        stats_verbosity: Some(StatsVerbosity::Compact),
        show_advanced: true,
        reduce_motion: true,
        library_sort: "title".into(),
        library_view: "shelf".into(),
        start_in: "library".into(),
        auto_wake: false,
        pad_rumble: false,
        default_host: Some(DESK_ID.into()),
        ..Settings::default()
    };
    settings.set_codec_pref(CodecPref::Hevc);
    settings.set_gamepad_type(GamepadType::SwitchPro);
    settings.extra.insert(HANDHELD_GYRO_KEY.into(), "controller".into());
    settings
}

fn couch_profile() -> StreamPreset {
    StreamPreset {
        id: "couch".into(),
        name: "Couch".into(),
        accent: Some("#7c3aed".into()),
        overrides: SettingsOverlay {
            bitrate_kbps: Some(12_000),
            codec: Some("h264".into()),
            present_priority: Some("smooth".into()),
            smooth_buffer: Some(3),
            ..SettingsOverlay::default()
        },
        extra: BTreeMap::new(),
    }
}

/// A paired host with every field a record can hold, bar the addresses the player gave.
fn desk() -> KnownHost {
    KnownHost {
        shared: trust::KnownHost {
            name: "Desk PC".into(),
            addr: "192.168.1.20".into(),
            port: PORT,
            fp_hex: DESK_PIN.into(),
            pq_pin: DESK_PQ_PIN.into(),
            pq_confirmed: true,
            paired: true,
            last_used: Some(1_765_432_100),
            mac: vec!["aa:bb:cc:dd:ee:ff".into()],
            os: "windows".into(),
            mgmt_port: Some(47_991),
            clipboard_sync: true,
            keep_addr: true,
            preset_id: Some("couch".into()),
            pinned_presets: vec!["couch".into()],
            game_presets: BTreeMap::from([("steam:1245620".into(), "couch".into())]),
            id: Some(DESK_ID.into()),
            prev_addrs: vec!["192.168.1.7".into(), "10.0.0.5".into()],
            profile: Some(ProfilePick {
                id: "kid".into(),
                display_name: "Kid".into(),
                avatar: Some("/profiles/kid.png".into()),
                remember: true,
            }),
            advert_name: "Desk PC".into(),
            ..trust::KnownHost::default()
        },
        wol_auto: true,
        exit_action: ExitAction::Sleep,
    }
}

/// The document release 1.4.0 saves for that host.
fn document() -> Persisted {
    Persisted {
        settings: settings(),
        known_hosts: vec![desk()],
        selected_host: Some(("192.168.1.20".into(), PORT)),
        last_host_key: None,
        version: Some("1.4.0".into()),
        profiles: vec![couch_profile()],
        mouse_mode_migrated: false,
    }
}

fn given_addresses() -> Vec<AddedAddr> {
    vec![
        AddedAddr {
            addr: "100.64.0.2".into(),
            port: PORT,
        },
        AddedAddr {
            addr: "203.0.113.9".into(),
            port: 47_995,
        },
    ]
}

fn with_given_addresses(mut document: Persisted) -> Persisted {
    document.known_hosts[0].added_addrs = given_addresses();
    document
}

/// The document at `path` as it parses, read beside the store rather than through it.
fn read(path: &std::path::Path) -> (Option<Persisted>, bool) {
    (serde_json::from_slice(&std::fs::read(path).unwrap()).ok(), true)
}

fn version_line(version: &str) -> String {
    format!("\"version\": \"{version}\"")
}

/// The document the store saves for the last release's data is the committed text, byte for byte.
#[test]
fn a_saved_document_keeps_its_bytes() {
    let folder = AppFolder::empty();
    save(&document()).unwrap();
    assert_eq!(folder.text("settings.json"), SAVED);
    assert!(
        !SAVED.contains("added_addrs"),
        "a record with no given addresses has no key for them"
    );
}

/// A host's given addresses keep their own port under their own key, beside `prev_addrs`.
#[test]
fn an_address_the_player_gave_is_saved_with_its_port() {
    let folder = AppFolder::empty();
    save(&with_given_addresses(document())).unwrap();
    assert_eq!(folder.text("settings.json"), WITH_ADDED_ADDRESSES);

    let loaded = read(&folder.dir.join("settings.json")).0.unwrap();
    assert_eq!(loaded.known_hosts[0].added_addrs, given_addresses());
    assert_eq!(loaded.known_hosts[0].prev_addrs, ["192.168.1.7", "10.0.0.5"]);
}

/// Every pairing, address, binding and setting the last release saved comes back.
#[test]
fn a_stored_document_loads_with_every_field() {
    let folder = AppFolder::empty();
    folder.put("settings.json", SAVED);
    let loaded = load();

    let [host] = &loaded.known_hosts[..] else {
        panic!("one record, got {}", loaded.known_hosts.len());
    };
    assert_eq!(
        (host.name.as_str(), host.addr.as_str(), host.port),
        ("Desk PC", "192.168.1.20", PORT)
    );
    assert!(host.paired && host.is_paired());
    assert_eq!((host.fp_hex.as_str(), host.pq_pin.as_str()), (DESK_PIN, DESK_PQ_PIN));
    assert!(host.pq_confirmed && host.keep_addr && host.clipboard_sync);
    assert_eq!(host.prev_addrs, ["192.168.1.7", "10.0.0.5"]);
    assert_eq!(host.last_used, Some(1_765_432_100));
    assert_eq!(host.mac, ["aa:bb:cc:dd:ee:ff"]);
    assert_eq!(host.os, "windows");
    assert_eq!((host.mgmt_port, host.id.as_deref()), (Some(47_991), Some(DESK_ID)));
    assert_eq!(host.preset_id.as_deref(), Some("couch"));
    assert_eq!(host.pinned_presets, ["couch"]);
    assert_eq!(host.game_profile("steam:1245620"), Some("couch"));
    assert_eq!(
        host.profile.as_ref().map(|p| (p.id.as_str(), p.remember)),
        Some(("kid", true))
    );
    assert_eq!(host.advert_name, "Desk PC");
    assert!(host.wol_auto);
    assert_eq!(host.exit_action, ExitAction::Sleep);

    assert_eq!(loaded.selected_host, Some(("192.168.1.20".to_string(), PORT)));
    assert_eq!(loaded.profiles, [couch_profile()]);
    let s = &loaded.settings;
    assert_eq!((s.bitrate_kbps, s.codec_pref()), (24_000, CodecPref::Hevc));
    assert_eq!(s.gamepad_type(), GamepadType::SwitchPro);
    assert_eq!(queued_present_priority(s), PresentPriority::Smooth { buffer: 2 });
    assert_eq!(
        (s.audio_format.as_str(), s.audio_output()),
        ("lossless48", AudioOutput::Both),
        "the switch from before the choice reads as both"
    );
    assert_eq!(s.extra[HANDHELD_GYRO_KEY], "controller");
    assert_eq!(s.default_host.as_deref(), Some(DESK_ID));

    // The rest of the document, and the version the first run of a new build stamps.
    let version = Some(VERSION.to_string());
    assert_eq!(loaded, Persisted { version, ..document() });
}

/// A new build's first run stamps its version and nothing else: saving what it loaded writes
/// the fixture again, bar the version.
#[test]
fn a_loaded_document_saves_the_same_bytes() {
    let folder = AppFolder::empty();
    assert!(SAVED.contains(&version_line("1.4.0")));
    let stamped = SAVED.replace(&version_line("1.4.0"), &version_line(VERSION));
    folder.put("settings.json", SAVED);

    let loaded = load();
    assert_eq!(folder.text("settings.json"), stamped, "the stamp is the only change");
    save(&loaded).unwrap();
    assert_eq!(folder.text("settings.json"), stamped);
}

/// A host an older build saved once per address is one card after load, with the pairing of the
/// first record, the addresses of both, and the bindings the first lacked. The fold is written
/// back, so the next launch reads one record. The fixture holds the host at its LAN address, an
/// unrelated host, and the first host again at its Tailscale address.
#[test]
fn twin_records_saved_per_address_fold_on_load() {
    let folder = AppFolder::empty();
    folder.put("settings.json", TWIN_RECORDS);
    let saved = read(&folder.dir.join("settings.json")).0.unwrap();
    assert_eq!(saved.known_hosts.len(), 3, "the fixture holds a record per address");

    let loaded = load();
    let [desk, laptop] = &loaded.known_hosts[..] else {
        panic!("two records, got {}", loaded.known_hosts.len());
    };
    assert_eq!(laptop.name, "Laptop");
    assert_eq!(
        (desk.addr.as_str(), desk.id.as_deref()),
        ("192.168.1.20", Some(DESK_ID))
    );
    assert!(desk.paired);
    assert_eq!((desk.fp_hex.as_str(), desk.pq_pin.as_str()), (DESK_PIN, DESK_PQ_PIN));
    assert!(desk.pq_confirmed);
    assert_eq!(desk.prev_addrs, ["100.64.0.2", "100.64.0.9"]);
    assert_eq!(desk.mac, ["aa:bb:cc:dd:ee:ff"]);
    assert_eq!(desk.mgmt_port, Some(47_991));
    assert_eq!(desk.preset_id.as_deref(), Some("couch"));
    assert_eq!(desk.game_profile("steam:730"), Some("couch"));
    assert!(desk.wol_auto);
    assert_eq!(desk.exit_action, ExitAction::Sleep);
    // The default host and the selection named the second record; they name the first now.
    assert_eq!(loaded.settings.default_host.as_deref(), Some(DESK_ID));
    assert_eq!(loaded.selected_host, Some(("192.168.1.20".to_string(), PORT)));
    assert_eq!(loaded.profiles, [couch_profile()]);

    let on_disk = read(&folder.dir.join("settings.json")).0.unwrap();
    assert_eq!(on_disk, loaded, "the folded document is what the card holds");
}

/// A pair that parses and belongs together is returned as it is, and the files stay the bytes
/// they were: a console keeps the identity every host has pinned.
#[test]
fn a_usable_identity_is_read_not_rewritten() {
    let folder = AppFolder::empty();
    for (name, pem) in IDENTITY {
        folder.put(name, pem);
    }

    let p256 = load_or_create_identity().unwrap();
    let pq = load_or_create_pq_identity().unwrap();

    assert_eq!(p256, (IDENTITY[0].1.to_string(), IDENTITY[1].1.to_string()));
    assert_eq!(*pq, (IDENTITY[2].1.to_string(), IDENTITY[3].1.to_string()));
    for (name, pem) in IDENTITY {
        assert_eq!(folder.text(name), pem, "{name} was rewritten");
    }
}
