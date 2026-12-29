//! `miso -p`: one prompt answered without the TUI. Among Miso crates it depends only on
//! `miso-core` and `miso-client`.

mod activity;
mod answer;
mod ownership;
mod run;
#[cfg(test)]
mod tests;

pub use run::{Ended, Output, run};
