//! Configurable key bindings: the keys a user can name and the actions they run.
//!
//! A leaf module: it uses `tuirealm::event` key types as plain data and imports nothing from
//! the UI.

mod chord;

pub use chord::{Chord, ParseChordError};
