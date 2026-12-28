//! Limits shared by user-input editors and their submission boundaries.
pub const MAX_USER_INPUT_CHARS: usize = 32_000;
pub const INPUT_LIMIT_ERROR: &str = "Input exceeds the 32,000-character limit.";

pub fn input_fits(text: &str) -> bool {
    text.chars().nth(MAX_USER_INPUT_CHARS).is_none()
}

/// The byte limit on Piped Text, which is counted in bytes rather than characters.
pub const MAX_PIPED_TEXT_BYTES: usize = 262_144;
pub const PIPED_TEXT_LIMIT_ERROR: &str = "Piped input exceeds the 256 KiB limit.";

pub fn piped_text_fits(text: &str) -> bool {
    text.len() <= MAX_PIPED_TEXT_BYTES
}
