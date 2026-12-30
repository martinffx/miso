//! The accent on recognised tokens, and the argument hint drawn after the text.

use super::*;
use miso_ui_components::theme::{colors, resolve};
use ratatui::buffer::Buffer;

/// A Composer with the Skills `review` (hint `<path>`) and `hidden` (not user-invocable).
fn highlighting_composer() -> Composer {
    let root = tempfile::tempdir().unwrap();
    let skills = miso_ui_store::test_support::skill_catalog(
        root.path(),
        &[
            ("review", "argument-hint: \"<path>\"\n"),
            ("hidden", "user-invocable: false\n"),
            ("help", ""),
        ],
    );
    Composer::over(
        miso_ui_store::test_support::detached(),
        ComposerStore::new(Arc::new(skills)),
    )
}

/// Each text row's accent-coloured runs, past the `> ` gutter.
fn accented(buffer: &Buffer) -> Vec<String> {
    let accent = resolve("default").accent;
    let area = buffer.area();
    let mut runs = Vec::new();
    for row in 1..area.height - 1 {
        let mut run = String::new();
        for column in 2..area.width {
            if buffer[(column, row)].fg == accent {
                run.push_str(buffer[(column, row)].symbol());
            } else if !run.is_empty() {
                runs.push(std::mem::take(&mut run));
            }
        }
        if !run.is_empty() {
            runs.push(run);
        }
    }
    runs
}

fn draw(composer: &mut Composer, width: u16) -> Buffer {
    let height = composer.desired_height(width) + 2;
    render_composer_buffer(composer, width, height)
}

fn accents_of(text: &str) -> Vec<String> {
    let mut composer = highlighting_composer();
    load(&mut composer, text);
    accented(&draw(&mut composer, 80))
}

#[test]
fn a_leading_built_in_or_invocable_skill_is_accented_and_its_arguments_are_not() {
    assert_eq!(accents_of("/help"), ["/help"]);
    assert_eq!(accents_of("/review the code"), ["/review"]);
    assert_eq!(accents_of("/skill:help me"), ["/skill:help"]);
}

#[test]
fn other_slash_text_is_not_accented() {
    for text in ["/unknown", "/hidden", " /help", "say /review", "/"] {
        assert!(accents_of(text).is_empty(), "{text}");
    }
}

#[test]
fn every_agent_and_file_reference_is_accented() {
    assert_eq!(
        accents_of("ask @general to read @src/a.rs, @\"a b.rs\" and @src/a.rs."),
        ["@general", "@src/a.rs", "@\"a b.rs\"", "@src/a.rs."]
    );
}

#[test]
fn what_is_not_a_reference_is_not_accented() {
    assert!(accents_of("a@b.com @../up @/abs @ @\"open").is_empty());
}

#[test]
fn a_shell_draft_has_no_accent() {
    let mut composer = highlighting_composer();
    load(&mut composer, "!cat @a.rs");

    assert!(accented(&draw(&mut composer, 40)).is_empty());
}

#[test]
fn ranges_follow_multibyte_text_and_newlines() {
    assert_eq!(accents_of("é日本 @ü.rs x\nü\n日 @b.rs"), ["@ü.rs", "@b.rs"]);
}

#[test]
fn a_token_that_wraps_is_accented_on_both_rows() {
    let mut composer = highlighting_composer();
    load(&mut composer, "@abcdefghij.rs z");

    let buffer = draw(&mut composer, 10);

    // The `@` is a word of its own, so the wrap falls after it.
    assert_eq!(accented(&buffer), ["@", "abcdefg", "hij.rs"]);
}

#[test]
fn accents_follow_edits_and_the_theme() {
    let mut composer = highlighting_composer();
    load(&mut composer, "@a.r");
    assert_eq!(accented(&draw(&mut composer, 20)), ["@a.r"]);
    composer.on(&key(Key::Char('s')));
    assert_eq!(accented(&draw(&mut composer, 20)), ["@a.rs"]);

    composer
        .ui
        .borrow_mut()
        .dispatch(UiAction::Theme(ThemeName::Catppuccin));
    let buffer = draw(&mut composer, 20);

    assert_eq!(buffer[(2, 1)].fg, colors(ThemeName::Catppuccin).accent);
}

#[test]
fn drawing_highlights_twice_gives_the_same_buffer() {
    let mut composer = highlighting_composer();
    load(&mut composer, "/review ");

    assert_eq!(draw(&mut composer, 30), draw(&mut composer, 30));
}

#[test]
fn the_argument_hint_is_muted_after_the_text() {
    let mut composer = highlighting_composer();
    load(&mut composer, "/review");

    let buffer = draw(&mut composer, 30);

    assert_eq!(buffer_row_string(&buffer, 1).trim_end(), "> /review <path>");
    assert_eq!(buffer_row_string(&buffer, 2), "─".repeat(30));
    let muted = colors(ThemeName::Default).muted.fg;
    assert_eq!(Some(buffer[(10, 1)].fg), muted);
    assert_eq!(composer_text(&composer), "/review");
}

#[test]
fn the_argument_hint_goes_once_an_argument_is_typed() {
    let mut composer = highlighting_composer();
    load(&mut composer, "/review ");
    assert!(buffer_row_string(&draw(&mut composer, 30), 1).contains("<path>"));

    composer.on(&key(Key::Char('x')));

    assert!(!buffer_row_string(&draw(&mut composer, 30), 1).contains("<path>"));
}

#[test]
fn the_argument_hint_is_cut_to_the_row_and_dropped_when_there_is_no_room() {
    let mut composer = highlighting_composer();
    load(&mut composer, "/review");

    let cut = draw(&mut composer, 13);
    assert_eq!(buffer_row_string(&cut, 1), "> /review <pa");

    let full = draw(&mut composer, 10);
    assert_eq!(buffer_row_string(&full, 1), "> /review ");
}

#[test]
fn the_argument_hint_follows_the_last_row_and_hides_when_the_end_is_scrolled_away() {
    let mut composer = highlighting_composer();
    load(&mut composer, "/review\n\n");

    let shown = draw(&mut composer, 30);
    assert_eq!(buffer_row_string(&shown, 3).trim(), "<path>");

    // Two text rows, with the cursor moved back to the top of the three.
    composer.on(&key(Key::Up));
    composer.on(&key(Key::Up));
    let scrolled = render_composer_buffer(&mut composer, 30, 4);
    assert!(!buffer_row_string(&scrolled, 1).contains("<path>"));
    assert!(!buffer_row_string(&scrolled, 2).contains("<path>"));
}

#[test]
fn the_argument_hint_is_never_submitted() {
    let wire = miso_ui_store::agent::remote::fake::FakeConnection::default();
    let root = tempfile::tempdir().unwrap();
    let skills = miso_ui_store::test_support::skill_catalog(
        root.path(),
        &[("review", "argument-hint: \"<path>\"\n")],
    );
    let mut composer = Composer::over(
        miso_ui_store::test_support::detached_over(&wire),
        ComposerStore::new(Arc::new(skills)),
    );
    let mut rx = miso_ui_store::test_support::ActionReceiver::over(wire);
    load(&mut composer, "/review");
    draw(&mut composer, 30);

    composer.on(&key(Key::Enter));

    let Ok(Action::SubmitComposer { text, .. }) = rx.try_recv() else {
        panic!("expected a submission");
    };
    assert_eq!(text, "/review");
}
