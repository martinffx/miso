use super::*;

// --- Provider Picker filters the Model Picker (T9) ---

/// What the pickers area shows once the Provider Picker chain is closed: the same model state as
/// the open chains, so an open picker is told apart from a closed one.
fn closed_provider_picker_rows() -> Vec<String> {
    let (mut model, _rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    send_key(&mut model, tuirealm::event::Key::Esc);
    rendered_picker(&mut model)
}

fn missing_openrouter() -> CredentialStatus {
    CredentialStatus::Missing {
        hint: "set OPENROUTER_API_KEY".to_string(),
    }
}

#[test]
fn provider_chain_sends_the_exact_model_id() {
    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    let rows = rendered_picker(&mut model).join("\n");
    assert!(rows.contains("openrouter"), "{rows}");

    send_key(&mut model, tuirealm::event::Key::Down);
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert!(
        rx.try_recv().is_err(),
        "picking a provider sends nothing yet"
    );
    let rows = rendered_picker(&mut model).join("\n");
    assert!(rows.contains("moonshotai/kimi-k3.1-pro"), "{rows}");
    assert!(
        !rows.contains("gpt-6.1-sol"),
        "only the chosen provider's models:\n{rows}"
    );

    send_key(&mut model, tuirealm::event::Key::Enter);
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SetModel("openrouter/moonshotai/kimi-k3.1-pro".parse().unwrap())
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn escape_at_each_provider_step_sends_no_command() {
    let closed = closed_provider_picker_rows();

    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    assert_ne!(
        rendered_picker(&mut model),
        closed,
        "the Provider Picker is open"
    );
    send_key(&mut model, tuirealm::event::Key::Esc);
    assert_eq!(rendered_picker(&mut model), closed);
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert!(rx.try_recv().is_err());

    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    send_key(&mut model, tuirealm::event::Key::Down);
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert_ne!(
        rendered_picker(&mut model),
        closed,
        "the Model Picker is open"
    );
    send_key(&mut model, tuirealm::event::Key::Esc);
    assert_eq!(
        rendered_picker(&mut model),
        closed,
        "Esc drops the whole chain"
    );
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert!(rx.try_recv().is_err());
}

#[test]
fn provider_chain_is_navigable_with_real_keys() {
    use tuirealm::event::Key;
    let closed = closed_provider_picker_rows();

    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    send_key(&mut model, Key::Down);
    send_key(&mut model, Key::Enter);
    assert!(rx.try_recv().is_err(), "picking a provider sends nothing");
    send_key(&mut model, Key::Enter);
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SetModel("openrouter/moonshotai/kimi-k3.1-pro".parse().unwrap())
    );
    assert!(rx.try_recv().is_err());

    // Esc closes the chain at each step and sends nothing.
    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    send_key(&mut model, Key::Esc);
    assert_eq!(rendered_picker(&mut model), closed, "Esc on providers");
    let (mut model, mut rx2) = provider_picker_model(provider_entries(CredentialStatus::Available));
    send_key(&mut model, Key::Down);
    send_key(&mut model, Key::Enter);
    send_key(&mut model, Key::Esc);
    assert_eq!(rendered_picker(&mut model), closed, "Esc on models");
    assert!(rx.try_recv().is_err() && rx2.try_recv().is_err());

    // Once closed, the Composer takes keys again.
    send_key(&mut model, Key::Char('x'));
    assert_eq!(model.composer_text(), "x");

    // Picking a Missing provider also ends the chain and frees the Composer.
    let (mut model, _rx) = provider_picker_model(provider_entries(missing_openrouter()));
    send_key(&mut model, Key::Down);
    send_key(&mut model, Key::Enter);
    send_key(&mut model, Key::Char('y'));
    assert_eq!(model.composer_text(), "y");
}

#[test]
fn missing_provider_hint_renders_and_picking_it_shows_the_error() {
    let (mut model, mut rx) = provider_picker_model(provider_entries(missing_openrouter()));
    let rows = rendered_picker(&mut model).join("\n");
    assert!(rows.contains("set OPENROUTER_API_KEY"), "{rows}");

    send_key(&mut model, tuirealm::event::Key::Down);
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert!(rx.try_recv().is_err(), "a Missing provider sends nothing");
    assert_eq!(
        model.turn_summary(),
        TurnSummary::Error("openrouter has no credential: set OPENROUTER_API_KEY".to_string())
    );
}

#[test]
fn status_bar_holds_through_a_cross_provider_send_then_shows_the_new_id() {
    let (mut model, mut rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    model.publish(snapshot_with_model("openai/gpt-6.1-sol"));
    let before = status_text(&model);
    assert!(before.contains("openai/gpt-6.1-sol"), "{before}");

    send_key(&mut model, tuirealm::event::Key::Down);
    send_key(&mut model, tuirealm::event::Key::Enter);
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert!(matches!(rx.try_recv().unwrap(), Command::SetModel(_)));
    assert_eq!(
        status_text(&model),
        before,
        "no move while the Agent resolves"
    );

    model.publish(snapshot_with_model("openrouter/moonshotai/kimi-k3"));
    assert!(status_text(&model).contains("openrouter/moonshotai/kimi-k3"));
}

#[test]
fn model_picker_lists_the_snapshots_provider_after_a_switch() {
    let (mut model, _rx) = sink_model();
    model.publish(snapshot_with_model("openrouter/moonshotai/kimi-k3"));
    open_picker(&mut model, PickerKind::Models);
    let rows = rendered_picker(&mut model).join("\n");
    // The picker shows the first rows of the OpenRouter catalog, not OpenAI's.
    assert!(rows.contains("anthropic/claude-opus-5.5"), "{rows}");
    assert!(!rows.contains("gpt-6.1-sol"), "{rows}");
}

#[test]
fn status_bar_reverts_after_an_error() {
    let (mut model, mut rx) = sink_model();
    model.publish(snapshot_with_model("openai/gpt-6.1-sol"));
    open_picker(&mut model, PickerKind::Models);
    send_key(&mut model, tuirealm::event::Key::Up);
    send_key(&mut model, tuirealm::event::Key::Enter);
    let Command::SetModel(picked) = rx.try_recv().unwrap() else {
        panic!("expected SetModel")
    };
    assert!(status_text(&model).contains(&picked.to_string()));
    assert!(!status_text(&model).contains("openai/gpt-6.1-sol"));

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "switch failed".into(),
            ))
    });
    assert!(status_text(&model).contains("openai/gpt-6.1-sol"));
    assert!(!status_text(&model).contains(&picked.to_string()));
}

#[test]
fn the_current_model_is_read_when_a_provider_is_chosen_not_when_the_chain_opens() {
    let (mut model, _rx) = provider_picker_model(provider_entries(CredentialStatus::Available));
    model.publish(snapshot_with_model("openai/gpt-6.1-sol"));

    send_key(&mut model, tuirealm::event::Key::Enter);
    let rows = rendered_picker(&mut model).join("\n");
    assert!(rows.contains("gpt-6.1-sol"), "{rows}");
}
