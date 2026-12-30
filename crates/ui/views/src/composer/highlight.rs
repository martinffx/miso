//! Which parts of a prompt draft are recognised: what the Composer draws in the accent colour.

use miso_core::command::registry::{RecognizedSlash, SkillLookup, recognize, skill_named_by};
use miso_core::file_path::{at_tokens, normalize_path};
use miso_core::skills::SkillCatalog;
use std::ops::Range;

/// The byte ranges of `text` to highlight: a leading built-in or invocable Skill, and every
/// Agent Reference and File Reference. No range spans a line.
pub(super) fn ranges(text: &str, skills: &SkillCatalog) -> Vec<Range<usize>> {
    let references = at_tokens(text)
        // An agent's name is always a valid path too, so this covers Agent References.
        .filter(|token| normalize_path(token.path).is_ok())
        .map(|token| token.range);
    command(text, skills)
        .into_iter()
        .chain(references)
        .collect()
}

/// The `/name` that starts `text`, `skill:` included, when it names a command that runs.
fn command(text: &str, skills: &SkillCatalog) -> Option<Range<usize>> {
    let recognised = matches!(recognize(text), RecognizedSlash::Command(_))
        || matches!(skill_named_by(text, skills), SkillLookup::Invocable { .. });
    recognised.then(|| 0..text.find(char::is_whitespace).unwrap_or(text.len()))
}
