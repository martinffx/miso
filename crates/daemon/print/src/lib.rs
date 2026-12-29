//! `miso -p`: one prompt answered without the TUI. Among Miso crates it depends only on
//! `miso-core` and `miso-client`.

mod activity;
mod answer;

pub use activity::{Printed, activity};
pub use answer::answer;
