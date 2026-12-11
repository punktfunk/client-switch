//! The Switch client's own facts, portable and free of `unsafe`: its version, build id and
//! third-party notices, and the tests that run the shared program's store on this console's
//! stored data. The run loop, the services and the seams are `pf_console_app`'s.
#![forbid(unsafe_code)]

pub mod core;
pub use pf_console_app::logger;
pub mod services;
pub mod session;
pub mod ui;

/// The third-party notices `build.rs` writes beside the crate, deflated: the NRO ships no copy.
pub const NOTICES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/notices.deflate"));
