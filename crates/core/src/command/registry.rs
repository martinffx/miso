use super::parser::{ParsedSlash, SlashInvocation, parse};
use crate::protocol::Builtin;

const BUILTIN_COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        id: SlashCommandId::Help,
        name: "help",
        aliases: &[],
        description: "Show available commands",
    },
    SlashCommand {
        id: SlashCommandId::Clear,
        name: "clear",
        aliases: &[],
        description: "Start a fresh session",
    },
    SlashCommand {
        id: SlashCommandId::Quit,
        name: "quit",
        aliases: &[],
        description: "Exit Miso",
    },
    SlashCommand {
        id: SlashCommandId::Model,
        name: "model",
        aliases: &[],
        description: "Choose the active model",
    },
    SlashCommand {
        id: SlashCommandId::Theme,
        name: "theme",
        aliases: &[],
        description: "Choose the active theme",
    },
    SlashCommand {
        id: SlashCommandId::Mode,
        name: "mode",
        aliases: &[],
        description: "Choose the active prompt mode",
    },
    SlashCommand {
        id: SlashCommandId::Plan,
        name: "plan",
        aliases: &[],
        description: "Start planning: /plan <task>",
    },
    SlashCommand {
        id: SlashCommandId::Agents,
        name: "agents",
        aliases: &[],
        description: "Inspect child agents",
    },
    SlashCommand {
        id: SlashCommandId::Usage,
        name: "usage",
        aliases: &[],
        description: "Show session token counts and costs",
    },
    SlashCommand {
        id: SlashCommandId::Context,
        name: "context",
        aliases: &[],
        description: "Inspect context fill by agent",
    },
    SlashCommand {
        id: SlashCommandId::Permissions,
        name: "permissions",
        aliases: &[],
        description: "View and edit permission rules",
    },
    SlashCommand {
        id: SlashCommandId::Auto,
        name: "auto",
        aliases: &[],
        description: "Toggle auto approval",
    },
    SlashCommand {
        id: SlashCommandId::Yolo,
        name: "yolo",
        aliases: &[],
        description: "Toggle Yolo: skip shell/MCP prompts",
    },
    SlashCommand {
        id: SlashCommandId::Config,
        name: "config",
        aliases: &[],
        description: "Open the config panel",
    },
    SlashCommand {
        id: SlashCommandId::Mcp,
        name: "mcp",
        aliases: &[],
        description: "Show MCP servers",
    },
    SlashCommand {
        id: SlashCommandId::Trust,
        name: "trust",
        aliases: &[],
        description: "Trust or distrust this folder",
    },
    SlashCommand {
        id: SlashCommandId::Reload,
        name: "reload",
        aliases: &[],
        description: "Reload config and workspace inputs",
    },
    SlashCommand {
        id: SlashCommandId::Update,
        name: "update",
        aliases: &[],
        description: "Check for a new release",
    },
    SlashCommand {
        id: SlashCommandId::Restart,
        name: "restart",
        aliases: &[],
        description: "Restart on this build",
    },
    SlashCommand {
        id: SlashCommandId::Exit,
        name: "exit",
        aliases: &[],
        description: "Exit Miso and stop the daemon",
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
    /// Switches to Plan Mode for this Session; with a task, sends it in that Mode.
    Plan,
    Usage,
    Context,
    Permissions,
    Auto,
    Yolo,
    Config,
    /// Opens the Config Prompt on its MCP tab, from the Client alone.
    Mcp,
    /// Opens the Trust Prompt for the Workspace Root.
    Trust,
    /// Re-reads `miso.toml` and the config-driven inputs for the live Clients and roots.
    Reload,
    /// Has the Daemon check for a newer release now.
    Update,
    /// Daemon build only: the Client stops the Daemon and starts one from its own binary.
    Restart,
    /// Daemon build only: the Client quits and stops the Daemon.
    Exit,
}

impl SlashCommandId {
    /// What the command asks of the Agent; `ClientOnly` when the Client carries it out itself.
    pub fn builtin(self) -> Builtin {
        match self {
            SlashCommandId::Help
            | SlashCommandId::Theme
            | SlashCommandId::Mode
            | SlashCommandId::Plan
            | SlashCommandId::Agents
            | SlashCommandId::Usage
            | SlashCommandId::Context
            | SlashCommandId::Permissions
            | SlashCommandId::Auto
            | SlashCommandId::Yolo
            | SlashCommandId::Mcp
            | SlashCommandId::Trust
            | SlashCommandId::Reload
            | SlashCommandId::Update => Builtin::ClientOnly,
            SlashCommandId::Restart | SlashCommandId::Exit => Builtin::ClientOnly,
            SlashCommandId::Model => Builtin::ChooseModel,
            SlashCommandId::Config => Builtin::OpenConfig,
            SlashCommandId::Clear => Builtin::NewSession,
            SlashCommandId::Quit => Builtin::Exit,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommand {
    pub id: SlashCommandId,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub description: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSlash<'a> {
    pub command: &'static SlashCommand,
    pub args: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecognizedSlash<'a> {
    Text,
    Empty,
    Command(ResolvedSlash<'a>),
    Unknown(SlashInvocation<'a>),
}

pub fn commands() -> &'static [SlashCommand] {
    BUILTIN_COMMANDS
}

pub fn lookup(name: &str) -> Option<&'static SlashCommand> {
    commands()
        .iter()
        .find(|command| command.name == name || command.aliases.contains(&name))
}

pub fn recognize(input: &str) -> RecognizedSlash<'_> {
    match parse(input) {
        ParsedSlash::Text => RecognizedSlash::Text,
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

/// Whether `input` is exactly the `/quit` built-in (also `/exit` without a Daemon).
pub fn is_quit(input: &str) -> bool {
    matches!(
        recognize(input),
        RecognizedSlash::Command(resolved)
            if resolved.command.id == SlashCommandId::Quit && resolved.args.trim().is_empty()
    )
}

pub fn skill_command_name(name: &str) -> String {
    if lookup(name).is_some() {
        format!("skill:{name}")
    } else {
        name.into()
    }
}

/// How an unrecognised slash invocation relates to the Skill Catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillLookup<'a> {
    /// Not a Skill: plain text, a built-in, or no Skill by that name.
    None,
    Blocked(&'a str),
    NotUserInvocable(&'a str),
    Invocable {
        name: &'a str,
        arguments: &'a str,
    },
}

/// The Skill an invocation explicitly names. `/skill:name` forces the Skill over a
/// same-name built-in, which `recognize` already treats as `Unknown`.
pub fn lookup_skill<'a>(
    invocation: &SlashInvocation<'a>,
    catalog: &crate::skills::SkillCatalog,
) -> SkillLookup<'a> {
    let name = invocation
        .name
        .strip_prefix("skill:")
        .unwrap_or(invocation.name);
    if catalog.is_blocked(name) {
        return SkillLookup::Blocked(name);
    }
    match catalog.get(name) {
        None => SkillLookup::None,
        Some(skill) if !skill.metadata().user_invocable => SkillLookup::NotUserInvocable(name),
        Some(_) => SkillLookup::Invocable {
            name,
            arguments: invocation.args,
        },
    }
}

/// The Skill that `input` would invoke, for UI hints. Built-ins and plain text never do.
pub fn skill_named_by<'a>(
    input: &'a str,
    catalog: &crate::skills::SkillCatalog,
) -> SkillLookup<'a> {
    match recognize(input) {
        RecognizedSlash::Unknown(invocation) => lookup_skill(&invocation, catalog),
        _ => SkillLookup::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colliding_skill_names_are_qualified() {
        for builtin in ["help", "exit"] {
            assert_eq!(skill_command_name(builtin), format!("skill:{builtin}"));
        }
        assert_eq!(skill_command_name("review"), "review");
    }

    #[test]
    fn registry_contains_all_v1_builtins() {
        let names = commands()
            .iter()
            .map(|command| command.name)
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec![
                "help",
                "clear",
                "quit",
                "model",
                "theme",
                "mode",
                "plan",
                "agents",
                "usage",
                "context",
                "permissions",
                "auto",
                "yolo",
                "config",
                "mcp",
                "trust",
                "reload",
                "update",
                "restart",
                "exit",
            ]
        );
        assert_eq!(commands().len(), 20);
    }

    #[test]
    fn exit_is_its_own_command_and_not_quit() {
        let command = lookup("exit").expect("/exit should resolve");
        assert_eq!(command.id, SlashCommandId::Exit);
        assert!(!is_quit("/exit"));
        assert!(is_quit("/quit"));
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
}
