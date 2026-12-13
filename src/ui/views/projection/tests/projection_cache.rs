use super::*;
use crate::agent::types::{apply_decider, apply_response_text, apply_start_assistant_turn};

fn long_session_with_streaming_tail() -> Session {
    let mut session = Session::default();
    for index in 0..4 {
        session
            .turns_mut_for_test()
            .push(user_turn(Uuid::new_v4(), &format!("question {index}")));
        session.turns_mut_for_test().push(assistant_turn(
            TurnStatus::Finalized,
            &[&format!("answer {index}\nwith a second line")],
        ));
    }
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "last question"));
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "first line\nsecond").unwrap();
    session
}

#[test]
fn a_finished_turn_is_not_reprojected_when_only_the_in_flight_turn_changes() {
    let theme = default_theme();
    let mut cache = TurnRenderCache::default();
    let mut session = long_session_with_streaming_tail();
    let turns = session.turns().len();

    render_session_cached(
        &session,
        RenderContext {
            theme: &theme,
            width: 40,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
        },
        &HashMap::new(),
        true,
        &mut cache,
    );
    assert_eq!(cache.projected, turns);

    apply_response_text(&mut session, " line grows").unwrap();
    cache.projected = 0;
    render_session_cached(
        &session,
        RenderContext {
            theme: &theme,
            width: 40,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
        },
        &HashMap::new(),
        true,
        &mut cache,
    );
    assert_eq!(cache.projected, 1, "only the in-flight turn is projected");

    // Nothing changed: every turn is replayed.
    cache.projected = 0;
    render_session_cached(
        &session,
        RenderContext {
            theme: &theme,
            width: 40,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
        },
        &HashMap::new(),
        true,
        &mut cache,
    );
    assert_eq!(cache.projected, 0);

    // A new width invalidates every turn.
    render_session_cached(
        &session,
        RenderContext {
            theme: &theme,
            width: 30,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
        },
        &HashMap::new(),
        true,
        &mut cache,
    );
    assert_eq!(cache.projected, turns);
}

#[test]
fn an_unchanged_turn_shares_its_segment_across_renders() {
    let theme = default_theme();
    let mut cache = TurnRenderCache::default();
    let mut session = long_session_with_streaming_tail();

    let first = render_session_cached(
        &session,
        RenderContext {
            theme: &theme,
            width: 40,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
        },
        &HashMap::new(),
        true,
        &mut cache,
    );
    apply_response_text(&mut session, " line grows").unwrap();
    let second = render_session_cached(
        &session,
        RenderContext {
            theme: &theme,
            width: 40,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
        },
        &HashMap::new(),
        true,
        &mut cache,
    );

    let last = first.segments.len() - 1;
    for index in 0..last {
        assert!(
            std::sync::Arc::ptr_eq(&first.segments[index], &second.segments[index]),
            "segment {index} was copied"
        );
    }
    assert!(!std::sync::Arc::ptr_eq(
        &first.segments[last],
        &second.segments[last]
    ));
}

#[test]
fn cached_output_is_identical_to_uncached_output() {
    let theme = default_theme();
    let mut cache = TurnRenderCache::default();
    let mut session = long_session_with_streaming_tail();
    for delta in ["", " more text\nand", " a third line\n\nend"] {
        apply_response_text(&mut session, delta).unwrap();
        for width in [40, 25, 40] {
            let cached = render_session_cached(
                &session,
                RenderContext {
                    theme: &theme,
                    width,
                    thinking_tick: 0,
                    verbosity: Verbosity::Verbose,
                },
                &HashMap::new(),
                true,
                &mut cache,
            );
            let plain = render_session_lines_with_style_and_tick(
                &session,
                &theme,
                width,
                0,
                Verbosity::Verbose,
            );
            assert_eq!(line_texts_of(&cached), line_texts_of(&plain));
            assert_eq!(cached.stable_line_count, plain.stable_line_count);
            assert_eq!(cached.boundary, plain.boundary);
        }
    }
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
    let cached = render_session_cached(
        &session,
        RenderContext {
            theme: &theme,
            width: 40,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
        },
        &HashMap::new(),
        true,
        &mut cache,
    );
    let plain =
        render_session_lines_with_style_and_tick(&session, &theme, 40, 0, Verbosity::Verbose);
    assert_eq!(line_texts_of(&cached), line_texts_of(&plain));
    assert_eq!(cached.stable_line_count, plain.stable_line_count);
    assert_eq!(cached.boundary, plain.boundary);
}

fn line_texts_of(rendered: &RenderedSession) -> Vec<String> {
    rendered
        .to_vec()
        .iter()
        .map(|line| line.to_string())
        .collect()
}
