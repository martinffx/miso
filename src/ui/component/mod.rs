//! A miso-free component kit: the pieces a component keeps between frames.
//!
//! - **Memo**: a cached value that recomputes only when its dependencies are not `Same` as last time.
//! - **ScrollList**: a scrollable list with a selection.
//!
//! This module imports only `crate::identity`, so it can move into its own crate unchanged.

mod memo;
mod scroll_list;

pub use memo::Memo;
pub use scroll_list::ScrollList;
