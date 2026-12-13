//! Configurable key bindings: the keys a user can name and the actions they run.
//!
//! A leaf module: it uses `tuirealm::event` key types as plain data and imports nothing from
//! the UI.

mod action;
mod chord;
mod map;
mod parse;

pub use action::{EditCommand, KeyAction, PickerKind};
pub use chord::{Chord, ParseChordError};
pub use map::{Entry, Keymap, Resolution, Sequence};
pub use parse::KeymapError;
