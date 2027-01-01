use super::*;
use crate::LiveSession;
use crate::session_store::SessionStore;
use crate::session_store::log::{read_log, replay};
use miso_core::project::Project;
use miso_core::protocol::RequestId;
use miso_core::tool::{GateRequest, ToolResult};
use miso_core::types::event::SessionDraft;
use miso_core::types::{
    ActivityUpdate, AssignmentProvenance, DelegatedAssignment, DelegationMetadata, ExternalStatus,
    RunOutcome, Session, UserMessage,
};

/// What a full replay says of the log at `path`.
fn replayed(path: &Path) -> Option<LastAssignment> {
    let session = replay(&read_log(path).ok()?).ok()??;
    let run = session.delegation()?;
    Some(LastAssignment {
        delegating_session_id: run.delegating_session_id,
        number: run.assignment_number(),
        open: !run.is_settled(),
    })
}

/// A message taken and sent to the model.
fn sends(draft: &mut SessionDraft, text: &str) {
    let turn = draft
        .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
        .unwrap();
    draft
        .apply_decider(|s| s.mark_user_turn_ready(turn))
        .unwrap();
    let selected = draft.apply_certain_decider(Session::select_ready_user_turns);
    draft
        .apply_decider(|s| s.mark_submitting_user_turns_done(&selected))
        .unwrap();
}

/// Looks like the events the scan reads, to be sure it does not.
const LIKE_A_LINE: &str = r#""event":{"type":"SessionSet","AssignmentOpened":null},"end":true}"#;

struct Subagent {
    live: LiveSession,
    path: std::path::PathBuf,
    /// Dropped after the Live Session, which reads its log as it closes.
    _dir: tempfile::TempDir,
}

impl Subagent {
    fn new(acp: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::for_test(
            dir.path().into(),
            Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap(),
        );
        let parent = Uuid::new_v4();
        let session = Session::delegated_from(
            Session::default(),
            DelegationMetadata::new(
                parent,
                "spawn".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "look".into(),
                },
                "Look".into(),
            ),
        );
        let mut draft = SessionDraft::new(session);
        if acp {
            draft
                .apply_decider(|s| {
                    s.bind_acp(
                        miso_core::config::ProviderId::new("cursor").unwrap(),
                        "conversation".to_owned().try_into().unwrap(),
                    )
                })
                .unwrap();
        }
        let session = draft.into_parts().0;
        let path = store.child_log_path(parent, session.id());
        let live = LiveSession::start_child(store, session).unwrap();
        Self {
            _dir: dir,
            live,
            path,
        }
    }

    /// One commit, as one request.
    fn commit(&mut self, change: impl FnOnce(&mut SessionDraft)) {
        self.live.change(change);
    }

    /// A message, a reply that calls a tool with a big output, and the call's result. An ACP
    /// agent reports the tool it ran itself.
    fn answers(&mut self, text: &str) {
        self.commit(|draft| sends(draft, text));
        self.commit(|draft| draft.start_assistant_turn().unwrap());
        if !self.live.session().runtime().is_native() {
            self.reports_a_tool();
        } else {
            self.calls_a_tool();
        }
        self.commit(|draft| {
            draft
                .apply_decider(Session::finalize_assistant_turn)
                .unwrap()
        });
    }

    fn reports_a_tool(&mut self) {
        for status in [ExternalStatus::InProgress, ExternalStatus::Completed] {
            let delta = self
                .live
                .session()
                .external_activity_delta(ActivityUpdate {
                    call_id: "call".into(),
                    title: Some("Run".into()),
                    status: Some(status),
                    output: Some(LIKE_A_LINE.repeat(20)),
                })
                .unwrap();
            self.live.stream(delta).unwrap();
        }
    }

    fn calls_a_tool(&mut self) {
        self.commit(|draft| {
            let arguments = serde_json::json!({"path": "a"});
            let id = draft
                .apply_decider(|s| {
                    s.append_provider_tool_call("fc", "call", "read", arguments.to_string())
                })
                .unwrap();
            draft
                .apply_decider(|s| s.prepare_provider_tool(id, GateRequest::new(arguments)))
                .unwrap();
            draft
                .apply_decider(|s| s.start_provider_tool_item(id))
                .unwrap();
            let result = ToolResult::from_execution(Ok(LIKE_A_LINE.repeat(20).into()), true);
            draft
                .apply_decider(|s| s.settle_provider_tool(id, result))
                .unwrap();
        });
    }

    fn settles(&mut self, outcome: RunOutcome) {
        self.commit(|draft| draft.apply_certain_decider(|s| s.end_assignment(outcome)));
    }

    /// The next Assignment, opened in one commit with its Mode and message, as a restart does.
    fn opens(&mut self) {
        self.commit(|draft| {
            draft.apply_decider(Session::open_assignment).unwrap();
            draft.apply_certain_decider(|s| s.record_mode("plan"));
            sends(draft, "more");
        });
    }

    /// The log's bytes, everything committed written.
    async fn written(&mut self) -> Vec<u8> {
        self.live.flush().await.unwrap();
        std::fs::read(&self.path).unwrap()
    }
}

/// A Subagent through every way its Assignment changes.
async fn eventful(acp: bool) -> (Subagent, Vec<u8>) {
    let mut subagent = Subagent::new(acp);
    subagent.commit(|draft| draft.apply_certain_decider(|s| s.record_mode("code")));
    subagent.answers("first");
    subagent.settles(RunOutcome::Completed {
        response: "done".into(),
    });
    subagent.opens();
    subagent.settles(RunOutcome::Failed {
        error: "network".into(),
        incomplete_response: "partial".into(),
    });
    // Stopped by the user.
    subagent.opens();
    subagent.commit(|draft| draft.apply_certain_decider(Session::record_stop));
    subagent.commit(|draft| {
        let outcome = RunOutcome::Cancelled {
            incomplete_response: String::new(),
        };
        draft.apply_certain_decider(|s| s.end_assignment(outcome));
    });
    // Cut off and continued after a restart.
    subagent.opens();
    subagent.commit(|draft| draft.start_assistant_turn().unwrap());
    subagent.commit(|draft| draft.apply_certain_decider(Session::recover_cut_off_work));
    subagent.settles(RunOutcome::Interrupted {
        incomplete_response: String::new(),
    });
    // A request that changed nothing.
    let request: RequestId = Uuid::new_v4();
    subagent
        .live
        .begin_request(request, miso_core::protocol::ReplySender::channel().0);
    subagent
        .live
        .record_rejection(miso_core::types::event::Rejection::ChildNotWaiting);
    subagent.live.finish_request();
    subagent.opens();
    let bytes = subagent.written().await;
    (subagent, bytes)
}

/// The scan says what a replay says of the log cut at any place: after a line, within one, and
/// between the lines of one commit.
#[tokio::test]
async fn the_scan_agrees_with_a_replay_wherever_the_log_is_cut() {
    for acp in [false, true] {
        agrees_wherever_cut(acp).await;
    }
}

async fn agrees_wherever_cut(acp: bool) {
    let (subagent, bytes) = eventful(acp).await;
    let written = String::from_utf8_lossy(&bytes);
    assert_eq!(written.contains(r#""conversation""#), acp, "the binding");
    let id = subagent.live.session().id();
    assert_eq!(
        replayed(&subagent.path).unwrap().number,
        4,
        "the fixture went through every Assignment"
    );
    let cut = subagent.path.with_extension("cut");
    let ends: Vec<usize> = bytes
        .iter()
        .enumerate()
        .filter_map(|(at, byte)| (*byte == b'\n').then_some(at + 1))
        .collect();
    let mut states = std::collections::HashSet::new();
    let mut start = 0;
    for end in ends {
        for length in [start + (end - start) / 2, end - 1, end] {
            std::fs::write(&cut, &bytes[..length]).unwrap();
            let expected = replayed(&cut);
            assert_eq!(last_assignment(&cut, id), expected, "cut at byte {length}");
            states.extend(expected.map(|last| (last.number, last.open)));
        }
        start = end;
    }
    assert_eq!(
        states.len(),
        9,
        "Assignments 0 to 3 open and settled, and 4 open"
    );
}

#[tokio::test]
async fn a_log_the_scan_does_not_understand_is_left_to_the_replay() {
    let (subagent, bytes) = eventful(false).await;
    let id = subagent.live.session().id();
    let path = subagent.path.with_extension("bad");
    let text = String::from_utf8(bytes).unwrap();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let broken = [
        // Garbage, a gap and an unknown event.
        [&lines[..2], &["{not-json}\n"], &lines[2..]].concat(),
        [&lines[..2], &lines[3..]].concat(),
        vec![
            lines[0],
            "{\"seq\":2,\"at\":\"2026-01-01T00:00:00Z\",\"event\":{\"type\":\"Other\"},\"end\":true}\n",
        ],
        // No `Created` first.
        lines[1..].to_vec(),
    ];
    for (case, lines) in broken.iter().enumerate() {
        std::fs::write(&path, lines.concat()).unwrap();
        assert_eq!(last_assignment(&path, id), None, "case {case}");
    }
    assert_eq!(
        last_assignment(&subagent.path, Uuid::new_v4()),
        None,
        "another Session's log"
    );
    assert_eq!(last_assignment(&path.with_extension("missing"), id), None);
}
