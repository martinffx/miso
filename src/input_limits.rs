//! Limits shared by user-input editors and their submission boundaries.
pub const MAX_USER_INPUT_CHARS: usize = 32_000;
pub const INPUT_LIMIT_ERROR: &str = "Input exceeds the 32,000-character limit.";

pub fn input_fits(text: &str) -> bool {
    text.chars().nth(MAX_USER_INPUT_CHARS).is_none()
}
