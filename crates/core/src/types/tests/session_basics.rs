use super::*;
use crate::types::InterruptCause;
use crate::types::apply_decider;

#[test]
fn user_message_new() {
    let msg = UserMessage::new("hello");

    assert_eq!(msg.content, "hello");
}

#[test]
fn session_default_is_empty() {
    let session = Session::default();
    assert_ne!(session.id, Uuid::nil());
    assert!(session.turns.is_empty());
    assert!(session.pending_user_turn_id().is_none());
    assert_eq!(
        session.settings.model,
        crate::config::Config::default().model
    );
}

#[test]
fn session_default_ids_are_unique() {
    let first = Session::default();
    let second = Session::default();

    assert_ne!(first.id, second.id);
}

#[test]
fn with_settings_preserves_requested_model() {
    let session = Session::with_settings(CallSettings::with_model(
        "openrouter/custom/model".parse().unwrap(),
    ));

    assert_eq!(
        session.settings().model,
        "openrouter/custom/model".parse().unwrap()
    );
}

#[test]
fn create_pending_user_turn_creates_pending_user_turn() {
    let mut session = Session::default();

    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();

    assert_eq!(session.pending_user_turn_id(), Some(turn_id));
    assert_eq!(session.turns.len(), 1);
    assert_eq!(user_turn_items(&session.turns[0]), Some(vec!["hello"]));
    let Turn::User(user) = &*session.turns[0] else {
        panic!("expected user turn");
    };
    assert_eq!(user.started_at(), user.ended_at());
    assert_eq!(user.status(), UserTurnStatus::Pending);
}

#[test]
fn session_serde_omits_runtime_settings() {
    let base = Utc::now();
    let session = Session {
        kind: SessionKind::root(),
        runtime: Arc::default(),
        active_plan: None,
        todos: imbl::Vector::new(),
        usage: SessionUsage::default(),
        continuation: Continuation::default(),
        mode: None,
        id: Uuid::new_v4(),
        turns: arcs(vec![
            Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                base,
                &["hello"],
                UserTurnStatus::Done,
            )),
            Turn::Assistant({
                let mut assistant = AssistantTurn::for_test(
                    TurnStatus::Finalized,
                    base,
                    vec![response_item("world")],
                );
                assistant.set_status_for_test(AssistantTurnStatus::Finalized {
                    ended_at: base + Duration::seconds(1),
                });
                assistant
            }),
        ]),
        settings: CallSettings::with_model("openai/gpt-5.5".parse().unwrap()),
        intake: UserTurnIntake::default(),
        oversized: Default::default(),
        live: LiveState::default(),
    };

    let json = serde_json::to_string(&session).unwrap();
    let round_trip = Session::from_json_for_test(&json).unwrap();

    assert!(!json.contains("settings"));
    assert_eq!(round_trip.id(), session.id());
    assert_eq!(round_trip.turns(), session.turns());
    assert_eq!(round_trip.settings(), &CallSettings::default());
}

#[test]
fn session_serde_accepts_records_without_runtime_settings() {
    let json = serde_json::json!({
        "kind": { "Root": {} },
        "id": Uuid::nil(),
        "turns": []
    });

    let session = Session::from_value_for_test(json).unwrap();

    assert_eq!(session.id(), Uuid::nil());
    assert_eq!(session.settings(), &CallSettings::default());
}

/// `kind` is required, so a delegated child can never load as a root because
/// its `delegation` key went missing.
#[test]
fn session_without_a_kind_is_rejected() {
    let error = Session::from_value_for_test(serde_json::json!({"id": Uuid::nil(), "turns": []}))
        .unwrap_err();

    assert!(error.contains("missing field `kind`"), "{error}");
}

#[test]
fn session_kind_round_trips_every_variant() {
    use crate::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
    let delegated = SessionKind::Delegated(Arc::new(DelegationMetadata::new(
        Uuid::new_v4(),
        "spawn-1".into(),
        "general".into(),
        None,
        DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "Inspect".into(),
        },
        "Inspection".into(),
    )));
    for kind in [SessionKind::root(), delegated] {
        let encoded = serde_json::to_value(&kind).unwrap();
        assert_eq!(
            serde_json::from_value::<SessionKind>(encoded).unwrap(),
            kind
        );
    }
    assert_eq!(
        serde_json::to_value(SessionKind::root()).unwrap(),
        serde_json::json!({ "Root": {} })
    );
}

#[test]
fn assistant_turn_status_round_trips_every_variant_and_needs_ended_at_when_terminal() {
    let ended_at = Utc::now();
    for status in [
        AssistantTurnStatus::Streaming,
        AssistantTurnStatus::AwaitingToolResponse,
        AssistantTurnStatus::Finalized { ended_at },
    ]
    .into_iter()
    .chain(
        [
            InterruptCause::UserStop,
            InterruptCause::Steering,
            InterruptCause::ProviderFailure,
            InterruptCause::Restart,
        ]
        .map(|cause| AssistantTurnStatus::Interrupted { ended_at, cause }),
    ) {
        let encoded = serde_json::to_value(status).unwrap();
        assert_eq!(
            serde_json::from_value::<AssistantTurnStatus>(encoded).unwrap(),
            status
        );
    }
    assert_eq!(
        serde_json::to_value(AssistantTurnStatus::Streaming).unwrap(),
        serde_json::json!("Streaming")
    );
    // A line written before causes were recorded reads as a user stop.
    let old = serde_json::json!({"Interrupted": {"ended_at": ended_at}});
    assert_eq!(
        serde_json::from_value::<AssistantTurnStatus>(old).unwrap(),
        AssistantTurnStatus::Interrupted {
            ended_at,
            cause: InterruptCause::UserStop
        }
    );
    // A terminal status without its `ended_at` is not a value of the type.
    for raw in [
        serde_json::json!("Finalized"),
        serde_json::json!({"Interrupted": {}}),
    ] {
        serde_json::from_value::<AssistantTurnStatus>(raw.clone())
            .expect_err(&format!("expected {raw} to be rejected"));
    }
}
