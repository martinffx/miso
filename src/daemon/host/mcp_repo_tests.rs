//! A root's `.mcp.json`: its servers start only for an approved, unchanged file, and the Client is
//! given what to ask about before that. Uses the fake server of `mcp_tests`.

use super::mcp_tests::{ECHO, Pids, offered, open, settled, status, submit, write_server};
use crate::agent::mcp_permissions::ServerName;
use crate::agent::types::McpStatus;
use crate::config::{DirectoryTrust, FileHash, ProjectServerDecision, ServerAnswer, TrustKey};
use crate::daemon::test_support::{
    Fixture, McpSetup, Script, answered, instant, snapshot, until_session,
};
use crate::project::ClientEnv;
use crate::protocol::{OpenStart, Snapshot};

/// The servers of a repo's `.mcp.json`. Its own `permissions` must change nothing.
const REPO_FILE: &str = r#"{"permissions":{"mcp":["fake/*"]},"mcpServers":{"fake":{
  "command":"/bin/sh","args":["{dir}/server.sh"],
  "env":{"FAKE_LOG":"{dir}/repo.log","FAKE_NAME":"fake","PATH":"/usr/bin:/bin"}}}}"#;

/// What the user's `miso.toml` holds for a root's `.mcp.json`.
#[derive(Clone, Copy)]
enum Saved {
    Nothing,
    Approved,
    Declined,
    /// An approval of some other version of the file.
    ApprovedChanged,
    /// The root is marked untrusted, and the file approved.
    Untrusted,
    /// The file is approved, and `miso.toml` has switched off its server `fake`.
    ApprovedWithFakeDisabled,
}

/// A fixture whose `work` root holds `file` with `{dir}` replaced, and `saved` for it.
async fn repo_fixture(
    script: Script,
    miso: &'static str,
    file: &'static str,
    saved: Saved,
) -> (Fixture, Pids) {
    let f = Fixture::with_mcp_saved(
        script,
        McpSetup {
            toml: miso,
            rules: &[],
        },
        move |tmp, defaults| {
            let key = TrustKey::new(&tmp.join("work")).unwrap();
            let text = file.replace("{dir}", &tmp.display().to_string());
            let decision = |answer, bytes: &[u8]| ProjectServerDecision {
                answer,
                hash: FileHash::of(bytes),
            };
            let (trust, answer) = match saved {
                Saved::Nothing => (None, None),
                Saved::Approved => (
                    None,
                    Some(decision(ServerAnswer::Approved, text.as_bytes())),
                ),
                Saved::Declined => (
                    None,
                    Some(decision(ServerAnswer::Declined, text.as_bytes())),
                ),
                Saved::ApprovedChanged => (None, Some(decision(ServerAnswer::Approved, b"{}"))),
                Saved::ApprovedWithFakeDisabled => {
                    defaults
                        .disabled_servers
                        .insert(ServerName::try_from("fake".to_owned()).unwrap());
                    (
                        None,
                        Some(decision(ServerAnswer::Approved, text.as_bytes())),
                    )
                }
                Saved::Untrusted => (
                    Some(DirectoryTrust::Untrusted),
                    Some(decision(ServerAnswer::Approved, text.as_bytes())),
                ),
            };
            defaults
                .projects
                .extend(trust.map(|trust| (key.clone(), trust)));
            defaults
                .project_servers
                .extend(answer.map(|answer| (key, answer)));
        },
    )
    .await;
    write_server(&f);
    let dir = f.tmp.path().canonicalize().unwrap();
    std::fs::write(
        f.launch().join(".mcp.json"),
        file.replace("{dir}", &dir.display().to_string()),
    )
    .unwrap();
    let pids = Pids(f.tmp.path().to_path_buf());
    (f, pids)
}

/// Opens the root, lets its loop start and answer, and says whether `repo.log` was written,
/// which only a started repo server does. `home` makes the Workspace Root the Client's HOME.
async fn repo_server_started(saved: Saved, home: bool) -> bool {
    let (f, _pids) = repo_fixture(instant("hi"), "", REPO_FILE, saved).await;
    let mut vars = vec![
        ("SHELL", "/bin/sh".to_owned()),
        ("PATH", "/usr/bin:/bin".to_owned()),
    ];
    if home {
        vars.push(("HOME", f.launch().display().to_string()));
    }
    let root = f
        .registry
        .open(OpenStart::New, f.launch(), ClientEnv::from_vars(vars))
        .await
        .unwrap();
    // The loop starts after the servers connect, so an answer means every start has happened.
    submit(&root, "hi").await;
    until_session(&root, |session| answered(session, "hi")).await;
    let started = f.tmp.path().join("repo.log").exists();
    let tools = offered(&f).await;
    assert_eq!(
        started,
        tools.contains(&ECHO.to_owned()),
        "started and offered agree: {tools:?}"
    );
    drop(root);
    f.settle().await;
    started
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_unchanged_file_starts_its_servers() {
    assert!(repo_server_started(Saved::Approved, false).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_process_starts_for_an_undecided_file() {
    assert!(!repo_server_started(Saved::Nothing, false).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_process_starts_for_a_declined_file() {
    assert!(!repo_server_started(Saved::Declined, false).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_process_starts_for_a_file_changed_since_its_approval() {
    assert!(!repo_server_started(Saved::ApprovedChanged, false).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_process_starts_in_an_untrusted_root() {
    assert!(!repo_server_started(Saved::Untrusted, false).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_process_starts_in_the_home_root_even_when_approved() {
    assert!(!repo_server_started(Saved::Approved, true).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_repo_tool_is_offered_and_the_files_own_rules_allow_nothing() {
    let (f, _pids) = repo_fixture(Script::McpCall(ECHO), "", REPO_FILE, Saved::Approved).await;
    let root = open(&f).await;

    submit(&root, "call it").await;
    let session = until_session(&root, |session| !session.awaiting_approvals().is_empty()).await;

    assert!(offered(&f).await.contains(&ECHO.to_owned()));
    let waiting = session.awaiting_approvals();
    assert!(waiting[0].approval().unwrap().title.contains("fake/echo"));
    drop(root);
    f.settle().await;
}

/// The server `fake` of `miso.toml`, which is switched off while the repo's file names it too.
const DISABLED_MISO: &str = r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_LOG = "{dir}/miso.log", FAKE_NAME = "fake", PATH = "/usr/bin:/bin" }
"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_repo_server_named_like_a_disabled_miso_toml_server_does_not_start() {
    let (f, _pids) = repo_fixture(
        instant("hi"),
        DISABLED_MISO,
        REPO_FILE,
        Saved::ApprovedWithFakeDisabled,
    )
    .await;
    let root = open(&f).await;

    let state = settled(&root).await;
    submit(&root, "hi").await;
    until_session(&root, |session| answered(session, "hi")).await;

    assert_eq!(*status(&state, "fake"), McpStatus::Disabled);
    assert_eq!(state.servers.len(), 1, "{state:?}");
    assert!(
        state.problems.iter().any(|p| p.label == "fake"),
        "{state:?}"
    );
    let dir = f.tmp.path();
    assert!(!dir.join("miso.log").exists() && !dir.join("repo.log").exists());
    assert!(!offered(&f).await.contains(&ECHO.to_owned()));
    drop(root);
    f.settle().await;
}

/// Two servers of the user's, one of them with a bad entry; the repo's file names both, adds an
/// `sse` server and one good server.
const CLASH_MISO: &str = r#"
[mcp.servers.fake]
command = "/bin/sh"
args = ["{dir}/server.sh"]
env = { FAKE_LOG = "{dir}/miso.log", FAKE_NAME = "fake", PATH = "/usr/bin:/bin" }

[mcp.servers.broken]
command = 5
"#;

const CLASH_FILE: &str = r#"{"mcpServers":{
  "fake":{"command":"/bin/sh","args":["{dir}/server.sh"],"env":{"FAKE_LOG":"{dir}/clash.log"}},
  "broken":{"command":"/bin/sh","args":["{dir}/server.sh"],"env":{"FAKE_LOG":"{dir}/clash.log"}},
  "old":{"type":"sse","url":"https://x.test/sse"},
  "good":{"type":"stdio","command":"/bin/sh","args":["{dir}/server.sh"],
          "env":{"FAKE_LOG":"{dir}/repo.log","FAKE_NAME":"good","PATH":"/usr/bin:/bin"}}}}"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_name_miso_toml_defines_wins_and_every_problem_of_the_file_is_reported() {
    let (f, _pids) = repo_fixture(instant("hi"), CLASH_MISO, CLASH_FILE, Saved::Approved).await;
    let root = open(&f).await;

    let state = settled(&root).await;

    assert_eq!(*status(&state, "good"), McpStatus::Connected);
    assert_eq!(*status(&state, "fake"), McpStatus::Connected);
    let labels: Vec<_> = state.problems.iter().map(|p| p.label.as_str()).collect();
    for label in ["broken", "fake", "old"] {
        assert!(labels.contains(&label), "{label} in {labels:?}");
    }
    let dir = f.tmp.path();
    assert!(dir.join("miso.log").exists() && dir.join("repo.log").exists());
    assert!(!dir.join("clash.log").exists(), "a repo entry took a name");
    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_symlinked_file_starts_nothing_and_is_reported() {
    let (f, _pids) = repo_fixture(instant("hi"), "", REPO_FILE, Saved::Approved).await;
    let link = f.launch().join(".mcp.json");
    let real = f.tmp.path().join("real.json");
    std::fs::rename(&link, &real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let root = open(&f).await;

    let state = until_session(&root, |session| session.live().mcp().is_some()).await;

    let state = state.live().mcp().unwrap();
    assert!(state.servers.is_empty());
    assert_eq!(state.problems.len(), 1, "{state:?}");
    submit(&root, "hi").await;
    until_session(&root, |session| answered(session, "hi")).await;
    assert!(!f.tmp.path().join("repo.log").exists());
    drop(root);
    f.settle().await;
}

/// A root opened through the Daemon gives the Client a Snapshot that carries the summary, in the
/// field of its own and never as a Live Change, with the answer saved for this version of the
/// file; an untrusted root has none.
#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_carries_the_summary_with_the_saved_answer_unless_the_root_is_blocked() {
    use crate::agent::types::LiveChange;
    let summary_of = |saved| async move {
        let (f, _pids) = repo_fixture(instant("hi"), "", REPO_FILE, saved).await;
        let root = open(&f).await;
        let on_the_wire = Snapshot::of(0, snapshot(&root).await, Vec::new());
        let received: Snapshot =
            serde_json::from_str(&serde_json::to_string(&on_the_wire).unwrap()).unwrap();
        assert!(
            !received
                .live
                .iter()
                .any(|change| matches!(change, LiveChange::ProjectServers(_))),
            "an update never carries it"
        );
        drop(root);
        f.settle().await;
        received.project_servers
    };

    let answer_of = |saved| async move { summary_of(saved).await.expect("summarised").answer };
    let asked = summary_of(Saved::Nothing).await.expect("summarised");
    assert_eq!(asked.servers.len(), 1);
    assert_eq!(asked.servers[0].name.as_str(), "fake");
    assert_eq!(asked.answer, None);
    assert_eq!(
        answer_of(Saved::Approved).await,
        Some(ServerAnswer::Approved)
    );
    assert_eq!(
        answer_of(Saved::Declined).await,
        Some(ServerAnswer::Declined)
    );
    assert_eq!(answer_of(Saved::ApprovedChanged).await, None);
    assert!(summary_of(Saved::Untrusted).await.is_none());
}
