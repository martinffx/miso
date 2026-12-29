//! What the layout asks of a View; the layout arithmetic is the application's.

/// A View that knows how many rows it wants. The layout asks it, once a frame, before any
/// View draws; a draw writes nothing but its own clamp.
pub trait Measure {
    /// Rows wanted at `width`, 0 when there is nothing to show. The Composer answers in lines of
    /// text, without its border. The Agent Rows fill what the layout can spare, so they take a
    /// budget through their own method instead.
    fn desired_height(&mut self, width: u16) -> u16;
}

/// A blank row, then the text. An error that wraps asks for more rows.
pub const ACTIVITY_HEIGHT: u16 = 2;
