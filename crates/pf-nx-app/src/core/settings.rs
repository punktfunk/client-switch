//! The consoles' typed view of the shared settings document is `pf_console_app`'s
//! ([`ConsoleSettings`]).

pub use pf_console_app::core::settings::*;

#[cfg(test)]
mod tests {
    use pf_client_core::trust::PresentPriority;
    use pf_console_app::session::timeline::queued_present_priority;

    use super::*;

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
