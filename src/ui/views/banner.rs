//! The startup banner: the Miso logo beside the selection details, the sandbox state or warning
//! and any skipped Skill, Mode prompt or agent definition, as lines for terminal history.

use crate::protocol::{SandboxBackend, SandboxStatus};
use crate::skills::SkillCatalog;
use crate::ui::realm::LoadWarning;
use crate::ui::views::text::SafeText;
use ratatui::text::Line;

/// The Miso logo, drawn by the startup banner and the exit summary.
pub(super) const LOGO: [&str; 6] = [
    "███╗   ███╗██╗███████╗ ██████╗",
    "████╗ ████║██║██╔════╝██╔═══██╗",
    "██╔████╔██║██║███████╗██║   ██║",
    "██║╚██╔╝██║██║╚════██║██║   ██║",
    "██║ ╚═╝ ██║██║███████║╚██████╔╝",
    "╚═╝     ╚═╝╚═╝╚══════╝ ╚═════╝",
];

/// Shown once in the startup banner: approved shell commands are not sandboxed (ADR-0001).
const UNSANDBOXED_WARNING: &str = "Approved commands run unsandboxed with full OS authority.";

/// Said when the Workspace Root is HOME or one of its parents: they are never trusted.
pub(crate) const UNTRUSTABLE_NOTE: &str =
    "Home directory (and its parents) is never trusted: shell calls run read-only.";

/// What the banner tells about the Sandbox.
pub(crate) struct SandboxBanner<'a> {
    pub status: &'a SandboxStatus,
    /// The Workspace Root can never be trusted, and a Sandbox is active, so Shell Calls run
    /// read-only.
    pub untrustable: bool,
}

/// What the banner says about Shell Calls: the Sandbox, or that they are not sandboxed.
fn sandbox_line(sandbox: &SandboxStatus) -> Line<'static> {
    let (backend, mode) = match sandbox {
        SandboxStatus::On(backend) => (backend, "on"),
        SandboxStatus::Prompt(backend) => (backend, "prompt"),
        SandboxStatus::Unavailable(reason) => {
            // The reason comes from the daemon's probe, which prints a command's stderr.
            return Line::from(
                SafeText::from_raw(&format!(
                    "Sandbox unavailable ({reason}): shell commands run unsandboxed with full OS authority."
                ))
                .as_str()
                .to_string(),
            );
        }
        SandboxStatus::Off => return Line::from(UNSANDBOXED_WARNING),
    };
    let backend = match backend {
        SandboxBackend::Seatbelt => "seatbelt",
        SandboxBackend::Bubblewrap => "bubblewrap",
    };
    Line::from(format!("sandbox: {backend} ({mode})"))
}

pub(crate) fn lines(
    provider: &str,
    model: &str,
    cwd: &str,
    theme: &str,
    skills: &SkillCatalog,
    load_warnings: &[LoadWarning],
    sandbox: &SandboxBanner<'_>,
) -> Vec<Line<'static>> {
    let details = [
        format!("version: {}", env!("CARGO_PKG_VERSION")),
        format!("provider: {provider}"),
        format!("model: {model}"),
        format!("cwd: {cwd}"),
        format!("theme: {theme}"),
        String::new(),
    ];

    let mut lines = LOGO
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
    lines.push(sandbox_line(sandbox.status));
    if sandbox.untrustable {
        lines.push(Line::from(UNTRUSTABLE_NOTE));
    }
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
    lines.extend(load_warnings.iter().map(|warning| {
        Line::from(
            SafeText::from_raw(&format!(
                "{} {}: {}",
                warning.kind,
                warning.path.display(),
                warning.message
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
    fn the_logo_is_drawn_beside_the_selection_details() {
        let text = banner_text(&SandboxStatus::Off);

        let version = format!(
            "███╗   ███╗██╗███████╗ ██████╗   │  version: {}",
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(
            text[1..7],
            [
                version.as_str(),
                "████╗ ████║██║██╔════╝██╔═══██╗  │  provider: openai",
                "██╔████╔██║██║███████╗██║   ██║  │  model: gpt",
                "██║╚██╔╝██║██║╚════██║██║   ██║  │  cwd: .",
                "██║ ╚═╝ ██║██║███████║╚██████╔╝  │  theme: default",
                "╚═╝     ╚═╝╚═╝╚══════╝ ╚═════╝   │",
            ]
        );
    }

    #[test]
    fn a_skill_that_failed_to_load_is_named_in_the_banner() {
        let root = tempfile::tempdir().unwrap();
        let skills = crate::ui::store::test_support::skill_catalog(
            root.path(),
            &[("broken", "name: wrong\n")],
        );

        let text: Vec<String> = lines(
            "openai",
            "gpt",
            ".",
            "default",
            &skills,
            &[],
            &SandboxBanner {
                status: &SandboxStatus::Off,
                untrustable: false,
            },
        )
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

    #[test]
    fn skipped_prompt_files_and_agent_definitions_are_named_in_the_banner() {
        let warnings = [
            LoadWarning {
                kind: "Mode prompt",
                path: "prompts/broken.md".into(),
                message: "unreadable".into(),
            },
            LoadWarning {
                kind: "Agent",
                path: "agents/bad.md".into(),
                message: "unknown field `model_name`".into(),
            },
        ];

        let text: Vec<String> = lines(
            "openai",
            "gpt",
            ".",
            "default",
            &SkillCatalog::default(),
            &warnings,
            &SandboxBanner {
                status: &SandboxStatus::Off,
                untrustable: false,
            },
        )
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
                .any(|line| line == "Mode prompt prompts/broken.md: unreadable"),
            "{text:?}"
        );
        assert!(
            text.iter()
                .any(|line| line.starts_with("Agent agents/bad.md: unknown field")),
            "{text:?}"
        );
    }

    fn banner_text(sandbox: &SandboxStatus) -> Vec<String> {
        banner_text_for(sandbox, false)
    }

    fn banner_text_for(sandbox: &SandboxStatus, untrustable: bool) -> Vec<String> {
        lines(
            "openai",
            "gpt",
            ".",
            "default",
            &SkillCatalog::default(),
            &[],
            &SandboxBanner {
                status: sandbox,
                untrustable,
            },
        )
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect()
    }

    #[test]
    fn an_active_sandbox_is_named_with_its_backend_and_mode() {
        let on = banner_text(&SandboxStatus::On(SandboxBackend::Seatbelt));
        assert!(
            on.iter().any(|line| line == "sandbox: seatbelt (on)"),
            "{on:?}"
        );
        let prompt = banner_text(&SandboxStatus::Prompt(SandboxBackend::Bubblewrap));
        assert!(
            prompt
                .iter()
                .any(|line| line == "sandbox: bubblewrap (prompt)"),
            "{prompt:?}"
        );
        // Shell Calls are contained, so the unsandboxed warning would be false.
        assert!(
            !on.iter().any(|line| line.contains("unsandboxed")),
            "{on:?}"
        );
    }

    #[test]
    fn an_unavailable_sandbox_warns_with_the_reason_and_that_commands_run_unsandboxed() {
        let text = banner_text(&SandboxStatus::Unavailable(
            "bwrap was not found on PATH".into(),
        ));
        assert!(
            text.iter().any(|line| line.contains("unavailable")
                && line.contains("bwrap was not found on PATH")
                && line.contains("unsandboxed")),
            "{text:?}"
        );
        assert!(
            !text.iter().any(|line| line.starts_with("sandbox:")),
            "{text:?}"
        );
    }

    #[test]
    fn with_the_sandbox_off_the_unsandboxed_warning_stays() {
        let text = banner_text(&SandboxStatus::Off);
        assert!(
            text.iter()
                .any(|line| line == "Approved commands run unsandboxed with full OS authority."),
            "{text:?}"
        );
    }

    #[test]
    fn an_untrustable_root_is_explained_in_one_line() {
        let sandbox = SandboxStatus::On(SandboxBackend::Seatbelt);
        let text = banner_text_for(&sandbox, true);
        assert_eq!(
            text.iter().filter(|line| *line == UNTRUSTABLE_NOTE).count(),
            1,
            "{text:?}"
        );
        let text = banner_text_for(&sandbox, false);
        assert!(
            !text.iter().any(|line| line == UNTRUSTABLE_NOTE),
            "{text:?}"
        );
    }
}
