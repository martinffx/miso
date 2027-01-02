use super::*;
use crate::session_store::log::LogError;
use miso_core::protocol::{AgentError, ReplySender};
use miso_core::tool::{ApprovalRequest, ApprovalSubject, GateRequest};
use miso_core::types::{ExternalPermission, ItemId, LiveChange, PlanReview};

/// A Live Session with two finished turns, and the id of a request it answered.
async fn saved() -> (Arc<tempfile::TempDir>, LiveSession, Uuid) {
    let (dir, mut live) = new_live();
    live.change(|draft| add_finished_user_turn(draft, "one"));
    let request_id = Uuid::new_v4();
    let (reply, _replied) = ReplySender::channel();
    assert!(live.begin_request(request_id, reply));
    live.change(|draft| add_finished_user_turn(draft, "two"));
    live.finish_request();
    (dir, live, request_id)
}

async fn load(live: &mut LiveSession) -> Result<(), LogError> {
    let read = live.start_load().expect("unloaded").read().await;
    live.finish_load(read)
}

fn change_live(draft: &mut SessionDraft) {
    draft.emit(LiveChange::Error(Some(AgentError::Other("late".into()))));
    draft.emit(LiveChange::Mode("plan".into()));
    draft.emit(LiveChange::RuntimeCapabilities(Some(Arc::default())));
    draft.settings_mut().model = "openai/a/b".parse().unwrap();
}

#[tokio::test]
async fn unload_then_load_gives_the_same_session_with_live_state_and_replies() {
    let (_dir, mut live, request_id) = saved().await;
    live.change(|draft| draft.emit(LiveChange::Mode("code".into())));
    let before = live.session().clone();
    let reply = live.settled_reply(request_id).unwrap();
    let revision = live.turns_revision();
    let follower = live.feed_handle();

    assert!(live.unload().await.unwrap());

    assert!(live.loaded().is_none());
    let excerpt = live.excerpt();
    assert_eq!(excerpt.id(), before.id());
    assert_eq!(excerpt.usage(), before.usage());
    assert!(excerpt.turns().is_empty() && excerpt.missing_before());
    assert!(!excerpt.is_root_without_turns() && !excerpt.has_no_log());
    assert!(!live.has_active_assistant_turn() && !live.is_executing() && !live.is_in_flight());
    assert!(!live.has_assistant_continuation_ready() && !live.wakes_for_external_result());
    assert_eq!(
        live.can_start_provider_call(),
        before.can_start_provider_call()
    );
    assert_eq!(live.settled_reply(request_id), Some(reply.clone()));
    let (retry, mut retried) = ReplySender::channel();
    assert!(!live.begin_request(request_id, retry));
    assert_eq!(retried.try_recv().unwrap(), reply);

    // A live-only change needs no turns, and is not lost by the load.
    live.change(change_live);
    assert_eq!(live.excerpt().live().mode(), "plan");
    // The followers' start holds no turns either.
    assert!(follower.session().turns().is_empty() && follower.follow().is_none());
    assert_eq!(follower.session().live().mode(), "plan");
    let mut expected = SessionDraft::new(before.clone());
    change_live(&mut expected);

    let reading = live.start_load().expect("unloaded");
    assert!(live.start_load().is_none() && !live.unload().await.unwrap());
    let read = reading.read().await;
    live.finish_load(read).unwrap();

    assert_eq!(live.session(), expected.session());
    assert_eq!(live.turns_revision(), revision);
    assert_eq!(follower.session(), *live.session());
}

#[tokio::test]
async fn a_failed_write_or_running_work_refuses_the_unload() {
    // A write the writer still holds is waited for; a failed one refuses.
    let (_dir, mut live, _) = saved().await;
    live.flush().await.unwrap();
    live.log_for_test()
        .writer_faults_for_test()
        .fail_write_after(0);
    live.change(|draft| add_finished_user_turn(draft, "lost"));
    assert!(matches!(live.unload().await, Err(LogError::Poisoned)));
    assert_eq!(live.session().turns().len(), 3);

    // Events a request holds are not in the log yet.
    let (_dir, mut live, _) = saved().await;
    let (reply, _replied) = ReplySender::channel();
    assert!(live.begin_request(Uuid::new_v4(), reply));
    assert!(!live.unload().await.unwrap());
    live.finish_request();

    // A permission an external agent waits on belongs to a prompt that runs.
    let permission = ExternalPermission {
        id: Uuid::new_v4(),
        title: "Run".into(),
        options: Vec::new(),
        call_id: "call".into(),
    };
    live.change(|draft| draft.emit(LiveChange::ExternalPermissions(Arc::new(vec![permission]))));
    assert!(!live.unload().await.unwrap());
    live.change(|draft| draft.emit(LiveChange::ExternalPermissions(Arc::default())));

    live.change(|draft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("typing")))
            .unwrap();
    });
    assert!(!live.unload().await.unwrap());
    assert!(live.loaded().is_some());

    // A root with no turns has nothing to drop.
    let (_dir, mut live) = new_live();
    assert!(!live.unload().await.unwrap());
}

#[tokio::test]
async fn closing_an_unloaded_root_does_not_delete_its_log() {
    let (_dir, mut live, _) = saved().await;
    let (store, id) = (live.store().clone(), live.session().id());
    assert!(live.unload().await.unwrap());
    let lines = log_lines(&store, id);

    live.close().await.unwrap();

    assert_eq!(log_lines(&store, id), lines);
    let reopened = LiveSession::start_mode(store, StartupSessionMode::Resume(id)).unwrap();
    assert_eq!(reopened.session().turns().len(), 2);
}

#[tokio::test]
async fn an_unloaded_history_takes_no_write() {
    let (_dir, mut live, _) = saved().await;
    let (store, id) = (live.store().clone(), live.session().id());
    assert!(live.unload().await.unwrap());
    let lines = log_lines(&store, id);

    let mut draft = live.draft();
    draft.apply_certain_decider(Session::record_stop);
    assert!(matches!(live.commit(draft), Err(LogError::Unloaded)));
    assert!(matches!(live.commit_stop(), Err(LogError::Unloaded)));
    live.flush().await.unwrap();

    assert_eq!(log_lines(&store, id), lines);
    load(&mut live).await.unwrap();
    assert!(!live.session().continuation().holds());
}

#[tokio::test]
async fn a_load_of_a_log_that_changed_fails_and_leaves_it_alone() {
    let (_dir, mut live, _) = saved().await;
    let (store, id) = (live.store().clone(), live.session().id());
    let before = live.session().clone();
    assert!(live.unload().await.unwrap());
    let path = store.log_path(id);
    let whole = std::fs::read(&path).unwrap();
    let last = whole[..whole.len() - 1]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .unwrap();

    // Cut short, torn, corrupt and gone.
    let torn = &whole[..whole.len() - 5];
    let corrupt = [&whole[..last + 1], b"not a line\n"].concat();
    for broken in [&whole[..last + 1], torn, &corrupt] {
        std::fs::write(&path, broken).unwrap();
        assert!(load(&mut live).await.is_err());
        assert!(live.loaded().is_none());
        assert_eq!(std::fs::read(&path).unwrap(), broken);
    }
    // The same number of lines, naming another turn.
    let text = String::from_utf8(whole.clone()).unwrap();
    let turn = before.turns()[0].id().to_string();
    std::fs::write(&path, text.replace(&turn, &Uuid::new_v4().to_string())).unwrap();
    assert!(matches!(load(&mut live).await, Err(LogError::Changed)));

    // The next load tries again.
    std::fs::write(&path, &whole).unwrap();
    load(&mut live).await.unwrap();
    assert_eq!(*live.session(), before);
}

/// A turn parked on an approval, a question and a Plan Review, after a finished one.
fn park(draft: &mut SessionDraft) -> ItemId {
    let started = draft.session().start_assistant_turn().unwrap();
    draft.stream(&started).unwrap();
    let mut call = |name: &str, input: &str| {
        draft
            .apply_decider(|s| {
                s.append_provider_tool_call(
                    format!("fc_{name}"),
                    format!("call_{name}"),
                    name,
                    input,
                )
            })
            .unwrap()
    };
    let shell = call("bash", r#"{"command":"pwd"}"#);
    let question = call(
        "question",
        r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#,
    );
    let plan = call("plan", "{}");
    let gate = GateRequest {
        arguments: serde_json::json!({"command":"pwd"}),
        approval: Some(ApprovalRequest {
            subject: ApprovalSubject::Other,
            title: "Run shell command".into(),
            details: serde_json::json!({}),
        }),
        exclusive_resource: None,
    };
    draft
        .apply_decider(|s| s.prepare_provider_tool(shell, gate.clone()))
        .unwrap();
    draft
        .apply_decider(|s| s.ask_provider_question(question))
        .unwrap();
    let review = PlanReview {
        tool_item_id: plan,
        review_id: Uuid::new_v4(),
        path: "plan.md".into(),
        markdown: "# Plan".into(),
    };
    draft
        .apply_decider(|s| s.request_plan_review(review))
        .unwrap();
    draft.apply_certain_decider(Session::await_tool_response);
    shell
}

#[tokio::test]
async fn open_prompts_are_read_while_unloaded() {
    let (_dir, mut live, _) = saved().await;
    let shell = live.change(park);
    let before = live.session().clone();
    assert_eq!(before.awaiting_approvals().len(), 1);

    assert!(live.unload().await.unwrap());

    let excerpt = live.excerpt();
    assert_eq!(excerpt.turns().len(), 1, "only the parked turn stays");
    assert!(excerpt.missing_before());
    assert_eq!(excerpt.awaiting_approvals()[0].id, shell);
    assert_eq!(excerpt.asked_questions(), before.asked_questions());
    assert_eq!(excerpt.plan_review(), before.plan_review());
    assert!(live.has_active_assistant_turn() && !live.is_executing());

    load(&mut live).await.unwrap();
    assert_eq!(*live.session(), before);
}
