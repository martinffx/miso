//! The Transcript's pure views: a Session's text, laid out so that drawn cells map back to it.

pub(crate) mod cache;
pub(crate) mod follow_control;
pub(crate) mod position;
mod text;

#[cfg(test)]
mod tests;
