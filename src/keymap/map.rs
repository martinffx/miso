//! `Keymap`: the leader and every key sequence bound to an `Action`.

use std::fmt;

use super::Chord;
use super::action::Action;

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
    Bound(Action),
    /// The keys so far begin a longer sequence: wait for the next key.
    Prefix,
    /// No sequence starts with these keys.
    Unbound,
}

/// What a next key leads to, for which-key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// The key completes a sequence; carries the action's description.
    Action(&'static str),
    /// The key begins longer sequences; carries the label with its leading `+`.
    Group(String),
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Entry::Action(description) => f.write_str(description),
            Entry::Group(label) => f.write_str(label),
        }
    }
}

/// The leader and the bindings, in the order that decides hints and which-key.
#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    leader: Option<Chord>,
    bindings: Vec<(Sequence, Action)>,
}

impl Keymap {
    /// The leader chord, if there is one.
    pub fn leader(&self) -> Option<Chord> {
        self.leader
    }

    /// What `chord` does after the `pending` chords. A modified navigation key with no binding
    /// of its own resolves as its bare key.
    pub fn resolve(&self, pending: &[Chord], chord: Chord) -> Resolution {
        let exact = self.lookup(pending, chord);
        match (exact, chord.fallback()) {
            (Resolution::Unbound, Some(bare)) => self.lookup(pending, bare),
            _ => exact,
        }
    }

    fn lookup(&self, pending: &[Chord], chord: Chord) -> Resolution {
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
        let mut next: Vec<(Chord, Vec<(bool, Action)>)> = Vec::new();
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
    pub fn keys_for(&self, action: Action) -> Option<&Sequence> {
        self.bindings
            .iter()
            .find(|(_, bound)| *bound == action)
            .map(|(sequence, _)| sequence)
    }
}

/// A key that completes a sequence shows the action; otherwise it is a group, named by the
/// namespace its action IDs share, else by how many bindings it holds.
fn entry(under: &[(bool, Action)]) -> Entry {
    if let Some((_, action)) = under.iter().find(|(leaf, _)| *leaf) {
        return Entry::Action(action.description());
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
pub(super) fn default_bindings(leader: Option<Chord>) -> Vec<(Sequence, Action)> {
    Action::all()
        .flat_map(|action| {
            action
                .default_keys()
                .iter()
                .filter_map(move |keys| Some((parse_sequence(keys, leader)?, action)))
        })
        .collect()
}

/// A space-separated sequence in config spelling; `<leader>` stands for the leader chord and
/// may prefix a chord (`<leader>h`). `None` when it is malformed, too long, or needs a leader
/// that is absent.
pub(super) fn parse_sequence(text: &str, leader: Option<Chord>) -> Option<Sequence> {
    let mut chords = Vec::new();
    for token in text.split_whitespace() {
        let rest = match token.strip_prefix("<leader>") {
            Some(rest) => {
                chords.push(leader?);
                rest
            }
            None => token,
        };
        if !rest.is_empty() {
            chords.push(rest.parse().ok()?);
        }
    }
    Sequence::new(chords)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::registry::{SlashCommandId, commands};
    use crate::keymap::action::{EditCommand, PickerKind};

    fn chord(text: &str) -> Chord {
        text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn seq(text: &str) -> Sequence {
        Sequence::new(text.split(' ').map(chord).collect()).expect("1..=4 chords")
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

    fn keymap(bindings: &[(&str, Action)]) -> Keymap {
        Keymap {
            leader: Some(chord("ctrl+x")),
            bindings: bindings.iter().map(|(s, a)| (seq(s), *a)).collect(),
        }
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
            ("enter", Action::Submit),
            ("esc", Action::Interrupt),
            ("ctrl+c", Action::Cancel),
            ("shift+tab", Action::CycleMode),
            ("ctrl+a", Action::Edit(EditCommand::LineStart)),
            ("/", Action::OpenPicker(PickerKind::Commands)),
            ("pagedown", Action::ChecklistPage { down: true }),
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
            Resolution::Bound(Action::Edit(EditCommand::CursorLeft))
        );
        assert_eq!(
            resolve(&map, "ctrl+enter"),
            Resolution::Bound(Action::Newline)
        );
        assert_eq!(resolve(&map, "ctrl+shift+enter"), Resolution::Unbound);
    }

    #[test]
    fn leader_sequences_resolve_through_a_prefix() {
        let map = Keymap::default();
        assert_eq!(resolve(&map, "ctrl+x"), Resolution::Prefix);
        assert_eq!(
            resolve(&map, "ctrl+x m"),
            Resolution::Bound(Action::Command(SlashCommandId::Model))
        );
        assert_eq!(resolve(&map, "ctrl+x z"), Resolution::Unbound);
    }

    #[test]
    fn every_default_binding_is_built_and_every_command_is_bound() {
        let map = Keymap::default();
        let expected: usize = Action::all().map(|a| a.default_keys().len()).sum();
        assert_eq!(map.bindings.len(), expected);
        for command in commands() {
            assert!(map.keys_for(Action::Command(command.id)).is_some());
        }
    }

    #[test]
    fn keys_for_names_the_first_binding() {
        let map = Keymap::default();
        assert_eq!(
            map.keys_for(Action::CycleMode).map(ToString::to_string),
            Some("shift+tab".into())
        );
        assert_eq!(
            map.keys_for(Action::Command(SlashCommandId::Help))
                .map(ToString::to_string),
            Some("ctrl+x h".into())
        );
        assert_eq!(
            map.keys_for(Action::Newline).map(ToString::to_string),
            Some("shift+enter".into())
        );
        assert_eq!(keymap(&[]).keys_for(Action::Submit), None);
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
            Entry::Action(Action::Command(SlashCommandId::Model).description())
        );
        assert_eq!(entry.to_string(), "Choose the active model");
    }

    #[test]
    fn the_root_page_shows_the_leader_as_a_group() {
        let page = Keymap::default().continuations(&[]);
        assert!(page.iter().any(
            |(key, entry)| *key == chord("ctrl+x") && *entry == Entry::Group("+command".into())
        ));
        assert!(page.iter().any(
            |(key, entry)| *key == chord("enter") && *entry == Entry::Action("Send the draft")
        ));
    }

    #[test]
    fn a_group_is_labelled_by_the_shared_namespace_or_its_size() {
        let map = keymap(&[
            ("ctrl+x t a", Action::Edit(EditCommand::CursorLeft)),
            ("ctrl+x t b", Action::Edit(EditCommand::CursorRight)),
            ("ctrl+x u a", Action::Edit(EditCommand::WordBack)),
            ("ctrl+x u b", Action::Submit),
            ("ctrl+x u c", Action::Cancel),
            ("ctrl+x v", Action::Newline),
        ]);
        assert_eq!(
            map.continuations(&[chord("ctrl+x")]),
            vec![
                (chord("t"), Entry::Group("+editor.cursor".into())),
                (chord("u"), Entry::Group("+3".into())),
                (chord("v"), Entry::Action("Insert a newline")),
            ]
        );
        assert_eq!(
            map.continuations(&[chord("ctrl+x"), chord("t")]),
            vec![
                (chord("a"), Entry::Action("Move the cursor left")),
                (chord("b"), Entry::Action("Move the cursor right")),
            ]
        );
        assert_eq!(map.continuations(&[chord("z")]), vec![]);
    }
}
