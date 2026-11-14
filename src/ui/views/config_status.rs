//! The Config Panel's Status tab: read-only facts about this run and session.
//!
//! [`ConfigStatusProps`] holds the facts as text, so building it is a few string copies and the
//! rows are rebuilt on every draw without a `Memo`.

use crate::ui::theme::UiTheme;
use ratatui::text::{Line, Span};

/// What is shown on the Status tab does not change while the app runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StatusStartup {
    pub mode: String,
    pub auth_source: String,
    pub workspace_root: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigStatusProps {
    pub version: &'static str,
    /// None until the Agent publishes its config.
    pub config_path: Option<String>,
    pub provider: String,
    pub model: String,
    pub mode: String,
    /// None is shown as "default".
    pub reasoning_effort: Option<&'static str>,
    pub auth_source: String,
    pub workspace_root: String,
    pub session_id: String,
}

impl ConfigStatusProps {
    pub(crate) fn rows(&self) -> [(&'static str, &str); 9] {
        [
            ("Version", self.version),
            ("Config", self.config_path.as_deref().unwrap_or("—")),
            ("Provider", &self.provider),
            ("Model", &self.model),
            ("Mode", &self.mode),
            (
                "Reasoning effort",
                self.reasoning_effort.unwrap_or("default"),
            ),
            ("Startup auth", &self.auth_source),
            ("Workspace", &self.workspace_root),
            ("Session", &self.session_id),
        ]
    }

    pub(crate) fn lines(&self, theme: &UiTheme) -> Vec<Line<'static>> {
        let rows = self.rows();
        let width = rows.iter().map(|(label, _)| label.len()).max().unwrap_or(0);
        rows.iter()
            .map(|(label, value)| {
                Line::from(vec![
                    Span::styled(format!("{label:<width$}  "), theme.secondary),
                    Span::raw((*value).to_string()),
                ])
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props() -> ConfigStatusProps {
        ConfigStatusProps {
            version: "1.2.3",
            config_path: Some("/cfg/miso.toml".into()),
            provider: "openai".into(),
            model: "gpt-5.5".into(),
            mode: "plan".into(),
            reasoning_effort: Some("high"),
            auth_source: "OPENAI_API_KEY (env)".into(),
            workspace_root: "/work".into(),
            session_id: "abc".into(),
        }
    }

    fn text(props: &ConfigStatusProps) -> String {
        props
            .lines(&UiTheme::default())
            .iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn every_fact_is_a_row() {
        let text = text(&props());
        for fact in [
            "1.2.3",
            "/cfg/miso.toml",
            "openai",
            "gpt-5.5",
            "plan",
            "high",
            "OPENAI_API_KEY (env)",
            "/work",
            "abc",
        ] {
            assert!(text.contains(fact), "{fact} missing from\n{text}");
        }
    }

    #[test]
    fn missing_config_path_and_effort_have_placeholders() {
        let mut props = props();
        props.config_path = None;
        props.reasoning_effort = None;
        let text = text(&props);
        assert!(text.contains("Config            —"), "{text}");
        assert!(text.contains("Reasoning effort  default"), "{text}");
    }
}
