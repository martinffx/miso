//! The letters that matched, as the rows draw them.

use super::commands::types;
use super::ranking::with_skills;
use super::*;
use crate::ranking::marker;
use ratatui::buffer::Buffer;
use ratatui::style::Modifier;
use unicode_width::UnicodeWidthStr;

fn buffer(fixture: &mut Fixture, width: u16) -> Buffer {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 14)).unwrap();
    terminal
        .draw(|frame| fixture.picker.view(frame, frame.area()))
        .unwrap();
    terminal.backend().buffer().clone()
}

/// The drawn rows, each underlined run in brackets.
fn marked_at(fixture: &mut Fixture, width: u16) -> Vec<String> {
    let buffer = buffer(fixture, width);
    (0..buffer.area.height)
        .map(|y| {
            let (mut row, mut open, mut x) = (String::new(), false, 0);
            while x < width {
                let cell = &buffer[(x, y)];
                if cell.modifier.contains(Modifier::UNDERLINED) != open {
                    open = !open;
                    row.push(if open { '[' } else { ']' });
                }
                row.push_str(cell.symbol());
                // The cells a wide letter covers hold nothing of their own.
                x += (cell.symbol().width() as u16).max(1);
            }
            if open {
                row.push(']');
            }
            row.trim_end().to_string()
        })
        .filter(|row| !row.is_empty())
        .collect()
}

/// The drawn rows without their descriptions.
fn names(fixture: &mut Fixture) -> Vec<String> {
    marked_at(fixture, 80)
        .iter()
        .map(|row| row.split(" - ").next().unwrap().trim().to_string())
        .collect()
}

fn commands(skills: &[(&str, &str)], query: &str) -> Fixture {
    let mut fixture = fixture();
    with_skills(&mut fixture, skills);
    fixture.opens_after("/");
    types(&mut fixture, query);
    fixture
}

fn files(found: &[&str], query: &str) -> Fixture {
    let mut fixture = fixture();
    fixture.opens_files_after("");
    fixture.finds(found);
    let draft = format!("@{query}");
    fixture.edits(&draft, draft.chars().count());
    fixture
}

#[test]
fn the_occurrence_that_earned_the_group_is_marked() {
    let cases: &[(&str, &str, &[&str])] = &[
        ("rev", "code-review", &["rev"]),
        // a word start wins over an earlier occurrence
        ("rev", "gfreview-rev", &["rev"]),
        ("rev", "gfreview", &["rev"]),
        ("REV", "codeReview", &["Rev"]),
        ("spl", "spec-loop", &["sp", "l"]),
        // every word, in any order, overlaps once
        ("plan spec", "spec-plan", &["spec", "plan"]),
        ("spec pec-p", "spec-plan", &["spec-p"]),
        ("", "spec-plan", &[]),
        ("   ", "spec-plan", &[]),
        // accents that were not typed, composed and combining, and wide letters
        ("uber", "src/Über.rs", &["Über"]),
        ("cafe", "cafe\u{301}.rs", &["cafe\u{301}"]),
        ("rs", "cafe\u{301}.rs", &["rs"]),
        ("rs", "e\u{301}ü.rs", &["rs"]),
        ("本", "docs/日本語.md", &["本"]),
        // clusters of several letters before the match
        ("rs", "👩\u{200d}👩👩.rs", &["rs"]),
        ("rs", "🇫🇷🇩🇪.rs", &["rs"]),
        ("日md", "docs/日本語.md", &["日", "md"]),
    ];

    for &(query, name, expected) in cases {
        let found: Vec<&str> = marker(query)(name)
            .into_iter()
            .map(|range| &name[range])
            .collect();
        assert_eq!(found, expected, "{query:?} in {name:?}");
    }
}

#[test]
fn a_command_marks_its_name_and_neither_the_slash_nor_the_hint() {
    let mut fixture = commands(&[("gfreview", "Look"), ("code-review", "Look")], "rev");

    assert_eq!(names(&mut fixture), ["> /code-[rev]iew", "/gf[rev]iew"]);

    let mut fixture = commands(&[], "re");
    fixture.picker.reload(
        Arc::new(miso_ui_store::test_support::skill_catalog(
            &fixture._root.path().join("hinted"),
            &[("review", "argument-hint: <review>\n")],
        )),
        Default::default(),
        Arc::default(),
    );
    fixture.forwards(PickerKey::Close);
    fixture.opens_after("/");
    types(&mut fixture, "revi");

    assert_eq!(names(&mut fixture), ["> /[revi]ew <review>"]);
}

#[test]
fn a_mark_is_the_accent_underlined_and_stays_so_on_the_selected_row() {
    let mut fixture = commands(&[("gfreview", "Look"), ("code-review", "Look")], "rev");
    let theme = fixture.ui.borrow().select(crate::theme);

    let buffer = buffer(&mut fixture, 60);

    // "> /code-review" and "  /gfreview".
    let (selected, unmarked) = (&buffer[(8, 0)], &buffer[(3, 0)]);
    assert!(
        selected
            .modifier
            .contains(Modifier::UNDERLINED | Modifier::REVERSED)
    );
    assert!(unmarked.modifier.contains(Modifier::REVERSED));
    assert!(!unmarked.modifier.contains(Modifier::UNDERLINED));
    assert_eq!((selected.fg, selected.bg), (unmarked.fg, unmarked.bg));
    let (other, plain) = (&buffer[(5, 1)], &buffer[(3, 1)]);
    assert_eq!(other.fg, theme.accent);
    assert!(other.modifier.contains(Modifier::UNDERLINED));
    assert!(!other.modifier.contains(Modifier::REVERSED));
    assert_eq!(plain.style(), buffer[(4, 1)].style());
    assert!(!plain.modifier.contains(Modifier::UNDERLINED));
}

#[test]
fn rows_found_by_description_and_an_empty_query_mark_nothing() {
    let mut fixture = commands(&[("zeta", "Tidy the changelog")], "changelog");
    assert_eq!(names(&mut fixture), ["> /zeta"]);

    let mut fixture = commands(&[], "");
    assert!(
        marked_at(&mut fixture, 80)
            .iter()
            .all(|row| !row.contains('['))
    );
}

#[test]
fn a_non_ascii_path_marks_the_letters_it_draws() {
    let mut fixture = files(&["docs/日本語/cafe\u{301}-über.md"], "本 cafe uber");

    assert_eq!(
        marked_at(&mut fixture, 60),
        ["> docs/日[本]語/[cafe\u{301}]-[über].md - file"]
    );
    assert_eq!(buffer(&mut fixture, 60), buffer(&mut fixture, 60));
}

#[test]
fn a_path_cut_at_the_edge_keeps_its_marks_on_the_same_letters() {
    let mut fixture = files(&["some/long/directory/target.rs"], "target");

    assert_eq!(
        marked_at(&mut fixture, 26),
        ["> some/long/directory/[targ]"]
    );
}

#[test]
fn an_agent_is_not_marked_and_the_file_of_its_name_is() {
    let mut fixture = fixture();
    fixture.picker.set_agent_catalog(Arc::default());
    fixture.opens_files_after("");
    fixture.finds(&["general"]);

    fixture.edits("@./gen", 6);
    assert_eq!(marked_at(&mut fixture, 60), ["> [gen]eral - file"]);

    fixture.edits("@gen", 4);
    let rows = marked_at(&mut fixture, 60);
    assert!(!rows[0].contains('['), "{rows:?}");
    assert_eq!(rows[1], "  [gen]eral - file");
}
