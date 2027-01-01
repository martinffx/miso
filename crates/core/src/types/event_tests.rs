use super::super::*;
use super::*;
use crate::project::SessionOrigin;

#[path = "event_tests/upserts.rs"]
mod upserts;

#[test]
fn acp_runtime_is_fixed_before_the_first_turn_and_survives_a_snapshot() {
    let provider = crate::config::ProviderId::new("cursor").unwrap();
    let session_id = AcpSessionId::try_from("opaque / x:y".to_owned()).unwrap();
    let mut session = Session::default();
    let decision = session
        .bind_acp(provider.clone(), session_id.clone())
        .unwrap();
    let event = decision.events()[0].clone();
    session = session.update(&event).unwrap();
    assert_eq!(
        session.runtime(),
        &SessionRuntime::Acp {
            provider,
            session_id
        }
    );
    assert!(session.update(&event).is_err());
    assert!(
        session
            .update(&SessionEvent::SessionSet(SessionField::Runtime(
                SessionRuntime::Native
            )))
            .is_err()
    );
    let established = session_of(vec![Turn::Summary(SummaryTurn::for_test(
        Utc::now(),
        "saved",
    ))]);
    assert!(established.update(&event).is_err());
    let value = session.durable_value().unwrap();
    assert_eq!(
        Session::from_value_for_test(value.clone())
            .unwrap()
            .runtime(),
        session.runtime()
    );
    let other = "another/default".parse::<ModelId>().unwrap();
    assert!(
        session
            .update(&SessionEvent::SessionSet(SessionField::Model(Some(other))))
            .is_err()
    );
    let mut mismatch = value.clone();
    mismatch["kind"]["Root"]["model"] = "another/default".into();
    assert!(Session::from_value_for_test(mismatch).is_err());
    for (key, bad) in [
        ("provider", ""),
        ("provider", "bad/id"),
        ("session_id", ""),
        ("session_id", "  "),
        ("command", "sh"),
    ] {
        let mut invalid = value.clone();
        invalid["runtime"]["Acp"][key] = bad.into();
        assert!(Session::from_value_for_test(invalid).is_err(), "{key}");
    }
}

fn arcs<T: Clone>(values: Vec<T>) -> imbl::Vector<Arc<T>> {
    values.into_iter().map(Arc::new).collect()
}

fn item_ids(turn: &Turn) -> Vec<ItemId> {
    turn.as_assistant()
        .unwrap()
        .items
        .iter()
        .map(|item| crate::types::event::item_id(item))
        .collect()
}

fn response(text: &str) -> (ItemId, Item) {
    let item = ResponseItem::for_test(text);
    (item.id, Item::Response(item))
}

fn assistant(status: TurnStatus, items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, Utc::now(), items))
}

fn session_of(turns: Vec<Turn>) -> Session {
    Session::with_turns_for_test(turns)
}

fn tool(call_id: &str) -> Item {
    Item::Tool(
        ToolItem::fixture(
            "read",
            "{}",
            ToolItemStatus::Completed,
            Some(fixture_tool_result(
                ToolItemStatus::Completed,
                "done".into(),
            )),
        )
        .with_origin(ToolItemOrigin::provider("fc_1", call_id.to_string())),
    )
}

fn user_snapshot_tool(call_id: &str) -> ToolItem {
    ToolItem::fixture(
        "read",
        "{}",
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            "done".into(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context(call_id.to_string()))
}

fn user(status: UserTurnStatus, tool_items: Vec<ToolItem>) -> Turn {
    let now = Utc::now();
    Turn::User(UserTurn {
        id: Uuid::new_v4(),
        started_at: now,
        ended_at: now,
        items: arcs(vec![UserItem {
            text: "hello".into(),
            skill_request: None,
            piped: None,
            plan: None,
        }]),
        tool_items: arcs(tool_items),
        status,
    })
}

fn upsert_after(turn: &Turn, after: Option<TurnId>) -> SessionEvent {
    SessionEvent::TurnUpserted {
        turn: TurnHeader::from(turn),
        after,
    }
}

fn upsert(turn: &Turn) -> SessionEvent {
    SessionEvent::TurnUpserted {
        turn: TurnHeader::from(turn),
        after: None,
    }
}

fn item_upsert(turn: &Turn, after: Option<ItemId>, item: Item) -> SessionEvent {
    SessionEvent::ItemUpserted {
        turn_id: turn.id(),
        after,
        item: Box::new(item),
    }
}

fn ids(session: &Session) -> Vec<TurnId> {
    session.turns().iter().map(|turn| turn.id()).collect()
}

#[test]
fn upserting_a_turn_inserts_a_new_one_after_after_and_replaces_an_existing_one_by_id() {
    let first = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let second = Turn::Summary(SummaryTurn::for_test(Utc::now(), "two"));
    let session = session_of(vec![first.clone()]);

    let session = session
        .update(&upsert_after(&second, Some(first.id())))
        .unwrap();
    assert_eq!(ids(&session), vec![first.id(), second.id()]);

    let Turn::Summary(old) = &first else {
        unreachable!()
    };
    let edited = Turn::Summary(SummaryTurn {
        summary: "edited".into(),
        ..old.clone()
    });
    let session = session.update(&upsert(&edited)).unwrap();
    assert_eq!(ids(&session), vec![first.id(), second.id()]);
    assert_eq!(*session.turns()[0], edited);
}

#[test]
fn a_new_turn_goes_first_when_after_is_none_and_an_existing_turn_ignores_after() {
    let first = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let second = Turn::Summary(SummaryTurn::for_test(Utc::now(), "two"));
    let session = session_of(vec![first.clone()]);

    let session = session.update(&upsert_after(&second, None)).unwrap();
    assert_eq!(ids(&session), vec![second.id(), first.id()]);

    // `after` is only for a new turn: an existing one keeps its place.
    let session = session
        .update(&upsert_after(&second, Some(first.id())))
        .unwrap();
    assert_eq!(ids(&session), vec![second.id(), first.id()]);
}

#[test]
fn a_new_turn_after_an_unknown_turn_is_rejected() {
    let turn = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let result = Session::default().update(&upsert_after(&turn, Some(Uuid::new_v4())));
    assert!(matches!(result, Err(ApplyError::UnknownTurn(_))));
}

#[test]
fn a_new_turn_goes_past_an_assistant_turn_that_is_not_logged_yet() {
    let user = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let streaming = assistant(TurnStatus::Streaming, vec![]);
    let later = Turn::Summary(SummaryTurn::for_test(Utc::now(), "two"));
    let session = session_of(vec![user.clone(), streaming.clone()]);

    let session = session
        .update(&upsert_after(&later, Some(user.id())))
        .unwrap();

    assert_eq!(ids(&session), vec![user.id(), streaming.id(), later.id()]);
}

#[test]
fn turn_upserted_omits_after_when_none_and_round_trips_with_and_without_it() {
    let turn = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let without = serde_json::to_value(upsert_after(&turn, None)).unwrap();
    assert!(without.get("after").is_none());
    let back: SessionEvent = serde_json::from_value(without).unwrap();
    assert_eq!(back, upsert_after(&turn, None));

    let with = upsert_after(&turn, Some(Uuid::new_v4()));
    let json = serde_json::to_value(&with).unwrap();
    assert!(json.get("after").is_some());
    assert_eq!(serde_json::from_value::<SessionEvent>(json).unwrap(), with);
}

#[test]
fn an_assistant_turn_header_upsert_keeps_the_items_already_held() {
    let (response_id, text) = response("hello");
    let held = assistant(TurnStatus::Streaming, vec![text]);
    let session = session_of(vec![held.clone()]);

    let Turn::Assistant(held_turn) = &held else {
        unreachable!()
    };
    let header = Turn::Assistant(AssistantTurn {
        items: imbl::Vector::new(),
        status: AssistantTurnStatus::Finalized {
            ended_at: held_turn.started_at,
        },
        ..held_turn.clone()
    });
    let session = session.update(&upsert(&header)).unwrap();

    let turn = session.turns()[0].as_assistant().unwrap();
    assert_eq!(turn.status(), TurnStatus::Finalized);
    assert_eq!(item_ids(&session.turns()[0]), vec![response_id]);
}

#[test]
fn a_user_turn_header_upsert_keeps_the_snapshot_tool_items_already_held() {
    let held = user(UserTurnStatus::Ready, vec![user_snapshot_tool("call_a")]);
    let session = session_of(vec![held.clone()]);

    let Turn::User(held_turn) = &held else {
        unreachable!()
    };
    let header = Turn::User(UserTurn {
        tool_items: imbl::Vector::new(),
        status: UserTurnStatus::Done,
        ..held_turn.clone()
    });
    let session = session.update(&upsert(&header)).unwrap();

    let turn = session.turns()[0].as_user().unwrap();
    assert_eq!(turn.status(), UserTurnStatus::Done);
    assert_eq!(turn.tool_items().len(), 1);
}

#[test]
fn an_item_upsert_places_a_new_item_after_after_or_first_when_none() {
    let (a, item_a) = response("a");
    let (b, item_b) = response("b");
    let turn = assistant(TurnStatus::Streaming, vec![item_a, item_b]);
    let session = session_of(vec![turn.clone()]);

    let (c, item_c) = response("c");
    let session = session
        .update(&item_upsert(&turn, Some(a), item_c))
        .unwrap();
    assert_eq!(item_ids(&session.turns()[0]), vec![a, c, b]);

    let (d, item_d) = response("d");
    let session = session.update(&item_upsert(&turn, None, item_d)).unwrap();
    assert_eq!(item_ids(&session.turns()[0]), vec![d, a, c, b]);

    // Replacing an existing item keeps its place whatever `after` says.
    let replacement = Item::Response(ResponseItem {
        id: a,
        text: "a2".into(),
    });
    let session = session
        .update(&item_upsert(&turn, Some(b), replacement))
        .unwrap();
    assert_eq!(item_ids(&session.turns()[0]), vec![d, a, c, b]);
    let Item::Response(response) = &*session.turns()[0].as_assistant().unwrap().items[1] else {
        unreachable!()
    };
    assert_eq!(response.text(), "a2");
}

#[test]
fn an_item_upsert_into_a_user_turn_adds_a_snapshot_tool_item_and_refuses_other_items() {
    let turn = user(UserTurnStatus::Ready, vec![]);
    let session = session_of(vec![turn.clone()]);

    let tool_item = user_snapshot_tool("call_a");
    let session = session
        .update(&item_upsert(&turn, None, Item::Tool(tool_item)))
        .unwrap();
    assert_eq!(session.turns()[0].as_user().unwrap().tool_items().len(), 1);

    let (_, text) = response("not a tool");
    assert!(matches!(
        session.update(&item_upsert(&turn, None, text)),
        Err(ApplyError::NotAToolItem(_))
    ));
}

#[test]
fn removing_then_upserting_a_turn_moves_it_to_the_end() {
    let first = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let second = Turn::Summary(SummaryTurn::for_test(Utc::now(), "two"));
    let session = session_of(vec![first.clone(), second.clone()]);

    let session = session
        .update(&SessionEvent::TurnRemoved {
            turn_id: first.id(),
        })
        .unwrap()
        .update(&upsert_after(&first, Some(second.id())))
        .unwrap();

    assert_eq!(ids(&session), vec![second.id(), first.id()]);
}

#[test]
fn an_unknown_turn_or_item_id_is_rejected() {
    let (a, item_a) = response("a");
    let turn = assistant(TurnStatus::Streaming, vec![item_a]);
    let session = session_of(vec![turn.clone()]);
    let stranger = Turn::Summary(SummaryTurn::for_test(Utc::now(), "x"));

    let removed = session.update(&SessionEvent::TurnRemoved {
        turn_id: stranger.id(),
    });
    assert!(matches!(removed, Err(ApplyError::UnknownTurn(_))));

    let into_unknown_turn = session.update(&item_upsert(&stranger, None, response("b").1));
    assert!(matches!(into_unknown_turn, Err(ApplyError::UnknownTurn(_))));

    let after_unknown_item =
        session.update(&item_upsert(&turn, Some(Uuid::new_v4()), response("b").1));
    assert!(matches!(
        after_unknown_item,
        Err(ApplyError::UnknownItem(_))
    ));

    let into_turn_without_items = session_of(vec![stranger.clone()]).update(&item_upsert(
        &stranger,
        Some(a),
        response("b").1,
    ));
    assert!(matches!(
        into_turn_without_items,
        Err(ApplyError::TurnHasNoItems(_))
    ));
}

#[test]
fn an_event_breaking_an_invariant_is_rejected_and_leaves_the_session_alone() {
    let session = session_of(vec![assistant(TurnStatus::Streaming, vec![])]);
    let second_active = assistant(TurnStatus::AwaitingToolResponse, vec![]);

    let result = session.update(&upsert(&second_active));

    assert!(matches!(
        result,
        Err(ApplyError::Invalid(
            SessionValidationError::MultipleActiveAssistantTurns
        ))
    ));
    assert_eq!(session.turns().len(), 1);
}

#[test]
fn an_upsert_cannot_change_the_kind_of_a_turn() {
    let held = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let Turn::Summary(summary) = &held else {
        unreachable!()
    };
    let session = session_of(vec![held.clone()]);
    let impostor = Turn::Assistant(AssistantTurn {
        id: summary.id,
        ..AssistantTurn::for_test(TurnStatus::Finalized, Utc::now(), vec![])
    });

    assert!(matches!(
        session.update(&upsert(&impostor)),
        Err(ApplyError::TurnKindChanged(_))
    ));
}

#[test]
fn untouched_turns_keep_their_arc() {
    let (_, item) = response("a");
    let first = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let middle = assistant(TurnStatus::Streaming, vec![item]);
    let last = Turn::Summary(SummaryTurn::for_test(Utc::now(), "three"));
    let session = session_of(vec![first, middle.clone(), last]);

    let next = session
        .update(&item_upsert(&middle, None, response("b").1))
        .unwrap();

    assert!(Arc::ptr_eq(&session.turns()[0], &next.turns()[0]));
    assert!(!Arc::ptr_eq(&session.turns()[1], &next.turns()[1]));
    assert!(Arc::ptr_eq(&session.turns()[2], &next.turns()[2]));
}

#[test]
fn an_identical_upsert_changes_nothing() {
    let turn = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let session = session_of(vec![turn.clone()]);

    let next = session.update(&upsert(&turn)).unwrap();

    assert!(Arc::ptr_eq(&session.turns()[0], &next.turns()[0]));
    assert!(next.same(&session));
}

#[test]
fn session_fields_are_set_and_a_delegated_session_refuses_root_fields() {
    let session = Session::default();
    let todo = crate::todo::TodoItem {
        content: "ship".into(),
        status: crate::todo::TodoStatus::Todo,
    };
    let rules: ShellRules = serde_json::from_value(serde_json::json!(["git status"])).unwrap();
    let model: ModelId = crate::config::Config::default().model;
    let restored = RestoredUserTurn {
        turn_id: Uuid::new_v4(),
        items: vec!["again".into()],
    };

    let session = [
        SessionField::Todos(imbl::Vector::from(vec![todo.clone()])),
        SessionField::ShellRules(rules.clone()),
        SessionField::Model(Some(model.clone())),
        SessionField::Restorations(imbl::Vector::from(vec![restored.clone()])),
    ]
    .into_iter()
    .try_fold(session, |session, field| {
        session.update(&SessionEvent::SessionSet(field))
    })
    .unwrap();

    assert_eq!(session.todos, imbl::Vector::from(vec![todo]));
    assert_eq!(session.shell_rules(), &rules);
    assert!(matches!(
        session.kind(),
        SessionKind::Root { model: Some(stored), .. } if *stored == model
    ));
    assert_eq!(
        session.pending_restorations(),
        &imbl::Vector::from(vec![restored])
    );

    let delegated = delegated_session();
    assert!(matches!(
        delegated.update(&SessionEvent::SessionSet(SessionField::ShellRules(rules))),
        Err(ApplyError::NotRoot)
    ));
    assert!(matches!(
        delegated.update(&SessionEvent::SessionSet(SessionField::Model(Some(model)))),
        Err(ApplyError::NotRoot)
    ));
    let outcome = RunOutcome::Completed {
        response: "done".into(),
    };
    let settled = delegated
        .update(&SessionEvent::SessionSet(SessionField::DelegationOutcome(
            outcome.clone(),
        )))
        .unwrap();
    assert_eq!(settled.delegation().unwrap().outcome(), Some(&outcome));
    assert!(matches!(
        settled.update(&SessionEvent::SessionSet(SessionField::DelegationOutcome(
            outcome
        ))),
        Err(ApplyError::Settle(_))
    ));
}

fn delegated_session() -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            Uuid::new_v4(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspection".into(),
        ),
    )
}

fn created(session: &Session) -> SessionEvent {
    SessionEvent::Created {
        id: session.id,
        kind: session.kind.clone(),
        origin: SessionOrigin::new("/work".into(), "/work/src".into()).unwrap(),
        branch: Some("main".into()),
        created_at: Utc::now(),
        session: Box::new(session.clone()),
    }
}

#[test]
fn created_carries_the_whole_session_and_must_agree_with_it() {
    let seeded = session_of(vec![Turn::Summary(SummaryTurn::for_test(
        Utc::now(),
        "one",
    ))]);

    let applied = Session::default().update(&created(&seeded)).unwrap();
    assert_eq!(applied.id, seeded.id);
    assert_eq!(applied.turns(), seeded.turns());

    let SessionEvent::Created {
        kind,
        origin,
        branch,
        created_at,
        session,
        ..
    } = created(&seeded)
    else {
        unreachable!()
    };
    let wrong_id = SessionEvent::Created {
        id: Uuid::new_v4(),
        kind,
        origin,
        branch,
        created_at,
        session,
    };
    assert!(matches!(
        Session::default().update(&wrong_id),
        Err(ApplyError::CreatedMismatch)
    ));
}

#[test]
fn a_rejected_event_changes_nothing() {
    let session = Session::default();
    let next = session
        .update(&SessionEvent::Rejected {
            reason: Rejection::Blank,
        })
        .unwrap();
    assert!(next.same(&session));
}

fn started(turn_id: TurnId) -> LiveDelta {
    LiveDelta::AssistantTurnStarted {
        turn_id,
        started_at: Utc::now(),
    }
}

fn text_chunk(item_id: ItemId, text: &str) -> LiveDelta {
    LiveDelta::TextChunk {
        item_id,
        text: text.into(),
    }
}

#[test]
fn streaming_starts_an_assistant_turn_and_refuses_a_second_active_one() {
    let turn_id = Uuid::new_v4();
    let session = Session::default().stream(&started(turn_id)).unwrap();

    let turn = session.turns()[0].as_assistant().unwrap();
    assert_eq!(turn.status(), TurnStatus::Streaming);
    assert_eq!(session.turns()[0].id(), turn_id);

    assert!(matches!(
        session.stream(&started(Uuid::new_v4())),
        Err(ApplyError::Invalid(
            SessionValidationError::MultipleActiveAssistantTurns
        ))
    ));
    assert!(matches!(
        session.stream(&started(turn_id)),
        Err(ApplyError::TurnExists(_))
    ));
}

#[test]
fn streaming_text_creates_a_response_item_then_extends_it() {
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    let session = Session::default().stream(&started(Uuid::new_v4())).unwrap();

    let session = session.stream(&text_chunk(first, "Hel")).unwrap();
    let session = session.stream(&text_chunk(first, "lo")).unwrap();
    let session = session.stream(&text_chunk(second, " again")).unwrap();

    assert_eq!(item_ids(&session.turns()[0]), vec![first, second]);
    assert_eq!(
        session.turns()[0].as_assistant().unwrap().response_text(),
        "Hello again"
    );
}

#[test]
fn streaming_text_without_a_streaming_turn_is_refused() {
    assert!(matches!(
        Session::default().stream(&text_chunk(Uuid::new_v4(), "x")),
        Err(ApplyError::NoStreamingTurn)
    ));
}

#[test]
fn streaming_reasoning_creates_a_running_item_then_extends_it() {
    let id = Uuid::new_v4();
    let started_at = SystemTime::now();
    let chunk = |text: &str| LiveDelta::ReasoningChunk {
        item_id: id,
        provider_id: None,
        text: text.into(),
        started_at,
    };
    let session = Session::default().stream(&started(Uuid::new_v4())).unwrap();

    let session = session.stream(&chunk("think")).unwrap();
    let session = session.stream(&chunk("ing")).unwrap();

    let turn = session.turns()[0].as_assistant().unwrap();
    let [item] = turn.items.iter().collect::<Vec<_>>()[..] else {
        panic!("one reasoning item")
    };
    let Item::Reasoning(reasoning) = &**item else {
        panic!("reasoning")
    };
    assert_eq!(reasoning.text(), "thinking");
    assert_eq!(reasoning.status(), ReasoningItemStatus::Running);
    assert_eq!(reasoning.started_at(), Some(started_at));
}

#[test]
fn streamed_text_does_not_copy_untouched_turns() {
    let earlier = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let session = session_of(vec![earlier])
        .stream(&started(Uuid::new_v4()))
        .unwrap();

    let next = session.stream(&text_chunk(Uuid::new_v4(), "x")).unwrap();

    assert!(Arc::ptr_eq(&session.turns()[0], &next.turns()[0]));
}

#[test]
fn tool_progress_is_recorded_for_a_known_tool_item_only() {
    let item = tool("call_1");
    let Item::Tool(known) = &item else {
        unreachable!()
    };
    let known_id = known.id;
    let turn = assistant(TurnStatus::AwaitingToolResponse, vec![item]);
    let session = session_of(vec![turn]);
    let progress = crate::tool::context::ToolProgress {
        started_at: None,
        text: "50%".into(),
        data: None,
    };

    let next = session
        .stream(&LiveDelta::ToolProgress {
            item_id: known_id,
            progress: progress.clone(),
        })
        .unwrap();
    assert_eq!(
        next.live().tool_progress().get(&known_id).map(|p| &**p),
        Some(&progress)
    );

    assert!(matches!(
        session.stream(&LiveDelta::ToolProgress {
            item_id: Uuid::new_v4(),
            progress,
        }),
        Err(ApplyError::UnknownItem(_))
    ));
}

#[test]
fn every_event_and_delta_survives_a_serde_round_trip() {
    let (_, text) = response("hello");
    let turn = assistant(TurnStatus::Streaming, vec![text.clone()]);
    let seeded = session_of(vec![
        turn.clone(),
        Turn::Summary(SummaryTurn::for_test(Utc::now(), "sum")),
    ]);
    let rules: ShellRules = serde_json::from_value(serde_json::json!(["git status"])).unwrap();
    let events = vec![
        created(&seeded),
        upsert(&turn),
        item_upsert(&turn, Some(Uuid::new_v4()), text),
        item_upsert(&turn, None, tool("call_1")),
        SessionEvent::TurnRemoved { turn_id: turn.id() },
        SessionEvent::SessionSet(SessionField::Todos(imbl::Vector::from(vec![
            crate::todo::TodoItem {
                content: "ship".into(),
                status: crate::todo::TodoStatus::Done,
            },
        ]))),
        SessionEvent::SessionSet(SessionField::ShellRules(rules)),
        SessionEvent::SessionSet(SessionField::Model(Some(
            crate::config::Config::default().model,
        ))),
        SessionEvent::SessionSet(SessionField::Model(None)),
        SessionEvent::SessionSet(SessionField::Restorations(imbl::Vector::from(vec![
            RestoredUserTurn {
                turn_id: Uuid::new_v4(),
                items: vec!["again".into()],
            },
        ]))),
        SessionEvent::SessionSet(SessionField::DelegationOutcome(RunOutcome::Failed {
            error: "boom".into(),
            incomplete_response: "partial".into(),
        })),
        SessionEvent::Rejected {
            reason: Rejection::SkillBlocked("deploy".into()),
        },
        SessionEvent::Rejected {
            reason: Rejection::AlreadyDecided,
        },
    ];
    for event in events {
        let json = serde_json::to_string(&event).unwrap();
        let back: SessionEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back, event, "{json}");
    }
}

#[test]
fn events_are_tagged_by_type() {
    let json = serde_json::to_value(SessionEvent::TurnRemoved {
        turn_id: Uuid::nil(),
    })
    .unwrap();
    assert_eq!(json["type"], "TurnRemoved");
}

#[test]
fn a_created_event_with_an_invalid_session_does_not_parse() {
    let seeded = session_of(vec![
        assistant(TurnStatus::Streaming, vec![]),
        assistant(TurnStatus::Streaming, vec![]),
    ]);
    let json = serde_json::to_string(&created(&seeded)).unwrap();

    assert!(serde_json::from_str::<SessionEvent>(&json).is_err());
}

#[test]
fn a_draft_applies_one_decider_result_at_a_time_in_order() {
    let first = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let second = Turn::Summary(SummaryTurn::for_test(Utc::now(), "two"));
    let mut draft = SessionDraft::new(Session::default());

    draft.apply([upsert(&first)]).unwrap();
    // The second step reads the first one's result.
    assert_eq!(draft.session().turns().len(), 1);
    let after_first = upsert_after(&second, Some(first.id()));
    draft.apply([after_first.clone()]).unwrap();

    assert_eq!(draft.events(), [upsert(&first), after_first]);
    let (session, events, _) = draft.into_parts();
    assert_eq!(ids(&session), vec![first.id(), second.id()]);
    assert_eq!(events.len(), 2);
}

#[test]
fn applying_nothing_to_a_draft_does_not_validate() {
    // A hand-built Session that breaks a rule: validation would refuse it.
    let broken = session_of(vec![
        assistant(TurnStatus::Streaming, vec![]),
        assistant(TurnStatus::Streaming, vec![]),
    ]);
    assert!(broken.validate().is_err());
    let mut draft = SessionDraft::new(broken);

    assert!(draft.apply(Vec::new()).is_ok());
    assert!(draft.events().is_empty());
}

#[test]
fn a_draft_result_applies_whole_or_not_at_all() {
    let kept = Turn::Summary(SummaryTurn::for_test(Utc::now(), "one"));
    let added = Turn::Summary(SummaryTurn::for_test(Utc::now(), "two"));
    let mut draft = SessionDraft::new(session_of(vec![kept.clone()]));

    let result = draft.apply([
        upsert(&added),
        SessionEvent::TurnRemoved {
            turn_id: Uuid::new_v4(),
        },
    ]);

    assert!(matches!(result, Err(ApplyError::UnknownTurn(_))));
    assert_eq!(ids(draft.session()), vec![kept.id()]);
    assert!(draft.events().is_empty());
}

#[test]
fn in_memory_changes_on_a_draft_emit_no_events() {
    let mut draft = SessionDraft::new(Session::default());
    let turn_id = Uuid::new_v4();

    *draft.accumulation_mut() = Accumulation::Open(turn_id);
    draft.settings_mut().reasoning_effort = Some(Effort::High);
    draft.live_mut().set_mode("plan");

    assert!(draft.events().is_empty());
    assert_eq!(
        draft.session().intake.accumulation,
        Accumulation::Open(turn_id)
    );
    assert_eq!(
        draft.session().settings().reasoning_effort,
        Some(Effort::High)
    );
    assert_eq!(draft.session().live().mode(), "plan");
}

#[test]
fn removing_the_accumulating_turn_closes_the_accumulation() {
    let turn = user(UserTurnStatus::Pending, vec![]);
    let mut session = session_of(vec![turn.clone()]);
    session.intake.accumulation = Accumulation::Open(turn.id());

    let next = session
        .update(&SessionEvent::TurnRemoved { turn_id: turn.id() })
        .unwrap();

    assert_eq!(next.intake.accumulation, Accumulation::Closed);
}

#[test]
fn durable_value_ignores_streamed_text_and_compares_sessions_by_value() {
    let turn_id = Uuid::new_v4();
    let settled = Session::default();
    let streaming = settled
        .stream(&started(turn_id))
        .unwrap()
        .stream(&text_chunk(Uuid::new_v4(), "partial"))
        .unwrap();

    assert_eq!(
        streaming.durable_value().unwrap(),
        settled.durable_value().unwrap()
    );

    let replayed = Session::default().update(&created(&settled)).unwrap();
    assert_eq!(
        replayed.durable_value().unwrap(),
        settled.durable_value().unwrap()
    );
}

#[test]
fn fold_checks_the_event_but_leaves_whole_session_validation_to_the_caller() {
    let session = session_of(vec![assistant(TurnStatus::Streaming, vec![])]);
    let second_active = assistant(TurnStatus::AwaitingToolResponse, vec![]);

    let folded = session.fold(&upsert(&second_active)).unwrap();

    assert_eq!(folded.turns().len(), 2);
    assert!(folded.validate_folded().is_err());
    assert!(session.update(&upsert(&second_active)).is_err());
}

fn delegated_result() -> Turn {
    Turn::DelegatedResult(DelegatedResultTurn::for_test(
        Uuid::new_v4(),
        Utc::now(),
        ResultAttribution {
            child_session_id: Uuid::new_v4(),
            definition: "general".into(),
            color: None,
            label: "Inspector".into(),
            assignment_number: 0,
            outcome: RunOutcome::Failed {
                error: "lost".into(),
                incomplete_response: "partial".into(),
            },
            delivery: ResultDeliveryState::Pending,
        },
    ))
}

#[test]
fn every_turn_header_kind_round_trips_through_serde() {
    let ended = Utc::now();
    let turns = [
        assistant(TurnStatus::Streaming, vec![]),
        assistant(TurnStatus::Finalized, vec![response("x").1]),
        Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Interrupted,
            ended,
            vec![],
        )),
        user(UserTurnStatus::Ready, vec![user_snapshot_tool("c1")]),
        delegated_result(),
        Turn::Summary(SummaryTurn::for_test(ended, "one")),
    ];
    for turn in &turns {
        let event = upsert(turn);
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(serde_json::from_value::<SessionEvent>(json).unwrap(), event);
    }
}

#[test]
fn a_header_serializes_no_item_fields() {
    let json = serde_json::to_value(upsert(&assistant(
        TurnStatus::Finalized,
        vec![response("x").1],
    )))
    .unwrap();
    assert!(json["turn"]["Assistant"].get("items").is_none());
    let json = serde_json::to_value(upsert(&user(
        UserTurnStatus::Ready,
        vec![user_snapshot_tool("c1")],
    )))
    .unwrap();
    assert!(json["turn"]["User"].get("tool_items").is_none());
}

#[test]
fn a_header_upsert_inserts_a_turn_without_items() {
    let held = assistant(TurnStatus::Streaming, vec![response("x").1]);
    let session = session_of(vec![]).update(&upsert(&held)).unwrap();
    assert!(session.turns()[0].as_assistant().unwrap().items.is_empty());

    let held = user(UserTurnStatus::Ready, vec![user_snapshot_tool("c1")]);
    let session = session_of(vec![]).update(&upsert(&held)).unwrap();
    assert!(session.turns()[0].as_user().unwrap().tool_items.is_empty());
}

#[test]
fn a_header_upsert_keeps_the_items_a_turn_holds_on_replace() {
    let (_, item) = response("x");
    let held = assistant(TurnStatus::Streaming, vec![item.clone()]);
    let id = held.id();
    let session = session_of(vec![held.clone()]);
    let finalized = Turn::Assistant(AssistantTurn {
        id,
        ..AssistantTurn::for_test(TurnStatus::Finalized, Utc::now(), vec![])
    });
    let session = session.update(&upsert(&finalized)).unwrap();
    let kept = session.turns()[0].as_assistant().unwrap();
    assert_eq!(kept.items.len(), 1);
    assert_eq!(kept.status(), TurnStatus::Finalized);

    let held = user(UserTurnStatus::Ready, vec![user_snapshot_tool("c1")]);
    let session = session_of(vec![held.clone()]);
    let mut moved = held.clone();
    if let Turn::User(user) = &mut moved {
        user.status = UserTurnStatus::Submitting;
    }
    let session = session.update(&upsert(&moved)).unwrap();
    let kept = session.turns()[0].as_user().unwrap();
    assert_eq!(kept.tool_items.len(), 1);
    assert_eq!(kept.status(), UserTurnStatus::Submitting);
}
