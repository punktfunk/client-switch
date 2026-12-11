pub mod art;
pub use pf_console_app::services::atomic;
pub use pf_console_app::services::budget;
pub use pf_console_app::services::discovery;
pub use pf_console_app::services::join;
pub mod library;
pub mod logs;
pub use pf_console_app::services::paths;
pub mod pinned_tls;
pub mod power;
pub mod screens;
pub use pf_console_app::services::store;
// The saved document and identity files as a release wrote them, read through the crate's store.
#[cfg(test)]
#[path = "store/stored_data.rs"]
mod stored_data;
pub use pf_console_app::services::wol;
