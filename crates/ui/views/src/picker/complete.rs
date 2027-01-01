//! What Tab does in a Composer Picker, from the query and the names of its matches.

/// What Tab may do besides previewing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Search {
    /// More matches may arrive, so nothing is accepted or extended.
    Running,
    /// These are all the matches; what to do with one that is the only one.
    Done(Lone),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lone {
    Accept,
    /// Accepting it would run it, so it is only shown in the draft.
    Preview,
}

/// What the draft shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Draft {
    /// The query; `moved` says whether the highlight has left the top row.
    Query { moved: bool },
    /// The highlighted row.
    Row,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Completion {
    Nothing,
    /// Take the only match.
    Accept,
    /// Replace the query with this longer one.
    Extend(String),
    /// Show the highlighted row in the draft.
    Preview,
    /// Move to the next row, wrapping, and show it.
    PreviewNext,
}

/// `names` are those of every match, the top row's first.
pub(super) fn complete<'a>(
    query: &str,
    names: impl IntoIterator<Item = &'a str>,
    draft: Draft,
    search: Search,
) -> Completion {
    let mut names = names.into_iter();
    let Some(top) = names.next() else {
        return Completion::Nothing;
    };
    let Some(second) = names.next() else {
        return match search {
            Search::Done(Lone::Accept) => Completion::Accept,
            Search::Done(Lone::Preview) | Search::Running => Completion::Preview,
        };
    };
    match draft {
        Draft::Row => Completion::PreviewNext,
        Draft::Query { moved: false } if search != Search::Running => {
            shared_start(query, top, std::iter::once(second).chain(names))
                .map_or(Completion::Preview, Completion::Extend)
        }
        Draft::Query { .. } => Completion::Preview,
    }
}

/// What the names that begin with `query` share, when `top` is one of them and that is longer than
/// `query`. Case is ignored; the letters are as `top` writes them.
fn shared_start<'a>(
    query: &str,
    top: &str,
    others: impl Iterator<Item = &'a str>,
) -> Option<String> {
    let typed = query.chars().count();
    if common_prefix(top, query) < typed {
        return None;
    }
    let shared = others
        .filter(|name| common_prefix(name, query) == typed)
        .map(|name| common_prefix(top, name))
        .min()
        // Alone in beginning with the query, the top name is shared whole.
        .unwrap_or_else(|| top.chars().count());
    (shared > typed).then(|| top.chars().take(shared).collect())
}

/// How many characters `a` and `b` start alike, ignoring case.
fn common_prefix(a: &str, b: &str) -> usize {
    a.chars()
        .zip(b.chars())
        .take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUERY: Draft = Draft::Query { moved: false };
    const COMMANDS: Search = Search::Done(Lone::Accept);

    fn extends(to: &str) -> Completion {
        Completion::Extend(to.to_string())
    }

    #[test]
    fn tab_does_the_first_thing_that_applies() {
        use Completion::{Accept, Nothing, Preview, PreviewNext};
        const SPEC: &[&str] = &["spec-plan", "spec-loop", "gsp"];
        type Case<'a> = (&'a str, &'a [&'a str], Draft, Search, Completion);
        let cases: &[Case] = &[
            ("zz", &[], QUERY, COMMANDS, Nothing),
            ("sp", &["spec-plan"], QUERY, COMMANDS, Accept),
            ("sp", &["spec-plan"], Draft::Row, COMMANDS, Accept),
            (
                "cle",
                &["clear"],
                QUERY,
                Search::Done(Lone::Preview),
                Preview,
            ),
            (
                "cle",
                &["clear"],
                Draft::Row,
                Search::Done(Lone::Preview),
                Preview,
            ),
            // The sequence from `/sp`: extend, preview the top row, then each next one.
            ("sp", SPEC, QUERY, COMMANDS, extends("spec-")),
            ("spec-", SPEC, QUERY, COMMANDS, Preview),
            ("spec-", SPEC, Draft::Row, COMMANDS, PreviewNext),
            ("sp", SPEC, Draft::Row, COMMANDS, PreviewNext),
            ("sp", SPEC, Draft::Query { moved: true }, COMMANDS, Preview),
            // The top row must begin with the query; the others that do not are left out.
            (
                "sp",
                &["gsp", "spec-plan", "spec-loop"],
                QUERY,
                COMMANDS,
                Preview,
            ),
            ("spl", &["spec-plan", "spec-loop"], QUERY, COMMANDS, Preview),
            // Only the top name begins with it, so all of that name is shared.
            (
                "rev",
                &["review", "gfreview"],
                QUERY,
                COMMANDS,
                extends("review"),
            ),
            ("mod", &["mode", "model"], QUERY, COMMANDS, extends("mode")),
            ("mode", &["mode", "model"], QUERY, COMMANDS, Preview),
            ("", &["help", "clear"], QUERY, COMMANDS, Preview),
            // Case is ignored, and the top row says how the shared start is written.
            (
                "SP",
                &["Spec-plan", "spec-loop"],
                QUERY,
                COMMANDS,
                extends("Spec-"),
            ),
            (
                "spec-",
                &["SPEC-plan", "spec-loop"],
                QUERY,
                COMMANDS,
                Preview,
            ),
            (
                "é",
                &["Écrit-un", "écrit-deux"],
                QUERY,
                COMMANDS,
                extends("Écrit-"),
            ),
            (
                "日",
                &["日本語", "日本酒"],
                QUERY,
                COMMANDS,
                extends("日本"),
            ),
            // While more may arrive, nothing is taken or extended.
            ("sp", SPEC, QUERY, Search::Running, Preview),
            ("sp", SPEC, Draft::Row, Search::Running, PreviewNext),
            ("sp", &["spec-plan"], QUERY, Search::Running, Preview),
            ("sp", &[], QUERY, Search::Running, Nothing),
        ];

        for (query, names, draft, search, expected) in cases {
            assert_eq!(
                &complete(query, names.iter().copied(), *draft, *search),
                expected,
                "{query:?} {names:?} {draft:?} {search:?}"
            );
        }
    }
}
