//! The startup banner: the Miso logo beside the selection details, the unsandboxed warning
//! and any Skill diagnostics, as lines for terminal history.

use crate::skills::SkillCatalog;
use crate::ui::views::text::SafeText;
use ratatui::text::Line;

/// Shown once in the startup banner: approved shell commands are not sandboxed (ADR-0001).
const UNSANDBOXED_WARNING: &str = "Approved commands run unsandboxed with full OS authority.";

pub(crate) fn lines(
    provider: &str,
    model: &str,
    cwd: &str,
    theme: &str,
    skills: &SkillCatalog,
) -> Vec<Line<'static>> {
    const BANNER_ART: [&str; 6] = [
        "███╗   ███╗██╗███████╗ ██████╗",
        "████╗ ████║██║██╔════╝██╔═══██╗",
        "██╔████╔██║██║███████╗██║   ██║",
        "██║╚██╔╝██║██║╚════██║██║   ██║",
        "██║ ╚═╝ ██║██║███████║╚██████╔╝",
        "╚═╝     ╚═╝╚═╝╚══════╝ ╚═════╝",
    ];
    let details = [
        format!("version: {}", env!("CARGO_PKG_VERSION")),
        format!("provider: {provider}"),
        format!("model: {model}"),
        format!("cwd: {cwd}"),
        format!("theme: {theme}"),
        String::new(),
    ];

    let mut lines = BANNER_ART
        .into_iter()
        .zip(details)
        .map(|(art, detail)| {
            let text = if detail.is_empty() {
                format!("{art:<31}  │")
            } else {
                format!("{art:<31}  │  {detail}")
            };
            Line::from(text)
        })
        .collect::<Vec<_>>();
    lines.push(Line::from(UNSANDBOXED_WARNING));
    lines.extend(skills.diagnostics().iter().map(|diagnostic| {
        Line::from(
            SafeText::from_raw(&format!(
                "Skill {}: {}",
                diagnostic.path.display(),
                diagnostic.message
            ))
            .as_str()
            .to_string(),
        )
    }));
    lines.insert(0, Line::default());
    lines.push(Line::default());
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_that_failed_to_load_is_named_in_the_banner() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join(".agents/skills/broken");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            "---\nname: wrong\ndescription: Review code\n---\nBody",
        )
        .unwrap();
        let skills = SkillCatalog::discover(
            None,
            root.path(),
            None,
            &crate::config::ToolLimits::default(),
        );

        let text: Vec<String> = lines("openai", "gpt", ".", "default", &skills)
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect();

        assert!(
            text.iter()
                .any(|line| line.contains("Skill") && line.contains("broken")),
            "{text:?}"
        );
    }
}
