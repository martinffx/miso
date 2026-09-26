use super::parser::{ParsedSlash, SlashInvocation, parse};

const BUILTIN_COMMANDS: [SlashCommand; 7] = [
    SlashCommand {
        id: SlashCommandId::Help,
        name: "help",
        aliases: &[],
        description: "Show available commands",
        source: SlashCommandSource::Builtin,
        available_while_streaming: true,
    },
    SlashCommand {
        id: SlashCommandId::Clear,
        name: "clear",
        aliases: &[],
        description: "Start a fresh session",
        source: SlashCommandSource::Builtin,
        available_while_streaming: true,
    },
    SlashCommand {
        id: SlashCommandId::Quit,
        name: "quit",
        aliases: &["exit"],
        description: "Exit Miso",
        source: SlashCommandSource::Builtin,
        available_while_streaming: true,
    },
    SlashCommand {
        id: SlashCommandId::Model,
        name: "model",
        aliases: &[],
        description: "Choose the active model",
        source: SlashCommandSource::Builtin,
        available_while_streaming: true,
    },
    SlashCommand {
        id: SlashCommandId::Theme,
        name: "theme",
        aliases: &[],
        description: "Choose the active theme",
        source: SlashCommandSource::Builtin,
        available_while_streaming: true,
    },
    SlashCommand {
        id: SlashCommandId::Mode,
        name: "mode",
        aliases: &[],
        description: "Choose the active prompt mode",
        source: SlashCommandSource::Builtin,
        available_while_streaming: true,
    },
    SlashCommand {
        id: SlashCommandId::Agents,
        name: "agents",
        aliases: &[],
        description: "Inspect child agents",
        source: SlashCommandSource::Builtin,
        available_while_streaming: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SlashCommandId {
    Agents,
    Help,
    Clear,
    Quit,
    Model,
    Theme,
    Mode,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SlashCommandSource {
    Builtin,
    Skill,
    Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommand {
    pub id: SlashCommandId,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub description: &'static str,
    pub source: SlashCommandSource,
    pub available_while_streaming: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSlash<'a> {
    pub command: &'static SlashCommand,
    pub args: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecognizedSlash<'a> {
    Text(&'a str),
    Empty,
    Command(ResolvedSlash<'a>),
    Unknown(SlashInvocation<'a>),
}

pub fn commands() -> &'static [SlashCommand] {
    &BUILTIN_COMMANDS
}

pub fn lookup(name: &str) -> Option<&'static SlashCommand> {
    commands()
        .iter()
        .find(|command| command.name == name || command.aliases.contains(&name))
}

#[cfg(test)]
pub fn filter(prefix: &str) -> Vec<&'static SlashCommand> {
    let prefix = prefix.trim_start_matches('/');
    if prefix.is_empty() {
        return commands().iter().collect();
    }

    commands()
        .iter()
        .filter(|command| {
            command.name.starts_with(prefix)
                || command
                    .aliases
                    .iter()
                    .any(|alias| alias.starts_with(prefix))
        })
        .collect()
}

pub fn recognize(input: &str) -> RecognizedSlash<'_> {
    match parse(input) {
        ParsedSlash::Text => RecognizedSlash::Text(input),
        ParsedSlash::Empty => RecognizedSlash::Empty,
        ParsedSlash::Invocation(invocation) => match lookup(invocation.name) {
            Some(command) => RecognizedSlash::Command(ResolvedSlash {
                command,
                args: invocation.args,
            }),
            None => RecognizedSlash::Unknown(invocation),
        },
    }
}

pub fn skill_command_name(name: &str) -> String {
    if lookup(name).is_some() {
        format!("skill:{name}")
    } else {
        name.into()
    }
}

pub fn resolve_skill(
    input: &str,
    catalog: &crate::skills::SkillCatalog,
) -> Result<Option<crate::agent::types::SkillRequest>, String> {
    let RecognizedSlash::Unknown(invocation) = recognize(input) else {
        return Ok(None);
    };
    let name = invocation
        .name
        .strip_prefix("skill:")
        .unwrap_or(invocation.name);
    if catalog.is_blocked(name) {
        return Err(format!("Skill {name} has an invalid startup package"));
    }
    let Some(skill) = catalog.get(name) else {
        return Ok(None);
    };
    if !skill.metadata().user_invocable {
        return Err(format!("Skill {name} does not allow user invocation"));
    }
    Ok(Some(crate::agent::types::SkillRequest {
        name: name.into(),
        arguments: invocation.args.into(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_resolution_respects_builtin_aliases_flags_and_qualified_names() {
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
        let catalog = crate::skills::SkillCatalog::discover(
            None,
            root.path(),
            None,
            &crate::config::ToolLimits::default(),
        );
        let request = resolve_skill("/review @path plain text", &catalog)
            .unwrap()
            .unwrap();
        assert_eq!(request.name, "review");
        assert_eq!(request.arguments, "@path plain text");
        for builtin in ["help", "exit"] {
            assert!(
                resolve_skill(&format!("/{builtin}"), &catalog)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                resolve_skill(&format!("/skill:{builtin}"), &catalog)
                    .unwrap()
                    .unwrap()
                    .name,
                builtin
            );
            assert_eq!(skill_command_name(builtin), format!("skill:{builtin}"));
        }
        for denied in ["hidden", "broken", "skill:hidden", "skill:broken"] {
            assert!(resolve_skill(&format!("/{denied}"), &catalog).is_err());
        }
        assert!(resolve_skill("/unknown", &catalog).unwrap().is_none());
        assert!(resolve_skill("/skill:unknown", &catalog).unwrap().is_none());
    }

    #[test]
    fn registry_contains_all_v1_builtins() {
        let names = commands()
            .iter()
            .map(|command| command.name)
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec!["help", "clear", "quit", "model", "theme", "mode", "agents"]
        );
    }

    #[test]
    fn exit_alias_resolves_to_canonical_quit() {
        let command = lookup("exit").expect("/exit should resolve");
        assert_eq!(command.id, SlashCommandId::Quit);
        assert_eq!(command.name, "quit");
    }

    #[test]
    fn unknown_slash_input_is_not_recognized_as_command() {
        assert!(matches!(
            recognize("/unknown"),
            RecognizedSlash::Unknown(SlashInvocation {
                name: "unknown",
                args: ""
            })
        ));
    }

    #[test]
    fn prefix_filtering_uses_registry_names_and_aliases() {
        let names = filter("mo")
            .into_iter()
            .map(|command| command.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["model", "mode"]);

        let alias_names = filter("ex")
            .into_iter()
            .map(|command| command.name)
            .collect::<Vec<_>>();
        assert_eq!(alias_names, vec!["quit"]);
    }
}
