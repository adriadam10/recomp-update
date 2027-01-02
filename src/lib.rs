//! The self-update of a native port of a console game: it asks GitHub for the latest release of one repository and, if the
//! player accepts, downloads its package, checks it and puts it in the place of the one there. It can be undone.
//!
//! A program in Rust uses [`Update`], which works in threads of its own; any other runs the `recomp-update` program and reads
//! its lines (`src/main.rs`).

pub mod net;
mod package;
mod parts;
mod place;
mod release;
mod update;

pub use package::fetch;
pub use parts::list;
pub use place::Installed;
pub use release::{Listed, Release, Source, newer};
pub use update::{State, Update};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;
