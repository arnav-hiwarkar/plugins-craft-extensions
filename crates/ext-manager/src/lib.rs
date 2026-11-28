//! Plugin manager model shared by the apps and the Craft Launcher.
//!
//! The model owns tabs, search, selection and the consent sheet. It never touches a store itself: `Model::apply`
//! returns `Effect`s, and `Effect::Work` carries a `Job` that any thread can run against a `Backend` and feed back as
//! `Action::Finished`. `Model::apply_sync` does that in one call for hosts without a worker thread.

mod backend;
mod model;
mod words;

#[cfg(any(test, feature = "testing"))]
pub mod fake;
#[cfg(feature = "store")]
mod store;
#[cfg(feature = "ui")]
pub mod ui;

pub use backend::*;
#[cfg(feature = "store")]
pub use craft_ext_store::{App, Incompatible};
pub use model::*;
#[cfg(feature = "store")]
pub use store::StoreBackend;
pub use words::Word;
