//! `miso -p`: one prompt answered without the TUI. Among Miso crates it depends only on
//! `miso-core` and `miso-client`.

mod activity;
mod answer;
mod decisions;
mod inbox;
mod output;
mod ownership;
mod run;
#[cfg(test)]
mod tests;

pub use inbox::{Inbox, Interrupter};
pub use output::Output;
pub use run::{Ended, Reach, run};
