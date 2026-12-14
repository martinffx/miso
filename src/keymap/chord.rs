//! A `Chord`: one key press with its modifiers, as written in config and as received from the
//! terminal.

use std::fmt;
use std::str::FromStr;

use tuirealm::event::{Key, KeyEvent, KeyModifiers};

/// One key with its modifiers, normalised so a configured chord and a terminal key event
/// compare equal when they mean the same press.
///
/// Shift is dropped on characters and on BackTab, and a character under Ctrl or Alt is
/// lowercased: a `ctrl+shift+b` key event and `ctrl+b` are one chord, and `?` is the same with
/// or without Shift. Config may not spell Shift on a character (`shift+m` is an error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    key: Key,
    modifiers: KeyModifiers,
}

/// A chord that could not be parsed; carries the offending text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseChordError {
    text: String,
    reason: Reason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    UnknownKey,
    ShiftOnChar,
}

impl fmt::Display for ParseChordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.reason {
            Reason::UnknownKey => write!(f, "unknown key {:?}", self.text),
            Reason::ShiftOnChar => write!(
                f,
                "{:?}: shift cannot modify a character; use the character",
                self.text
            ),
        }
    }
}

impl std::error::Error for ParseChordError {}

/// Modifier spellings in `Display` order.
const MODIFIERS: [(&str, KeyModifiers); 3] = [
    ("ctrl", KeyModifiers::CONTROL),
    ("alt", KeyModifiers::ALT),
    ("shift", KeyModifiers::SHIFT),
];

/// Named keys, as spelled in config.
const NAMED: [(&str, Key); 14] = [
    ("comma", Key::Char(',')),
    ("space", Key::Char(' ')),
    ("enter", Key::Enter),
    ("esc", Key::Esc),
    ("tab", Key::Tab),
    ("backspace", Key::Backspace),
    ("delete", Key::Delete),
    ("up", Key::Up),
    ("down", Key::Down),
    ("left", Key::Left),
    ("right", Key::Right),
    ("home", Key::Home),
    ("end", Key::End),
    ("pageup", Key::PageUp),
];

impl Chord {
    fn new(key: Key, mut modifiers: KeyModifiers) -> Self {
        let mut key = key;
        if key == Key::Tab && modifiers.contains(KeyModifiers::SHIFT) {
            key = Key::BackTab;
        }
        match key {
            Key::Char(ch) => {
                modifiers.remove(KeyModifiers::SHIFT);
                if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                    key = Key::Char(ch.to_ascii_lowercase());
                }
            }
            Key::BackTab => modifiers.remove(KeyModifiers::SHIFT),
            _ => {}
        }
        Self { key, modifiers }
    }

    pub(super) fn is_esc(self) -> bool {
        self.key == Key::Esc
    }

    /// The chord a modified press falls back to when it has no binding of its own: the bare
    /// key, or `alt+backspace` for Backspace held with Alt and other modifiers. `None` for a
    /// bare key, and for keys that never fall back (Enter, characters, ...).
    pub fn fallback(self) -> Option<Chord> {
        if self.key == Key::Backspace
            && self.modifiers.contains(KeyModifiers::ALT)
            && self.modifiers != KeyModifiers::ALT
        {
            return Some(Self::new(Key::Backspace, KeyModifiers::ALT));
        }
        let falls_back = matches!(
            self.key,
            Key::Left
                | Key::Right
                | Key::Up
                | Key::Down
                | Key::Home
                | Key::End
                | Key::Delete
                | Key::Tab
                | Key::BackTab
                | Key::Esc
        );
        (falls_back && !self.modifiers.is_empty()).then(|| Self::new(self.key, KeyModifiers::NONE))
    }
}

impl From<&KeyEvent> for Chord {
    fn from(event: &KeyEvent) -> Self {
        Self::new(event.code, event.modifiers)
    }
}

impl FromStr for Chord {
    type Err = ParseChordError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let err = |reason| ParseChordError {
            text: text.to_owned(),
            reason,
        };
        let mut rest = text;
        let mut modifiers = KeyModifiers::NONE;
        'strip: loop {
            for (name, modifier) in MODIFIERS {
                if let Some(tail) = rest.strip_prefix(name).and_then(|t| t.strip_prefix('+')) {
                    modifiers |= modifier;
                    rest = tail;
                    continue 'strip;
                }
            }
            break;
        }
        let key = parse_key(rest).ok_or_else(|| err(Reason::UnknownKey))?;
        if matches!(key, Key::Char(_)) && modifiers.contains(KeyModifiers::SHIFT) {
            return Err(err(Reason::ShiftOnChar));
        }
        Ok(Self::new(key, modifiers))
    }
}

fn parse_key(name: &str) -> Option<Key> {
    if let Some((_, key)) = NAMED.iter().find(|(n, _)| *n == name) {
        return Some(*key);
    }
    if name == "pagedown" {
        return Some(Key::PageDown);
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
        && (1..=12).contains(&n)
        && !name.starts_with("f0")
        && !name.starts_with("f+")
    {
        return Some(Key::Function(n));
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None)
            if ch != ','
                && (ch.is_ascii_lowercase()
                    || ch.is_ascii_digit()
                    || ch.is_ascii_punctuation()) =>
        {
            Some(Key::Char(ch))
        }
        _ => None,
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, modifier) in MODIFIERS {
            if self.modifiers.contains(modifier) {
                write!(f, "{name}+")?;
            }
        }
        match self.key {
            Key::BackTab => f.write_str("shift+tab"),
            Key::PageDown => f.write_str("pagedown"),
            Key::Function(n) => write!(f, "f{n}"),
            Key::Char(ch) => match NAMED.iter().find(|(_, key)| *key == Key::Char(ch)) {
                Some((name, _)) => f.write_str(name),
                None => write!(f, "{ch}"),
            },
            key => match NAMED.iter().find(|(_, named)| *named == key) {
                Some((name, _)) => f.write_str(name),
                // Keys config cannot spell (Insert, CapsLock, ...) reach a Chord only from a
                // terminal event; they print as their lowercase variant name.
                None => write!(f, "{}", format!("{key:?}").to_lowercase()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(text: &str) -> Chord {
        text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn event(code: Key, modifiers: KeyModifiers) -> Chord {
        Chord::from(&KeyEvent::new(code, modifiers))
    }

    #[test]
    fn parses_every_key_kind() {
        let cases = [
            ("a", Key::Char('a')),
            ("z", Key::Char('z')),
            ("0", Key::Char('0')),
            ("?", Key::Char('?')),
            ("+", Key::Char('+')),
            ("comma", Key::Char(',')),
            ("space", Key::Char(' ')),
            ("enter", Key::Enter),
            ("esc", Key::Esc),
            ("tab", Key::Tab),
            ("backspace", Key::Backspace),
            ("delete", Key::Delete),
            ("up", Key::Up),
            ("down", Key::Down),
            ("left", Key::Left),
            ("right", Key::Right),
            ("home", Key::Home),
            ("end", Key::End),
            ("pageup", Key::PageUp),
            ("pagedown", Key::PageDown),
            ("f1", Key::Function(1)),
            ("f12", Key::Function(12)),
        ];
        for (text, key) in cases {
            assert_eq!(chord(text), Chord::new(key, KeyModifiers::NONE), "{text}");
        }
    }

    #[test]
    fn parses_modifier_combinations() {
        assert_eq!(
            chord("ctrl+x"),
            Chord::new(Key::Char('x'), KeyModifiers::CONTROL)
        );
        assert_eq!(
            chord("alt+backspace"),
            Chord::new(Key::Backspace, KeyModifiers::ALT)
        );
        assert_eq!(
            chord("shift+enter"),
            Chord::new(Key::Enter, KeyModifiers::SHIFT)
        );
        assert_eq!(
            chord("alt+ctrl+left"),
            Chord::new(Key::Left, KeyModifiers::CONTROL | KeyModifiers::ALT)
        );
        assert_eq!(
            chord("ctrl++"),
            Chord::new(Key::Char('+'), KeyModifiers::CONTROL)
        );
    }

    #[test]
    fn shift_tab_is_back_tab() {
        assert_eq!(chord("shift+tab"), event(Key::BackTab, KeyModifiers::NONE));
        assert_eq!(chord("shift+tab"), event(Key::Tab, KeyModifiers::SHIFT));
    }

    #[test]
    fn rejects_malformed_input() {
        for text in [
            "",
            "ctrl+",
            "+x",
            "ctl+m",
            "super+x",
            "ctrl+foo",
            "F1",
            "f0",
            "f13",
            "f+1",
            "ab",
            ",",
            " ",
            "A",
            "ctrl+B",
            "ctrl+ctrl",
            "insert",
        ] {
            let err = text.parse::<Chord>().unwrap_err();
            assert_eq!(err.to_string(), format!("unknown key {text:?}"));
        }
        assert_eq!(
            "ctl+m".parse::<Chord>().unwrap_err().to_string(),
            r#"unknown key "ctl+m""#
        );
    }

    #[test]
    fn shift_on_a_character_is_rejected_in_config() {
        for text in ["shift+m", "ctrl+shift+b", "alt+shift+x", "shift+?"] {
            assert_eq!(
                text.parse::<Chord>().unwrap_err().to_string(),
                format!("{text:?}: shift cannot modify a character; use the character")
            );
        }
        for text in ["shift+tab", "shift+enter", "shift+home", "ctrl+shift+left"] {
            assert!(text.parse::<Chord>().is_ok(), "{text}");
        }
    }

    #[test]
    fn normalises_key_events() {
        assert_eq!(
            event(Key::Char('?'), KeyModifiers::SHIFT),
            event(Key::Char('?'), KeyModifiers::NONE)
        );
        assert_eq!(
            event(Key::Char('b'), KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            chord("ctrl+b")
        );
        assert_eq!(
            event(Key::Char('B'), KeyModifiers::CONTROL),
            chord("ctrl+b")
        );
        assert_eq!(event(Key::Char('F'), KeyModifiers::ALT), chord("alt+f"));
        assert_eq!(
            event(Key::BackTab, KeyModifiers::SHIFT),
            event(Key::BackTab, KeyModifiers::NONE)
        );
        assert_eq!(event(Key::Enter, KeyModifiers::SHIFT), chord("shift+enter"));
    }

    #[test]
    fn fallback_maps_modified_navigation_keys_to_the_bare_key() {
        assert_eq!(chord("ctrl+left").fallback(), Some(chord("left")));
        assert_eq!(chord("shift+home").fallback(), Some(chord("home")));
        for key in ["right", "up", "down", "end", "delete", "tab", "esc"] {
            assert_eq!(chord(&format!("alt+{key}")).fallback(), Some(chord(key)));
        }
    }

    #[test]
    fn fallback_is_none_for_enter_bare_keys_and_characters() {
        assert_eq!(chord("ctrl+enter").fallback(), None);
        assert_eq!(chord("shift+enter").fallback(), None);
        assert_eq!(chord("left").fallback(), None);
        assert_eq!(chord("ctrl+x").fallback(), None);
        assert_eq!(chord("alt+backspace").fallback(), None);
        assert_eq!(chord("ctrl+backspace").fallback(), None);
    }

    #[test]
    fn fallback_of_alt_backspace_with_more_modifiers_is_alt_backspace() {
        for text in ["alt+shift+backspace", "ctrl+alt+backspace"] {
            assert_eq!(
                chord(text).fallback(),
                Some(chord("alt+backspace")),
                "{text}"
            );
        }
    }

    #[test]
    fn fallback_of_modified_back_tab_is_back_tab() {
        assert_eq!(chord("ctrl+shift+tab").fallback(), Some(chord("shift+tab")));
        assert_eq!(chord("alt+shift+tab").fallback(), Some(chord("shift+tab")));
        assert_eq!(chord("shift+tab").fallback(), None);
    }

    #[test]
    fn display_names_keys_that_config_cannot_spell() {
        assert_eq!(
            event(Key::Insert, KeyModifiers::CONTROL).to_string(),
            "ctrl+insert"
        );
        assert_eq!(
            event(Key::CapsLock, KeyModifiers::NONE).to_string(),
            "capslock"
        );
    }

    #[test]
    fn display_round_trips_through_parse() {
        let texts = [
            "a",
            "9",
            "?",
            "+",
            "comma",
            "space",
            "enter",
            "esc",
            "tab",
            "backspace",
            "delete",
            "up",
            "down",
            "left",
            "right",
            "home",
            "end",
            "pageup",
            "pagedown",
            "f1",
            "f12",
            "ctrl+x",
            "alt+backspace",
            "shift+enter",
            "ctrl+alt+shift+left",
            "ctrl+comma",
            "shift+tab",
            "ctrl+shift+tab",
        ];
        for text in texts {
            assert_eq!(chord(text).to_string(), text);
            assert_eq!(chord(&chord(text).to_string()), chord(text));
        }
        assert_eq!(chord("alt+ctrl+x").to_string(), "ctrl+alt+x");
    }
}
