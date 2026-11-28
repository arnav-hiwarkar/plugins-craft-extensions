//! The suite store on disk: where it lives, the installed plugins with per-app consents, the
//! revocations they are checked against, and the user presets every app shares. No network, no
//! wasm runtime, so the launcher can use it.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod compat;
pub mod location;
pub mod package;
pub mod presets;
mod registry;

pub use compat::{App, Incompatible};
pub use registry::{
    APPS_DIR, Approved, ApprovedBundle, Bundle, BundleError, CATALOGUE_DIR, Consent, DOWNLOADS_DIR, GENERATION_FILE, Lease, Origin, PLUGINS_DIR,
    Refusal, Registry, Roots, STORE_FILE, Source, install_root,
};
