//! The Switch client's own facts, portable and free of `unsafe`: its version, build id and
//! third-party notices, and the tests that run the shared program's store on this console's
//! stored data. The run loop, the services and the seams are `pf_console_app`'s.
#![forbid(unsafe_code)]

/// The packaged version (`1.0.0`, or `1.0.0+gabc1234` off a tag), threaded in by
/// `scripts/docker.sh` as `PKG_VERSION`;
/// a bare `cargo build` falls back to the crate version.
pub const VERSION: &str = match option_env!("PKG_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// The build id the first log line and the test-run bundle carry: version plus the pins.
pub fn build_id() -> String {
    format!(
        "{VERSION} core={} mesa={}",
        option_env!("PF_CORE_REV").unwrap_or("dev"),
        option_env!("PF_MESA_PIN").unwrap_or("dev"),
    )
}

/// The third-party notices `build.rs` writes beside the crate, deflated: the NRO ships no copy.
pub const NOTICES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/notices.deflate"));

// The saved document and identity files as a release wrote them, read through the crate's store.
#[cfg(test)]
#[path = "services/store/stored_data.rs"]
mod stored_data;

#[cfg(test)]
mod tests {
    use pf_client_core::trust::PresentPriority;
    use pf_console_app::core::settings::default_document;
    use pf_console_app::session::timeline::queued_present_priority;

    #[test]
    fn automatic_smoothness_takes_one_frame() {
        let mut s = default_document();
        s.present_priority = "smooth".into();
        for automatic in [0, 4] {
            s.smooth_buffer = automatic;
            assert_eq!(queued_present_priority(&s), PresentPriority::Smooth { buffer: 1 });
        }
        for buffer in 1..=3 {
            s.smooth_buffer = buffer;
            assert_eq!(queued_present_priority(&s), PresentPriority::Smooth { buffer });
        }
        s.present_priority = "latency".into();
        s.smooth_buffer = 0;
        assert_eq!(queued_present_priority(&s), PresentPriority::Latency);
    }
}
