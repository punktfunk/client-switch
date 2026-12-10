//! Plain domain data. No I/O — persistence lives in `crate::services`.
use serde::{Deserialize, Serialize};

use pf_client_core::presets::StreamPreset;
use punktfunk_core::client::PqPin;

/// Stream connection target.
#[derive(Clone)]
pub struct ConnectTarget {
    pub host: String,
    pub port: u16,
    /// The pinned host fingerprint. Always present: the pin *is* the pair state, and
    /// every launch path bails on an unpaired host before building one of these.
    pub fingerprint: [u8; 32],
    /// Library entry id to launch, or `None` for desktop.
    pub launch: Option<String>,
    /// The host profile to play as; `None` lets the host choose.
    pub profile: Option<String>,
    /// What the host's record holds of its ML-DSA-87 pin. Whatever a dial changes is kept here
    /// and on the record.
    pub pq: Option<PqPin>,
    /// A saved, paired record names the host, so a pin the dial brings back has a place to go.
    pub saved: bool,
}

/// One saved host: the record every punktfunk client stores (`trust::KnownHost`, flattened
/// into the same object — plan D8) plus what only this console keeps: its power behaviour. Reads of the shared fields go through `Deref`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KnownHost {
    #[serde(flatten)]
    pub shared: pf_client_core::trust::KnownHost,
    /// Wake this host when it is picked and found asleep.
    pub wol_auto: bool,
    /// What to do to this host when the app exits (per-host, off by default; sits under
    /// `wol_auto` in Host power settings — the two are the same switch pointing opposite ways).
    pub exit_action: ExitAction,
}

impl std::ops::Deref for KnownHost {
    type Target = pf_client_core::trust::KnownHost;
    fn deref(&self) -> &Self::Target {
        &self.shared
    }
}

impl std::ops::DerefMut for KnownHost {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.shared
    }
}

/// The shared record derives no `PartialEq`; the store's writer compares documents, and the
/// serialized form is the one comparison that cannot miss a field. Bytes, not a `Value` tree: the
/// record's only map is a `BTreeMap`, so its encoding is deterministic.
impl PartialEq for KnownHost {
    fn eq(&self, other: &Self) -> bool {
        serde_json::to_vec(self).ok() == serde_json::to_vec(other).ok()
    }
}

/// What to do to a host when the app exits: nothing, or one of the host's power actions
/// (`services::power`, host-side from `punktfunk-core` 0.33.0), which need the pairing's Host
/// power grant. Defaults to [`Self::None`]: a client that quietly powered a machine down would be
/// worse than one that never offered to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitAction {
    #[default]
    None,
    Sleep,
    Shutdown,
}

impl ExitAction {
    /// The host action id to invoke, or `None` when there is nothing to do.
    pub fn action_id(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Sleep => Some("power.sleep"),
            Self::Shutdown => Some("power.shutdown"),
        }
    }
}

/// Pin ID for the "Desktop" card — a `game_presets` key like any game id.
pub const DESKTOP_PIN_ID: &str = "__desktop__";

impl KnownHost {
    /// Paired means a pinned certificate: the fingerprint IS the pair state.
    pub fn is_paired(&self) -> bool {
        !self.fp_hex.is_empty()
    }

    /// The pinned certificate fingerprint, decoded from the stored hex.
    pub fn fingerprint(&self) -> Option<[u8; 32]> {
        pf_client_core::trust::parse_hex32(&self.fp_hex)
    }

    /// Pins `fp` as the host's certificate: the record is paired from here on.
    pub fn set_fingerprint(&mut self, fp: [u8; 32]) {
        use std::fmt::Write;
        self.fp_hex = fp.iter().fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
        self.paired = true;
    }

    /// Whether this record is the host named `name`: the pinned P-256 fingerprint matches
    /// ([`pf_client_core::trust::same_pin`]).
    pub fn is_named(&self, name: &[u8; 32]) -> bool {
        pf_client_core::trust::same_pin(&self.fp_hex, &pf_client_core::trust::hex(name)) == Some(true)
    }

    /// This game's bound profile id, if it has one (the shared `game_presets`).
    pub fn game_profile(&self, id: &str) -> Option<&str> {
        self.shared.preset_for_game(id)
    }
}

/// Upserts by pinned fingerprint, else by `(addr, port)`: a host is one record. A pairing at
/// another of its addresses moves the record there, keeping the card's name and the address it
/// leaves (`prev_addrs`), and retires the unpaired record Add host saved at the new address.
///
/// An unpaired new record keeps the existing fingerprint and the ML-DSA-87 pin beside it (a
/// fresh mDNS discovery shouldn't clobber a paired host); a paired one brings its own, so a
/// pairing that answered no pin clears the old one. `mac` and `os` are kept when the new record
/// learned none. The record's id, its profile bindings and pinned cards, `wol_auto` and the
/// exit action are *always* kept from the existing record: only their own screens change them.
///
/// Returns the inserted record when it was genuinely new, so the caller can seed what a first
/// sighting gets ([`seed_new_host_profiles`]). `None` for a merge, which must not re-seed.
pub fn upsert_known_host(hosts: &mut Vec<KnownHost>, mut new: KnownHost) -> Option<&mut KnownHost> {
    let pinned = |h: &KnownHost| pf_client_core::trust::same_pin(&h.fp_hex, &new.fp_hex) == Some(true);
    let here = |h: &KnownHost| h.addr == new.addr && h.port == new.port;
    let Some(at) = hosts.iter().position(pinned).or_else(|| hosts.iter().position(here)) else {
        hosts.push(new);
        return hosts.last_mut();
    };
    let existing = &mut hosts[at];
    if existing.move_to(&new.addr, new.port) {
        new.name.clone_from(&existing.name);
    }
    if !new.is_paired() {
        new.fp_hex.clone_from(&existing.fp_hex);
        new.paired = existing.paired;
        new.pq_pin.clone_from(&existing.pq_pin);
        new.pq_confirmed = existing.pq_confirmed;
    }
    if new.mac.is_empty() {
        new.mac.clone_from(&existing.mac);
    }
    if new.os.is_empty() {
        new.os.clone_from(&existing.os);
    }
    new.id.clone_from(&existing.id);
    new.preset_id.clone_from(&existing.preset_id);
    new.pinned_presets.clone_from(&existing.pinned_presets);
    new.game_presets.clone_from(&existing.game_presets);
    new.prev_addrs.clone_from(&existing.prev_addrs);
    new.added_addrs.clone_from(&existing.added_addrs);
    new.wol_auto = existing.wol_auto;
    new.exit_action = existing.exit_action;
    *existing = new;
    let (addr, port, paired) = (existing.addr.clone(), existing.port, existing.is_paired());
    if paired {
        hosts.retain(|h| h.is_paired() || (h.addr.as_str(), h.port) != (addr.as_str(), port));
    }
    None
}

/// Runs `f` on the shared records of `hosts`, the list every punktfunk client stores, and
/// wraps what `f` leaves. `wol_auto` and the exit action stay with their record, by id. A
/// record `f` made takes `fresh`, and one `f` folded into another is gone.
pub fn with_shared<R>(
    hosts: &mut Vec<KnownHost>,
    fresh: (bool, ExitAction),
    f: impl FnOnce(&mut pf_client_core::trust::KnownHosts) -> R,
) -> R {
    for h in hosts.iter_mut().filter(|h| h.id.is_none()) {
        h.id = Some(pf_client_core::presets::new_record_uuid());
    }
    let console: std::collections::HashMap<String, (bool, ExitAction)> = hosts
        .iter()
        .filter_map(|h| Some((h.id.clone()?, (h.wol_auto, h.exit_action))))
        .collect();
    let mut shared = pf_client_core::trust::KnownHosts {
        hosts: hosts.drain(..).map(|h| h.shared).collect(),
    };
    let out = f(&mut shared);
    hosts.extend(shared.hosts.into_iter().map(|shared| {
        let (wol_auto, exit_action) = shared
            .id
            .as_ref()
            .and_then(|id| console.get(id))
            .copied()
            .unwrap_or(fresh);
        KnownHost {
            shared,
            wol_auto,
            exit_action,
        }
    }));
    out
}

impl KnownHost {
    /// Takes in another record of this host: its addresses, and its bindings where this record
    /// has none.
    fn absorb(&mut self, twin: Self) {
        let Self {
            shared: t,
            wol_auto,
            exit_action,
        } = twin;
        for addr in std::iter::once(t.addr).chain(t.prev_addrs) {
            if addr != self.addr && !self.prev_addrs.contains(&addr) {
                self.prev_addrs.push(addr);
            }
        }
        self.prev_addrs.truncate(pf_client_core::trust::PREV_ADDRS_MAX);
        for given in &t.added_addrs {
            self.add_addr(&given.addr, given.port);
        }
        if self.mac.is_empty() {
            self.mac = t.mac;
        }
        if self.os.is_empty() {
            self.os = t.os;
        }
        self.mgmt_port = self.mgmt_port.or(t.mgmt_port);
        self.preset_id = self.preset_id.take().or(t.preset_id);
        self.profile = self.profile.take().or(t.profile);
        for id in t.pinned_presets {
            if !self.pinned_presets.contains(&id) {
                self.pinned_presets.push(id);
            }
        }
        for (game, preset) in t.game_presets {
            self.game_presets.entry(game).or_insert(preset);
        }
        self.wol_auto |= wol_auto;
        if self.exit_action == ExitAction::None {
            self.exit_action = exit_action;
        }
    }
}

/// Follows a paired host to the address it now advertises from, matched by its pinned
/// fingerprint, so a DHCP move doesn't leave the record offline. The address it leaves joins
/// `prev_addrs`, where the sweep finds it again (a Tailscale address, away from home).
/// `advertised` says whether some advert currently comes from an address: a record whose own
/// address still advertises is a second interface, not a move, and stays put.
///
/// The advert is unauthenticated, but the pin is what every connection checks, so a forged
/// one can only point the record at an address whose handshake then fails.
///
/// Moves nothing when a record already holds the advert's address. Returns whether one moved.
pub fn follow_moved_host(
    hosts: &mut [KnownHost],
    fp_hex: &str,
    addr: &str,
    port: u16,
    advertised: impl Fn(&str, u16) -> bool,
) -> bool {
    if fp_hex.is_empty() || hosts.iter().any(|h| (h.addr.as_str(), h.port) == (addr, port)) {
        return false;
    }
    let stale =
        |h: &KnownHost| h.fp_hex == fp_hex && (h.addr.as_str(), h.port) != (addr, port) && !advertised(&h.addr, h.port);
    hosts
        .iter_mut()
        .find(|h| stale(h))
        .is_some_and(|h| h.move_to(addr, port))
}

fn unique_profile_name(catalog: &[StreamPreset], wanted: &str) -> String {
    let taken = |name: &str| catalog.iter().any(|p| p.name == name);
    if !taken(wanted) {
        return wanted.to_string();
    }
    (2..)
        .map(|n| format!("{wanted} {n}"))
        .find(|name| !taken(name))
        .expect("an unbounded counter finds a free name")
}

const DESKTOP_PROFILE_NAME: &str = "Desktop";

/// Seeds a new host with a Desktop profile pinning absolute pointer mode (while the global
/// default stays capture). Unlike a resolver rule, this pin is visible in Settings and mutable,
/// so users see what's overriding the default and can adjust it.
///
/// Takes the record [`upsert_known_host`] reports as new, so existing installs keep their state.
/// Idempotent: a host with an existing Desktop binding is left alone.
pub fn seed_new_host_profiles(host: &mut KnownHost, profiles: &mut Vec<StreamPreset>) {
    if host.game_profile(DESKTOP_PIN_ID).is_some() {
        return;
    }
    let mut profile = StreamPreset::new(unique_profile_name(profiles, DESKTOP_PROFILE_NAME));
    profile.overrides.mouse_mode = Some(pf_client_core::trust::MouseMode::Desktop.as_name().to_string());
    let id = profile.id.clone();
    profiles.push(profile);
    host.bind_game_preset(DESKTOP_PIN_ID, Some(&id));
}

/// Which sensor turns pad 0 while the console is played handheld.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HandheldGyro {
    /// The console's own sensor, at the middle of what the player turns.
    #[default]
    Console,
    /// The attached right Joy-Con's, at the console's edge.
    Controller,
}

/// Codec preference selectable in Settings — a *preference*, not a demand. The host
/// resolves the session codec from the client's advertised set via its own precedence
/// ladder (HEVC > H.264), honouring the preference only when its encoder can
/// actually produce it — so "H264" on a host that can't encode H.264 still gets HEVC
/// rather than no session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodecPref {
    /// No preference — the host's precedence ladder decides (HEVC in practice).
    #[default]
    Auto,
    /// The intra-only wavelet codec, decoded on the GPU. Wired LAN only; never picked by
    /// the host on its own, so choosing it here is what asks for it.
    #[serde(rename = "pyrowave")]
    PyroWave,
    H264,
    Hevc,
}

/// Which controller the host should present to the game, selectable in Settings.
///
/// This is the *virtual* pad the host builds, not what the user is holding — the host
/// translates. The host resolves the choice against what its platform can actually build (the
/// `PlayStation` and Switch backends need Linux UHID) and falls back on its own if not, so an
/// unbuildable pick degrades to a working session rather than none.
///
/// A deliberate subset of `punktfunk_core::config::GamepadPref`: the Steam Controller/Deck
/// backends exist for clients running *on* that hardware, which a console is not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GamepadType {
    /// Mirror the pad in hand: a Joy-Con pair or a Pro Controller, resolved per pad so the
    /// stored preference stays "match my pad".
    #[default]
    Auto,
    /// The host's Xbox pad. The alias keeps a settings file written when this client also
    /// offered a separate Xbox 360 pick loadable: the two differed only in the virtual pad's
    /// name.
    #[serde(alias = "xbox360")]
    XboxOne,
    DualShock4,
    DualSense,
    /// `DualSense` plus the two back buttons and two Fn buttons.
    DualSenseEdge,
    SwitchPro,
    /// Two Joy-Cons as one pad: SL and SR on the paddles, a gyro in each half.
    JoyConPair,
}

impl GamepadType {
    /// The wire preference sent in the handshake, which becomes the session-default pad kind —
    /// and the name the shared settings document stores, and what the console shell picks its
    /// button-glyph legend by.
    pub fn to_core(self) -> punktfunk_core::config::GamepadPref {
        use punktfunk_core::config::GamepadPref as P;
        match self {
            Self::Auto => P::Auto,
            Self::XboxOne => P::XboxOne,
            Self::DualShock4 => P::DualShock4,
            Self::DualSense => P::DualSense,
            Self::DualSenseEdge => P::DualSenseEdge,
            Self::SwitchPro => P::SwitchPro,
            Self::JoyConPair => P::JoyConPair,
        }
    }

    /// The inverse of [`Self::to_core`]. `None` for a kind this client has no row for (a Steam
    /// Deck's pad, say), so the caller keeps its default rather than showing a control it
    /// cannot honour.
    pub fn from_core(pref: punktfunk_core::config::GamepadPref) -> Option<Self> {
        use punktfunk_core::config::GamepadPref as P;
        Some(match pref {
            P::Auto => Self::Auto,
            P::XboxOne => Self::XboxOne,
            P::DualShock4 => Self::DualShock4,
            P::DualSense => Self::DualSense,
            P::DualSenseEdge => Self::DualSenseEdge,
            P::SwitchPro => Self::SwitchPro,
            P::JoyConPair => Self::JoyConPair,
            _ => return None,
        })
    }

    /// The dial's Controller type step: Automatic, the two Nintendo kinds this console's pads
    /// are, then the shared order (`overlay_actions::next_pad_type`) over the kinds this client
    /// offers. The shared order names no Nintendo kind yet (`docs/improvements.md`).
    pub fn next_on_dial(self) -> Self {
        let mut pref = match self {
            Self::Auto => return Self::JoyConPair,
            Self::JoyConPair => return Self::SwitchPro,
            Self::SwitchPro => punktfunk_core::config::GamepadPref::Auto,
            other => other.to_core(),
        };
        loop {
            pref = pf_client_core::overlay_actions::next_pad_type(pref);
            if let Some(next) = Self::from_core(pref) {
                return next;
            }
        }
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

/// 70% of measured goodput (headroom for FEC, loss).
/// Integer arithmetic order matters (`/ 10 * 7`, not `* 0.7`) — all clients must agree exactly.
pub fn recommended_bitrate_kbps(throughput_kbps: u32) -> u32 {
    throughput_kbps / 10 * 7
}

/// Everything this app persists, as one document — `settings.json`, written by
/// `services::store::StateWriter`.
///
/// One file rather than one per concern: separate files can disagree after a mid-write power
/// cut, which on a console is the normal way to turn it off. Only the credentials (the
/// `client-*.pem` pairs) stay outside, so a settings document that fails to parse can fall
/// back to defaults without silently discarding the identity every host has pinned.
///
/// `PartialEq` is load-bearing: `services::store::StateWriter` skips writing an unchanged
/// snapshot.
///
/// `Default` is spelled out rather than derived: a fresh install starts from this console's document
/// ([`crate::core::settings::default_document`]), not the bare shared one, and `#[serde(default)]`
/// fills a missing field from it too — one source of defaults for both paths.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Persisted {
    pub settings: pf_client_core::trust::Settings,
    pub known_hosts: Vec<KnownHost>,
    /// The host the user last had active — so relaunching lands back on its library.
    /// `(host, port)`, not an index: `known_hosts` order isn't stable across a forget/re-add.
    pub selected_host: Option<(String, u16)>,
    /// The app version that last wrote this document (`core::VERSION`). `None` means it
    /// was written before versioning existed — the only signal a future migration gets about
    /// which shape it is reading. `store::load` stamps it on first sight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The settings-profile catalog: named bundles of sparse overrides, the model punktfunk's
    /// other clients keep in `client-profiles.json`. Here it rides the one document this client
    /// writes, for the reason everything else does — one file, one writer, no merge.
    ///
    /// A game's settings ARE a profile (the shared `game_presets`), which is what lets the
    /// shared shell list them and bind one to a title. A console with no desktop app beside it can still
    /// fill this: opening a game's settings and changing a row creates the profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<StreamPreset>,
}

impl Persisted {
    /// What the record of the host named `name` holds of its ML-DSA-87 pin.
    pub fn pq_of(&self, name: &[u8; 32]) -> Option<PqPin> {
        self.known_hosts.iter().find(|h| h.is_named(name)).and_then(|h| h.pq())
    }

    /// Folds host records that pin one certificate into the first of them, so the host is one card
    /// with one key. Builds before [`upsert_known_host`] keyed by fingerprint saved a record per
    /// address. The others' addresses join its `prev_addrs`, their bindings fill only what it
    /// lacks, and a default host or selection naming one of them moves to it.
    /// Returns whether any record folded.
    pub fn fold_twin_hosts(&mut self) -> bool {
        let hosts = &mut self.known_hosts;
        let before = hosts.len();
        let mut i = 0;
        while i < hosts.len() {
            let mut j = i + 1;
            while j < hosts.len() {
                if pf_client_core::trust::same_pin(&hosts[i].fp_hex, &hosts[j].fp_hex) != Some(true) {
                    j += 1;
                    continue;
                }
                let twin = hosts.remove(j);
                if twin.id.is_some() && self.settings.default_host == twin.id {
                    self.settings.default_host.clone_from(&hosts[i].id);
                }
                if self.selected_host == Some((twin.addr.clone(), twin.port)) {
                    self.selected_host = Some((hosts[i].addr.clone(), hosts[i].port));
                }
                hosts[i].absorb(twin);
            }
            i += 1;
        }
        hosts.len() != before
    }

    /// Holds `pin` as the ML-DSA-87 pin of the host named `name`, on every record that names it.
    /// Returns whether a record changed.
    pub fn keep_pq_pin(&mut self, name: &[u8; 32], pin: Option<PqPin>) -> bool {
        let mut changed = false;
        for host in self.known_hosts.iter_mut().filter(|h| h.is_named(name)) {
            changed |= host.pq() != pin;
            host.set_pq(pin);
        }
        changed
    }
}

impl Default for Persisted {
    fn default() -> Self {
        Self {
            settings: crate::core::settings::default_document(),
            known_hosts: Vec::new(),
            selected_host: None,
            version: None,
            profiles: Vec::new(),
        }
    }
}

/// Cover-art paths for a title (host-relative, fetched via mTLS). Covers prefer
/// `portrait` then `header` then `hero`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Artwork {
    pub portrait: Option<String>,
    pub hero: Option<String>,
    pub header: Option<String>,
}

/// One title in the host's unified library. `id` is store-qualified (`steam:<appid>`,
/// `custom:<id>`) and doubles as the launch handle `session::connect`'s `launch`
/// parameter takes — the host resolves the actual launch spec itself from `id`.
#[derive(Clone, Debug, Deserialize)]
pub struct GameEntry {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub art: Artwork,
    /// Packaged brand mark token, such as `steam`, for art-less launcher cards.
    #[serde(default)]
    pub icon: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dial steps the Nintendo kinds, then the shared order over this client's rows.
    #[test]
    fn the_dial_steps_the_types_this_client_offers() {
        let mut seen = vec![GamepadType::Auto];
        let mut kind = GamepadType::Auto.next_on_dial();
        while kind != GamepadType::Auto {
            seen.push(kind);
            kind = kind.next_on_dial();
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

    /// The saved record is the shared one plus this console's fields, in one flat object (plan D8):
    /// what the shell reads is what is stored, and the pin round-trips through its hex.
    #[test]
    fn host_record_is_the_shared_record_flattened() {
        let mut h = KnownHost {
            shared: pf_client_core::trust::KnownHost {
                name: "desk".into(),
                addr: "10.0.0.2".into(),
                port: 47_989,
                ..Default::default()
            },
            wol_auto: true,
            ..Default::default()
        };
        h.set_fingerprint([0x5a; 32]);
        h.bind_game_preset("doom", Some("p1"));
        let json = serde_json::to_value(&h).unwrap();
        assert_eq!(json["addr"], "10.0.0.2");
        assert_eq!(json["fp_hex"], "5a".repeat(32));
        assert_eq!(json["wol_auto"], true);
        assert_eq!(json["game_presets"]["doom"], "p1");
        assert!(json.get("shared").is_none(), "flattened, not nested");
        let back: KnownHost = serde_json::from_value(json).unwrap();
        assert_eq!(back, h);
        assert!(back.is_paired());
        assert_eq!(back.fingerprint(), Some([0x5a; 32]));

        // Re-adding the host unpaired keeps the pin, the id and the bindings.
        let mut hosts = vec![h.clone()];
        upsert_known_host(
            &mut hosts,
            KnownHost {
                shared: pf_client_core::trust::KnownHost {
                    name: "desk".into(),
                    addr: "10.0.0.2".into(),
                    port: 47_989,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert_eq!(hosts.len(), 1);
        assert!(hosts[0].is_paired() && hosts[0].wol_auto);
        assert_eq!(hosts[0].id, h.id);
        assert_eq!(hosts[0].game_profile("doom"), Some("p1"));
    }

    fn paired_at(addr: &str, fp: u8) -> KnownHost {
        let mut h = KnownHost {
            shared: pf_client_core::trust::KnownHost {
                name: "desk".into(),
                addr: addr.into(),
                port: 9777,
                ..Default::default()
            },
            ..Default::default()
        };
        h.set_fingerprint([fp; 32]);
        h
    }

    /// The 2026-11-02 settings: the router moved the host from .137 to .10, the record stayed
    /// on .137 and showed offline, and re-adding it saved the same pin a second time.
    #[test]
    fn a_paired_host_follows_its_advert_to_a_new_address() {
        let fp = "5a".repeat(32);
        let quiet = |_: &str, _: u16| false;

        let mut hosts = vec![paired_at("192.168.0.137", 0x5a)];
        assert!(follow_moved_host(&mut hosts, &fp, "192.168.0.10", 9777, quiet));
        assert_eq!(hosts[0].addr, "192.168.0.10");
        assert_eq!(
            hosts[0].prev_addrs,
            ["192.168.0.137"],
            "the address it left stays a way back"
        );

        // A second interface that still advertises is not a move.
        let mut hosts = vec![paired_at("192.168.0.137", 0x5a)];
        let both = |a: &str, _: u16| a == "192.168.0.137";
        assert!(!follow_moved_host(&mut hosts, &fp, "192.168.0.10", 9777, both));
        assert_eq!(hosts[0].addr, "192.168.0.137");

        // Another certificate, or another host already at the address, moves nothing.
        let mut hosts = vec![paired_at("192.168.0.137", 0x11)];
        assert!(!follow_moved_host(&mut hosts, &fp, "192.168.0.10", 9777, quiet));
        let mut hosts = vec![paired_at("192.168.0.137", 0x5a), paired_at("192.168.0.10", 0x11)];
        assert!(!follow_moved_host(&mut hosts, &fp, "192.168.0.10", 9777, quiet));
        assert_eq!(hosts.len(), 2);
    }

    /// Add host at the Tailscale address of a host paired on the LAN, then pair there: still one
    /// record, named as before, at the address it paired at, with the LAN one kept behind it.
    #[test]
    fn a_pairing_at_a_second_address_keeps_one_record() {
        let mut ht = paired_at("192.168.1.2", 0x5a);
        ht.name = "ht".into();
        ht.bind_game_preset("doom", Some("p1"));
        let tl = KnownHost {
            shared: pf_client_core::trust::KnownHost {
                name: "tl".into(),
                addr: "100.64.0.2".into(),
                port: 9777,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut hosts = vec![ht.clone(), tl];

        let mut pairing = paired_at("100.64.0.2", 0x5a);
        pairing.name = "tl".into();
        assert!(
            upsert_known_host(&mut hosts, pairing).is_none(),
            "a merge seeds nothing"
        );

        assert_eq!(hosts.len(), 1, "the placeholder Add host saved is retired");
        let h = &hosts[0];
        assert_eq!((h.name.as_str(), h.addr.as_str()), ("ht", "100.64.0.2"));
        assert_eq!(h.prev_addrs, ["192.168.1.2"]);
        assert_eq!((h.id.as_ref(), h.game_profile("doom")), (ht.id.as_ref(), Some("p1")));
    }

    /// A paired host typed at its VPN address, where its certificate answers: the address
    /// goes onto its record, which stays where it is and keeps its exit action. A later
    /// pairing keeps the address the player gave.
    #[test]
    fn a_typed_address_of_a_saved_host_joins_its_record() {
        use pf_client_core::trust::{HostEdit, TypedAdd};
        let mut hosts = vec![paired_at("192.168.1.2", 0x5a)];
        hosts[0].exit_action = ExitAction::Sleep;
        let (pin, port) = (hosts[0].fp_hex.clone(), hosts[0].port);
        let fresh = (false, ExitAction::None);
        let edit = HostEdit::typed(String::new(), "100.64.0.2".into(), port);
        let added = with_shared(&mut hosts, fresh, |known| known.add_answering(&edit, Some(&pin)));
        assert!(matches!(added, Ok(TypedAdd::Joined { .. })));
        assert_eq!(hosts.len(), 1, "no second card");
        assert_eq!(
            (hosts[0].addr.as_str(), hosts[0].exit_action),
            ("192.168.1.2", ExitAction::Sleep)
        );
        assert!(upsert_known_host(&mut hosts, paired_at("192.168.1.2", 0x5a)).is_none());
        assert!(hosts[0].is_added("100.64.0.2", port));
    }

    /// The LAN and Tailscale records an older build saved fold into the first: one card, both
    /// addresses, the second record's bindings where the first had none, and the default host
    /// and selection that named the second now name the first.
    #[test]
    fn twin_records_fold_into_the_first() {
        let mut ht = paired_at("192.168.1.2", 0x5a);
        ht.bind_game_preset("doom", Some("p1"));
        let mut tl = paired_at("100.64.0.2", 0x5a);
        tl.fp_hex.make_ascii_uppercase();
        tl.bind_game_preset("doom", Some("p2"));
        tl.bind_game_preset("quake", Some("p3"));
        tl.mac = vec!["aa:bb:cc:dd:ee:ff".into()];
        tl.wol_auto = true;
        let other = paired_at("192.168.1.3", 0x11);
        let mut state = Persisted {
            selected_host: Some(("100.64.0.2".into(), 9777)),
            known_hosts: vec![ht.clone(), other, tl.clone()],
            ..Persisted::default()
        };
        state.settings.default_host.clone_from(&tl.id);

        assert!(state.fold_twin_hosts());
        let hosts = &state.known_hosts;
        assert_eq!(hosts.len(), 2);
        assert_eq!(state.settings.default_host, ht.id);
        assert_eq!(state.selected_host, Some(("192.168.1.2".into(), 9777)));
        let h = &hosts[0];
        assert_eq!(h.addr, "192.168.1.2");
        assert_eq!(h.prev_addrs, ["100.64.0.2"]);
        assert_eq!(
            (h.game_profile("doom"), h.game_profile("quake")),
            (Some("p1"), Some("p3"))
        );
        assert_eq!(h.mac, ["aa:bb:cc:dd:ee:ff"]);
        assert!(h.wol_auto);
        assert_eq!(hosts[1].addr, "192.168.1.3", "another certificate stays its own host");
        assert!(!state.fold_twin_hosts(), "nothing left to fold");
    }

    /// A pairing writes the pin it answered and clears an old one when it answered none. An
    /// unpaired re-add keeps the pin with the fingerprint, and unpairing drops both.
    #[test]
    fn a_pairing_starts_the_pin_over() {
        let paired = |pq: Option<PqPin>| {
            let mut h = paired_at("10.0.0.2", 0x5a);
            h.set_pq(pq);
            h
        };
        let mut hosts = vec![paired(Some(PqPin::Confirmed([1; 32])))];
        upsert_known_host(&mut hosts, paired(Some(PqPin::Pending([2; 32]))));
        assert_eq!(hosts[0].pq(), Some(PqPin::Pending([2; 32])));

        let mut readd = paired(None);
        readd.fp_hex.clear();
        readd.paired = false;
        upsert_known_host(&mut hosts, readd);
        assert_eq!(hosts[0].pq(), Some(PqPin::Pending([2; 32])));

        upsert_known_host(&mut hosts, paired(None));
        assert_eq!((hosts[0].pq(), hosts[0].pq_pin.as_str()), (None, ""));

        let mut host = paired(Some(PqPin::Confirmed([3; 32])));
        host.unpair();
        assert!(!host.is_paired());
        assert_eq!((host.pq(), host.pq_confirmed), (None, false));
    }

    /// A pin lands on every record its name matches, in either hex case, and nowhere else.
    #[test]
    fn a_kept_pin_lands_on_the_named_records() {
        let mut state = Persisted {
            known_hosts: vec![
                paired_at("10.0.0.2", 0x11),
                paired_at("10.0.0.3", 0xab),
                paired_at("10.0.0.4", 0xab),
            ],
            ..Persisted::default()
        };
        state.known_hosts[1].fp_hex.make_ascii_uppercase();
        let pin = Some(PqPin::Pending([9; 32]));
        assert!(state.keep_pq_pin(&[0xab; 32], pin));
        let held = |state: &Persisted| state.known_hosts.iter().map(|h| h.pq()).collect::<Vec<_>>();
        assert_eq!(held(&state), [None, pin, pin]);
        assert_eq!(state.pq_of(&[0xab; 32]), pin);
        assert!(!state.keep_pq_pin(&[0xab; 32], pin), "unchanged");
        assert!(state.keep_pq_pin(&[0xab; 32], None));
        assert_eq!(held(&state), [None, None, None]);
        assert!(!state.keep_pq_pin(&[0x22; 32], pin), "no record names it");
    }
}
