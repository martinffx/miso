//! Ordering the rows of a Composer Picker against what the user typed, from their names alone.
//!
//! The query is split on spaces; every word must match, in any order, ignoring case. A word start
//! is the start of the name, either side of a character that is not a letter or a digit (`-`, `_`,
//! `/`, `.`, `:`, space), or a lowercase letter followed by an uppercase one.

use std::cmp::Ordering;
use std::ops::Range;

use nucleo_matcher::chars::{graphemes, normalize, to_lower_case};
use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// One row as ranking sees it.
pub(crate) struct Row<'a> {
    pub name: &'a str,
    /// Its frecency score, 0 when never picked.
    pub frecency: f64,
    /// Puts the row after the others of its group, whatever their frecency.
    pub last: bool,
}

/// The indexes of the rows that match `query`, best first. Rows are ordered by group (the name is
/// the query; every word starts a word of the name; every word is inside it; the letters appear
/// with gaps), then `last`, frecency, match quality plus `boost`, `tie_break` and input order.
/// A query with no words matches every row and asks for no `boost`.
pub(crate) fn rank<'a>(
    query: &str,
    rows: impl IntoIterator<Item = Row<'a>>,
    boost: impl Fn(usize) -> u32,
    tie_break: impl Fn(usize, usize) -> Ordering,
) -> Vec<usize> {
    let query = query.trim();
    let whole = Word::new(query);
    let words: Vec<Word> = query.split_whitespace().map(Word::new).collect();
    let mut matcher = matcher();
    let mut buf = Vec::new();

    let mut matches: Vec<Match> = rows
        .into_iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let (group, quality) = if words.is_empty() {
                (Group::Exact, 0)
            } else {
                let name = letters(row.name, &mut buf);
                let mut quality = 0;
                for word in &words {
                    quality += u32::from(word.atom.score(name, &mut matcher)?);
                }
                (group(name, &whole, &words), quality + boost(index))
            };
            Some(Match {
                group,
                last: row.last,
                frecency: row.frecency,
                quality,
                index,
            })
        })
        .collect();

    // A stable sort, so rows equal in every key keep their input order.
    matches.sort_by(|a, b| {
        a.group
            .cmp(&b.group)
            .then(a.last.cmp(&b.last))
            .then_with(|| b.frecency.total_cmp(&a.frecency))
            .then(b.quality.cmp(&a.quality))
            .then_with(|| tie_break(a.index, b.index))
    });
    matches.into_iter().map(|found| found.index).collect()
}

/// Finds the parts of a name that `query` matched, as whole graphemes in byte ranges, in order and
/// apart. A word the name contains is where it starts a word, if it does anywhere; one with gaps is
/// where the matcher finds it. One marker serves every row of a list.
pub(crate) fn marker(query: &str) -> impl FnMut(&str) -> Vec<Range<usize>> {
    let words: Vec<Word> = query.split_whitespace().map(Word::new).collect();
    let mut matcher = matcher();
    let mut buf = Vec::new();
    move |name| {
        let text = letters(name, &mut buf);
        let mut found = Vec::new();
        for word in &words {
            let starts = || (0..text.len()).filter(|&start| word.is_at(text, start));
            match starts()
                .find(|&start| starts_word(text, start))
                .or_else(|| starts().next())
            {
                Some(start) => found.extend((start..start + word.len()).map(|at| at as u32)),
                None => {
                    word.atom.indices(text, &mut matcher, &mut found);
                }
            }
        }
        byte_ranges(name, found)
    }
}

/// `name` as the matcher reads it. `Utf32Str::new` takes a name whose letters all start in ASCII
/// for ASCII, accents and all, and a typed accent then never matches it.
// shortcut: a composed accent does not find a name stored with separate marks, match both
// spellings once a dependency that can compose them is allowed.
fn letters<'a>(name: &'a str, buf: &'a mut Vec<char>) -> Utf32Str<'a> {
    if name.is_ascii() {
        return Utf32Str::Ascii(name.as_bytes());
    }
    buf.clear();
    buf.extend(graphemes(name));
    Utf32Str::Unicode(buf)
}

/// The matcher's positions in the `letters` of `name`, as byte ranges of `name`.
fn byte_ranges(name: &str, mut positions: Vec<u32>) -> Vec<Range<usize>> {
    positions.sort_unstable();
    positions.dedup();
    let clusters = if name.is_ascii() {
        Vec::new()
    } else {
        clusters(name)
    };
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for at in positions.into_iter().map(|at| at as usize) {
        let cluster = if clusters.is_empty() {
            Some(at..at + 1)
        } else {
            clusters.get(at).cloned()
        };
        let Some(range) = cluster else {
            continue;
        };
        match ranges.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => ranges.push(range),
        }
    }
    ranges
}

/// The byte range of each grapheme of `name`, split as the matcher splits it.
fn clusters(name: &str) -> Vec<Range<usize>> {
    let mut clusters: Vec<Range<usize>> = Vec::new();
    for (start, letter) in name.char_indices() {
        let end = start + letter.len_utf8();
        // Whether a break falls before a letter depends on nothing after it, nor on anything
        // before the last break.
        match clusters.last_mut() {
            Some(last) if graphemes(&name[last.start..end]).count() == 1 => {
                last.end = end;
            }
            _ => clusters.push(start..end),
        }
    }
    clusters
}

fn matcher() -> Matcher {
    // Changes match quality only: `/` is the one delimiter (by default `,:;|` are too), and neither
    // the start of a name nor a letter after a space scores above one after a `/`.
    Matcher::new(Config::DEFAULT.match_paths())
}

struct Match {
    group: Group,
    last: bool,
    frecency: f64,
    quality: u32,
    index: usize,
}

/// Best first.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Exact,
    WordStart,
    Inside,
    Fuzzy,
}

/// The group of a name that every word matches at least with gaps.
fn group(name: Utf32Str<'_>, whole: &Word, words: &[Word]) -> Group {
    if name.len() == whole.len() && whole.is_at(name, 0) {
        return Group::Exact;
    }
    let mut group = Group::WordStart;
    for word in words {
        let mut starts = (0..name.len()).filter(|&start| word.is_at(name, start));
        let Some(first) = starts.next() else {
            return Group::Fuzzy;
        };
        if !starts_word(name, first) && !starts.any(|start| starts_word(name, start)) {
            group = Group::Inside;
        }
    }
    group
}

fn starts_word(name: Utf32Str<'_>, at: usize) -> bool {
    let Some(before) = at.checked_sub(1) else {
        return true;
    };
    let (before, first) = (name.get(before as u32), name.get(at as u32));
    !before.is_alphanumeric()
        || !first.is_alphanumeric()
        || (before.is_lowercase() && first.is_uppercase())
}

/// A piece of the query, taken literally. The matcher's pattern syntax is never parsed.
struct Word {
    atom: Atom,
    /// Whether a name's accents are ignored: only when none was typed.
    plain: bool,
}

impl Word {
    fn new(text: &str) -> Self {
        let atom = Atom::new(
            text,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
            false,
        );
        let plain = atom.needle_text().chars().all(|c| normalize(c) == c);
        Self { atom, plain }
    }

    fn len(&self) -> usize {
        self.atom.needle_text().len()
    }

    /// Whether the word is in `name` from `start`, without gaps, as the matcher compares letters.
    fn is_at(&self, name: Utf32Str<'_>, start: usize) -> bool {
        // ASCII names, nearly all of them, are compared as bytes.
        if let (Utf32Str::Ascii(name), Utf32Str::Ascii(typed)) = (name, self.atom.needle_text()) {
            let found = name.get(start..start + typed.len());
            return found.is_some_and(|found| found.eq_ignore_ascii_case(typed));
        }
        start + self.len() <= name.len()
            && self
                .atom
                .needle_text()
                .chars()
                .zip(start as u32..)
                .all(|(typed, at)| {
                    let found = name.get(at);
                    // Fast path: the functions below search a table for each letter.
                    if found.is_ascii() {
                        return found.to_ascii_lowercase() == typed;
                    }
                    let found = if self.plain { normalize(found) } else { found };
                    to_lower_case(found) == typed
                })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ranks `names`, each with its frecency, ties by input order.
    fn ranked<'a>(query: &str, names: &[(&'a str, f64)]) -> Vec<&'a str> {
        let rows = names.iter().map(|&(name, frecency)| Row {
            name,
            frecency,
            last: false,
        });
        rank(query, rows, |_| 0, |_, _| Ordering::Equal)
            .into_iter()
            .map(|index| names[index].0)
            .collect()
    }

    fn unpicked<'a>(query: &str, names: &[&'a str]) -> Vec<&'a str> {
        ranked(
            query,
            &names.iter().map(|&name| (name, 0.0)).collect::<Vec<_>>(),
        )
    }

    /// A query, the names with their frecency, and the names expected.
    type Found<'a> = (&'a str, &'a [(&'a str, f64)], &'a [&'a str]);

    #[test]
    fn a_query_finds_its_rows_in_order() {
        let cases: &[Found] = &[
            (
                "plan",
                &[("oracle-grill-me", 9.0), ("spec-plan", 9.0), ("plan", 0.0)],
                &["plan", "spec-plan"],
            ),
            (
                "plan",
                &[("explain", 9.0), ("spec-plan", 0.0)],
                &["spec-plan", "explain"],
            ),
            (
                "rev",
                &[("gfreview", 9.0), ("code-review", 0.0)],
                &["code-review", "gfreview"],
            ),
            (
                "spl",
                &[("spec-plan", 0.0), ("spec-loop", 0.0)],
                &["spec-loop", "spec-plan"],
            ),
            (
                "spl",
                &[("spec-loop", 1.0), ("spec-plan", 2.0)],
                &["spec-plan", "spec-loop"],
            ),
            (
                "cmt",
                &[("code-review", 0.0), ("code-commit", 0.0)],
                &["code-commit"],
            ),
            (
                "plan spec",
                &[("plan", 0.0), ("spec-plan", 0.0)],
                &["spec-plan"],
            ),
            ("absent", &[("plan", 9.0)], &[]),
        ];

        for &(query, names, expected) in cases {
            assert_eq!(ranked(query, names), expected, "{query:?}");
        }
    }

    /// In each case the first name is in a better group than the second, which has the frecency.
    #[test]
    fn a_better_group_beats_frecency() {
        let cases: &[(&str, &str, &str)] = &[
            // exact over word start
            ("plan", "plan", "spec-plan"),
            ("spec plan", "spec plan", "spec planner"),
            // word start over inside, after each separator and at a camelCase hump
            ("rev", "review", "gfreview"),
            ("rev", "code-review", "gfreview"),
            ("rev", "code_review", "gfreview"),
            ("rev", "code review", "gfreview"),
            ("rev", "code/review", "gfreview"),
            ("rev", "code.review", "gfreview"),
            ("rev", "skill:review", "gfreview"),
            ("rev", "codeReview", "gfreview"),
            // a later occurrence at a word start counts
            ("rev", "gfreview-rev", "gfreview"),
            // words that hold separators
            ("crates/ui/v", "crates/ui/views.rs", "old/xcrates/ui/v.rs"),
            ("spec-pl", "spec-plan", "myspec-plan"),
            ("/views", "ui/views", "u/iv/ie/ws"),
            // every word must start a word
            ("code rev", "code-review", "code-gfreview"),
            // inside over fuzzy
            ("rev", "gfreview", "r-e-v"),
            ("spec pl", "aspect-apple-spec", "spec-pxl"),
            // the last byte of a separate accent mark is no separator
            ("b", "x-b", "cafe\u{301}b"),
        ];

        for &(query, better, worse) in cases {
            assert_eq!(
                ranked(query, &[(worse, 9.0), (better, 0.0)]),
                [better, worse],
                "{query:?}"
            );
        }
    }

    /// Only an exact name goes ahead of one that has the frecency and starts with the query.
    #[test]
    fn case_and_accents_do_not_keep_a_name_from_being_exact() {
        let cases: &[(&str, &str, &str)] = &[
            ("PLAN", "plan", "plan-b"),
            ("plan", "PLAN", "plan-b"),
            ("über", "Über", "Über.rs"),
            ("ÜBER", "über", "über.rs"),
            ("uber", "Über", "Über.rs"),
            ("src/über.rs", "src/Über.rs", "src/Über.rs.bak"),
            // accents stored as separate marks
            ("cafe\u{301}", "cafe\u{301}", "cafe\u{301}-b"),
        ];

        for &(query, exact, longer) in cases {
            assert_eq!(
                ranked(query, &[(longer, 9.0), (exact, 0.0)]),
                [exact, longer],
                "{query:?}"
            );
        }
        // An accent that was typed must be there.
        assert_eq!(unpicked("über", &["uber"]), Vec::<&str>::new());
    }

    #[test]
    fn what_was_typed_is_literal_text() {
        let cases: &[(&str, &str, &str)] = &[
            ("^a", "x^a", "a"),
            ("a$", "a$x", "a"),
            ("!a", "!a", "b"),
            ("'a", "'a", "a"),
            (r"a\ b", r"a\ b", "a b"),
        ];

        for &(query, matching, other) in cases {
            assert_eq!(unpicked(query, &[other, matching]), [matching], "{query:?}");
        }
    }

    #[test]
    fn a_query_with_no_words_orders_every_row_by_frecency_then_the_tie_break() {
        let names = ["bb", "a", "ccc", "dddd"];
        let frecency = [0.0, 0.0, 1.0, 2.0];
        for query in ["", "   "] {
            let rows = names.iter().zip(frecency).map(|(&name, frecency)| Row {
                name,
                frecency,
                last: false,
            });

            let order = rank(
                query,
                rows,
                |_| panic!("no boost without a query"),
                |a, b| names[a].len().cmp(&names[b].len()),
            );

            assert_eq!(order, [3, 2, 1, 0], "{query:?}");
        }
    }

    /// Both rows are in one group. Each case sets what the second row wins by; `last`, frecency,
    /// quality with its boost, the tie-break and input order decide in that order.
    #[test]
    fn rows_of_one_group_are_ordered_by_each_key_in_turn() {
        struct Case {
            what: &'static str,
            query: &'static str,
            names: [&'static str; 2],
            frecency: [f64; 2],
            last: [bool; 2],
            boost: [u32; 2],
            tie: Ordering,
            expected: [usize; 2],
        }
        let even = Case {
            what: "input order",
            query: "ab",
            names: ["ab-one", "ab-two"],
            frecency: [0.0, 0.0],
            last: [false, false],
            boost: [0, 0],
            tie: Ordering::Equal,
            expected: [0, 1],
        };
        let cases = [
            Case {
                what: "tie-break",
                tie: Ordering::Greater,
                expected: [1, 0],
                ..even
            },
            Case {
                what: "boost over tie-break",
                boost: [0, 1],
                tie: Ordering::Less,
                expected: [1, 0],
                ..even
            },
            Case {
                what: "match quality over tie-break",
                query: "abc",
                names: ["a-xx-bc", "x-abc"],
                tie: Ordering::Less,
                expected: [1, 0],
                ..even
            },
            Case {
                what: "frecency over quality",
                frecency: [1.0, 2.0],
                boost: [100, 0],
                expected: [1, 0],
                ..even
            },
            Case {
                what: "last over frecency",
                frecency: [9.0, 0.0],
                last: [true, false],
                expected: [1, 0],
                ..even
            },
            Case {
                what: "group over last",
                names: ["ab", "ab-two"],
                last: [true, false],
                expected: [0, 1],
                ..even
            },
            even,
        ];

        for case in cases {
            let rows = (0..2).map(|index| Row {
                name: case.names[index],
                frecency: case.frecency[index],
                last: case.last[index],
            });

            let order = rank(
                case.query,
                rows,
                |index| case.boost[index],
                |a, _| if a == 0 { case.tie } else { case.tie.reverse() },
            );

            assert_eq!(order, case.expected, "{}", case.what);
        }
    }
}
