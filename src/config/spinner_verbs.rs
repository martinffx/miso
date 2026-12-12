use crate::agent::types::TurnId;
use serde::Deserialize;

const BUILT_IN_VERBS: [&str; 20] = [
    "Razzmatazzing",
    "Cooking",
    "Noodling",
    "Hyperspacing",
    "Misoing",
    "Fermenting",
    "Simmering",
    "Umami-ing",
    "Bamboozling",
    "Kerfuffling",
    "Lollygagging",
    "Discombobulating",
    "Flibbertigibbeting",
    "Shenaniganing",
    "Hornswoggling",
    "Gallivanting",
    "Skedaddling",
    "Whatchamacalliting",
    "Wibbling",
    "Zhuzhing",
];

/// The words the Activity Row shows for a working turn, parsed once from `spinner_verbs`.
/// `Custom` is never empty: a list with no words parses to `Off`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SpinnerVerbs {
    Off,
    #[default]
    Default,
    Custom(CustomVerbs),
}

/// The words of a custom list: trimmed, non-blank, without a trailing ellipsis, and never
/// empty. Built only by the config parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomVerbs(Vec<String>);

impl CustomVerbs {
    /// `None` when no word is left after cleaning.
    fn parse(words: Vec<String>) -> Option<Self> {
        let words: Vec<String> = words
            .iter()
            .map(|word| word.trim())
            .map(|word| {
                word.strip_suffix('…')
                    .or_else(|| word.strip_suffix("..."))
                    .unwrap_or(word)
                    .trim_end()
            })
            .filter(|word| !word.is_empty())
            .map(String::from)
            .collect();
        (!words.is_empty()).then_some(Self(words))
    }

    pub fn words(&self) -> &[String] {
        &self.0
    }
}

impl SpinnerVerbs {
    /// The verb for the turn run that began at `first`: stable for a given id, so every
    /// Client shows the same word. `None` when verbs are off.
    pub fn verb_for(&self, first: TurnId) -> Option<&str> {
        fn pick<T: AsRef<str>>(words: &[T], first: TurnId) -> &str {
            // `words` is never empty: `BUILT_IN_VERBS` is a constant and `CustomVerbs` holds one word or more.
            words[(first.as_u128() % words.len() as u128) as usize].as_ref()
        }
        match self {
            Self::Off => None,
            Self::Default => Some(pick(&BUILT_IN_VERBS, first)),
            Self::Custom(verbs) => Some(pick(verbs.words(), first)),
        }
    }
}

/// `spinner_verbs` as written: a bool or a list of words.
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum RawSpinnerVerbs {
    Enabled(bool),
    List(Vec<String>),
}

impl Default for RawSpinnerVerbs {
    fn default() -> Self {
        Self::Enabled(true)
    }
}

impl From<RawSpinnerVerbs> for SpinnerVerbs {
    fn from(raw: RawSpinnerVerbs) -> Self {
        match raw {
            RawSpinnerVerbs::Enabled(true) => Self::Default,
            RawSpinnerVerbs::Enabled(false) => Self::Off,
            RawSpinnerVerbs::List(verbs) => {
                CustomVerbs::parse(verbs).map_or(Self::Off, Self::Custom)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn parse(words: &[&str]) -> SpinnerVerbs {
        RawSpinnerVerbs::List(words.iter().map(|word| word.to_string()).collect()).into()
    }

    fn words(verbs: &SpinnerVerbs) -> Vec<&str> {
        match verbs {
            SpinnerVerbs::Custom(custom) => custom.words().iter().map(String::as_str).collect(),
            other => panic!("expected Custom, got {other:?}"),
        }
    }

    #[test]
    fn blank_words_are_dropped() {
        assert_eq!(
            words(&parse(&["Cooking", "", "  ", " Noodling "])),
            ["Cooking", "Noodling"]
        );
    }

    #[test]
    fn a_list_with_no_words_is_off() {
        assert_eq!(parse(&[]), SpinnerVerbs::Off);
        assert_eq!(parse(&["", "   ", "…"]), SpinnerVerbs::Off);
    }

    #[test]
    fn a_trailing_ellipsis_is_stripped() {
        assert_eq!(
            words(&parse(&["Cooking…", "Noodling...", "A…b"])),
            ["Cooking", "Noodling", "A…b"]
        );
    }

    #[test]
    fn a_normal_list_is_custom() {
        assert_eq!(
            words(&parse(&["Cooking", "Hyperspacing"])),
            ["Cooking", "Hyperspacing"]
        );
    }

    #[test]
    fn same_id_gives_the_same_verb_from_the_list() {
        let id = Uuid::new_v4();
        let verbs = SpinnerVerbs::Default;

        let verb = verbs.verb_for(id).unwrap();

        assert_eq!(verbs.verb_for(id), Some(verb));
        assert!(BUILT_IN_VERBS.contains(&verb));
    }

    #[test]
    fn off_gives_no_verb() {
        assert_eq!(SpinnerVerbs::Off.verb_for(Uuid::new_v4()), None);
    }

    #[test]
    fn custom_picks_only_from_its_list() {
        let verbs = parse(&["Cooking", "Hyperspacing"]);

        for _ in 0..20 {
            let verb = verbs.verb_for(Uuid::new_v4()).unwrap();
            assert!(["Cooking", "Hyperspacing"].contains(&verb));
        }
    }

    #[test]
    fn id_modulo_len_selects_the_entry() {
        let verbs = SpinnerVerbs::Default;

        assert_eq!(verbs.verb_for(Uuid::from_u128(0)), Some("Razzmatazzing"));
        assert_eq!(verbs.verb_for(Uuid::from_u128(21)), Some("Cooking"));
    }
}
