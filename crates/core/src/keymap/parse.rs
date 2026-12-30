//! `Keymap::parse`: the `[keybinds]` table of `miso.toml` into a validated `Keymap`.

use std::collections::HashMap;
use std::fmt;

use toml::{Table, Value};

use super::Chord;
use super::action::KeyAction;
use super::map::{Keymap, MAX_SEQUENCE_CHORDS, Sequence};

/// An invalid `[keybinds]` entry. Names the entry and says what is wrong with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapError {
    entry: String,
    message: String,
}

impl KeymapError {
    fn new(entry: &str, message: impl Into<String>) -> Self {
        Self {
            entry: entry.to_owned(),
            message: message.into(),
        }
    }
}

impl fmt::Display for KeymapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bare = self
            .entry
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if bare {
            write!(f, "keybinds.{}: {}", self.entry, self.message)
        } else {
            write!(f, "keybinds.{:?}: {}", self.entry, self.message)
        }
    }
}

impl std::error::Error for KeymapError {}

/// Why a written key sequence is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SequenceError {
    Key(super::ParseChordError),
    NoLeader,
    Empty,
    TooLong(usize),
    EscInSequence,
}

impl fmt::Display for SequenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SequenceError::Key(error) => error.fmt(f),
            SequenceError::NoLeader => f.write_str(r#"<leader> is used but leader is "none""#),
            SequenceError::EscInSequence => f.write_str("esc cancels a sequence"),
            SequenceError::Empty => f.write_str("empty key sequence"),
            SequenceError::TooLong(count) => write!(
                f,
                "sequence of {count} keys; at most {MAX_SEQUENCE_CHORDS} (the leader and three more)"
            ),
        }
    }
}

/// A space-separated sequence in config spelling; `<leader>` stands for the leader chord and
/// may prefix a chord (`<leader>h`).
pub(super) fn parse_sequence(text: &str, leader: Option<Chord>) -> Result<Sequence, SequenceError> {
    let mut chords = Vec::new();
    for token in text.split_whitespace() {
        let rest = match token.strip_prefix("<leader>") {
            Some(rest) => {
                chords.push(leader.ok_or(SequenceError::NoLeader)?);
                rest
            }
            None => token,
        };
        if !rest.is_empty() {
            chords.push(rest.parse().map_err(SequenceError::Key)?);
        }
    }
    if chords.iter().skip(1).any(|chord| chord.is_esc()) {
        return Err(SequenceError::EscInSequence);
    }
    let count = chords.len();
    Sequence::new(chords).ok_or(if count == 0 {
        SequenceError::Empty
    } else {
        SequenceError::TooLong(count)
    })
}

/// One written sequence, with where it came from: a user entry, or a default (`entry` is `None`).
struct Candidate {
    text: String,
    sequence: Sequence,
    action: KeyAction,
    entry: Option<String>,
}

impl Keymap {
    /// The keymap the `[keybinds]` table describes, or the defaults when there is none. An entry
    /// replaces its action's defaults entirely, and a default that equals, begins or extends a
    /// user sequence is dropped, as is the select or find key's when it is the leader; the first
    /// invalid entry is the error.
    pub fn parse(table: Option<&Table>) -> Result<Keymap, KeymapError> {
        let Some(table) = table else {
            return Ok(Keymap::default());
        };
        let leader = match table.get("leader") {
            Some(value) => parse_leader(value)?,
            None => Keymap::default().leader,
        };
        let mut replaced: HashMap<KeyAction, Vec<Candidate>> = HashMap::new();
        for (entry, value) in flatten(table)? {
            let action = KeyAction::from_id(&entry)
                .ok_or_else(|| KeymapError::new(&entry, "unknown action"))?;
            replaced.insert(action, parse_entry(&entry, action, value, leader)?);
        }

        let mut candidates: Vec<Candidate> = Vec::new();
        for action in KeyAction::all() {
            match replaced.remove(&action) {
                Some(user) => candidates.extend(user),
                None => candidates.extend(action.default_keys().iter().filter_map(|keys| {
                    Some(Candidate {
                        text: (*keys).to_owned(),
                        sequence: parse_sequence(keys, leader).ok()?,
                        action,
                        entry: None,
                    })
                })),
            }
        }
        let user: Vec<Vec<Chord>> = candidates
            .iter()
            .filter(|c| c.entry.is_some())
            .map(|c| c.sequence.chords().to_vec())
            .collect();
        candidates.retain(|c| {
            let d = c.sequence.chords();
            // A leader that loaded before the select or find key took its chord must still load.
            let transcript = matches!(
                c.action,
                KeyAction::TranscriptSelect | KeyAction::TranscriptFind
            );
            let led = transcript && leader.is_some_and(|l| d == [l]);
            c.entry.is_some() || !(led || user.iter().any(|u| u.starts_with(d) || d.starts_with(u)))
        });
        let mut kept: Vec<Candidate> = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            if !kept
                .iter()
                .any(|k| k.sequence == candidate.sequence && k.action == candidate.action)
            {
                kept.push(candidate);
            }
        }
        check_conflicts(&kept)?;
        Ok(Keymap {
            leader,
            bindings: kept.into_iter().map(|c| (c.sequence, c.action)).collect(),
        })
    }
}

/// The action entries of the table, `leader` aside. One level of sub-table is a group:
/// `command.model = ".."` and `[keybinds.command]` name the same action as `"command.model"`.
fn flatten(table: &Table) -> Result<Vec<(String, &Value)>, KeymapError> {
    let mut entries: Vec<(String, &Value)> = Vec::new();
    for (key, value) in table.iter().filter(|(key, _)| *key != "leader") {
        let named: Vec<(String, &Value)> = match value {
            Value::Table(group) => group
                .iter()
                .map(|(name, value)| (format!("{key}.{name}"), value))
                .collect(),
            _ => vec![(key.clone(), value)],
        };
        for (id, value) in named {
            if entries.iter().any(|(seen, _)| *seen == id) {
                return Err(KeymapError::new(&id, format!("{id} set twice")));
            }
            entries.push((id, value));
        }
    }
    Ok(entries)
}

/// `none` or an empty string unbinds everything the value would name.
fn is_unbound(text: &str) -> bool {
    text.is_empty() || text == "none"
}

fn as_text<'a>(entry: &str, value: &'a Value) -> Result<&'a str, KeymapError> {
    value.as_str().map(str::trim).ok_or_else(|| {
        KeymapError::new(
            entry,
            format!("expected a string, found {}", value.type_str()),
        )
    })
}

fn parse_leader(value: &Value) -> Result<Option<Chord>, KeymapError> {
    let text = as_text("leader", value)?;
    if is_unbound(text) {
        return Ok(None);
    }
    text.parse()
        .map(Some)
        .map_err(|e: super::ParseChordError| KeymapError::new("leader", e.to_string()))
}

/// The comma-separated alternatives of one entry.
fn parse_entry(
    entry: &str,
    action: KeyAction,
    value: &Value,
    leader: Option<Chord>,
) -> Result<Vec<Candidate>, KeymapError> {
    let text = as_text(entry, value)?;
    if is_unbound(text) {
        return Ok(Vec::new());
    }
    let single_keys = matches!(
        action,
        KeyAction::Edit(_) | KeyAction::Interrupt | KeyAction::Cancel | KeyAction::Newline
    );
    text.split(',')
        .map(str::trim)
        .map(|alternative| {
            let sequence = parse_sequence(alternative, leader)
                .map_err(|e| KeymapError::new(entry, e.to_string()))?;
            if leader.is_some_and(|l| sequence.chords() == [l]) {
                return Err(KeymapError::new(
                    entry,
                    format!("{alternative:?} is the leader"),
                ));
            }
            if single_keys && sequence.chords().len() != 1 {
                return Err(KeymapError::new(
                    entry,
                    format!("takes single keys, not {alternative:?}"),
                ));
            }
            Ok(Candidate {
                text: alternative.to_owned(),
                sequence,
                action,
                entry: Some(entry.to_owned()),
            })
        })
        .collect()
}

fn prefix_message(short: &Candidate, long: &Candidate) -> String {
    format!(
        "{:?} ({}) is a prefix of {:?} ({})",
        short.text,
        short.action.id(),
        long.text,
        long.action.id()
    )
}

/// No sequence may run two actions or begin another. A clash among defaults can only come from
/// the leader, so it is named after the first user entry involved, else after `leader`.
fn check_conflicts(candidates: &[Candidate]) -> Result<(), KeymapError> {
    for (i, a) in candidates.iter().enumerate() {
        for b in &candidates[i + 1..] {
            let (x, y) = (a.sequence.chords(), b.sequence.chords());
            let message = if x == y {
                format!(
                    "{:?} bound to both {} and {}",
                    a.text,
                    a.action.id(),
                    b.action.id()
                )
            } else if y.starts_with(x) {
                prefix_message(a, b)
            } else if x.starts_with(y) {
                prefix_message(b, a)
            } else {
                continue;
            };
            let entry = a
                .entry
                .as_deref()
                .or(b.entry.as_deref())
                .unwrap_or("leader");
            return Err(KeymapError::new(entry, message));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::registry::SlashCommandId;
    use crate::keymap::{EditCommand, Resolution};

    fn chord(text: &str) -> Chord {
        text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn parse(toml: &str) -> Result<Keymap, KeymapError> {
        let table: Table = toml.parse().expect("test toml");
        Keymap::parse(Some(&table))
    }

    fn keymap(toml: &str) -> Keymap {
        parse(toml).unwrap_or_else(|e| panic!("{e}"))
    }

    fn error(toml: &str) -> String {
        parse(toml).expect_err("invalid keybinds").to_string()
    }

    fn resolve(map: &Keymap, keys: &str) -> Resolution {
        let mut pending = Vec::new();
        let mut last = Resolution::Unbound;
        for key in keys.split(' ') {
            last = map.resolve(&pending, chord(key));
            pending.push(chord(key));
        }
        last
    }

    fn model() -> KeyAction {
        KeyAction::Command(SlashCommandId::Model)
    }

    #[test]
    fn no_table_is_the_default_keymap() {
        assert_eq!(Keymap::parse(None), Ok(Keymap::default()));
        assert_eq!(keymap(""), Keymap::default());
    }

    #[test]
    fn newline_bound_to_ctrl_enter_leaves_send_queued_unbound() {
        let map = keymap(r#""composer.newline" = "ctrl+enter""#);
        assert_eq!(
            resolve(&map, "ctrl+enter"),
            Resolution::Bound(KeyAction::Newline)
        );
        assert_eq!(map.keys_for(KeyAction::SendQueued), None);
    }

    #[test]
    fn an_entry_replaces_the_actions_defaults() {
        let map = keymap(r#""command.model" = "ctrl+o,alt+m""#);
        assert_eq!(resolve(&map, "ctrl+x m"), Resolution::Unbound);
        assert_eq!(resolve(&map, "ctrl+o"), Resolution::Bound(model()));
        assert_eq!(resolve(&map, "alt+m"), Resolution::Bound(model()));
        assert_eq!(
            resolve(&map, "ctrl+x h"),
            resolve(&Keymap::default(), "ctrl+x h")
        );
    }

    #[test]
    fn a_leader_on_the_select_key_drops_that_default() {
        let map = keymap(r#"leader = "ctrl+space""#);
        assert_eq!(resolve(&map, "ctrl+space"), Resolution::Prefix);
        assert_eq!(
            resolve(&map, "ctrl+space h"),
            Resolution::Bound(KeyAction::Command(SlashCommandId::Help))
        );
        assert!(
            map.bindings
                .iter()
                .all(|(_, a)| *a != KeyAction::TranscriptSelect)
        );

        let map = keymap("leader = \"ctrl+space\"\n\"transcript.select\" = \"f2\"");
        assert_eq!(
            resolve(&map, "f2"),
            Resolution::Bound(KeyAction::TranscriptSelect)
        );
    }

    #[test]
    fn a_leader_on_the_find_key_drops_that_default() {
        let map = keymap(r#"leader = "f3""#);
        assert_eq!(resolve(&map, "f3"), Resolution::Prefix);
        assert_eq!(
            resolve(&map, "f3 h"),
            Resolution::Bound(KeyAction::Command(SlashCommandId::Help))
        );

        let map = keymap("leader = \"f3\"\n\"transcript.find\" = \"f2\"");
        assert_eq!(
            resolve(&map, "f2"),
            Resolution::Bound(KeyAction::TranscriptFind)
        );
    }

    #[test]
    fn an_entry_may_be_a_sequence_with_the_leader() {
        let map = keymap(r#""command.theme" = "<leader>t y""#);
        assert_eq!(resolve(&map, "ctrl+x t"), Resolution::Prefix);
        assert_eq!(
            resolve(&map, "ctrl+x t y"),
            Resolution::Bound(KeyAction::Command(SlashCommandId::Theme))
        );
    }

    #[test]
    fn a_users_binding_takes_plans_default_key() {
        let plan = KeyAction::Command(SlashCommandId::Plan);
        assert_eq!(
            resolve(&Keymap::default(), "ctrl+x p"),
            Resolution::Bound(plan)
        );

        let map = keymap(r#""command.theme" = "<leader>p""#);
        assert_eq!(
            resolve(&map, "ctrl+x p"),
            Resolution::Bound(KeyAction::Command(SlashCommandId::Theme))
        );
        assert_eq!(map.keys_for(plan), None);
    }

    #[test]
    fn none_and_empty_unbind() {
        for value in ["none", ""] {
            let map = keymap(&format!(r#""composer.cycle_mode" = "{value}""#));
            assert_eq!(resolve(&map, "shift+tab"), Resolution::Unbound, "{value:?}");
            assert_eq!(map.keys_for(KeyAction::CycleMode), None);
        }
    }

    #[test]
    fn a_custom_leader_moves_every_default_leader_binding() {
        let map = keymap(r#"leader = "ctrl+g""#);
        assert_eq!(resolve(&map, "ctrl+g"), Resolution::Prefix);
        assert_eq!(resolve(&map, "ctrl+x m"), Resolution::Unbound);
        assert_eq!(resolve(&map, "ctrl+g m"), Resolution::Bound(model()));
    }

    #[test]
    fn leader_none_drops_leader_defaults_without_error() {
        for value in ["none", ""] {
            let map = keymap(&format!(r#"leader = "{value}""#));
            assert_eq!(resolve(&map, "ctrl+x"), Resolution::Unbound);
            assert_eq!(map.keys_for(model()), None);
            assert_eq!(
                resolve(&map, "enter"),
                Resolution::Bound(KeyAction::Submit),
                "{value:?}"
            );
        }
    }

    #[test]
    fn a_user_leader_binding_errors_when_there_is_no_leader() {
        assert_eq!(
            error("leader = \"none\"\n\"command.model\" = \"<leader>m\""),
            r#"keybinds."command.model": <leader> is used but leader is "none""#
        );
    }

    #[test]
    fn unknown_action_ids_name_the_entry() {
        assert_eq!(
            error(r#""command.nope" = "ctrl+o""#),
            r#"keybinds."command.nope": unknown action"#
        );
    }

    #[test]
    fn the_removed_checklist_paging_actions_are_unknown() {
        assert_eq!(
            error(r#""checklist.page_up" = "ctrl+o""#),
            r#"keybinds."checklist.page_up": unknown action"#
        );
    }

    #[test]
    fn unknown_keys_name_the_entry() {
        assert_eq!(
            error(r#""command.model" = "ctl+m""#),
            r#"keybinds."command.model": unknown key "ctl+m""#
        );
        assert_eq!(
            error(r#"leader = "ctl+x""#),
            r#"keybinds.leader: unknown key "ctl+x""#
        );
    }

    #[test]
    fn sequences_over_four_keys_are_too_long() {
        assert!(parse(r#""command.model" = "a b c d""#).is_ok());
        assert_eq!(
            error(r#""command.model" = "a b c d e""#),
            r#"keybinds."command.model": sequence of 5 keys; at most 4 (the leader and three more)"#
        );
        assert!(error(r#""command.model" = "<leader>a b c d""#).contains("5 keys"));
    }

    #[test]
    fn empty_alternatives_are_errors() {
        assert_eq!(
            error(r#""command.model" = "a,,b""#),
            r#"keybinds."command.model": empty key sequence"#
        );
    }

    #[test]
    fn one_sequence_cannot_run_two_actions() {
        assert_eq!(
            error("\"command.mode\" = \"ctrl+o\"\n\"command.model\" = \"ctrl+o\""),
            r#"keybinds."command.model": "ctrl+o" bound to both command.model and command.mode"#
        );
    }

    #[test]
    fn repeating_a_sequence_for_one_action_is_harmless() {
        let map = keymap(r#""command.model" = "ctrl+o,ctrl+o""#);
        assert_eq!(resolve(&map, "ctrl+o"), Resolution::Bound(model()));
    }

    #[test]
    fn a_sequence_cannot_be_a_prefix_of_another() {
        assert_eq!(
            error("\"command.theme\" = \"<leader>t y\"\n\"command.model\" = \"<leader>t\""),
            r#"keybinds."command.model": "<leader>t" (command.model) is a prefix of "<leader>t y" (command.theme)"#
        );
    }

    #[test]
    fn a_user_entry_wins_over_clashing_defaults() {
        let map = keymap(r#""command.model" = "ctrl+t""#);
        assert_eq!(resolve(&map, "ctrl+t"), Resolution::Bound(model()));
        assert_eq!(map.keys_for(KeyAction::ChecklistToggle), None);
        // Equal, prefix of, and extension of a default all drop it.
        let map = keymap(r#""command.theme" = "<leader>m y""#);
        assert_eq!(resolve(&map, "ctrl+x m"), Resolution::Prefix);
        assert_eq!(map.keys_for(model()), None);
        let map = keymap(r#""command.theme" = "<leader>m""#);
        assert_eq!(
            resolve(&map, "ctrl+x m"),
            Resolution::Bound(KeyAction::Command(SlashCommandId::Theme))
        );
        assert_eq!(map.keys_for(model()), None);
    }

    #[test]
    fn a_dropped_default_keeps_the_actions_other_defaults() {
        let map = keymap(r#""command.theme" = "alt+n""#);
        assert_eq!(resolve(&map, "enter"), Resolution::Bound(KeyAction::Submit));
        let map = keymap(r#""composer.newline" = "alt+enter""#);
        assert_eq!(
            resolve(&map, "alt+enter"),
            Resolution::Bound(KeyAction::Newline)
        );
        // `composer.interrupt` is `esc`; a user `esc` entry drops nothing else.
        let map = keymap(r#""composer.cancel" = "esc""#);
        assert_eq!(resolve(&map, "esc"), Resolution::Bound(KeyAction::Cancel));
        assert_eq!(map.keys_for(KeyAction::Interrupt), None);
        assert_eq!(
            resolve(&map, "ctrl+x h"),
            resolve(&Keymap::default(), "ctrl+x h")
        );
    }

    #[test]
    fn a_user_prefix_of_another_user_entry_is_an_error() {
        assert_eq!(
            error("\"command.theme\" = \"alt+n y\"\n\"command.model\" = \"alt+n\""),
            r#"keybinds."command.model": "alt+n" (command.model) is a prefix of "alt+n y" (command.theme)"#
        );
    }

    #[test]
    fn the_leader_chord_alone_cannot_be_bound() {
        assert_eq!(
            error(r#""command.model" = "ctrl+x""#),
            r#"keybinds."command.model": "ctrl+x" is the leader"#
        );
        assert_eq!(
            error(r#""command.model" = "ctrl+o,<leader>""#),
            r#"keybinds."command.model": "<leader>" is the leader"#
        );
        assert!(parse("leader = \"none\"\n\"command.model\" = \"ctrl+x\"").is_ok());
    }

    #[test]
    fn shift_on_a_character_is_a_config_error() {
        assert_eq!(
            error(r#""command.model" = "shift+m""#),
            r#"keybinds."command.model": "shift+m": shift cannot modify a character; use the character"#
        );
    }

    #[test]
    fn esc_cancels_a_sequence_so_it_cannot_follow_a_key() {
        for value in ["<leader>esc", "a esc", "a ctrl+esc"] {
            assert_eq!(
                error(&format!(r#""command.model" = "{value}""#)),
                r#"keybinds."command.model": esc cancels a sequence"#,
                "{value}"
            );
        }
        let map = keymap(r#""command.model" = "esc""#);
        assert_eq!(resolve(&map, "esc"), Resolution::Bound(model()));
    }

    #[test]
    fn a_leader_that_collides_with_a_default_names_the_leader() {
        assert_eq!(
            error(r#"leader = "enter""#),
            r#"keybinds.leader: "enter" (composer.submit) is a prefix of "<leader>h" (command.help)"#
        );
    }

    #[test]
    fn unquoted_dotted_ids_are_nested_tables() {
        let want = keymap(r#""command.model" = "ctrl+o""#);
        assert_eq!(keymap("command.model = \"ctrl+o\""), want);
        assert_eq!(keymap("[command]\nmodel = \"ctrl+o\""), want);
        assert_eq!(keymap("[command]\n\"model\" = \"ctrl+o\""), want);
        assert_eq!(resolve(&want, "ctrl+o"), Resolution::Bound(model()));
    }

    #[test]
    fn an_action_set_both_quoted_and_nested_is_an_error() {
        assert_eq!(
            error("\"command.model\" = \"ctrl+o\"\ncommand.model = \"alt+m\""),
            r#"keybinds."command.model": command.model set twice"#
        );
    }

    #[test]
    fn deep_nesting_and_unknown_groups_are_errors() {
        assert_eq!(
            error("command.model.x = \"a\""),
            r#"keybinds."command.model": expected a string, found table"#
        );
        assert_eq!(
            error("nope.model = \"a\""),
            r#"keybinds."nope.model": unknown action"#
        );
    }

    #[test]
    fn composer_newline_takes_single_keys() {
        assert_eq!(
            error(r#""composer.newline" = "<leader>n""#),
            r#"keybinds."composer.newline": takes single keys, not "<leader>n""#
        );
    }

    #[test]
    fn editor_interrupt_and_cancel_take_single_keys() {
        for id in ["editor.tab", "composer.interrupt", "composer.cancel"] {
            assert_eq!(
                error(&format!(r#""{id}" = "<leader>z""#)),
                format!(r#"keybinds."{id}": takes single keys, not "<leader>z""#)
            );
        }
        let map = keymap(r#""editor.cursor.left" = "ctrl+h,alt+h""#);
        assert_eq!(
            resolve(&map, "ctrl+h"),
            Resolution::Bound(KeyAction::Edit(EditCommand::CursorLeft))
        );
    }

    #[test]
    fn values_must_be_strings() {
        assert_eq!(
            error(r#""command.model" = 5"#),
            r#"keybinds."command.model": expected a string, found integer"#
        );
        assert_eq!(
            error(r#""command.model" = ["a"]"#),
            r#"keybinds."command.model": expected a string, found array"#
        );
        assert_eq!(
            error("leader = true"),
            "keybinds.leader: expected a string, found boolean"
        );
    }

    #[test]
    fn the_first_failing_entry_is_reported() {
        // toml tables iterate in key (alphabetical) order, so the first failure is the alphabetically first.
        assert_eq!(
            error("\"command.nope\" = \"a\"\n\"command.model\" = \"ctl+m\""),
            r#"keybinds."command.model": unknown key "ctl+m""#
        );
        let err = parse("leader = \"ctl\"\n\"command.nope\" = \"a\"").unwrap_err();
        assert_eq!(err.to_string(), r#"keybinds.leader: unknown key "ctl""#);
    }
}
