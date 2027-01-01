//! The Transcript's pure views: a Session's text, laid out so that drawn cells map back to it.

mod answer;
pub mod cache;
pub mod follow_control;
pub mod gather;
pub mod position;
pub mod results;
pub mod search;
pub mod select_mode;
pub mod selection;
pub(crate) mod text;

#[cfg(test)]
mod tests;
