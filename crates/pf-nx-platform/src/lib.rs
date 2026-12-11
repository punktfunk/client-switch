//! The console's side of the Switch client's seams.
//!
//! The pure half (the pad map, the title's facts and the gyro rule) builds and tests anywhere;
//! everything that calls libnx, NVK or libavcodec is `cfg(target_os = "horizon")`, but for the
//! video lane, which a Linux dev box runs on libavcodec's software decoders through the same
//! shim. The binary calls [`platform`] once and hands the result to `pf_console_app::run`.

pub mod gyro;
pub mod pad_map;
pub mod title;

#[cfg(target_os = "horizon")]
mod console;
#[cfg(any(target_os = "horizon", target_os = "linux"))]
pub mod video;

#[cfg(target_os = "horizon")]
pub use console::{platform, DisplayKind};
