//! The frame drains what the Daemon sent into the Agent Store before it observes the Agent.

use super::*;
use miso_client::Inbound;
use miso_client::{
    ChildSnapshot, ClientCall, ListedSubagent, OpenParams, OpenStart, SandboxBackend,
    SandboxStatus, ServerMessage, ServerResult, Snapshot, Update,
};
use miso_core::git_snapshot::GitSnapshot;
use miso_core::project::SessionOrigin;
use miso_core::protocol::Outcome;
use miso_core::session_log::LogLine;
use miso_core::types::event::{LiveDelta, SessionEvent};
use miso_core::types::{LiveChange, RunOutcome};
use miso_ui_store::agent::remote::fake::FakeConnection;
use miso_ui_store::agent::{AgentStore, mode};
use miso_ui_store::screen::PromptKind;
use miso_ui_store::test_support::{accepted, child_with_outcome};
use miso_ui_store::ui::UiAction;
use tuirealm::event::Key;

#[test]
fn a_frame_folds_what_the_daemon_sent_into_the_session_it_shows() {
    let wire = FakeConnection::default();
    let session = Session::default();
    let root = session.id();
    let open = OpenParams {
        start: OpenStart::New,
        cwd: PathBuf::from("/work"),
        env: Default::default(),
    };
    let snapshot = Snapshot {
        seq: 0,
        session,
        live: Vec::new(),
        context_breakdown: None,
        subagents: Vec::new(),
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    };
    let mut opts =
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        });
    opts.agent = AgentStore::remote(Box::new(wire.clone()), open, snapshot);
    let mut runtime = Runtime::new_test_over(opts).unwrap();

    runtime.draw();
    assert_eq!(mode(&runtime.agent.borrow(), "startup"), "startup");

    wire.arrive(Inbound::Message(ServerMessage::SessionUpdate {
        session_id: root,
        update: Update::Live {
            after_seq: 0,
            change: LiveChange::Mode("plan".into()),
        },
    }));
    runtime.draw();

    assert_eq!(mode(&runtime.agent.borrow(), "startup"), "plan");
}

/// A Runtime over a fake Daemon, attached to `root`.
fn runtime_over(root: Session) -> (Runtime<FakeTerminal>, FakeConnection) {
    runtime_listing(root, Vec::new(), FakeConnection::default())
}

/// A Runtime over `wire`, attached to `root`, which lists `subagents`.
pub(super) fn runtime_listing(
    root: Session,
    subagents: Vec<ListedSubagent>,
    wire: FakeConnection,
) -> (Runtime<FakeTerminal>, FakeConnection) {
    let open = OpenParams {
        start: OpenStart::New,
        cwd: PathBuf::from("/work"),
        env: Default::default(),
    };
    let snapshot = Snapshot {
        seq: 0,
        session: root,
        live: Vec::new(),
        context_breakdown: None,
        subagents,
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    };
    let mut opts =
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        });
    opts.agent = AgentStore::remote(Box::new(wire.clone()), open, snapshot);
    opts.selection_metadata.workspace_root = PathBuf::from("/work");
    opts.selection_metadata.home = Some(PathBuf::from("/home/me"));
    (Runtime::new_test_over(opts).unwrap(), wire)
}

fn screen(runtime: &Runtime<FakeTerminal>) -> String {
    let buffer = runtime.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    (0..buffer.area.height)
        .map(|row| buffer_row_string(buffer, row))
        .collect::<Vec<_>>()
        .join("\n")
}

fn sent(wire: &FakeConnection, session_id: uuid::Uuid, update: Update) {
    wire.arrive(Inbound::Message(ServerMessage::SessionUpdate {
        session_id,
        update,
    }));
}

#[test]
fn agent_rows_and_the_inspector_render_from_the_child_feed() {
    let root = Session::default();
    let child = child_with_outcome(&root, "general", None);
    let (mut runtime, wire) = runtime_over(root.clone());
    runtime.draw();
    assert!(!screen(&runtime).contains("general label"));

    // The root announces the child; the child's own feed carries its lines and live changes.
    sent(
        &wire,
        root.id(),
        Update::Live {
            after_seq: 0,
            change: LiveChange::ChildStarted {
                session_id: child.id(),
                delegation: child.delegation().unwrap().clone(),
            },
        },
    );
    sent(
        &wire,
        child.id(),
        Update::Committed {
            lines: vec![LogLine {
                seq: 1,
                at: Utc::now(),
                request_id: None,
                event: SessionEvent::Created {
                    id: child.id(),
                    kind: child.kind().clone(),
                    origin: SessionOrigin::new("/work".into(), "/work".into()).unwrap(),
                    branch: None,
                    created_at: Utc::now(),
                    session: Box::new(child.clone()),
                },
                end: true,
            }],
        },
    );
    let (turn_id, item_id) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    for delta in [
        LiveDelta::AssistantTurnStarted {
            turn_id,
            started_at: Utc::now(),
        },
        LiveDelta::TextChunk {
            item_id,
            text: "combing the repository".into(),
        },
    ] {
        sent(
            &wire,
            child.id(),
            Update::Delta {
                after_seq: 1,
                delta,
            },
        );
    }
    runtime.draw();

    let blocks = screen(&runtime);
    assert!(blocks.contains("general"), "{blocks}");
    assert!(blocks.contains("combing the repository"), "{blocks}");

    // The inspector shows the child's own transcript and what its feed said.
    sent(
        &wire,
        child.id(),
        Update::Live {
            after_seq: 1,
            change: LiveChange::Error(Some(miso_core::protocol::AgentError::Other(
                "rate limited".into(),
            ))),
        },
    );
    runtime
        .ui
        .borrow_mut()
        .dispatch(UiAction::Inspect(Some(child.id())));
    runtime.draw();
    let inspector = screen(&runtime);
    assert!(inspector.contains("general label"), "{inspector}");
    assert!(inspector.contains("combing the repository"), "{inspector}");
    assert!(inspector.contains("rate limited"), "{inspector}");

    // The child ends: it stays listed, settled, in the inspector.
    sent(
        &wire,
        root.id(),
        Update::Live {
            after_seq: 1,
            change: LiveChange::ChildEnded {
                session_id: child.id(),
                context_breakdown: None,
                outcome: RunOutcome::Completed {
                    response: "done".into(),
                },
            },
        },
    );
    runtime.draw();
    let ended = screen(&runtime);
    assert!(ended.contains("general label"), "{ended}");
}

fn git_calls_on(wire: &FakeConnection) -> Vec<miso_client::ClientMessage> {
    wire.sent()
        .into_iter()
        .filter(|message| matches!(message.call, miso_client::ClientCall::Git(_)))
        .collect()
}

fn answer_git_call(wire: &FakeConnection, call: &miso_client::ClientMessage, git: GitSnapshot) {
    wire.arrive(Inbound::Message(ServerMessage::Result {
        id: call.id,
        result: miso_client::ServerResult::Git(Some(git)),
    }));
}

#[test]
fn the_daemons_git_snapshot_reaches_the_status_bar() {
    let root = Session::default();
    let (mut runtime, wire) = runtime_over(root.clone());

    runtime.request_git_probe();

    let calls = git_calls_on(&wire);
    assert_eq!(calls.len(), 1);
    assert!(
        matches!(&calls[0].call, miso_client::ClientCall::Git(git) if git.session_id == root.id())
    );
    answer_git_call(
        &wire,
        &calls[0],
        GitSnapshot::branch("feature", Some((2, 0))),
    );
    runtime.draw();

    let bar = screen(&runtime);
    assert!(bar.contains("⎇ feature  (+2,-0)"), "{bar}");
}

#[test]
fn one_probe_is_in_flight_and_requests_meanwhile_collapse_into_one_rerun() {
    let (mut runtime, wire) = runtime_over(Session::default());

    runtime.request_git_probe();
    runtime.request_git_probe();
    runtime.request_git_probe();
    runtime.draw();
    assert_eq!(
        git_calls_on(&wire).len(),
        1,
        "a second probe waits for the first"
    );

    answer_git_call(
        &wire,
        &git_calls_on(&wire)[0],
        GitSnapshot::branch("main", None),
    );
    runtime.draw();
    let calls = git_calls_on(&wire);
    assert_eq!(calls.len(), 2, "the three requests left one rerun");

    answer_git_call(&wire, &calls[1], GitSnapshot::branch("main", Some((1, 0))));
    runtime.draw();
    assert_eq!(git_calls_on(&wire).len(), 2, "nothing more was queued");
    let bar = screen(&runtime);
    assert!(bar.contains("⎇ main  (+1,-0)"), "{bar}");
}

/// Types `/clear` and plays the Daemon: the accepted reply names a fresh root, and the attach
/// that follows is answered with its Snapshot.
fn clear_to_a_fresh_root(runtime: &mut Runtime<FakeTerminal>, wire: &FakeConnection) -> Session {
    type_text(runtime, "/clear");
    send_key(runtime, tuirealm::event::Key::Enter);
    let submit = wire.sent().pop().expect("/clear was sent");
    let fresh = Session::default();
    wire.arrive(Inbound::Message(ServerMessage::Result {
        id: submit.id,
        result: miso_client::ServerResult::Reply(accepted(Outcome::NewSession {
            session_id: Some(fresh.id()),
        })),
    }));
    runtime.draw();
    let attach = wire.sent().pop().expect("the fresh root is attached to");
    assert!(matches!(attach.call, miso_client::ClientCall::Attach(_)));
    wire.arrive(Inbound::Message(ServerMessage::Result {
        id: attach.id,
        result: miso_client::ServerResult::Snapshot(Box::new(Snapshot {
            seq: 0,
            session: fresh.clone(),
            live: Vec::new(),
            context_breakdown: None,
            subagents: Vec::new(),
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        })),
    }));
    runtime.draw();
    fresh
}

fn names(call: &miso_client::ClientMessage, root: &Session) -> bool {
    matches!(&call.call, miso_client::ClientCall::Git(git) if git.session_id == root.id())
}

#[test]
fn moving_to_a_fresh_root_probes_git_once_for_it() {
    let (mut runtime, wire) = runtime_over(Session::default());
    runtime.draw();
    assert!(git_calls_on(&wire).is_empty(), "a first root is no switch");

    let fresh = clear_to_a_fresh_root(&mut runtime, &wire);

    let calls = git_calls_on(&wire);
    assert_eq!(calls.len(), 1);
    assert!(names(&calls[0], &fresh), "{calls:?}");
    answer_git_call(&wire, &calls[0], GitSnapshot::branch("feature", None));
    runtime.draw();
    let bar = screen(&runtime);
    assert!(bar.contains("⎇ feature"), "{bar}");
    assert_eq!(git_calls_on(&wire).len(), 1);
}

#[test]
fn a_switch_supersedes_the_probe_in_flight_for_the_old_root() {
    let (mut runtime, wire) = runtime_over(Session::default());
    runtime.draw();
    runtime.request_git_probe();
    runtime.request_git_probe();

    let fresh = clear_to_a_fresh_root(&mut runtime, &wire);

    let calls = git_calls_on(&wire);
    assert_eq!(calls.len(), 2, "the new probe does not wait for the old");
    assert!(names(&calls[1], &fresh), "{calls:?}");
    answer_git_call(&wire, &calls[0], GitSnapshot::branch("stale", None));
    runtime.draw();
    let bar = screen(&runtime);
    assert!(!bar.contains("stale"), "{bar}");
    answer_git_call(&wire, &calls[1], GitSnapshot::branch("fresh", None));
    runtime.draw();
    let bar = screen(&runtime);
    assert!(bar.contains("⎇ fresh"), "{bar}");
    assert_eq!(git_calls_on(&wire).len(), 2, "no rerun was left queued");
}

#[test]
fn a_reconnect_to_the_same_root_probes_nothing() {
    let root = Session::default();
    let (mut runtime, wire) = runtime_over(root.clone());
    runtime.draw();

    reconnects_to(&wire, &root);
    wire.arrive(Inbound::Disconnected(None));
    runtime.draw();
    runtime.draw();

    assert!(git_calls_on(&wire).is_empty());
}

/// The next reconnect succeeds with a Snapshot of `root`, an empty Session.
fn reconnects_to(wire: &FakeConnection, root: &Session) {
    wire.reconnects_with(Ok(Snapshot {
        seq: 0,
        session: root.clone(),
        live: Vec::new(),
        context_breakdown: None,
        subagents: Vec::new(),
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    }));
}

#[test]
fn a_submission_unanswered_when_the_connection_drops_is_failed_and_the_composer_is_free() {
    let root = Session::default();
    let (mut runtime, wire) = runtime_over(root.clone());
    runtime.draw();
    type_text(&mut runtime, "hello");
    send_key(&mut runtime, tuirealm::event::Key::Enter);
    runtime.draw();
    assert!(runtime.awaiting_any(), "the reply is awaited");

    reconnects_to(&wire, &root);
    wire.arrive(Inbound::Disconnected(None));
    runtime.draw();
    runtime.draw();

    assert!(!runtime.awaiting_any(), "the lost request is failed");
    assert_eq!(runtime.composer_text(), "hello", "the draft is kept");
    let frame = screen(&runtime);
    assert!(
        frame.contains("no Session with that id is owned here"),
        "{frame}"
    );
    // The first Ctrl-C clears the kept draft; with the Composer empty, two more quit.
    ctrl_c(&mut runtime);
    assert_eq!(runtime.composer_text(), "");
    ctrl_c(&mut runtime);
    assert!(!runtime.quit());
    ctrl_c(&mut runtime);
    assert!(runtime.quit(), "Ctrl-C twice on an empty Composer quits");
}

#[test]
fn a_restart_on_a_root_without_turns_reconnects_to_a_new_root_and_the_tui_stays() {
    let (mut runtime, wire) = runtime_over(Session::default());
    runtime.draw();
    type_text(&mut runtime, "/restart");
    send_key(&mut runtime, tuirealm::event::Key::Enter);
    assert!(
        wire.sent()
            .iter()
            .any(|call| matches!(call.call, miso_client::ClientCall::Shutdown(_)))
    );

    let fresh = Session::default();
    reconnects_to(&wire, &fresh);
    wire.arrive(Inbound::Disconnected(None));
    runtime.draw();
    runtime.draw();

    assert_eq!(wire.reopened().len(), 1);
    assert_eq!(wire.reopened()[0].start, OpenStart::New);
    assert!(!runtime.quit());
    assert_eq!(
        runtime.agent.borrow().select(Session::id),
        Some(fresh.id()),
        "the store follows the new root"
    );
}

fn answered(wire: &FakeConnection, result: ServerResult) {
    let id = wire.sent().last().expect("a call was sent").id;
    wire.arrive(Inbound::Message(ServerMessage::ok(id, result)));
}

/// `/clear`, its reply, and the Snapshot the Daemon answers the attach to the fresh root with.
fn clear(
    runtime: &mut Runtime<FakeTerminal>,
    wire: &FakeConnection,
    sandbox: Option<SandboxStatus>,
) {
    runtime.submit_composer("/clear".into());
    let fresh = Session::default();
    let outcome = Outcome::NewSession {
        session_id: Some(fresh.id()),
    };
    answered(wire, ServerResult::Reply(accepted(outcome)));
    runtime.draw();
    let snapshot = Snapshot {
        sandbox,
        ..Snapshot::of(0, fresh, Vec::new())
    };
    answered(wire, ServerResult::Snapshot(Box::new(snapshot)));
    runtime.draw();
}

#[test]
fn a_clear_that_turns_the_sandbox_active_asks_about_an_undecided_folder_once() {
    let (mut runtime, wire) = runtime_over(Session::default());
    runtime.draw();
    let on = Some(SandboxStatus::On(SandboxBackend::Seatbelt));

    clear(&mut runtime, &wire, Some(SandboxStatus::Off));
    clear(&mut runtime, &wire, None);
    assert_eq!(runtime.screen().prompt, None);

    clear(&mut runtime, &wire, on.clone());
    assert_eq!(runtime.screen().prompt, Some(PromptKind::Trust));

    runtime.ui.borrow_mut().dispatch(UiAction::CloseTrust);
    clear(&mut runtime, &wire, on);
    assert_eq!(runtime.screen().prompt, None);
    clear(&mut runtime, &wire, None);
    runtime.submit_composer("/trust".into());
    runtime.draw();
    let text = screen(&runtime);
    assert!(text.contains("Trust this folder?"), "{text}");
    assert!(!text.contains("No sandbox is active"), "{text}");
}

/// A finished Subagent of a root, with one turn of its own.
fn finished_subagent(root: &Session) -> Session {
    let mut child = child_with_outcome(
        root,
        "general",
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    child.turns_mut_for_test().push(assistant_turn(
        "combed the repository",
        TurnStatus::Finalized,
    ));
    child
}

fn subagent_calls(wire: &FakeConnection) -> usize {
    wire.sent()
        .iter()
        .filter(|message| matches!(message.call, ClientCall::Subagent(_)))
        .count()
}

/// A key to whichever component has focus, and the frame after it.
fn press(runtime: &mut Runtime<FakeTerminal>, code: Key) {
    let id = *runtime.app.focus().unwrap();
    let event = tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
        code,
        modifiers: tuirealm::event::KeyModifiers::NONE,
    });
    let msg = runtime.app.get_component_mut(&id).unwrap().on(&event);
    runtime.handle_event(msg.into_iter().collect());
    runtime.draw();
}

fn view(runtime: &Runtime<FakeTerminal>, id: Option<uuid::Uuid>) {
    runtime.ui.borrow_mut().dispatch(UiAction::Inspect(id));
}

#[test]
fn viewing_a_finished_subagent_asks_once_shows_loading_then_its_transcript() {
    let root = Session::default();
    let child = finished_subagent(&root);
    let wire = FakeConnection::default();
    wire.holding_subagent(ChildSnapshot::of(
        child.id(),
        1,
        child.clone(),
        child.live(),
    ));
    let listed = ListedSubagent::of(&child).expect("a Subagent");
    let (mut runtime, wire) = runtime_listing(root, vec![listed], wire);
    runtime.draw();
    assert_eq!(subagent_calls(&wire), 0);

    view(&runtime, Some(child.id()));
    runtime.draw();
    let loading = screen(&runtime);
    assert!(loading.contains("Loading"), "{loading}");
    assert!(loading.contains("general label"), "{loading}");

    runtime.draw();
    runtime.draw();
    let loaded = screen(&runtime);
    assert!(loaded.contains("combed the repository"), "{loaded}");
    assert!(!loaded.contains("Loading"), "{loaded}");
    assert_eq!(subagent_calls(&wire), 1);
}

#[test]
fn a_subagent_that_cannot_be_loaded_says_why_and_leaves_the_root_usable() {
    let root = Session::default();
    let child = finished_subagent(&root);
    let listed = ListedSubagent::of(&child).expect("a Subagent");
    let (mut runtime, wire) = runtime_listing(root, vec![listed], FakeConnection::default());
    runtime.draw();

    view(&runtime, Some(child.id()));
    runtime.draw();
    runtime.draw();

    let failed = screen(&runtime);
    assert!(failed.contains("Could not load this Subagent"), "{failed}");
    assert!(failed.contains("no such Subagent"), "{failed}");

    view(&runtime, None);
    runtime.draw();
    let main = screen(&runtime);
    assert!(!main.contains("Could not load"), "{main}");
    view(&runtime, Some(child.id()));
    runtime.draw();
    assert_eq!(subagent_calls(&wire), 2, "viewing again retries");
}

#[test]
fn choosing_a_finished_subagent_in_the_context_tab_asks_for_it() {
    let root = Session::default();
    let child = finished_subagent(&root);
    let wire = FakeConnection::default();
    wire.holding_subagent(ChildSnapshot::of(
        child.id(),
        1,
        child.clone(),
        child.live(),
    ));
    // The answer stays on its way, so the tab keeps saying so.
    wire.withholding_subagents();
    let listed = ListedSubagent::of(&child).expect("a Subagent");
    let (mut runtime, wire) = runtime_listing(root, vec![listed], wire);
    runtime.draw();
    runtime.submit_composer("/context".into());
    runtime.draw();
    assert_eq!(subagent_calls(&wire), 0, "listing it is not choosing it");

    // Open the agent selector, move to the Subagent and choose it.
    for key in [Key::Enter, Key::Down, Key::Enter] {
        press(&mut runtime, key);
    }

    let shown = screen(&runtime);
    assert!(shown.contains("▸ general label"), "{shown}");
    assert!(shown.contains("Loading…"), "{shown}");
    assert_eq!(subagent_calls(&wire), 1);
}

#[test]
fn a_subagent_chosen_in_the_context_tab_that_cannot_be_loaded_says_why_there() {
    let root = Session::default();
    let listed = ListedSubagent::of(&finished_subagent(&root)).expect("a Subagent");
    let (mut runtime, _wire) = runtime_listing(root, vec![listed], FakeConnection::default());
    runtime.draw();
    runtime.submit_composer("/context".into());
    runtime.draw();

    for key in [Key::Enter, Key::Down, Key::Enter] {
        press(&mut runtime, key);
    }
    runtime.draw();

    let failed = screen(&runtime);
    assert!(failed.contains("▸ general label"), "{failed}");
    assert!(failed.contains("Could not load this Subagent"), "{failed}");
    assert!(failed.contains("no such Subagent"), "{failed}");
}
