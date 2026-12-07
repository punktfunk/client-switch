//! The client certificate/key pairs, kept as PEMs next to the document: the P-256 pair every
//! host names this console by, and the ML-DSA-87 pair a host moves it to.
//!
//! Outside `settings.json` on purpose: a document that fails to parse can fall back to defaults
//! without silently discarding the identity every host has pinned.
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};

use anyhow::{Context, Result};
use pf_client_core::trust;
use punktfunk_core::client::PqPin;
use punktfunk_core::quic::endpoint;

/// Loads the identity, generating and writing one on first run, or when the pair on disk
/// cannot be used at all. A file that exists but can't be read is an error, and the pair
/// stays: a new one would need pairing again on every host.
pub fn load_or_create_identity() -> Result<(String, String)> {
    identity_in(&super::app_dir(), P256)
}

/// This console's ML-DSA-87 identity, kept beside the P-256 one by the same rules. A host holds
/// it as this console's pin once it answered the offer. Made at startup on the main thread;
/// read once a process after that.
pub fn load_or_create_pq_identity() -> Result<&'static (String, String)> {
    if let Some(pq) = PQ.get() {
        return Ok(pq);
    }
    let pq = identity_in(&super::app_dir(), MLDSA87)?;
    Ok(PQ.get_or_init(|| pq))
}

static PQ: OnceLock<(String, String)> = OnceLock::new();

/// The ML-DSA-87 identity if this process already holds it. Never reads or makes the files, so a
/// menu-thread caller doesn't stall after a failed load.
pub fn pq_identity_loaded() -> Option<&'static (String, String)> {
    PQ.get()
}

/// [`load_or_create_pq_identity`], with a failure logged and read as no identity.
pub fn pq_identity_or_log() -> Option<&'static (String, String)> {
    load_or_create_pq_identity()
        .inspect_err(|e| tracing::warn!(error = %format!("{e:#}"), "ML-DSA-87 identity unavailable"))
        .ok()
}

/// The ML-DSA-87 identity as a pairing offers it, or `None`: the pairing stays on P-256.
pub fn pq_offer() -> Option<(&'static str, &'static str)> {
    pq_identity_or_log().map(|(cert, key)| (cert.as_str(), key.as_str()))
}

/// The identity and pin a management call to the host named `name` goes out with, `held` being
/// the ML-DSA-87 pin its record holds: this console's ML-DSA-87 identity, once this process
/// holds it, and that pin once one is held, else `p256` and the name ([`trust::mgmt_certs_of`]).
/// A call with no name stays on P-256 with no pin.
pub fn mgmt_certs(
    p256: &(String, String),
    name: Option<[u8; 32]>,
    held: Option<PqPin>,
) -> (&(String, String), Option<[u8; 32]>) {
    let Some(name) = name else { return (p256, None) };
    let pq = held.and_then(|_| pq_identity_loaded());
    let (identity, pin) = trust::mgmt_certs_of(p256, pq, name, held);
    (identity, Some(pin))
}

/// An identity's certificate file, key file, and how a missing pair is made.
type Pair = (
    &'static str,
    &'static str,
    fn() -> endpoint::anyhow_result::Result<(String, String)>,
);
const P256: Pair = ("client-cert.pem", "client-key.pem", endpoint::generate_identity);
const MLDSA87: Pair = (
    "client-mldsa87-cert.pem",
    "client-mldsa87-key.pem",
    endpoint::generate_identity_mldsa87,
);

/// One pair at a time: two first dials must not each write a pair and keep the other's half.
static MAKING: Mutex<()> = Mutex::new(());

fn identity_in(dir: &Path, (cert_file, key_file, generate): Pair) -> Result<(String, String)> {
    let _making = MAKING.lock().unwrap_or_else(PoisonError::into_inner);
    let (cert_path, key_path) = (dir.join(cert_file), dir.join(key_file));
    if let (Some(cert), Some(key)) = (read_pem(&cert_path)?, read_pem(&key_path)?) {
        if usable(&cert, &key) {
            return Ok((cert, key));
        }
        // A first-run write torn by a power cut, say: it could never have connected.
        tracing::warn!(cert = cert_file, "unusable client identity replaced");
    }
    let (cert, key) = generate().context("generate identity")?;
    // Write-then-rename, as the document is: a cut mid-write must not leave a half PEM.
    crate::services::atomic::write(&cert_path, &cert, cert_file)?;
    crate::services::atomic::write(&key_path, &key, key_file)?;
    Ok((cert, key))
}

/// A PEM file's text, or `None` when it is missing or not text: a pair that can't connect.
fn read_pem(path: &Path) -> Result<Option<String>> {
    use std::io::ErrorKind::{InvalidData, NotFound};
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if matches!(e.kind(), NotFound | InvalidData) => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

/// Whether the pair parses the way every consumer (the mTLS agent, the QUIC endpoint) reads it,
/// and the key belongs to the certificate. Nothing here can tell a valid pair this host never
/// pinned from one it did.
fn usable(cert: &str, key: &str) -> bool {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let (Ok(cert), Ok(key)) = (
        CertificateDer::from_pem_slice(cert.as_bytes()),
        PrivateKeyDer::from_pem_slice(key.as_bytes()),
    ) else {
        return false;
    };
    let provider = punktfunk_core::tls::peer_provider();
    rustls::sign::CertifiedKey::from_der(vec![cert], key, &provider).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pf-nx-identity-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A key that exists but can't be read is an error, and the cert beside it stays.
    #[test]
    fn an_unreadable_key_keeps_the_pair() {
        let dir = scratch("unreadable");
        for (cert, key, _) in [P256, MLDSA87] {
            std::fs::create_dir_all(dir.join(key)).unwrap();
            std::fs::write(dir.join(cert), "cert").unwrap();
        }
        assert!(identity_in(&dir, P256).is_err());
        assert!(identity_in(&dir, MLDSA87).is_err());
        assert_eq!(std::fs::read_to_string(dir.join(P256.0)).unwrap(), "cert");
        assert_eq!(std::fs::read_to_string(dir.join(MLDSA87.0)).unwrap(), "cert");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each pair is made once and kept, in files of its own: making one leaves the other as it
    /// was, since hosts name this console by the P-256 certificate.
    #[test]
    fn each_pair_is_made_once_and_kept() {
        let dir = scratch("kept");
        let p256 = identity_in(&dir, P256).unwrap();
        let pq = identity_in(&dir, MLDSA87).unwrap();
        assert_ne!(pq, p256);
        assert_eq!(identity_in(&dir, P256).unwrap(), p256);
        assert_eq!(identity_in(&dir, MLDSA87).unwrap(), pq);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A torn key, or a key from another run's pair, is replaced by a whole new pair.
    #[test]
    fn a_torn_or_mismatched_pair_is_replaced() {
        let dir = scratch("replaced");
        let other = scratch("replaced-other");
        for pair in [P256, MLDSA87] {
            let first = identity_in(&dir, pair).unwrap();
            std::fs::write(dir.join(pair.1), "-----BEGIN PRIVATE KEY-----\n").unwrap();
            let second = identity_in(&dir, pair).unwrap();
            assert_ne!(second, first, "{}", pair.0);
            assert_eq!(identity_in(&dir, pair).unwrap(), second, "{}", pair.0);

            let (_, foreign_key) = identity_in(&other, pair).unwrap();
            std::fs::write(dir.join(pair.1), &foreign_key).unwrap();
            let third = identity_in(&dir, pair).unwrap();
            assert_ne!(third.0, second.0, "{}", pair.0);
            assert_ne!(third.1, foreign_key, "{}", pair.0);
            assert_eq!(identity_in(&dir, pair).unwrap(), third, "{}", pair.0);
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }
}
