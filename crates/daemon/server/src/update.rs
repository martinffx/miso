//! Self-Update: Miso replacing its own binary with a newer release.

mod release;

pub use release::{RELEASES, ReleaseError, Releases};
