//! `Keymap`: the leader and every key sequence bound to an `KeyAction`.

use std::fmt;

use super::Chord;
use super::action::KeyAction;
use super::parse::parse_sequence;

/// The most chords a sequence may hold: the leader and three more.
pub const MAX_SEQUENCE_CHORDS: usize = 4;

/// One to four chords pressed in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sequence(Vec<Chord>);

impl Sequence {
    /// `None` when `chords` is empty or longer than [`MAX_SEQUENCE_CHORDS`].
    pub fn new(chords: Vec<Chord>) -> Option<Self> {
        (1..=MAX_SEQUENCE_CHORDS)
            .contains(&chords.len())
            .then_some(Self(chords))
    }

    pub fn chords(&self) -> &[Chord] {
        &self.0
    }
}

impl fmt::Display for Sequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, chord) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{chord}")?;
        }
        Ok(())
    }
}

/// What a key press does after the keys already pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// The sequence is complete: run the action.
    Bound(KeyAction),
    /// The keys so far begin a longer sequence: wait for the next key.
    Prefix,
    /// No sequence starts with these keys.
    Unbound,
}

/// What a next key leads to, for which-key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// The key completes a sequence; carries the action's description.
    KeyAction(&'static str),
    /// The key begins longer sequences; carries the label with its leading `+`.
    Group(String),
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Entry::KeyAction(description) => f.write_str(description),
            Entry::Group(label) => f.write_str(label),
        }
    }
}

/// The leader and the bindings, in the order that decides hints and which-key.
#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    pub(super) leader: Option<Chord>,
    pub(super) bindings: Vec<(Sequence, KeyAction)>,
}

impl Keymap {
    /// What `chord` does after the `pending` chords. A modified navigation key with no binding
    /// of its own resolves as its bare key.
    pub fn resolve(&self, pending: &[Chord], chord: Chord) -> Resolution {
        let exact = self.resolve_exact(pending, chord);
        match (exact, chord.fallback()) {
            (Resolution::Unbound, Some(bare)) => match self.resolve_exact(pending, bare) {
                bound @ Resolution::Bound(_) => bound,
                _ => exact,
            },
            _ => exact,
        }
    }

    /// What `chord` does after `pending`, with no modifier fallback.
    pub fn resolve_exact(&self, pending: &[Chord], chord: Chord) -> Resolution {
        let mut prefix = false;
        for (sequence, action) in &self.bindings {
            let chords = sequence.chords();
            if chords.len() > pending.len()
                && chords[..pending.len()] == *pending
                && chords[pending.len()] == chord
            {
                if chords.len() == pending.len() + 1 {
                    return Resolution::Bound(*action);
                }
                prefix = true;
            }
        }
        if prefix {
            Resolution::Prefix
        } else {
            Resolution::Unbound
        }
    }

    /// The next keys after `pending`, each with what it leads to, in binding order.
    pub fn continuations(&self, pending: &[Chord]) -> Vec<(Chord, Entry)> {
        let mut next: Vec<(Chord, Vec<(bool, KeyAction)>)> = Vec::new();
        for (sequence, action) in &self.bindings {
            let chords = sequence.chords();
            if chords.len() <= pending.len() || chords[..pending.len()] != *pending {
                continue;
            }
            let key = chords[pending.len()];
            let leaf = chords.len() == pending.len() + 1;
            match next.iter_mut().find(|(chord, _)| *chord == key) {
                Some((_, under)) => under.push((leaf, *action)),
                None => next.push((key, vec![(leaf, *action)])),
            }
        }
        next.into_iter()
            .map(|(key, under)| (key, entry(&under)))
            .collect()
    }

    /// The first key sequence bound to `action`, for hints.
    pub fn keys_for(&self, action: KeyAction) -> Option<&Sequence> {
        self.bindings
            .iter()
            .find(|(_, bound)| *bound == action)
            .map(|(sequence, _)| sequence)
    }
}

/// A key that completes a sequence shows the action; otherwise it is a group, named by the
/// namespace its action IDs share, else by how many bindings it holds.
fn entry(under: &[(bool, KeyAction)]) -> Entry {
    if let Some((_, action)) = under.iter().find(|(leaf, _)| *leaf) {
        return Entry::KeyAction(action.description());
    }
    let ids: Vec<String> = under.iter().map(|(_, action)| action.id()).collect();
    let namespace = |id: &str| {
        id.rsplit_once('.')
            .map(|(namespace, _)| namespace.to_owned())
    };
    match ids.first().and_then(|id| namespace(id)) {
        Some(shared) if ids.iter().all(|id| namespace(id).as_ref() == Some(&shared)) => {
            Entry::Group(format!("+{shared}"))
        }
        _ => Entry::Group(format!("+{}", under.len())),
    }
}

impl Default for Keymap {
    fn default() -> Self {
        let leader = "ctrl+x".parse().ok();
        Self {
            leader,
            bindings: default_bindings(leader),
        }
    }
}

/// Every action's default sequences in table order, with `<leader>` expanded. Sequences that
/// need a leader are dropped when there is none.
pub(super) fn default_bindings(leader: Option<Chord>) -> Vec<(Sequence, KeyAction)> {
    KeyAction::all()
        .flat_map(|action| {
            action
                .default_keys()
                .iter()
                .filter_map(move |keys| Some((parse_sequence(keys, leader).ok()?, action)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::registry::{SlashCommandId, commands};
    use crate::keymap::action::{EditCommand, PickerKind};

    fn chord(text: &str) -> Chord {
        text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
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

    /// The keymap `Keymap::parse` builds from `[keybinds]` entries of action ID and keys.
    fn keymap(entries: &[(&str, &str)]) -> Keymap {
        let table: toml::Table = entries
            .iter()
            .map(|(id, keys)| ((*id).to_owned(), toml::Value::String((*keys).to_owned())))
            .collect();
        Keymap::parse(Some(&table)).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn transcript_select_is_ctrl_space_and_can_be_rebound() {
        use tuirealm::event::{Key, KeyEvent, KeyModifiers};
        // What the terminal sends for Ctrl+Space: a NUL byte is read as this too.
        let ctrl_space = Chord::from(&KeyEvent::new(Key::Char(' '), KeyModifiers::CONTROL));
        let action = KeyAction::from_id("transcript.select").expect("the action");

        assert_eq!(
            Keymap::default().resolve(&[], ctrl_space),
            Resolution::Bound(action)
        );
        let rebound = keymap(&[("transcript.select", "f2")]);
        assert_eq!(resolve(&rebound, "f2"), Resolution::Bound(action));
        assert_eq!(rebound.resolve(&[], ctrl_space), Resolution::Unbound);
    }

    #[test]
    fn sequences_hold_one_to_four_chords() {
        assert!(Sequence::new(vec![]).is_none());
        assert!(Sequence::new(vec![chord("a"); 4]).is_some());
        assert!(Sequence::new(vec![chord("a"); 5]).is_none());
    }

    #[test]
    fn defaults_resolve_single_chords() {
        let map = Keymap::default();
        let cases = [
            ("enter", KeyAction::Submit),
            ("esc", KeyAction::Interrupt),
            ("ctrl+c", KeyAction::Cancel),
            ("shift+tab", KeyAction::CycleMode),
            ("ctrl+a", KeyAction::Edit(EditCommand::LineStart)),
            ("/", KeyAction::OpenPicker(PickerKind::Commands)),
            ("ctrl+o", KeyAction::VerboseToggle),
        ];
        for (keys, action) in cases {
            assert_eq!(resolve(&map, keys), Resolution::Bound(action), "{keys}");
        }
    }

    #[test]
    fn modified_navigation_keys_fall_back_to_the_bare_key() {
        let map = Keymap::default();
        assert_eq!(
            resolve(&map, "ctrl+left"),
            Resolution::Bound(KeyAction::Edit(EditCommand::CursorLeft))
        );
        assert_eq!(
            resolve(&map, "ctrl+enter"),
            Resolution::Bound(KeyAction::Newline)
        );
        assert_eq!(resolve(&map, "ctrl+shift+enter"), Resolution::Unbound);
    }

    #[test]
    fn extra_modifiers_on_shift_tab_and_alt_backspace_keep_the_default() {
        let map = Keymap::default();
        for keys in ["ctrl+shift+tab", "alt+shift+tab"] {
            assert_eq!(
                resolve(&map, keys),
                Resolution::Bound(KeyAction::CycleMode),
                "{keys}"
            );
        }
        for keys in ["alt+shift+backspace", "ctrl+alt+backspace"] {
            assert_eq!(
                resolve(&map, keys),
                Resolution::Bound(KeyAction::Edit(EditCommand::DeleteWordBack)),
                "{keys}"
            );
        }
        assert_eq!(resolve(&map, "ctrl+backspace"), Resolution::Unbound);
    }

    #[test]
    fn a_fallback_that_is_only_a_prefix_does_not_hide_the_unbound_chord() {
        let map = keymap(&[("composer.cycle_mode", "tab t")]);
        assert_eq!(resolve(&map, "tab"), Resolution::Prefix);
        assert_eq!(resolve(&map, "ctrl+tab"), Resolution::Unbound);
    }

    #[test]
    fn resolve_exact_has_no_modifier_fallback() {
        let map = Keymap::default();
        assert_eq!(
            map.resolve_exact(&[], chord("ctrl+up")),
            Resolution::Unbound
        );
        assert_eq!(
            map.resolve(&[], chord("ctrl+up")),
            Resolution::Bound(KeyAction::Edit(EditCommand::CursorUp))
        );
    }

    #[test]
    fn leader_sequences_resolve_through_a_prefix() {
        let map = Keymap::default();
        assert_eq!(resolve(&map, "ctrl+x"), Resolution::Prefix);
        assert_eq!(
            resolve(&map, "ctrl+x m"),
            Resolution::Bound(KeyAction::Command(SlashCommandId::Model))
        );
        assert_eq!(resolve(&map, "ctrl+x z"), Resolution::Unbound);
    }

    #[test]
    fn every_default_binding_is_built_and_every_command_is_bound() {
        let map = Keymap::default();
        let leader = "ctrl+x ";
        for action in KeyAction::all() {
            assert!(
                map.keys_for(action).is_some(),
                "{} has no keys",
                action.id()
            );
            for keys in action.default_keys() {
                let keys = keys.replace("<leader>", leader);
                assert_eq!(resolve(&map, &keys), Resolution::Bound(action), "{keys}");
            }
        }
        for command in commands() {
            assert!(map.keys_for(KeyAction::Command(command.id)).is_some());
        }
    }

    #[test]
    fn keys_for_names_the_first_binding() {
        let map = Keymap::default();
        assert_eq!(
            map.keys_for(KeyAction::CycleMode).map(ToString::to_string),
            Some("shift+tab".into())
        );
        assert_eq!(
            map.keys_for(KeyAction::Command(SlashCommandId::Help))
                .map(ToString::to_string),
            Some("ctrl+x h".into())
        );
        assert_eq!(
            map.keys_for(KeyAction::Newline).map(ToString::to_string),
            Some("shift+enter".into())
        );
        assert_eq!(
            keymap(&[("composer.submit", "none")]).keys_for(KeyAction::Submit),
            None
        );
    }

    #[test]
    fn the_leader_page_lists_every_command_with_its_description() {
        let page = Keymap::default().continuations(&[chord("ctrl+x")]);
        assert_eq!(page.len(), commands().len());
        let (key, entry) = page
            .iter()
            .find(|(key, _)| *key == chord("m"))
            .expect("m is bound");
        assert_eq!(*key, chord("m"));
        assert_eq!(
            *entry,
            Entry::KeyAction(KeyAction::Command(SlashCommandId::Model).description())
        );
        assert_eq!(entry.to_string(), "Choose the active model");
    }

    #[test]
    fn the_root_page_shows_the_leader_as_a_group() {
        let page = Keymap::default().continuations(&[]);
        assert!(page.iter().any(
            |(key, entry)| *key == chord("ctrl+x") && *entry == Entry::Group("+command".into())
        ));
        assert!(
            page.iter().any(|(key, entry)| *key == chord("enter")
                && *entry == Entry::KeyAction("Send the draft"))
        );
    }

    #[test]
    fn a_group_is_labelled_by_the_shared_namespace_or_its_size() {
        let map = keymap(&[
            ("leader", "none"),
            ("picker.commands", "ctrl+x t a"),
            ("picker.help", "ctrl+x t b"),
            ("composer.cycle_mode", "ctrl+x u a"),
            ("checklist.toggle", "ctrl+x u b"),
            ("picker.files", "ctrl+x u c"),
            ("composer.submit", "ctrl+x v"),
        ]);
        assert_eq!(
            map.continuations(&[chord("ctrl+x")]),
            vec![
                (chord("v"), Entry::KeyAction("Send the draft")),
                (chord("u"), Entry::Group("+3".into())),
                (chord("t"), Entry::Group("+picker".into())),
            ]
        );
        assert_eq!(
            map.continuations(&[chord("ctrl+x"), chord("t")]),
            vec![
                (chord("a"), Entry::KeyAction("Open the command picker")),
                (chord("b"), Entry::KeyAction("Open the help picker")),
            ]
        );
        assert_eq!(map.continuations(&[chord("z")]), vec![]);
    }
}
