//! The Trust step: an undecided folder is asked about once, in the editor, as a form attached to the
//! call that opens a thread. The answer is saved on a temporary new Session; then the Session the
//! editor asked for is opened on the same connection. Dismissing the form saves nothing.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::v1::schema::{
    ClientCapabilities, ElicitationAction, ElicitationMode, ElicitationScope, SessionId,
    SessionUpdate,
};

use super::harness::{Conn, Daemon, Editor, Opening, Seen, Stored, chunk_text, submitted};
use crate::acp::threads::Threads;
use crate::agent::protocol::{Action, Reply, RequestId};
use crate::agent::types::{LiveChange, Session};
use crate::config::{ConfigState, DirectoryTrust, Projects, Setting, SettingKey, TrustKey};
use crate::project::{ClientEnv, SessionOrigin};
use crate::protocol::{Catalogs, ClientCall, OpenStart, SandboxBackend, SandboxStatus, Update};

const TRUST: &str = "trusted";
const DONT: &str = "untrusted";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Call {
    New,
    Load,
    Resume,
}

const CALLS: [Call; 3] = [Call::New, Call::Load, Call::Resume];

/// What the folder and the editor are like.
struct Setup {
    decided: Option<DirectoryTrust>,
    sandbox: SandboxStatus,
    /// The folder is the user's HOME, as the editor's process says.
    home: bool,
    forms: bool,
}

impl Setup {
    /// A folder with no decision, a Sandbox that is active and an editor that shows forms.
    fn asking() -> Self {
        Self {
            decided: None,
            sandbox: SandboxStatus::On(SandboxBackend::Seatbelt),
            home: false,
            forms: true,
        }
    }
}

/// An editor and a scripted Daemon, whose Sessions are in one folder.
struct Scene {
    _dir: tempfile::TempDir,
    root: PathBuf,
    key: TrustKey,
    daemon: Daemon,
    editor: Editor,
    /// What a load or resume asks for.
    stored: Session,
}

fn config(key: &TrustKey, decided: Option<DirectoryTrust>) -> ConfigState {
    let mut config = ConfigState::for_test(BTreeMap::new(), std::path::Path::new("/miso.toml"));
    config.saved = Arc::new(crate::config::SavedDefaults {
        projects: decided
            .map(|trust| (key.clone(), trust))
            .into_iter()
            .collect::<Projects>(),
        ..(*config.saved).clone()
    });
    config
}

impl Scene {
    async fn start(setup: Setup) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let key = TrustKey::new(&root).unwrap();
        let origin = SessionOrigin::new(root.clone(), root.clone()).unwrap();
        let catalogs = Catalogs {
            sandbox: setup.sandbox,
            ..Catalogs::default()
        };
        let live = vec![LiveChange::Config(Arc::new(config(&key, setup.decided)))];
        let (stored, _) = submitted(&Session::default(), 0, "earlier");
        let daemon = Daemon::serving(origin, catalogs)
            .showing(live)
            .and_storing(vec![Stored {
                session: stored.clone(),
                children: Vec::new(),
            }]);
        let mut threads = Threads::new(daemon.target());
        if setup.home {
            threads = threads.with_env(ClientEnv::from_vars([("HOME", root.as_os_str())]));
        }
        let capabilities = if setup.forms {
            super::harness::with_forms()
        } else {
            ClientCapabilities::new()
        };
        let editor = Editor::connect_with(&threads, capabilities).await;
        Self {
            _dir: dir,
            root,
            key,
            daemon,
            editor,
            stored,
        }
    }

    fn asked_for(&self) -> SessionId {
        SessionId::new(self.stored.id().to_string())
    }

    fn begin(&self, call: Call) -> Opening {
        match call {
            Call::New => self.editor.start_new(&self.root),
            Call::Load => self.editor.start_load(&self.asked_for(), &self.root),
            Call::Resume => self.editor.start_resume(&self.asked_for(), &self.root),
        }
    }

    /// The Client that opened first, with a stored Session opened after it when the editor asked
    /// for one and nothing was asked about the folder.
    fn seat(&self, call: Call) -> Conn {
        let mut conn = self.daemon.seated();
        if call != Call::New {
            conn.serve_reopen(self.stored.clone());
        }
        conn
    }

    /// The form the editor is shown, which must be the Trust question.
    async fn form(&mut self) -> crate::acp::tests::harness::Form {
        self.editor.form().await.1
    }

    /// The Daemon takes the Trust decision `trust` and publishes the Live Config with it.
    fn saves(&self, conn: &mut Conn, trust: DirectoryTrust) {
        let (request, action) = conn.next_request();
        assert_eq!(
            action,
            Action::SetSetting(Setting::ProjectTrust(self.key.clone(), trust))
        );
        accepted(conn, request);
        publish(conn, config(&self.key, Some(trust)));
    }
}

fn accepted(conn: &mut Conn, request: RequestId) {
    conn.reply(
        request,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: None,
        },
    );
}

fn publish(conn: &mut Conn, config: ConfigState) {
    conn.update(Update::Live {
        after_seq: 0,
        change: LiveChange::Config(Arc::new(config)),
    });
}

/// The text the editor is told next, as a message from the agent.
async fn told(editor: &mut Editor) -> String {
    loop {
        if let Seen::Update(update) = editor.next().await
            && matches!(update.update, SessionUpdate::AgentMessageChunk(_))
        {
            return chunk_text(&update.update).unwrap().to_owned();
        }
    }
}

/// What the agent says to the editor before another Client's message `marker` reaches it.
async fn said_before(editor: &mut Editor, conn: &mut Conn, marker: &str) -> Vec<String> {
    conn.tell(marker);
    let mut said = Vec::new();
    loop {
        match editor.next().await {
            Seen::Update(update) => match (&update.update, chunk_text(&update.update)) {
                (_, Some(text)) if text == marker => return said,
                (SessionUpdate::AgentMessageChunk(_), Some(text)) => said.push(text.to_owned()),
                _ => {}
            },
            Seen::Opened(_) => {}
            other => panic!("{other:?} came before {marker:?}"),
        }
    }
}

/// Opens a thread with `call` and checks that the editor is shown no form.
async fn is_not_asked(setup: Setup, call: Call) {
    let mut scene = Scene::start(setup).await;
    let opening = scene.begin(call);
    let mut conn = scene.seat(call);

    opening.answer().await.unwrap();

    // Anything asked of the editor came before another Client's message.
    let said = said_before(&mut scene.editor, &mut conn, "marker").await;
    assert!(said.is_empty(), "{said:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undecided_folder_asks_on_the_open_call_and_a_trust_answer_opens_a_fresh_session() {
    let mut scene = Scene::start(Setup::asking()).await;
    let mut opening = scene.begin(Call::New);
    let mut temp = scene.daemon.seated();
    let temporary = temp.session().id();

    let form = scene.form().await;

    assert!(matches!(form.request.scope(), ElicitationScope::Request(_)));
    let ElicitationMode::Form(shown) = &form.request.mode else {
        panic!("a form");
    };
    assert_eq!(
        shown.requested_schema.properties.keys().collect::<Vec<_>>(),
        ["trust"]
    );
    assert!(
        form.request
            .message
            .contains(&scene.root.display().to_string())
    );
    assert!(opening.still_open().await, "session/new waits for the form");
    form.accept(&[("trust", TRUST)]);
    let (request, _) = temp.next_request();
    accepted(&mut temp, request);
    // A save is accepted before it is written: the Live Config that has not changed shows nothing.
    publish(&mut temp, config(&scene.key, None));
    assert!(opening.still_open().await, "the answer is not written yet");
    publish(&mut temp, config(&scene.key, Some(DirectoryTrust::Trusted)));
    let fresh = Session::default();
    let open = temp.serve_reopen(fresh.clone());

    assert_eq!(open.start, OpenStart::New);
    let id = opening.answer().await.unwrap();
    assert_eq!(id.to_string(), fresh.id().to_string());
    assert_ne!(
        id.to_string(),
        temporary.to_string(),
        "not the temporary one"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dont_trust_answer_is_saved_and_keeps_the_session_the_form_was_asked_on() {
    let mut scene = Scene::start(Setup::asking()).await;
    let opening = scene.begin(Call::New);
    let mut temp = scene.daemon.seated();
    let temporary = temp.session().id();

    scene.form().await.accept(&[("trust", DONT)]);
    scene.saves(&mut temp, DirectoryTrust::Untrusted);

    let id = opening.answer().await.unwrap();
    assert_eq!(id.to_string(), temporary.to_string());
    let reopened = scene
        .daemon
        .asked()
        .iter()
        .filter(|call| matches!(call, ClientCall::Open(_)))
        .count();
    assert_eq!(reopened, 1, "no second Session was opened");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trust_answer_opens_the_stored_session_after_it_is_saved() {
    for call in [Call::Load, Call::Resume] {
        let mut scene = Scene::start(Setup::asking()).await;
        let opening = scene.begin(call);
        let mut temp = scene.daemon.seated();

        scene.form().await.accept(&[("trust", TRUST)]);
        scene.saves(&mut temp, DirectoryTrust::Trusted);
        let open = temp.serve_reopen(scene.stored.clone());

        assert_eq!(
            open.start,
            OpenStart::Resume {
                id: scene.stored.id()
            },
            "{call:?}"
        );
        let id = opening.answer().await.unwrap();
        assert_eq!(id, scene.asked_for(), "{call:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loaded_session_that_may_already_be_live_is_told_the_answer_applies_when_it_next_starts()
{
    let mut scene = Scene::start(Setup::asking()).await;
    let opening = scene.begin(Call::Load);
    let mut temp = scene.daemon.seated();

    scene.form().await.accept(&[("trust", TRUST)]);
    scene.saves(&mut temp, DirectoryTrust::Trusted);
    temp.serve_reopen(scene.stored.clone());
    opening.answer().await.unwrap();

    let said = told(&mut scene.editor).await;
    assert!(said.contains("next starts"), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_said_of_a_stored_session_when_the_answer_is_not_to_trust() {
    let mut scene = Scene::start(Setup::asking()).await;
    let opening = scene.begin(Call::Resume);
    let mut temp = scene.daemon.seated();

    scene.form().await.accept(&[("trust", DONT)]);
    scene.saves(&mut temp, DirectoryTrust::Untrusted);
    let mut conn = {
        temp.serve_reopen(scene.stored.clone());
        temp
    };
    opening.answer().await.unwrap();

    let said = said_before(&mut scene.editor, &mut conn, "marker").await;
    assert!(said.is_empty(), "{said:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dismissing_the_form_saves_nothing_and_continues_untrusted() {
    for call in CALLS {
        for dismissal in [
            ElicitationAction::Decline,
            ElicitationAction::Cancel,
            // A choice that is not one of the two.
            ElicitationAction::Accept(Default::default()),
        ] {
            let mut scene = Scene::start(Setup::asking()).await;
            let opening = scene.begin(call);
            let mut conn = scene.daemon.seated();
            let temporary = conn.session().id();

            scene.form().await.answer(dismissal);
            if call != Call::New {
                conn.serve_reopen(scene.stored.clone());
            }

            let id = opening.answer().await.unwrap();
            let expected = match call {
                Call::New => temporary.to_string(),
                _ => scene.stored.id().to_string(),
            };
            assert_eq!(id.to_string(), expected, "{call:?}");
            // The first call after opening is the prompt, not a save.
            let prompted = scene.editor.prompt(&id, "hello");
            let (_, text) = conn.next_prompt();
            assert_eq!(text, "hello");
            drop(prompted);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_form_the_editor_fails_to_show_is_a_dismissal() {
    let mut scene = Scene::start(Setup::asking()).await;
    let opening = scene.begin(Call::New);
    let mut conn = scene.daemon.seated();

    scene.form().await.fail();

    let id = opening.answer().await.unwrap();
    assert_eq!(id.to_string(), conn.session().id().to_string());
    let _prompted = scene.editor.prompt(&id, "hello");
    conn.next_prompt();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_save_that_fails_continues_untrusted_and_says_so() {
    let mut scene = Scene::start(Setup::asking()).await;
    let opening = scene.begin(Call::New);
    let mut temp = scene.daemon.seated();
    let temporary = temp.session().id();

    scene.form().await.accept(&[("trust", TRUST)]);
    let (request, _) = temp.next_request();
    accepted(&mut temp, request);
    let mut failed = config(&scene.key, None);
    failed.save_error = Some(Arc::new((SettingKey::ProjectTrust, "disk full".to_owned())));
    publish(&mut temp, failed);

    let id = opening.answer().await.unwrap();
    assert_eq!(
        id.to_string(),
        temporary.to_string(),
        "no Session was opened after"
    );
    let said = told(&mut scene.editor).await;
    assert!(said.contains("disk full"), "{said}");
    assert!(said.contains("untrusted"), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_daemon_lost_during_the_save_fails_the_open_call() {
    for call in CALLS {
        let mut scene = Scene::start(Setup::asking()).await;
        let opening = scene.begin(call);
        let mut temp = scene.daemon.seated();

        scene.form().await.accept(&[("trust", TRUST)]);
        let (request, _) = temp.next_request();
        accepted(&mut temp, request);
        temp.hang_up();

        let answer = tokio::time::timeout(std::time::Duration::from_secs(5), opening.answer())
            .await
            .unwrap_or_else(|_| panic!("{call:?} hangs"));
        assert!(answer.is_err(), "{call:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_save_the_daemon_refuses_continues_untrusted_and_says_so() {
    let mut scene = Scene::start(Setup::asking()).await;
    let opening = scene.begin(Call::Resume);
    let mut temp = scene.daemon.seated();

    scene.form().await.accept(&[("trust", TRUST)]);
    let (request, _) = temp.next_request();
    temp.refuse(
        request,
        crate::protocol::RpcError::InvalidRequest("no".into()),
    );
    temp.serve_reopen(scene.stored.clone());

    opening.answer().await.unwrap();
    let said = told(&mut scene.editor).await;
    assert!(said.contains("Could not save"), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decided_folder_is_not_asked_about() {
    for decided in [DirectoryTrust::Trusted, DirectoryTrust::Untrusted] {
        for call in CALLS {
            let setup = Setup {
                decided: Some(decided),
                ..Setup::asking()
            };
            is_not_asked(setup, call).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_is_never_asked_about() {
    for call in CALLS {
        let setup = Setup {
            home: true,
            ..Setup::asking()
        };
        is_not_asked(setup, call).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inactive_sandbox_does_not_ask() {
    for sandbox in [
        SandboxStatus::Off,
        SandboxStatus::Unavailable("no backend".into()),
    ] {
        for call in CALLS {
            let setup = Setup {
                sandbox: sandbox.clone(),
                ..Setup::asking()
            };
            is_not_asked(setup, call).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_editor_with_no_forms_continues_untrusted_on_the_session_it_asked_for() {
    let scene = Scene::start(Setup {
        forms: false,
        ..Setup::asking()
    })
    .await;
    let new = scene.begin(Call::New);
    let conn = scene.daemon.seated();
    new.answer().await.unwrap();
    assert_eq!(conn.opened_with.start, OpenStart::New);
    let stored = scene.begin(Call::Load);
    let conn = scene.daemon.seated();
    stored.answer().await.unwrap();
    assert_eq!(
        conn.opened_with.start,
        OpenStart::Resume {
            id: scene.stored.id()
        },
        "the stored Session is the first one opened"
    );
}
