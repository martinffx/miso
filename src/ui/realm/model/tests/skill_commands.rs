use super::*;

#[test]
fn skill_picker_inserts_without_submitting_and_shows_hints_and_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut opts = ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    opts.agent = AgentStore::detached().with_sink(tx);
    opts.selection_metadata.skills = test_skills(root.path());
    let mut model = Model::new_test(opts).unwrap();
    model.open_picker(PickerKind::Commands);
    // The ten built-ins fill the picker window, so narrow to the Skills first; every test
    // skill shares the description "Review code", so the negative checks can fail.
    for ch in "review code".chars() {
        model.update(UiMsg::PickerAppend(ch));
    }
    let rows = rendered_picker(&mut model);
    let text = rows.join("\n");
    for _ in 0.."review code".len() {
        model.update(UiMsg::PickerBackspace);
    }
    assert!(text.contains("/skill:help"), "{text}");
    assert!(
        !text.contains("hidden") && !text.contains("broken"),
        "{text}"
    );
    // The built-ins and the first Skill fill the picker window; narrow to find the next.
    for ch in "review".chars() {
        model.update(UiMsg::PickerAppend(ch));
    }
    let rows = rendered_picker(&mut model);
    for _ in 0.."review".len() {
        model.update(UiMsg::PickerBackspace);
    }
    let review_row = rows
        .iter()
        .find(|row| row.contains("/review"))
        .expect("skill in picker");
    assert!(review_row.contains("Review code"), "{review_row}");
    assert!(review_row.contains("<path>"), "{review_row}");
    for ch in "<path>".chars() {
        model.update(UiMsg::PickerAppend(ch));
    }
    model.update(UiMsg::PickerSelect);
    assert_eq!(model.composer_text(), "/review ");
    assert!(
        !frame_text(&mut model).contains("/skill:help"),
        "selecting must close the picker"
    );
    assert!(
        rx.try_recv().is_err(),
        "selecting a Skill only edits the Composer"
    );
    let banner = line_texts(&crate::ui::views::banner::lines(
        &model.selection_metadata.provider_profile,
        &model.selection_metadata.current_model,
        &model.selection_metadata.current_working_directory,
        &model.selection_metadata.current_theme,
        &model.selection_metadata.skills,
    ));
    assert!(
        banner
            .iter()
            .any(|line| line.contains("Skill") && line.contains("broken"))
    );
}

#[test]
fn skill_submissions_are_sent_raw_for_the_agent_to_resolve() {
    let root = tempfile::tempdir().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut opts = ModelOpts::test(crate::ui::theme::default_theme());
    opts.agent = AgentStore::detached().with_sink(tx);
    opts.selection_metadata.skills = test_skills(root.path());
    let mut model = Model::<RealmTerminal>::new_test(opts).unwrap();
    // Even a disabled Skill is sent: only the Agent decides, and rejects it there.
    for text in ["/hidden", "/skill:help @file arguments"] {
        model.submit_composer(text.into());
        let Command::SubmitComposer {
            submission_id,
            text: sent,
        } = rx.try_recv().unwrap()
        else {
            panic!("submission")
        };
        assert_eq!(sent, text);
        model.fail_published(
            submission_id,
            crate::agent::protocol::SubmissionError::SkillNotUserInvocable("hidden".into()).into(),
        );
    }
}
