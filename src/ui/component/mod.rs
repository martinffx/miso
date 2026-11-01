//! A miso-free component kit: typed views that redraw from props and skip work when props are unchanged.
//!
//! - **Props**: the immutable, typed input of one view. Props are `Clone + Same`, so a change is detected cheaply.
//! - **View**: a type that turns props into pixels. `update` absorbs changed props (derived state, caches);
//!   `render` draws into a `Rect`.
//! - **Component**: a `View` plus the last props it saw. `set_props` calls `update` only when the props changed.
//! - **Memo**: a cached value that recomputes only when its dependencies are not `Same` as last time.
//! - **Selector**: a function from application state to one view's props. It is the only code that knows which
//!   slice of state the view reads. Selectors live with the application, not in this kit.
//!
//! This module imports only `crate::identity`, so it can move into its own crate unchanged.

mod memo;
mod scroll_list;
mod view;
mod watch_port;

pub use memo::Memo;
pub use scroll_list::ScrollList;
pub use view::{Component, View};
pub use watch_port::WatchPort;
