//! The binary side of the console: the models the shell reads, and the commands it raises back.
//!
//! The shell never touches the network or the disk — it writes a [`ConsoleCmd`] and reads a
//! snapshot. Everything on this side either answers one of those commands or keeps the home
//! carousel's rows current, and all of it runs on the menu thread's tick except the blocking
//! parts, which go to a worker exactly as the desktop's `clients/session/src/console.rs` does.
//!
//! What this client cannot answer it says so about rather than faking: it has no per-host
//! clipboard flag and no platform-native screens, so those commands log and (where the shell
//! is waiting on something) post a notice.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pf_client_core::display_targets::{Pick, Targets};
use pf_client_core::trust::{self, HostEdit, TypedAdd};
use pf_console_ui::{
    ConsoleCmd, ConsoleHandles, HostAction, HostRow, LibraryGame, LibraryPhase, PairPhase, PairStatus, RequestKey,
    SpeedPhase, Stale, WakeStatus,
};
use punktfunk_core::client::{NativeClient, PairedHost, PqPin};

use crate::core::model::{GameEntry, KnownHost};
use crate::services::discovery::{DiscoveredHost, Discovery};
use crate::services::library::{self, GamesLoaded, LibraryError, DEFAULT_MGMT_PORT};
use crate::services::logs::{upload_to_host, HostTarget};
use crate::services::power::{self, PowerRights};
use crate::services::screens;
use crate::services::store::console::ConsoleStore;
use crate::services::store::{self, shared, ExitAction};
use crate::services::{budget, wol};

/// How often every row is re-probed for its presence pip. Ten seconds is the desktop's
/// cadence; this `SoC` probes sequentially on one thread rather than in parallel, so the sweep
/// itself is the slow part, not the interval.
const SWEEP_EVERY: Duration = Duration::from_secs(10);

/// The floor between two asks for one host's screens, the desktop's: `in_use_by` moves as other
/// devices stream, and each ask is a TLS handshake.
const SCREENS_EVERY: Duration = Duration::from_secs(20);

/// How often [`Service::tick`] does its work. The desktop's service loop runs at this cadence on
/// its own thread; here it shares the render loop, and rebuilding the rows means cloning the
/// document and allocating a `Vec<HostRow>` — sixty times a second on a console, for a
/// list that only changes when mDNS says so. Input is still handled every frame.
const SERVICE_EVERY: Duration = Duration::from_millis(100);

/// The wake loop's budget and cadence — the desktop's, so a host woken from the console and from a
/// laptop give up at the same moment.
const WAKE_TIMEOUT: Duration = Duration::from_secs(90);
const WAKE_RESEND_EVERY: Duration = Duration::from_secs(6);

/// What a finished pairing ceremony reports. The shell re-reads its rows from the document.
struct PairOutcome {
    /// The `Pair` or `RequestAccess` this answers.
    req: RequestKey,
    name: String,
    addr: String,
    port: u16,
    mgmt_port: Option<u16>,
    mac: Vec<String>,
    os: String,
    result: Result<PairedHost, String>,
}

/// A catalog profile as the shell's chip.
fn chip(p: &pf_client_core::presets::StreamPreset) -> pf_console_ui::PresetChip {
    pf_console_ui::PresetChip {
        id: p.id.clone(),
        name: p.name.clone(),
        accent: p.accent.clone(),
        // Speed test uses this; a pinned profile is the layer its host streams at,
        // so the shell must not write the global default instead.
        bitrate_kbps: p.overrides.bitrate_kbps,
        host_screen: p.overrides.host_screen.clone(),
    }
}

/// One host the sweep will ask about. A struct rather than a tuple because five fields in a
/// row is exactly where positional access stops being readable.
struct SweepTarget {
    key: String,
    addr: String,
    /// A paired host's other addresses, asked in order when `addr` is silent: the ones the
    /// player gave it, each at its own port, then the ones it left, at the host's port.
    others: Vec<(String, u16)>,
    port: u16,
    mgmt: u16,
    fingerprint: Option<[u8; 32]>,
    /// The ML-DSA-87 pin its record holds, which picks the certificates the calls go out with.
    pq: Option<PqPin>,
    /// Ask its screens too: paired, and past [`SCREENS_EVERY`].
    screens: bool,
}

/// One host's sweep answer: is it up, and (for a paired one) what it lets this console do to it.
struct Swept {
    key: String,
    online: bool,
    rights: Option<PowerRights>,
    /// The other address the host answered at as itself, its record's to move to.
    moved_to: Option<(String, u16)>,
    /// The certificate that answered for a card saved by address alone.
    answered_as: Option<String>,
}

pub(crate) struct Service {
    handles: ConsoleHandles,
    pub(crate) store: Arc<ConsoleStore>,
    identity: (String, String),
    /// `None` if the mDNS daemon would not start — the carousel then shows saved hosts only.
    discovery: Option<Discovery>,
    /// Live adverts, one per `addr:port`.
    discovered: Vec<DiscoveredHost>,
    /// Row key → last probe answer, and what that host offers. Both survive a sweep so a pip
    /// does not blink off while the next round runs.
    reachable: HashMap<String, bool>,
    rights: HashMap<String, PowerRights>,
    /// Paired row key → when its screens were last asked, and the answer. `None` is a host
    /// without the route: no Screen section.
    screens: HashMap<String, (Instant, Option<Targets>)>,
    /// Where the sweep and a pick's read-back send a host's answer.
    screens_tx: Sender<(String, Option<Targets>)>,
    screens_rx: Receiver<(String, Option<Targets>)>,
    /// What a speed test's dial changed of a host's ML-DSA-87 pin, by the host's name, for
    /// this service to keep: a worker never holds the store.
    pins_tx: Sender<([u8; 32], PqPin)>,
    pins_rx: Receiver<([u8; 32], PqPin)>,
    sweep: Option<Receiver<Swept>>,
    last_sweep: Option<Instant>,
    /// Typed addresses and the certificate that answered at each, from [`Self::save_host`].
    typed_tx: Sender<(HostEdit, Option<String>)>,
    typed: Receiver<(HostEdit, Option<String>)>,
    /// When [`Self::tick`] last did its work — see [`SERVICE_EVERY`].
    last_tick: Option<Instant>,
    rows_revision: Option<u64>,
    rows_dirty: bool,
    /// The library fetch in flight and the `FetchLibrary` it answers.
    games: Option<(RequestKey, Receiver<GamesLoaded>)>,
    /// Covers as they arrive, encoded — see [`spawn_art`].
    art: Option<ArtReceiver>,
    pair: Option<Receiver<PairOutcome>>,
    /// The last `RequestAccess` and the flag a `CancelPair` under its key sets, until its
    /// answer drains.
    pair_cancel: Option<(RequestKey, Arc<AtomicBool>)>,
    /// Set for the wake worker to see; taking it is how a cancel or a second wake stops it.
    wake_cancel: Option<Arc<AtomicBool>>,
    /// The console's input test is on: the menu loop feeds it the pads instead of moving the menu.
    pub(crate) pad_test: bool,
}

impl Service {
    pub(crate) fn new(handles: ConsoleHandles, store: Arc<ConsoleStore>, identity: (String, String)) -> Self {
        // A host can leave without passing through this service — a reset or torn
        // `settings.json`, an address changed elsewhere — so its covers are reconciled on every
        // bring-up, not only when a host is forgotten here.
        store.with(|s| crate::services::art::reconcile_host_caches(&s.known_hosts));
        let (screens_tx, screens_rx) = std::sync::mpsc::channel();
        let (pins_tx, pins_rx) = std::sync::mpsc::channel();
        let (typed_tx, typed) = std::sync::mpsc::channel();
        Self {
            handles,
            store,
            identity,
            discovery: Discovery::start(),
            discovered: Vec::new(),
            reachable: HashMap::new(),
            rights: HashMap::new(),
            screens: HashMap::new(),
            screens_tx,
            screens_rx,
            pins_tx,
            pins_rx,
            sweep: None,
            last_sweep: None,
            typed_tx,
            typed,
            last_tick: None,
            rows_revision: None,
            rows_dirty: true,
            games: None,
            art: None,
            pair: None,
            pair_cancel: None,
            wake_cancel: None,
            pad_test: false,
        }
    }

    /// One menu tick: fold in whatever the background answered, start a sweep if one is due,
    /// serve the shell's commands, and publish the rows.
    pub(crate) fn tick(&mut self) {
        // Commands are the one thing that must not wait for the cadence: they are a button
        // press, and the shell shows nothing until one is served.
        for cmd in self.handles.bus.drain() {
            self.rows_dirty = true;
            self.handle(cmd);
        }
        // Served commands' edits show this tick, not the next service one.
        if self.last_tick.is_none_or(|t| t.elapsed() >= SERVICE_EVERY) {
            self.last_tick = Some(Instant::now());
            self.service();
        }
        self.publish_rows();
    }

    /// The background's answers, on the service cadence: adverts, sweeps, games, art, pairing,
    /// the pins speed tests kept.
    fn service(&mut self) {
        let arrived = self.discovery.as_mut().map(Discovery::poll).unwrap_or_default();
        for host in arrived {
            self.rows_dirty = true;
            self.discovered
                .retain(|d| !(d.addr == host.addr && d.port == host.port));
            self.follow_moved_host(&host);
            self.discovered.push(host);
        }
        self.drain_sweep();
        self.drain_typed();
        self.drain_screens();
        self.drain_games();
        self.drain_art();
        self.drain_pair();
        self.keep_pq_pins();
        if self.last_sweep.is_none_or(|t| t.elapsed() >= SWEEP_EVERY) {
            self.start_sweep();
        }
    }

    /// Hands the shell fresh rows when an input changed: the document (its revision, bumped by
    /// every store edit) or this service's own state (`rows_dirty`).
    fn publish_rows(&mut self) {
        let revision = self.store.revision();
        if self.rows_dirty || self.rows_revision != Some(revision) {
            self.handles.console.set_hosts(self.rows());
            self.rows_revision = Some(revision);
            self.rows_dirty = false;
        }
    }

    /// Stop everything this service started. The wake worker is the only one that would
    /// outlive the menu — the rest end when their receiver drops with `self`.
    pub(crate) fn stop(&mut self) {
        if let Some(cancel) = self.wake_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.keep_pq_pins();
    }

    /// Save the ML-DSA-87 pins the speed tests sent back.
    fn keep_pq_pins(&mut self) {
        for (name, pin) in self.pins_rx.try_iter() {
            self.store.edit(|state| state.keep_pq_pin(&name, Some(pin)));
        }
    }

    // ---- the models the shell reads ---------------------------------------------------

    /// The home carousel: saved hosts by name (the record keeps no launch history), each
    /// followed by its pinned profile cards, then discovered-but-unsaved ones. A pinned card
    /// shares its host's live state; its key rides the profile id behind a NUL, as the
    /// desktop's does.
    // Inputs: persisted hosts/profiles, adverts, reachability, rights.
    // Store revision and rows_dirty gate updates; game arrivals affect no row fields.
    fn rows(&self) -> Vec<HostRow> {
        let state = self.store.snapshot();
        let catalog = pf_client_core::presets::PresetsFile {
            version: pf_client_core::presets::PRESETS_VERSION,
            presets: state.profiles.clone(),
        };
        let mut hosts: Vec<(HostRow, Vec<HostRow>)> = state
            .known_hosts
            .iter()
            .map(|h| {
                let mut row = self.saved_row(h);
                row.bound_preset = h.preset_id.as_deref().and_then(|id| catalog.find_by_id(id)).map(chip);
                let pins = h
                    .resolved_pins(&catalog)
                    .into_iter()
                    .map(|p| HostRow {
                        key: format!("{}\0{}", row.key, p.id),
                        pin: Some(chip(p)),
                        bound_preset: None,
                        ..row.clone()
                    })
                    .collect();
                (row, pins)
            })
            .collect();
        hosts.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name));
        let mut saved: Vec<HostRow> = hosts
            .into_iter()
            .flat_map(|(row, pins)| std::iter::once(row).chain(pins))
            .collect();
        let mut extra: Vec<HostRow> = self
            .discovered
            .iter()
            .filter(|d| !state.known_hosts.iter().any(|h| same_host(h, d)))
            .map(discovered_row)
            .collect();
        extra.sort_by(|a, b| a.name.cmp(&b.name));
        saved.extend(extra);
        saved
    }

    /// The row for the host the document last had selected, if it is still known and paired —
    /// what the console enters on.
    pub(crate) fn selected_row(&self) -> Option<HostRow> {
        let state = self.store.snapshot();
        let (host, port) = state.selected_host.clone()?;
        let known = state
            .known_hosts
            .iter()
            .find(|h| h.addr == host && h.port == port && h.is_paired())?;
        Some(self.saved_row(known))
    }

    /// The row for a paired host by address, for a scripted run. `port` `None` takes the first.
    pub(crate) fn row_for(&self, addr: &str, port: Option<u16>) -> Option<HostRow> {
        let state = self.store.snapshot();
        let known = state
            .known_hosts
            .iter()
            .find(|h| h.addr == addr && port.is_none_or(|p| h.port == p) && h.is_paired())?;
        Some(self.saved_row(known))
    }

    /// Saves `mgmt` as a paired host's management port, as its advert would have: a scripted run
    /// where mDNS does not reach (a container) names it instead.
    pub(crate) fn set_mgmt_port(&self, addr: &str, port: Option<u16>, mgmt: u16) {
        self.store.edit(|state| {
            let Some(h) = state
                .known_hosts
                .iter_mut()
                .find(|h| h.addr == addr && port.is_none_or(|p| h.port == p) && h.is_paired())
            else {
                return false;
            };
            let changed = h.shared.mgmt_port != Some(mgmt);
            h.shared.mgmt_port = Some(mgmt);
            changed
        });
    }

    fn saved_row(&self, h: &KnownHost) -> HostRow {
        let key = shared::known_host_key(h);
        let advert = self.discovered.iter().find(|d| same_host(h, d));
        let online = advert.is_some() || self.reachable.get(&key).copied().unwrap_or(false);
        HostRow {
            // The store record's own id, which is what the shell's default host names.
            id: h.id.clone(),
            name: if h.name.is_empty() {
                h.addr.clone()
            } else {
                h.name.clone()
            },
            addr: h.addr.clone(),
            port: h.port,
            fp_hex: h.fp_hex.clone(),
            paired: h.is_paired(),
            saved: true,
            online,
            // The live advert first, then what was saved from an earlier one: reading only the
            // advert is how a host on a moved management port loses its library the moment
            // mDNS goes quiet.
            mgmt_port: advert
                .and_then(|d| d.mgmt_port)
                .or(h.mgmt_port)
                .unwrap_or(DEFAULT_MGMT_PORT),
            can_wake: !online && !h.mac.is_empty(),
            // OK on a sleeping host wakes it only while Auto-wake is on.
            auto_wake_off: !self.store.with(|s| s.settings.auto_wake),
            // This client has no per-host clipboard flag; see `ConsoleCmd::SetClipboard`.
            clipboard_sync: false,
            // The shell offers no Keep address row on this platform.
            keep_addr: false,
            addrs: h.addr_rows(),
            // No launch history on the record: ordering by name rather than a recency it lacks.
            last_used: None,
            os: advert
                .filter(|d| !d.os.is_empty())
                .map_or_else(|| h.os.clone(), |d| d.os.clone()),
            actions: self.rights.get(&key).copied().map(power_rows).unwrap_or_default(),
            pin: None,
            bound_preset: None,
            // Title id → profile id, straight off the record: the bind screen only compares
            // these against the catalog it was handed, and a dangling one resolves to nothing
            // there exactly as it does at launch.
            game_presets: h.game_presets.clone(),
            profile: h.profile.clone(),
            running: String::new(),
            // What this host last said this device may stream; only paired hosts are asked.
            screens: self.screens.get(&key).and_then(|(_, t)| t.clone()),
            // No host runs on this console, so none is local.
            local: false,
            key,
        }
    }

    // ---- the command bus ---------------------------------------------------------------

    fn handle(&mut self, cmd: ConsoleCmd) {
        match cmd {
            ConsoleCmd::FetchLibrary {
                addr,
                port,
                mgmt,
                fp_hex,
                req,
            } => self.fetch_library(&addr, port, mgmt, &fp_hex, req),
            ConsoleCmd::Pair {
                addr,
                port,
                pin,
                device_name,
                req,
            } => self.start_pair(addr, port, req, move |addr, port, id| {
                // Gated on somebody walking to their PC, so the long host budget.
                let pq = store::pq_offer();
                NativeClient::pair(addr, port, (&id.0, &id.1), pq, &pin, &device_name, budget::HOST_WAIT)
                    .map_err(|e| crate::core::errors::pair_message(&e))
            }),
            // The host parks this console until its operator approves it or a `CancelPair` under
            // `req` withdraws it, held to the advertised fingerprint. The console offers a
            // request only for a row with one. Never streams.
            ConsoleCmd::RequestAccess {
                addr,
                port,
                fp_hex,
                device_name,
                req,
            } => {
                let pin = shared::parse_fp(&fp_hex).ok_or(punktfunk_core::PunktfunkError::InvalidArg("fingerprint"));
                let cancel = Arc::new(AtomicBool::new(false));
                self.pair_cancel = Some((req.clone(), cancel.clone()));
                self.start_pair(addr, port, req, move |addr, port, id| {
                    pin.and_then(|pin| {
                        NativeClient::request_access(
                            addr,
                            port,
                            (&id.0, &id.1),
                            store::pq_offer(),
                            pin,
                            &device_name,
                            budget::HOST_WAIT,
                            Some(cancel),
                        )
                    })
                    .map_err(|e| crate::core::errors::access_message(&e))
                });
            }
            // The Pair screen closed as it sent this, so the failure the withdrawal ends in
            // lands on no screen. `drain_pair` saves no approval that still comes.
            ConsoleCmd::CancelPair { req } => {
                if let Some((_, cancel)) = self.pair_cancel.as_ref().filter(|(r, _)| *r == req) {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            ConsoleCmd::SendLogs {
                addr,
                mgmt,
                fp_hex,
                host_name,
            } => self.send_logs(addr, mgmt, &fp_hex, host_name),
            ConsoleCmd::HostAction {
                addr,
                mgmt,
                fp_hex,
                host_name,
                action_id,
                label,
            } => self.host_action(addr, mgmt, &fp_hex, host_name, action_id, label),
            ConsoleCmd::SaveHost { name, addr, port } => self.save_host(name, addr, port),
            ConsoleCmd::UpdateHost { key, name, addr, port } => self.update_host(&key, name, addr, port),
            ConsoleCmd::AddHostAddress { key, addr, port } => self.edit_addresses(&key, |h| h.give_addr(&addr, port)),
            ConsoleCmd::RemoveHostAddress { key, addr, port } => {
                self.edit_addresses(&key, |h| h.remove_addr(&addr, port))
            }
            ConsoleCmd::UseHostAddress { key, addr, port } => self.edit_addresses(&key, |h| h.move_to(&addr, port)),
            ConsoleCmd::ForgetHost { key } => self.forget_host(&key),
            ConsoleCmd::Wake { key, then_connect, req } => self.start_wake(&key, then_connect, req),
            // The shell closed the card as it sent this; clearing the slot here would close the
            // card of a `Wake` queued behind it.
            ConsoleCmd::CancelWake => self.stop(),
            ConsoleCmd::Probe => self.start_sweep(),
            ConsoleCmd::SpeedTest {
                key,
                addr,
                port,
                fp_hex,
                host_name,
            } => self.speed_test(key, addr, port, &fp_hex, host_name),
            // The pad grants and rumble tests are Android's `InputDevice` API.
            ConsoleCmd::PadAction { action, .. } => tracing::info!("console: no pad action {action} on this console"),
            ConsoleCmd::UnpairHost { key } => self.unpair_host(&key),
            ConsoleCmd::SavePreset { id, name, overrides } => self.save_preset(id, name, overrides),
            ConsoleCmd::DeletePreset { id } => self.delete_preset(&id),
            // The notices `build.rs` writes beside the crate, compiled in deflated: the ipk ships
            // no copy.
            ConsoleCmd::LoadLicenses => {
                const NOTICES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/notices.deflate"));
                let text = miniz_oxide::inflate::decompress_to_vec(NOTICES).map_or_else(
                    |e| format!("notices unavailable: {e:?}"),
                    |bytes| {
                        String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
                    },
                );
                self.handles.console.set_licenses(vec![pf_console_ui::LicenseSection {
                    heading: pf_l10n::client::about_third_party_heading().into(),
                    text,
                }]);
            }
            // Bind (or clear) one title's profile — the shell's "Profile" row on a
            // cover. The host half of the key is what addresses the record; the catalog itself
            // is only ever written by the per-game screen, so an id naming nothing is refused
            // rather than stored.
            ConsoleCmd::BindPreset {
                key,
                game: Some(game),
                preset_id: profile_id,
            } => self.bind_game_preset(&key, &game, profile_id.as_deref()),
            // The host's own default binding (`KnownHost::profile_id`); `None` clears it.
            ConsoleCmd::BindPreset {
                key,
                game: None,
                preset_id: profile_id,
            } => self.bind_host_profile(&key, profile_id),
            // Presentation only: which profiles ride as cards behind the host's tile.
            ConsoleCmd::SetPin { key, preset_id, pin } => self.set_pin(&key, preset_id, pin),
            ConsoleCmd::PadTest { on } => self.pad_test = on,
            ConsoleCmd::SetScreen {
                addr,
                mgmt,
                fp_hex,
                screen,
                topology,
                label,
            } => self.set_screen(addr, mgmt, fp_hex, Pick { screen, topology }, label),
            // Nothing to do: no status client (Resume badges stay off), no clipboard, no kept
            // address, no prompt here, no local host, no title is endable or installable
            // (`to_model`), and the profile picker is off (`ConsoleOptions::profiles`).
            ConsoleCmd::RefreshRunning { .. }
            | ConsoleCmd::SetClipboard { .. }
            | ConsoleCmd::SetKeepAddress { .. }
            | ConsoleCmd::LaunchLocal { .. }
            | ConsoleCmd::PromptAnswer { .. }
            | ConsoleCmd::EndGame { .. }
            | ConsoleCmd::Install { .. }
            | ConsoleCmd::FetchProfiles { .. }
            | ConsoleCmd::FetchAvatar { .. }
            | ConsoleCmd::WakeProfile { .. }
            | ConsoleCmd::SetProfile { .. }
            | ConsoleCmd::SetHidden { .. }
            | ConsoleCmd::FetchHidden { .. } => {}
        }
    }

    /// Point one title at a catalog profile, or clear it. Refuses an id the catalog does not
    /// hold: the record must never name a profile nothing resolves, and the shell can only
    /// offer ids it was handed, so one that misses means the two went out of step.
    fn bind_game_preset(&self, key: &str, game: &str, profile_id: Option<&str>) {
        self.store.edit(|state| {
            if let Some(id) = profile_id {
                if !state.profiles.iter().any(|p| p.id == id) {
                    tracing::warn!(%id, "console: bind to a profile this document does not hold");
                    return false;
                }
            }
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                tracing::warn!(%key, "console: profile bind for an unknown host");
                return false;
            };
            let host = &mut state.known_hosts[i];
            if host.game_profile(game) == profile_id {
                return false;
            }
            host.bind_game_preset(game, profile_id);
            true
        });
    }

    /// The host's default binding, through the shared edit; the carousel re-reads on a change.
    fn bind_host_profile(&self, key: &str, profile_id: Option<String>) {
        self.store
            .edit(|state| shared::bind_host_profile(state, key, profile_id));
    }

    /// A pinned card on or off, through the shared edit; the carousel re-reads on a change.
    fn set_pin(&self, key: &str, profile_id: String, pin: bool) {
        self.store.edit(|state| shared::set_pin(state, key, profile_id, pin));
    }

    /// Drop the pinned certificate and the ML-DSA-87 pin, and keep the record: the next
    /// connect asks for a PIN again, and the row's key changes with its fingerprint.
    fn unpair_host(&self, key: &str) {
        self.store.edit(|state| {
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                tracing::warn!(%key, "console: unpair for an unknown host");
                return false;
            };
            state.known_hosts[i].unpair();
            true
        });
    }

    /// Create or replace one profile in the document; the shell reads its catalog from there.
    fn save_preset(&self, id: String, name: String, overrides: serde_json::Value) {
        let overrides = serde_json::from_value(overrides).unwrap_or_default();
        self.store.edit(|state| {
            match state.profiles.iter_mut().find(|p| p.id == id) {
                Some(p) => {
                    p.name = name;
                    p.overrides = overrides;
                }
                None => {
                    let mut p = pf_client_core::presets::StreamPreset::new(name);
                    p.id = id;
                    p.overrides = overrides;
                    state.profiles.push(p);
                }
            }
            true
        });
    }

    /// Drop one profile through the shared edit; the carousel re-reads on a change.
    fn delete_preset(&self, id: &str) {
        self.store.edit(|state| shared::delete_profile(state, id));
    }

    fn notice(&self, text: String) {
        self.handles.console.set_notice(text);
    }

    // ---- library -----------------------------------------------------------------------

    /// Answers under `req`: the model drops a list or phase for any fetch but the one the shell
    /// is on.
    fn fetch_library(&mut self, addr: &str, port: u16, mgmt: u16, fp_hex: &str, req: RequestKey) {
        // A card opening asks its host's screens again once the floor allows, on the sweep.
        if self.screens_due(fp_hex) {
            self.last_sweep = None;
        }
        // `Loading`, and the posters a superseded fetch left go.
        self.handles.library.begin_fetch();
        // Dropping the old receivers cancels them.
        self.art = None;
        let (identity, pin) = self.mgmt_certs(fp_hex);
        let rx = library::load_games_async(addr.to_string(), port, mgmt, identity, pin, budget::REQUEST);
        self.games = Some((req, rx));
    }

    fn drain_games(&mut self) {
        let Some((_, rx)) = &self.games else { return };
        let Ok(loaded) = rx.try_recv() else { return };
        let Some((req, _)) = self.games.take() else { return };
        let games = match loaded.result {
            Ok(games) => games,
            Err(e) => {
                tracing::warn!("console: library fetch failed: {e:?}");
                // Retry only what asking again could answer differently. A rejected certificate
                // does not become acceptable by repeating the question, and neither does an
                // identity this device can't load.
                let can_retry = matches!(
                    e,
                    LibraryError::Unreachable(_) | LibraryError::Timeout(_) | LibraryError::BadReply(_)
                );
                self.handles.library.set_phase(
                    &req,
                    LibraryPhase::Error {
                        title: pf_l10n::client::lib_load_failed().into(),
                        body: e.to_string(),
                        can_retry,
                    },
                );
                return;
            }
        };
        self.note_reachable(&loaded.host, loaded.port, true);
        self.handles.library.set_games(&req, to_model(&games));
        self.handles.library.set_stale(Stale::No);
        self.art = Some(spawn_art(
            loaded.host,
            loaded.mgmt_port,
            loaded.port,
            loaded.identity,
            loaded.fingerprint,
            games,
        ));
    }

    fn drain_art(&mut self) {
        let Some(rx) = &self.art else { return };
        // A budget keeps one tick short when a whole shelf of covers lands at once.
        let started = Instant::now();
        loop {
            if started.elapsed() >= ART_DRAIN_BUDGET {
                return;
            }
            let Some((id, bytes)) = rx.try_recv() else { return };
            self.handles.library.push_art(id, bytes);
        }
    }

    // ---- pairing -----------------------------------------------------------------------

    /// What a new record learns from the row and the advert: name, management port, MACs, OS.
    fn advert_facts(&self, addr: &str, port: u16) -> (String, Option<u16>, Vec<String>, String) {
        let name = self
            .rows()
            .into_iter()
            .find(|r| r.addr == addr && r.port == port)
            .map_or_else(|| addr.to_string(), |r| r.name);
        let advert = self.discovered.iter().find(|d| d.addr == addr && d.port == port);
        let (mgmt_port, mac, os) = advert.map_or_else(
            || (None, Vec::new(), String::new()),
            |d| (d.mgmt_port, d.mac.clone(), d.os.clone()),
        );
        (name, mgmt_port, mac, os)
    }

    /// Run one pairing on its own thread: `ask` is the PIN ceremony or a request for access.
    /// Reports Busy under `req` now; [`Self::drain_pair`] reports Paired or Failed.
    fn start_pair(
        &mut self,
        addr: String,
        port: u16,
        req: RequestKey,
        ask: impl FnOnce(&str, u16, &(String, String)) -> Result<PairedHost, String> + Send + 'static,
    ) {
        let (name, mgmt_port, mac, os) = self.advert_facts(&addr, port);
        self.handles.console.set_pair(PairStatus {
            req: req.clone(),
            phase: PairPhase::Busy,
        });
        let (tx, rx) = std::sync::mpsc::channel();
        self.pair = Some(rx);
        let identity = self.identity.clone();
        std::thread::Builder::new()
            .name("pf-console-pair".into())
            .spawn(move || {
                let result = ask(&addr, port, &identity);
                // A failed send just means the ceremony was cancelled and nobody is listening.
                let _ = tx.send(PairOutcome {
                    req,
                    name,
                    addr,
                    port,
                    mgmt_port,
                    mac,
                    os,
                    result,
                });
            })
            .ok();
    }

    /// Reports the pairing's answer and saves the host it paired with, unless a `CancelPair`
    /// withdrew the request.
    fn drain_pair(&mut self) {
        let Some(rx) = &self.pair else { return };
        let Ok(mut outcome) = rx.try_recv() else { return };
        self.pair = None;
        // A withdrawn request fails even when the host's approval came first.
        if self
            .pair_cancel
            .take()
            .is_some_and(|(r, c)| r == outcome.req && c.load(Ordering::SeqCst))
        {
            outcome.result = Err(crate::core::errors::access_message(
                &punktfunk_core::PunktfunkError::Timeout,
            ));
        }
        let req = outcome.req.clone();
        let paired = match &outcome.result {
            Ok(paired) => *paired,
            Err(e) => {
                tracing::warn!("console: pairing failed: {e}");
                let phase = PairPhase::Failed(e.clone());
                self.handles.console.set_pair(PairStatus { req, phase });
                return;
            }
        };
        tracing::info!("console: paired with {}:{}", outcome.addr, outcome.port);
        let key = self.remember_paired(outcome, paired);
        let phase = PairPhase::Paired { key };
        self.handles.console.set_pair(PairStatus { req, phase });
    }

    /// Pairs with `addr:port` on this thread and saves the host: a scripted run that carries the
    /// host's PIN, with nobody at the pad to type it.
    pub(crate) fn pair_now(&mut self, addr: &str, port: u16, pin: &str, device_name: &str) -> Result<(), String> {
        let (name, mgmt_port, mac, os) = self.advert_facts(addr, port);
        let identity = (self.identity.0.as_str(), self.identity.1.as_str());
        let pq = store::pq_offer();
        let paired = NativeClient::pair(addr, port, identity, pq, pin, device_name, budget::HOST_WAIT)
            .map_err(|e| crate::core::errors::pair_message(&e))?;
        tracing::info!("console: paired with {addr}:{port}");
        let outcome = PairOutcome {
            req: RequestKey::default(),
            name,
            addr: addr.into(),
            port,
            mgmt_port,
            mac,
            os,
            result: Ok(paired),
        };
        self.remember_paired(outcome, paired);
        Ok(())
    }

    /// Save a host this console just paired with, returning its row key. The record takes the
    /// pairing's ML-DSA-87 pin, or loses an old one when the pairing answered none: a pairing
    /// starts the pin over.
    fn remember_paired(&mut self, outcome: PairOutcome, paired: PairedHost) -> String {
        let key = shared::host_key(&shared::hex(paired.host), &outcome.addr, outcome.port);
        self.store.edit(|state| {
            // Only reaches a genuinely new host — `upsert_known_host` keeps an existing
            // record's bindings and collections.
            let mut record = KnownHost {
                shared: pf_client_core::trust::KnownHost {
                    name: outcome.name,
                    addr: outcome.addr,
                    port: outcome.port,
                    mgmt_port: outcome.mgmt_port,
                    mac: outcome.mac,
                    os: outcome.os,
                    ..Default::default()
                },
                ..KnownHost::default()
            };
            record.set_fingerprint(paired.host);
            if let Some(fresh) = store::upsert_known_host(&mut state.known_hosts, record) {
                store::seed_new_host_profiles(fresh, &mut state.profiles);
            }
            // Every record of the host: a pairing starts its pin over.
            state.keep_pq_pin(&paired.host, paired.pq);
            true
        });
        // It answered a handshake a moment ago, so the pip should not wait for the next sweep.
        self.last_sweep = None;
        key
    }

    // ---- the host list -----------------------------------------------------------------

    /// Saves a typed address by the shared store's rule (`trust::KnownHosts::add_answering`),
    /// once a worker has asked who answers there: [`Self::drain_typed`] takes the answer. The
    /// handshake proves the answerer holds the certificate it shows, so a saved host that
    /// answers gets the address on its card and pairs no second time.
    fn save_host(&mut self, name: String, addr: String, port: u16) {
        let edit = HostEdit::typed(name, addr, port);
        let tx = self.typed_tx.clone();
        std::thread::Builder::new()
            .name("pf-console-typed".into())
            .spawn(move || {
                let addr = edit.addr.as_deref().unwrap_or_default();
                let port = edit.port.unwrap_or_default();
                let who = NativeClient::probe_identity(addr, port, trust::ADD_PROBE_TIMEOUT);
                let _ = tx.send((edit, who.map(|fp| trust::hex(&fp))));
            })
            .ok();
    }

    fn drain_typed(&mut self) {
        let asked: Vec<_> = self.typed.try_iter().collect();
        for (edit, who) in asked {
            let mut joined = None;
            self.store.edit(|state| {
                let added = store::with_shared(&mut state.known_hosts, FRESH, |known| {
                    known.add_answering(&edit, who.as_deref())
                });
                match added {
                    Ok(TypedAdd::Joined { name, changed }) => {
                        joined = Some(name);
                        changed
                    }
                    Ok(TypedAdd::Saved(_)) => true,
                    Err(e) => {
                        tracing::warn!(error = %e, "console: typed host not saved");
                        false
                    }
                }
            });
            if let Some(name) = joined {
                self.notice(pf_l10n::client::hosts_address_joined(&name));
            }
            self.last_sweep = None;
        }
    }

    fn update_host(&mut self, key: &str, name: String, addr: String, port: u16) {
        let (addr, port) = typed(addr, port);
        let edited = self.store.edit(|state| {
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                return false;
            };
            // Edited in place rather than removed and re-added: the fingerprint, the learned
            // MAC and every per-game override hang off this record, and re-adding would
            // silently unpair a host somebody only renamed.
            let h = &mut state.known_hosts[i];
            h.name = if name.trim().is_empty() { addr.clone() } else { name };
            // A person's edit: the new address is theirs, in place of the one edited.
            h.apply_edit(&HostEdit {
                addr: Some(addr),
                port: Some(port),
                ..Default::default()
            });
            true
        });
        if edited {
            // The address may have moved, and its covers are keyed by it.
            self.last_sweep = None;
            self.store
                .with(|s| crate::services::art::reconcile_host_caches(&s.known_hosts));
        } else {
            tracing::warn!("console: edit for an unknown host ({key}) — ignoring");
        }
    }

    /// Moves a saved host to the address its advert now comes from, by its pinned fingerprint.
    fn follow_moved_host(&mut self, advert: &DiscoveredHost) {
        let discovered = &self.discovered;
        let advertised = |addr: &str, port: u16| discovered.iter().any(|d| (d.addr.as_str(), d.port) == (addr, port));
        let moved = self.store.edit(|state| {
            let moved = store::follow_moved_host(
                &mut state.known_hosts,
                &advert.fp_hex,
                &advert.addr,
                advert.port,
                advertised,
            );
            // A selection on the old address names a record that is no longer there.
            if moved
                && state
                    .selected_host
                    .as_ref()
                    .is_some_and(|(h, p)| !state.known_hosts.iter().any(|k| k.addr == *h && k.port == *p))
            {
                state.selected_host = None;
            }
            moved
        });
        if moved {
            tracing::info!(
                "console: {} now answers at {}:{}",
                advert.name,
                advert.addr,
                advert.port
            );
            self.last_sweep = None;
            self.store
                .with(|s| crate::services::art::reconcile_host_caches(&s.known_hosts));
        }
    }

    /// One edit of a saved host's Addresses list, by `f`, which says whether the record changed.
    fn edit_addresses(&mut self, key: &str, f: impl FnOnce(&mut KnownHost) -> bool) {
        let edited = self
            .store
            .edit(|state| shared::find_known(&state.known_hosts, key).is_some_and(|i| f(&mut state.known_hosts[i])));
        if edited {
            // The host may answer at another address now, and its covers are keyed by it.
            self.last_sweep = None;
            self.store
                .with(|s| crate::services::art::reconcile_host_caches(&s.known_hosts));
        }
    }

    fn forget_host(&mut self, key: &str) {
        let mut gone: Option<KnownHost> = None;
        self.store.edit(|state| {
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                return false;
            };
            gone = Some(state.known_hosts.remove(i));
            // A host the list no longer shows must not stay selected.
            if state
                .selected_host
                .as_ref()
                .is_some_and(|(h, p)| gone.as_ref().is_some_and(|g| g.addr == *h && g.port == *p))
            {
                state.selected_host = None;
            }
            true
        });
        let Some(gone) = gone else {
            tracing::warn!("console: forget for an unknown host ({key}) — ignoring");
            return;
        };
        tracing::info!("console: forgot {} ({}:{})", gone.name, gone.addr, gone.port);
        // Its covers are keyed by host and would otherwise outlive the record. The cache walk
        // runs on the reconcile's own thread, off the render loop.
        self.store
            .with(|s| crate::services::art::reconcile_host_caches(&s.known_hosts));
        // It may still be advertising, in which case it comes straight back as a discovered
        // row — unsaved and unpaired, which is the honest state.
        self.last_sweep = None;
    }

    // ---- reachability, rights, wake ------------------------------------------------------

    fn start_sweep(&mut self) {
        if self.sweep.is_some() {
            return;
        }
        let state = self.store.snapshot();
        let targets: Vec<SweepTarget> = state
            .known_hosts
            .iter()
            .map(|h| {
                let key = shared::known_host_key(h);
                SweepTarget {
                    screens: h.is_paired() && self.screens_due(&key),
                    key,
                    addr: h.addr.clone(),
                    others: if h.is_paired() {
                        let given = h.added_addrs.iter().map(|a| (a.addr.clone(), a.port));
                        given.chain(h.prev_addrs.iter().map(|a| (a.clone(), h.port))).collect()
                    } else {
                        Vec::new()
                    },
                    port: h.port,
                    mgmt: h.mgmt_port.unwrap_or(DEFAULT_MGMT_PORT),
                    fingerprint: h.fingerprint(),
                    pq: h.pq(),
                }
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        let now = Instant::now();
        self.last_sweep = Some(now);
        for t in targets.iter().filter(|t| t.screens) {
            self.screens.entry(t.key.clone()).or_insert((now, None)).0 = now;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.sweep = Some(rx);
        let screens_tx = self.screens_tx.clone();
        let identity = self.identity.clone();
        // One thread for the whole sweep, probing sequentially: the host count is a handful,
        // and a thread per host would spike this SoC's three cores for a presence dot.
        std::thread::Builder::new()
            .name("pf-console-sweep".into())
            .spawn(move || {
                for t in targets {
                    let who = |addr: &str, port: u16| NativeClient::probe_identity(addr, port, budget::PROBE);
                    let at = answers_at(&t, who).map(|(addr, port, fp)| (addr.to_string(), port, fp));
                    let online = at.is_some();
                    let addr = at.as_ref().map_or(t.addr.as_str(), |(addr, _, _)| addr);
                    let (id, pin) = store::mgmt_certs(&identity, t.fingerprint, t.pq);
                    // Only a paired host that answered has anything to say about power, and
                    // only that pairing's own access mask decides it.
                    let rights = (online && pin.is_some())
                        .then(|| power::probe_rights(addr, t.mgmt, id, pin).ok())
                        .flatten();
                    if online && t.screens {
                        let answer = screens::fetch(addr, t.mgmt, id, pin);
                        let _ = screens_tx.send((t.key.clone(), answer));
                    }
                    if tx
                        .send(Swept {
                            answered_as: (at.as_ref())
                                .filter(|_| t.fingerprint.is_none())
                                .map(|(_, _, fp)| trust::hex(fp)),
                            moved_to: (at.map(|(addr, port, _)| (addr, port)))
                                .filter(|(addr, port)| (addr.as_str(), *port) != (t.addr.as_str(), t.port)),
                            key: t.key,
                            online,
                            rights,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            })
            .ok();
    }

    fn drain_sweep(&mut self) {
        let Some(rx) = &self.sweep else { return };
        let mut done = false;
        let mut folded = false;
        loop {
            match rx.try_recv() {
                Ok(s) => {
                    if let Some((addr, port)) = &s.moved_to {
                        self.move_host(&s.key, addr, *port);
                    }
                    if let Some(who) = &s.answered_as {
                        folded |= self.fold_typed(&s.key, who);
                    }
                    // A sweep repeats what is already shown far more often than it changes it.
                    let was_online = self.reachable.insert(s.key.clone(), s.online);
                    let old_rights = match s.rights {
                        Some(r) => self.rights.insert(s.key, r),
                        None => self.rights.remove(&s.key),
                    };
                    self.rows_dirty |= was_online != Some(s.online) || old_rights != s.rights;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            }
        }
        if done {
            self.sweep = None;
        }
        if folded {
            // A card went: the pips are for the list as it was.
            self.last_sweep = None;
            self.rows_dirty = true;
        }
    }

    /// The card `key` names, saved by address alone, answered the sweep as the certificate
    /// `who`. When a saved host holds that pin the card is that host's: it folds into the
    /// host's record (`trust::KnownHosts::fold_answered`), which moves there when it answered
    /// nowhere else. `true` when the card went.
    fn fold_typed(&self, key: &str, who: &str) -> bool {
        self.store.edit(|state| {
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                return false;
            };
            let (addr, port) = (state.known_hosts[i].addr.clone(), state.known_hosts[i].port);
            let up = |h: &KnownHost| self.reachable.get(&shared::known_host_key(h)) == Some(&true);
            let its = |h: &&KnownHost| trust::same_pin(&h.fp_hex, who) == Some(true);
            let elsewhere = state.known_hosts.iter().filter(its).any(up);
            store::with_shared(&mut state.known_hosts, FRESH, |known| {
                known.fold_answered(who, &addr, port, !elsewhere).0
            })
        })
    }

    /// Moves the saved host `key` names to `addr:port`, where the sweep found it answering as
    /// itself. The address it leaves joins `prev_addrs`, and a selection on it follows.
    fn move_host(&self, key: &str, addr: &str, port: u16) {
        let moved = self.store.edit(|state| {
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                return false;
            };
            let h = &mut state.known_hosts[i];
            let left = (h.addr.clone(), h.port);
            if !h.move_to(addr, port) {
                return false;
            }
            if state.selected_host == Some(left) {
                state.selected_host = Some((addr.to_string(), port));
            }
            true
        });
        if moved {
            tracing::info!("console: a saved host now answers at {addr}");
        }
    }

    /// Whether a host's screens are past [`SCREENS_EVERY`], or never asked.
    fn screens_due(&self, key: &str) -> bool {
        self.screens
            .get(key)
            .is_none_or(|(asked, _)| asked.elapsed() >= SCREENS_EVERY)
    }

    fn drain_screens(&mut self) {
        for (key, answer) in self.screens_rx.try_iter() {
            let slot = &mut self.screens.entry(key).or_insert((Instant::now(), None)).1;
            self.rows_dirty |= *slot != answer;
            *slot = answer;
        }
    }

    /// Write a Screen row's pick on a worker, then read the host's rows back. Only a refusal
    /// says anything: the pick itself shows on the card once the rows come back.
    fn set_screen(&self, addr: String, mgmt: u16, fp_hex: String, pick: Pick, label: String) {
        let device = self.identity.0.clone();
        let (identity, pin) = self.mgmt_certs(&fp_hex);
        let console = self.handles.console.clone();
        let tx = self.screens_tx.clone();
        std::thread::Builder::new()
            .name("pf-console-screen".into())
            .spawn(move || {
                if let Err(e) = screens::put_pick(&addr, mgmt, &device, &identity, pin, &pick) {
                    tracing::warn!(?pick, "console: screen pick refused: {e}");
                    console.set_notice(pf_l10n::client::hostcard_action_failed(&label, e));
                }
                // The rows may have moved either way; a miss keeps the old ones up.
                if let Some(rows) = screens::fetch(&addr, mgmt, &identity, pin) {
                    let _ = tx.send((fp_hex, Some(rows)));
                }
            })
            .ok();
    }

    /// The identity and pin a management call to the host the shell names by `fp_hex` goes out
    /// with: the record's ML-DSA-87 pin decides ([`store::mgmt_certs`]).
    fn mgmt_certs(&self, fp_hex: &str) -> ((String, String), Option<[u8; 32]>) {
        let name = shared::parse_fp(fp_hex);
        let held = name.and_then(|name| self.store.with(|s| s.pq_of(&name)));
        let (identity, pin) = store::mgmt_certs(&self.identity, name, held);
        (identity.clone(), pin)
    }

    /// Whether this host answered its last check. Unknown counts as down: a host that has never
    /// been probed must not cost the exit budget on a connection that cannot complete.
    pub(crate) fn is_online(&self, h: &KnownHost) -> bool {
        self.discovered.iter().any(|d| same_host(h, d))
            || self.reachable.get(&shared::known_host_key(h)).copied().unwrap_or(false)
    }

    /// Record what some other exchange already proved about a host, so the pip never sits
    /// behind evidence the app has in hand.
    fn note_reachable(&mut self, addr: &str, port: u16, online: bool) {
        let state = self.store.snapshot();
        let key = state
            .known_hosts
            .iter()
            .find(|h| h.addr == addr && h.port == port)
            .map_or_else(|| shared::host_key("", addr, port), shared::known_host_key);
        self.rows_dirty |= self.reachable.insert(key, online) != Some(online);
    }

    /// Reports each tick under `req`, onto the card the shell raised as it sent the `Wake`.
    fn start_wake(&mut self, key: &str, then_connect: bool, req: RequestKey) {
        self.stop();
        let Some(row) = self.rows().into_iter().find(|r| r.key == key) else {
            return;
        };
        let state = self.store.snapshot();
        let macs = shared::find_known(&state.known_hosts, key)
            .map(|i| state.known_hosts[i].mac.clone())
            .unwrap_or_default();
        if macs.is_empty() {
            self.notice(pf_l10n::console::console_dial_no_wake_address(&row.name));
            // Nothing to send: end the card the shell opened.
            self.handles.console.set_wake(Some(WakeStatus {
                req,
                key: row.key,
                name: row.name,
                seconds: 0,
                timed_out: true,
                online: false,
                then_connect,
            }));
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.wake_cancel = Some(cancel.clone());
        spawn_wake(self.handles.clone(), row, macs, then_connect, req, cancel);
    }

    fn host_action(&self, addr: String, mgmt: u16, fp_hex: &str, host_name: String, action_id: String, label: String) {
        let (identity, pin) = self.mgmt_certs(fp_hex);
        let console = self.handles.console.clone();
        // A 202 is the last word: the host ends every session and acts a second later, so
        // there is nothing to poll and nothing to undo.
        std::thread::Builder::new()
            .name("pf-console-hostaction".into())
            .spawn(
                move || match power::invoke(&addr, mgmt, &identity, pin, &action_id, budget::REQUEST) {
                    Ok(()) => {
                        tracing::info!("console: {host_name} accepted {action_id}");
                        console.set_notice(pf_l10n::client::hostcard_action_sent_body(&host_name, &label));
                    }
                    Err(e) => {
                        tracing::warn!("console: {host_name} refused {action_id}: {e:?}");
                        console.set_notice(pf_l10n::client::hostcard_action_failed(&label, &e));
                    }
                },
            )
            .ok();
    }

    /// Upload this console's log to one host.
    fn send_logs(&self, addr: String, mgmt: u16, fp_hex: &str, host_name: String) {
        // The shell offers the row on paired hosts only, so a missing pin is a stale row.
        let (identity, Some(pin)) = self.mgmt_certs(fp_hex) else {
            return;
        };
        let target = HostTarget {
            name: host_name,
            addr,
            mgmt_port: mgmt,
            identity,
            pin,
        };
        let console = self.handles.console.clone();
        std::thread::Builder::new()
            .name("pf-console-sendlogs".into())
            .spawn(move || {
                let (Ok(line) | Err(line)) = upload_to_host(&target);
                console.set_notice(line);
            })
            .ok();
    }

    /// Measure the path to one host and report phases. Shell has already raised takeover.
    /// Only a dial pinned to a paired record here offers the ML-DSA-87 identity: that record
    /// keeps what the host answers, which comes back over [`Self::pins_tx`].
    fn speed_test(&self, key: String, addr: String, port: u16, fp_hex: &str, host_name: String) {
        let identity = self.identity.clone();
        let pin = shared::parse_fp(fp_hex);
        let held = pin.and_then(|name| {
            self.store
                .with(|s| s.known_hosts.iter().find(|h| h.is_named(&name)).map(|h| h.pq()))
        });
        let pq = held.map_or(Ok(None), |held| {
            pf_client_core::trust::pq_trust_of(store::pq_identity_or_log(), held)
        });
        let pins = self.pins_tx.clone();
        let console = self.handles.console.clone();
        std::thread::Builder::new()
            .name("pf-console-speedtest".into())
            .spawn(move || {
                // `Measuring` raises the takeover; every poll after it feeds the shell's graph.
                console.advance_speed(&key, SpeedPhase::Measuring);
                let keep = |news| {
                    if let Some(name) = pin {
                        let _ = pins.send((name, news));
                    }
                };
                let probe = pq.map_err(anyhow::Error::from).and_then(|pq| {
                    crate::session::probe::run_speed_probe(&addr, port, identity, pin, pq, keep, |o| {
                        console.advance_speed(
                            &key,
                            SpeedPhase::Progress {
                                kbps: o.throughput_kbps,
                            },
                        )
                    })
                });
                match probe {
                    Ok(r) => {
                        let kbps = r.outcome.throughput_kbps;
                        tracing::info!(
                            "console: speed test on {host_name} — {kbps} kbps, {:.1}% loss (confirmed={})",
                            r.outcome.loss_pct,
                            r.confirmed,
                        );
                        console.advance_speed(
                            &key,
                            SpeedPhase::Done {
                                throughput_kbps: kbps,
                                wall: false,
                                clean: None,
                                recommended_kbps: crate::core::model::recommended_bitrate_kbps(kbps),
                                findings: Vec::new(),
                            },
                        );
                    }
                    Err(e) => {
                        tracing::warn!("console: speed test on {host_name} failed: {e}");
                        console.advance_speed(&key, SpeedPhase::Failed(crate::core::errors::friendly(&e)));
                    }
                }
            })
            .ok();
    }
}

/// Whether a saved record and a live advert are the same host.
///
/// A function rather than the comparison written out at each of its three call sites: the two
/// types carry the address under different names (`KnownHost::host`, `DiscoveredHost::addr`),
/// and inline that mismatch reads as a copy-paste slip to a human and to clippy alike.
/// Where a swept host answers, and as which certificate: its address, else the first of its
/// other addresses that does. `who` names the certificate answering at an address. A pinned
/// host counts only where its own answers: a stranger can hold an old lease.
fn answers_at(t: &SweepTarget, who: impl Fn(&str, u16) -> Option<[u8; 32]>) -> Option<(&str, u16, [u8; 32])> {
    let others = t.others.iter().map(|(addr, port)| (addr.as_str(), *port));
    std::iter::once((t.addr.as_str(), t.port))
        .chain(others)
        .find_map(|(addr, port)| {
            let fp = who(addr, port).filter(|fp| t.fingerprint.is_none_or(|want| *fp == want))?;
            Some((addr, port, fp))
        })
}

fn same_host(h: &KnownHost, d: &DiscoveredHost) -> bool {
    // Compared as pairs, not as two `&&`-ed equalities: with the address fields spelled
    // differently on the two types, that shape reads as a typo to `suspicious_operation_groupings`.
    (h.addr.as_str(), h.port) == (d.addr.as_str(), d.port)
}

/// The two power rows this client renders, from the rights the host reported.
///
/// Built locally rather than passed through from the host's own `/api/v1/actions`, because
/// `services::power` trims that reply to the two flags it acts on — this client has never
/// rendered a host-named action generically, and inventing labels it did not read would be
/// worse than naming the two it does understand.
fn power_rows(rights: PowerRights) -> Vec<HostAction> {
    [
        (ExitAction::Sleep, pf_l10n::host::host_power_sleep(), false),
        (ExitAction::Shutdown, pf_l10n::host::host_power_shutdown(), true),
    ]
    .into_iter()
    .filter_map(|(action, label, danger)| {
        let id = action.action_id()?;
        rights.allows(action).then(|| HostAction {
            id: id.to_string(),
            label: label.to_string(),
            danger,
            available: true,
            unavailable_reason: String::new(),
        })
    })
    .collect()
}

/// The wake-and-wait loop: re-send the magic packet every 6 s, probe once a second, give up at
/// 90 s. Each tick lands under `req`, so only this wake's card takes it; the shell reads
/// `online`/`timed_out` and acts.
///
/// A cancelled worker writes nothing: the shell closed its card as it sent `CancelWake`, and a
/// fresh `Wake` has a card of its own.
fn spawn_wake(
    handles: ConsoleHandles,
    row: HostRow,
    macs: Vec<String>,
    then_connect: bool,
    req: RequestKey,
    cancel: Arc<AtomicBool>,
) {
    std::thread::Builder::new()
        .name("pf-console-wake".into())
        .spawn(move || {
            let last_ip = row.addr.parse::<Ipv4Addr>().ok();
            let started = Instant::now();
            let mut last_packet: Option<Instant> = None;
            loop {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                let elapsed = started.elapsed();
                let timed_out = elapsed >= WAKE_TIMEOUT;
                if !timed_out && last_packet.is_none_or(|t| t.elapsed() >= WAKE_RESEND_EVERY) {
                    wol::wake_and_log(&macs, last_ip, &row.name);
                    last_packet = Some(Instant::now());
                }
                let online = punktfunk_core::client::NativeClient::probe(&row.addr, row.port, budget::PROBE);
                // Again after the probe, which blocks for up to `budget::PROBE` — where a cancel
                // against a sleeping host almost always lands.
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                handles.console.set_wake(Some(WakeStatus {
                    req: req.clone(),
                    key: row.key.clone(),
                    name: row.name.clone(),
                    seconds: elapsed.as_secs() as u32,
                    timed_out,
                    online,
                    then_connect,
                }));
                if online || timed_out {
                    // Awake → the shell connects and cancels; timed out → the card waits for
                    // Try Again, which spawns a fresh one. Either way this thread is done.
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        })
        .ok();
}

/// Fetch every title's poster in the background and hand the shell its bytes. One agent for
/// the whole run, so the covers cost one mTLS handshake rather than one each.
///
/// The shell decodes on its own worker, only the covers near the cursor, and caps how many it
/// holds. A cover decoded here bypasses that cap, so a large library would sit in memory whole.
///
/// Disk first (`services::art`): leaving a shelf and coming back re-asks for every cover, and over Wi-Fi that was ~10 MB and the whole
/// reason returning to the host list felt slow.
///
/// Held to the pin the library list itself was fetched under: covers come over the same mTLS lane,
/// and an unpinned agent would hand this console's client certificate — and the cover cache and image
/// decoder — to whoever answered at the host's address.
fn spawn_art(
    addr: String,
    mgmt: u16,
    port: u16,
    identity: (String, String),
    pin: Option<[u8; 32]>,
    games: Vec<GameEntry>,
) -> ArtReceiver {
    let (tx, rx) = std::sync::mpsc::sync_channel(8);
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancelled.clone();
    std::thread::Builder::new()
        .name("pf-console-art".into())
        .spawn(move || {
            let Ok(agent) = library::agent(&identity, pin) else {
                return;
            };
            let mut cache = crate::services::art::CoverCache::new(&addr, port);
            let mut fetch = |game: &GameEntry| {
                cache.cached(&game.id).or_else(|| {
                    // Portrait, then header, then hero.
                    [&game.art.portrait, &game.art.header, &game.art.hero]
                        .into_iter()
                        .flatten()
                        .find_map(|path| match library::fetch_art(&agent, &addr, mgmt, path) {
                            // What the cache kept, not what came over the wire; bytes nothing here
                            // can decode fall through to the next kind of art.
                            Ok(bytes) => cache.store(&game.id, bytes),
                            Err(e) => {
                                tracing::debug!("console: art {path} for {}: {e}", game.id);
                                None
                            }
                        })
                })
            };
            // False once the shelf moved on: its channel closed, or it was cancelled.
            let send =
                |id: String, bytes: Vec<u8>| !worker_cancel.load(Ordering::Relaxed) && tx.send((id, bytes)).is_ok();
            let mut missed = Vec::new();
            for game in games {
                if worker_cancel.load(Ordering::Relaxed) {
                    return;
                }
                match fetch(&game) {
                    Some(bytes) => {
                        if !send(game.id, bytes) {
                            return;
                        }
                    }
                    None => missed.push(game),
                }
            }
            // A cover no candidate answered gets one more pass once the rest are in: a Wi-Fi
            // hiccup must not leave a title blank for the session.
            missed.retain(|g| {
                [&g.art.portrait, &g.art.header, &g.art.hero]
                    .iter()
                    .any(|p| p.is_some())
            });
            if missed.is_empty() {
                return;
            }
            std::thread::sleep(ART_RETRY_AFTER);
            for game in missed {
                if let Some(bytes) = fetch(&game) {
                    if !send(game.id, bytes) {
                        return;
                    }
                }
            }
        })
        .ok();
    ArtReceiver { rx, cancelled }
}

/// The row for a host answering mDNS that this console has not saved.
fn discovered_row(d: &DiscoveredHost) -> HostRow {
    HostRow {
        key: shared::host_key("", &d.addr, d.port),
        // Nothing saved to point at, so the shell hides "Make default host".
        id: None,
        name: d.name.clone(),
        addr: d.addr.clone(),
        port: d.port,
        // The advert's: it is what Request access pins while the host decides.
        fp_hex: d.fp_hex.clone(),
        paired: false,
        saved: false,
        // It is answering mDNS right now, which is the whole of what "online" claims.
        online: true,
        mgmt_port: d.mgmt_port.unwrap_or(DEFAULT_MGMT_PORT),
        can_wake: false,
        auto_wake_off: false,
        clipboard_sync: false,
        keep_addr: false,
        addrs: Vec::new(),
        last_used: None,
        os: d.os.clone(),
        // Unpaired: there is nothing it would let this console do to it.
        actions: Vec::new(),
        pin: None,
        bound_preset: None,
        game_presets: Default::default(),
        profile: None,
        // Needs `/api/v1/status`, which this client does not ask — the same reason
        // `LibraryGame::running` is false here. Empty renders as no line.
        running: String::new(),
        screens: None,
        local: false,
    }
}

/// Max time per tick to adopt art. Half a 60 Hz frame; a burst costs a visible beat, not a stall.
const ART_DRAIN_BUDGET: Duration = Duration::from_millis(8);

/// How long the covers that failed wait before their one retry.
const ART_RETRY_AFTER: Duration = Duration::from_secs(3);

struct ArtReceiver {
    rx: Receiver<(String, Vec<u8>)>,
    cancelled: Arc<AtomicBool>,
}

impl ArtReceiver {
    fn try_recv(&self) -> Option<(String, Vec<u8>)> {
        self.rx.try_recv().ok()
    }
}

impl Drop for ArtReceiver {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// The wire catalog in the shell's terms.
///
/// This client's `GameEntry` is thinner than the desktop's: no launcher role and no platform
/// string, so both are reported as unknown rather than guessed. `store` comes off the id,
/// which is store-qualified by contract (see [`shared::store_of`]).
fn to_model(games: &[GameEntry]) -> Vec<LibraryGame> {
    games
        .iter()
        .map(|g| LibraryGame {
            id: g.id.clone(),
            title: g.title.clone(),
            store: shared::store_of(&g.id).to_string(),
            launcher: false,
            icon: g.icon.clone().unwrap_or_default(),
            platform: None,
            stats: None,
            // Catalog detail the desktop's `GameEntry` carries and this client's does not, so
            // it is reported absent rather than guessed — the same rule as `launcher` above.
            developer: None,
            year: None,
            genres: Vec::new(),
            overrides: None,
            // Host state, and this client never asks for it — see `ConsoleCmd::RefreshRunning`.
            running: false,
            endable: false,
            // Plugin installs ride on the desktop's catalog; this one lists installed titles.
            install: None,
        })
        .collect()
}

/// A form's address as the store keeps it: bare, a pasted port in place of the field's.
fn typed(addr: String, port: u16) -> (String, u16) {
    let edit = pf_client_core::trust::HostEdit::typed(String::new(), addr, port);
    (edit.addr.unwrap_or_default(), edit.port.unwrap_or(port))
}

/// What a record the shared store makes starts with of this console's own: the defaults.
const FRESH: (bool, ExitAction) = (false, ExitAction::None);

#[cfg(test)]
mod tests {
    /// `base_url` brackets a bare IPv6 itself, and a pasted port is the one to dial.
    #[test]
    fn a_typed_address_is_stored_bare() {
        let typed = |addr: &str| super::typed(addr.into(), 9777);
        assert_eq!(typed(" desk.lan:9800 "), ("desk.lan".into(), 9800));
        assert_eq!(typed("[fd00::1]"), ("fd00::1".into(), 9777));
        assert_eq!(typed("192.168.1.20"), ("192.168.1.20".into(), 9777));
    }

    /// Away from home the LAN address is silent and the Tailscale one answers. An old address
    /// a stranger now holds is not the host, and a host saved by address takes any answer.
    #[test]
    fn a_sweep_finds_the_host_where_its_certificate_answers() {
        let target = |fingerprint| super::SweepTarget {
            key: String::new(),
            addr: "192.168.1.2".into(),
            others: vec![("10.0.0.9".into(), 9777), ("100.64.0.2".into(), 9800)],
            port: 9777,
            mgmt: 47_990,
            fingerprint,
            pq: None,
            screens: false,
        };
        let away = |addr: &str, port: u16| match (addr, port) {
            ("10.0.0.9", 9777) => Some([0x11; 32]),
            ("100.64.0.2", 9800) => Some([0x5a; 32]),
            _ => None,
        };
        let at = |t: &super::SweepTarget, who: fn(&str, u16) -> Option<[u8; 32]>| {
            super::answers_at(t, who).map(|(addr, port, _)| (addr.to_string(), port))
        };
        // The address the player gave is asked at its own port.
        assert_eq!(at(&target(Some([0x5a; 32])), away), Some(("100.64.0.2".into(), 9800)));
        assert_eq!(
            at(&target(Some([0x5a; 32])), |_, _| Some([0x5a; 32])),
            Some(("192.168.1.2".into(), 9777))
        );
        assert_eq!(at(&target(Some([0x22; 32])), away), None);
        assert_eq!(at(&target(None), away), Some(("10.0.0.9".into(), 9777)));
    }
}
