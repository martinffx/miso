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
/// `Custom` is never empty: an empty list parses to `Off`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SpinnerVerbs {
    Off,
    #[default]
    Default,
    Custom(Vec<String>),
}

impl SpinnerVerbs {
    /// The verb for the turn run that began at `first`: stable for a given id, so every
    /// Client shows the same word. `None` when verbs are off.
    pub fn verb_for(&self, first: TurnId) -> Option<&str> {
        let pick = |len: usize| (first.as_u128() % len as u128) as usize;
        match self {
            Self::Off => None,
            Self::Default => Some(BUILT_IN_VERBS[pick(BUILT_IN_VERBS.len())]),
            Self::Custom(verbs) => Some(verbs[pick(verbs.len())].as_str()),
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
            RawSpinnerVerbs::List(verbs) if verbs.is_empty() => Self::Off,
            RawSpinnerVerbs::List(verbs) => Self::Custom(verbs),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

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
        let verbs = SpinnerVerbs::Custom(vec!["Cooking".into(), "Hyperspacing".into()]);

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
