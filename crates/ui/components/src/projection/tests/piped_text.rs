use super::*;
use crate::transcript::cache::{TranscriptCache, TranscriptProps};
use crate::transcript::position::Position;
use miso_core::types::{PipedText, UserMessage, apply_decider};
use ratatui::{buffer::Buffer, layout::Rect, text::Text, widgets::Widget};

const NOTE: &str = "⏺ Piped text";
const PIPED: &str = "SECRET first\n\u{1b}[31mSECRET second\n";

fn session_with(content: &str, piped: Option<&str>) -> Session {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage {
            content: content.into(),
            skill_request: None,
            piped: piped.map(|text| PipedText::parse(text).unwrap()),
            plan: None,
        })
    })
    .unwrap();
    session
}

fn rows(session: &Session, width: u16, verbosity: Verbosity) -> Vec<Line<'static>> {
    render_session_lines_with_verbosity(&session.into(), &default_theme(), width, verbosity)
        .to_vec()
}

#[test]
fn the_note_shows_under_the_prompt_only_on_a_turn_with_piped_text() {
    for verbosity in Verbosity::ALL {
        assert_eq!(
            trimmed_line_texts(&rows(
                &session_with("review this", Some(PIPED)),
                40,
                verbosity
            )),
            ["> review this", NOTE]
        );
        assert_eq!(
            trimmed_line_texts(&rows(&session_with("review this", None), 40, verbosity)),
            ["> review this"]
        );
    }
}

#[test]
fn piped_text_never_appears_in_the_transcript() {
    let session = session_with("review this", Some(PIPED));
    for verbosity in Verbosity::ALL {
        let text = line_texts(&rows(&session, 80, verbosity)).join("\n");
        assert!(text.contains(NOTE), "{text:?}");
        assert!(!text.contains("SECRET"), "{text:?}");
        assert!(!text.contains('\u{1b}'), "{text:?}");
    }
}

/// Below the note's own 12 columns the terminal clips it, as it does every card's header.
#[test]
fn the_note_fits_narrow_widths() {
    let session = session_with("hi", Some(PIPED));
    for width in [12, 13, 20] {
        let rows = rows(&session, width, Verbosity::Quiet);
        assert_eq!(trimmed_line_texts(&rows), ["> hi", NOTE], "{width}");
        assert!(
            rows.iter().all(|row| row.width() <= usize::from(width)),
            "{width}: {rows:?}"
        );
    }
    for width in [4, 11] {
        let rows = rows(&session, width, Verbosity::Quiet);
        let notes = rows.iter().filter(|row| row.to_string().contains('⏺'));
        assert_eq!(notes.count(), 1, "{width}: {rows:?}");
        assert!(rows.last().unwrap().to_string().starts_with('⏺'));
    }
}

#[test]
fn drawing_the_note_twice_gives_the_same_buffer() {
    let session = session_with("review this", Some(PIPED));
    let draw = || {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 40, 4));
        Text::from(rows(&session, 40, Verbosity::Quiet)).render(buffer.area, &mut buffer);
        buffer
    };
    let first = draw();
    assert!(format!("{first:?}").contains(NOTE));
    assert_eq!(first, draw());
}

/// The note is a block of its own, so a view held on it does not jump to the prompt.
#[test]
fn a_view_held_on_the_note_stays_on_it() {
    let mut session = session_with("one\ntwo\nthree", Some(PIPED));
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Finalized, &["a\nb\nc\nd\ne\nf"]));
    let mut cache = TranscriptCache::default();
    let layout = cache.lay_out(TranscriptProps {
        session: session.into(),
        theme: default_theme(),
        width: 40,
        thinking_tick: 0,
        verbosity: Verbosity::Quiet,
        opened: None,
        clock_secs: None,
        thinking_clock_secs: None,
        send_key: None,
        edges: Default::default(),
    });

    // Three rows of prompt, the note, a blank row and six of answer: eleven, so the last window
    // of three starts at row 8 and the note is five rows above it.
    let held = layout.scroll(Position::Latest, 3, -5);

    let top = layout.rows(held, 3)[0].to_string();
    assert_eq!(top.trim_end(), NOTE);
}
