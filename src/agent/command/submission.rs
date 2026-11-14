//! Resolves one raw Composer submission into the input the Agent acts on.
//!
//! Text is parsed once here; callers receive a typed outcome and never
//! re-inspect the string or command names.

use crate::agent::protocol::{Builtin, ConfigTab, SubmissionError, UiPicker};
use crate::agent::types::{SkillRequest, UserMessage};
use crate::skills::SkillCatalog;

use crate::command::registry::{
    RecognizedSlash, SkillLookup, SlashCommandId, lookup_skill, recognize,
};

/// What a submission means, decided once at the Agent boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedSubmission {
    /// Ordinary text or an explicit Skill request; `content` is the raw text.
    UserInput(UserMessage),
    Builtin(Builtin),
}

pub fn resolve_submission(
    text: &str,
    skills: &SkillCatalog,
) -> Result<ResolvedSubmission, SubmissionError> {
    if !crate::input_limits::input_fits(text) {
        return Err(SubmissionError::TooLarge);
    }
    if text.trim().is_empty() {
        return Err(SubmissionError::Blank);
    }
    match recognize(text) {
        RecognizedSlash::Empty => Ok(ResolvedSubmission::Builtin(Builtin::OpenPicker(
            UiPicker::Commands,
        ))),
        RecognizedSlash::Command(resolved) if !resolved.args.trim().is_empty() => Err(
            SubmissionError::BuiltinTakesNoArguments(resolved.command.name.into()),
        ),
        RecognizedSlash::Command(resolved) => Ok(ResolvedSubmission::Builtin(builtin_for(
            resolved.command.id,
        ))),
        RecognizedSlash::Text => Ok(ResolvedSubmission::UserInput(UserMessage::new(text))),
        RecognizedSlash::Unknown(invocation) => Ok(ResolvedSubmission::UserInput(
            match lookup_skill(&invocation, skills) {
                SkillLookup::None => UserMessage::new(text),
                SkillLookup::Blocked(name) => {
                    return Err(SubmissionError::SkillBlocked(name.into()));
                }
                SkillLookup::NotUserInvocable(name) => {
                    return Err(SubmissionError::SkillNotUserInvocable(name.into()));
                }
                SkillLookup::Invocable { name, arguments } => UserMessage::with_skill(
                    text,
                    SkillRequest {
                        name: name.into(),
                        arguments: arguments.into(),
                    },
                ),
            },
        )),
    }
}

fn builtin_for(id: SlashCommandId) -> Builtin {
    match id {
        SlashCommandId::Help => Builtin::OpenPicker(UiPicker::Help),
        SlashCommandId::Model => Builtin::OpenPicker(UiPicker::Models),
        SlashCommandId::Provider => Builtin::ChooseProvider,
        SlashCommandId::Theme => Builtin::OpenPicker(UiPicker::Themes),
        SlashCommandId::Mode => Builtin::OpenPicker(UiPicker::Modes),
        SlashCommandId::Agents => Builtin::OpenConfig(ConfigTab::Agents),
        SlashCommandId::Permissions => Builtin::OpenConfig(ConfigTab::Permissions),
        SlashCommandId::Config => Builtin::OpenConfig(ConfigTab::Settings),
        SlashCommandId::Clear => Builtin::NewSession,
        SlashCommandId::Quit => Builtin::Exit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::AgentError;
    use crate::agent::types::SkillRequest;

    fn catalog() -> (tempfile::TempDir, SkillCatalog) {
        let root = tempfile::tempdir().unwrap();
        for (name, extra) in [
            ("review", ""),
            ("help", ""),
            ("exit", ""),
            ("hidden", "user-invocable: false\n"),
            ("broken", "name: mismatch\n"),
        ] {
            let path = root.path().join(".agents/skills").join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: Do work\n{extra}---\nBody"),
            )
            .unwrap();
        }
        let catalog = SkillCatalog::discover(
            None,
            root.path(),
            None,
            &crate::config::ToolLimits::default(),
        );
        (root, catalog)
    }

    fn resolve(text: &str) -> Result<ResolvedSubmission, SubmissionError> {
        let (_root, catalog) = catalog();
        resolve_submission(text, &catalog)
    }

    fn builtin(text: &str) -> Builtin {
        match resolve(text) {
            Ok(ResolvedSubmission::Builtin(command)) => command,
            other => panic!("{text:?} should resolve to a built-in, got {other:?}"),
        }
    }

    #[test]
    fn every_builtin_and_alias_maps_to_its_command() {
        use Builtin::*;
        use UiPicker::*;
        for (text, expected) in [
            ("/help", OpenPicker(Help)),
            ("/model", OpenPicker(Models)),
            ("/provider", ChooseProvider),
            ("/theme", OpenPicker(Themes)),
            ("/mode", OpenPicker(Modes)),
            ("/agents", OpenConfig(ConfigTab::Agents)),
            ("/permissions", OpenConfig(ConfigTab::Permissions)),
            ("/config", OpenConfig(ConfigTab::Settings)),
            ("/clear", NewSession),
            ("/quit", Exit),
            ("/exit", Exit),
        ] {
            assert_eq!(builtin(text), expected, "{text}");
        }
    }

    #[test]
    fn builtins_reject_trailing_arguments() {
        for text in [
            "/help extra words",
            "/clear the cache",
            "/exit code 1",
            "/permissions list",
            "/config now",
        ] {
            assert!(
                matches!(
                    resolve(text),
                    Err(SubmissionError::BuiltinTakesNoArguments(_))
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn bare_slash_opens_the_command_picker() {
        assert_eq!(builtin("/"), Builtin::OpenPicker(UiPicker::Commands));
    }

    #[test]
    fn builtin_wins_over_same_name_skill_and_skill_prefix_selects_the_skill() {
        assert_eq!(builtin("/help"), Builtin::OpenPicker(UiPicker::Help));
        let Ok(ResolvedSubmission::UserInput(message)) = resolve("/skill:help") else {
            panic!("/skill:help should resolve to the skill");
        };
        assert_eq!(message.content, "/skill:help");
        assert_eq!(message.skill_request.unwrap().name, "help");
    }

    #[test]
    fn skill_keeps_original_arguments_and_content() {
        let Ok(ResolvedSubmission::UserInput(message)) = resolve("/review @path plain text") else {
            panic!("/review should resolve to a skill request");
        };
        assert_eq!(message.content, "/review @path plain text");
        assert_eq!(
            message.skill_request,
            Some(SkillRequest {
                name: "review".into(),
                arguments: "@path plain text".into(),
            })
        );
    }

    #[test]
    fn blocked_and_non_invocable_skills_fail() {
        for blocked in ["/broken", "/skill:broken"] {
            assert_eq!(
                resolve(blocked),
                Err(SubmissionError::SkillBlocked("broken".into()))
            );
        }
        for hidden in ["/hidden", "/skill:hidden"] {
            assert_eq!(
                resolve(hidden),
                Err(SubmissionError::SkillNotUserInvocable("hidden".into()))
            );
        }
    }

    #[test]
    fn unknown_commands_paths_and_leading_space_are_ordinary_input() {
        for text in ["/unknown x", "/skill:unknown", "a/b", " /help", "hello"] {
            assert_eq!(
                resolve(text),
                Ok(ResolvedSubmission::UserInput(UserMessage::new(text))),
                "{text:?}"
            );
        }
    }

    #[test]
    fn oversized_input_is_too_large_and_whitespace_is_blank() {
        let too_large = "x".repeat(crate::input_limits::MAX_USER_INPUT_CHARS + 1);
        assert_eq!(resolve(&too_large), Err(SubmissionError::TooLarge));
        assert_eq!(resolve("  \n\t"), Err(SubmissionError::Blank));
        assert_eq!(resolve(""), Err(SubmissionError::Blank));
    }

    #[test]
    fn errors_keep_user_facing_messages_and_convert_to_agent_errors() {
        assert_eq!(
            SubmissionError::TooLarge.to_string(),
            crate::input_limits::INPUT_LIMIT_ERROR
        );
        assert_eq!(
            SubmissionError::SkillBlocked("broken".into()).to_string(),
            "Skill broken has an invalid startup package"
        );
        assert_eq!(
            SubmissionError::SkillNotUserInvocable("hidden".into()).to_string(),
            "Skill hidden does not allow user invocation"
        );
        assert!(matches!(
            AgentError::from(SubmissionError::Blank),
            AgentError::Submission(SubmissionError::Blank)
        ));
    }
}
