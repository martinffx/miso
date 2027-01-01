//! When a thread counts a Subagent as unfinished: those a Snapshot lists, and those a finished
//! `subagent` call names before the root has announced them.

use uuid::Uuid;

use super::follow::{ended, snapshot, started, subagent};
use super::harness::HeldChild;
use super::harness::Script;
use miso_client::{Replicas, Update};
use miso_core::tool::{GateRequest, ToolOutput, ToolResult};
use miso_core::types::event::SessionDraft;
use miso_core::types::{
    DelegatedResultTurn, ResultAttribution, ResultDeliveryState, RunOutcome, Session, Turn,
};

fn completed() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

fn settled(child: &Session, outcome: RunOutcome) -> Session {
    let mut draft = SessionDraft::new(child.clone());
    draft
        .apply_decider(|s| s.settle_delegation(outcome))
        .unwrap();
    draft.into_parts().0
}

fn listed(child: &Session) -> HeldChild {
    HeldChild {
        session_id: child.id(),
        seq: 1,
        session: child.clone(),
        live: Vec::new(),
        provider_pause: None,
        context_breakdown: None,
    }
}

// ---- Snapshot children

#[test]
fn a_running_child_of_a_snapshot_is_unfinished() {
    let root = Session::default();
    let child = subagent(&root);

    let replicas = Replicas::new(snapshot(root, vec![listed(&child)]));

    assert!(replicas.subagents_unfinished());
}

#[test]
fn a_finished_child_a_snapshot_read_from_its_log_is_not() {
    let root = Session::default();
    let child = settled(&subagent(&root), completed());

    let replicas = Replicas::new(snapshot(root, vec![listed(&child)]));

    assert!(!replicas.subagents_unfinished());
}

#[test]
fn an_interrupted_child_that_was_recovered_is_not() {
    let root = Session::default();
    let child = settled(
        &subagent(&root),
        RunOutcome::Interrupted {
            incomplete_response: "half".into(),
        },
    );

    let replicas = Replicas::new(snapshot(root, vec![listed(&child)]));

    assert!(!replicas.subagents_unfinished());
}

#[test]
fn a_child_whose_result_the_root_imported_is_not() {
    let mut root = Session::default();
    let child = subagent(&root);
    let result = ResultAttribution {
        assignment_number: 0,
        child_session_id: child.id(),
        definition: "general".into(),
        color: None,
        label: "check".into(),
        outcome: completed(),
        delivery: ResultDeliveryState::Accepted,
    };
    root.turns_mut_for_test()
        .push(Turn::DelegatedResult(DelegatedResultTurn::for_test(
            Uuid::new_v4(),
            chrono::Utc::now(),
            result,
        )));
    // The Daemon lists it from the Session that holds the result, so as ended.
    let child = settled(&child, completed());

    let replicas = Replicas::new(snapshot(root, vec![listed(&child)]));

    assert!(!replicas.subagents_unfinished());
}

#[test]
fn a_restarted_child_whose_earlier_result_the_root_imported_is_unfinished() {
    let mut root = Session::default();
    let first = settled(&subagent(&root), completed());
    let result = ResultAttribution {
        assignment_number: 0,
        child_session_id: first.id(),
        definition: "general".into(),
        color: None,
        label: "check".into(),
        outcome: completed(),
        delivery: ResultDeliveryState::Accepted,
    };
    root.turns_mut_for_test()
        .push(Turn::DelegatedResult(DelegatedResultTurn::for_test(
            Uuid::new_v4(),
            chrono::Utc::now(),
            result,
        )));
    let mut restarted = first.clone();
    miso_core::types::apply_decider(&mut restarted, |s| s.open_assignment()).unwrap();

    let replicas = Replicas::new(snapshot(root, vec![listed(&restarted)]));

    assert!(replicas.subagents_unfinished());
}

// ---- subagent calls

/// The root's lines for a `subagent` call that settled with a receipt naming `child`.
fn spawning(script: &mut Script, child: Uuid) -> Vec<Update> {
    script.commit(None, |draft| {
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
        let tool = draft
            .apply_decider(|s| {
                s.append_provider_tool_call("fc_spawn", "call_spawn", "subagent", "{}")
            })
            .unwrap();
        draft
            .apply_decider(|s| {
                s.prepare_provider_tool(tool, GateRequest::new(serde_json::json!({})))
            })
            .unwrap();
        draft
            .apply_decider(|s| s.start_provider_tool_item(tool))
            .unwrap();
        let receipt = ToolOutput {
            text: String::new(),
            data: Some(Box::new(
                serde_json::json!({"agent_id": child, "agent": "general"}),
            )),
            ui: None,
            source_sha256: None,
        };
        draft
            .apply_decider(|s| {
                s.settle_provider_tool(tool, ToolResult::from_execution(Ok(receipt), true))
            })
            .unwrap();
    })
}

fn fold(replicas: &mut Replicas, root: Uuid, updates: Vec<Update>) {
    for update in updates {
        replicas.apply(root, update).unwrap();
    }
}

#[test]
fn a_receipt_for_a_child_not_yet_announced_holds_until_it_is_seen_and_ends() {
    let root = Session::default();
    let child = subagent(&root);
    let mut script = Script::new(&root);
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));
    assert!(!replicas.subagents_unfinished());

    fold(&mut replicas, root.id(), spawning(&mut script, child.id()));
    assert!(replicas.subagents_unfinished(), "the receipt came first");

    replicas.apply(root.id(), started(&child)).unwrap();
    assert!(replicas.subagents_unfinished(), "announced, running");

    replicas
        .apply(root.id(), ended(&child, completed()))
        .unwrap();
    assert!(!replicas.subagents_unfinished());
}

#[test]
fn a_child_that_ended_before_it_was_seen_does_not_hold() {
    let root = Session::default();
    let child = subagent(&root);
    let mut script = Script::new(&root);
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));
    fold(&mut replicas, root.id(), spawning(&mut script, child.id()));

    // Its end is announced with no start the thread saw.
    replicas
        .apply(root.id(), ended(&child, completed()))
        .unwrap();

    assert!(!replicas.subagents_unfinished());
}

#[test]
fn a_child_whose_result_the_root_imported_before_it_was_seen_does_not_hold() {
    let root = Session::default();
    let child = settled(&subagent(&root), completed());
    let mut script = Script::new(&root);
    let mut replicas = Replicas::new(snapshot(root.clone(), Vec::new()));
    fold(&mut replicas, root.id(), spawning(&mut script, child.id()));

    let imported = script.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.import_child_result(&child));
    });
    fold(&mut replicas, root.id(), imported);

    assert!(!replicas.subagents_unfinished());
}

#[test]
fn a_loaded_session_that_names_an_old_child_with_no_log_does_not_hold() {
    let root = Session::default();
    let mut script = Script::new(&root);
    // The Session the Snapshot holds already has the call; the child's log is missing from it.
    let _ = spawning(&mut script, Uuid::new_v4());

    let replicas = Replicas::new(snapshot(script.session().clone(), Vec::new()));

    assert!(!replicas.subagents_unfinished());
}
