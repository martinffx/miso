//! The Shell Tool under a Sandbox, driven through its gate as the scheduler does.

use super::*;
use crate::tool::ToolContext;
use crate::tool::ToolRegistry;
use crate::tools::sandbox::launch::ShellSandbox;
use crate::tools::sandbox::plan::{Availability, Backend};
use crate::tools::sandbox::policy::SandboxPolicy;
use miso_core::config::{DirectoryTrust, SandboxMode};
use miso_core::shell_permissions::{PermissionRule, ShellRules};
use serde_json::json;
use std::path::Path;

fn sandbox(mode: SandboxMode, availability: Availability, root: &Path) -> Arc<ShellSandbox> {
    sandbox_trusting(mode, availability, root, DirectoryTrust::Trusted)
}

fn sandbox_trusting(
    mode: SandboxMode,
    availability: Availability,
    root: &Path,
    trust: DirectoryTrust,
) -> Arc<ShellSandbox> {
    let env = miso_core::project::ClientEnv::capture();
    Arc::new(
        ShellSandbox::new(mode, availability, || {
            SandboxPolicy::new(
                root,
                &env,
                &root.join("data/auth.json"),
                &root.join("run"),
                trust,
            )
        })
        .unwrap(),
    )
}

/// Prompts for everything except `touch *` (a Config rule) and the Default rules.
fn permissions() -> ShellPermissions {
    let rules = ShellRules::try_from(vec![
        PermissionRule::try_from("touch *".to_owned()).unwrap(),
    ])
    .unwrap();
    ShellPermissions::new(
        rules,
        ShellRules::default(),
        miso_core::workspace_scope::WorkspaceScope::new(PathBuf::from("/")),
    )
    .0
}

fn tool(root: &Path, sandbox: Arc<ShellSandbox>) -> ShellTool {
    ShellTool::with_sandbox(
        root.to_path_buf(),
        "/bin/sh".into(),
        miso_core::project::ClientEnv::capture(),
        &ToolLimits::default(),
        permissions(),
        sandbox,
    )
}

/// What `arguments` asks the user, or `None` for no approval; the call is then denied unrun.
async fn gate_of(
    tool: Arc<dyn Tool>,
    arguments: Value,
) -> Result<Option<ApprovalRequest>, ToolError> {
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let task = tokio::spawn(async move { tool.execute(arguments, context).await });
    let Some(gate) = runtime.requests.recv().await else {
        return Err(task.await.unwrap().unwrap_err());
    };
    gate.decision.send(Err(ToolError::denied("test"))).unwrap();
    let _ = task.await;
    Ok(gate.request.approval)
}

fn active(root: &Path) -> ShellTool {
    let available = Availability::Available(Backend::Seatbelt);
    tool(root, sandbox(SandboxMode::On, available, root))
}

/// The whole description the model reads, for every Sandbox Mode and Directory Trust.
#[test]
fn the_description_is_the_approval_sentence_and_the_limits_of_the_sandbox() {
    const INTRO: &str =
        "Execute a non-interactive command with /bin/sh -c from the Workspace Root. ";
    const RULES: &str = "Commands not covered by a permission rule require user approval.";
    const TRUSTED: &str = " Commands run in a sandbox: they can write only in the workspace, temp dirs and user caches, plus the other checkouts of its git repository (the main checkout and linked worktrees), but not `.git`, the git common dir or `.miso/` (read-only) in any of them, nor the git hooks folder; they have no network except localhost; pathname Unix sockets are blocked, while local socketpair IPC works; credential files and credential env vars are hidden. Git writes (commit, add, checkout, stash, fetch) need `unsandboxed`. If a command fails because of the sandbox, retry it with `unsandboxed` set to a short reason; it may need approval.";
    const UNTRUSTED: &str = " Commands run in a read-only sandbox: this folder is untrusted: nothing is writable except a private temp dir (`$TMPDIR`, emptied after each call); set `unsandboxed` with a reason for any other write. They have no network; pathname Unix sockets are blocked, while local socketpair IPC works; credential files and credential env vars are hidden. If a command fails because of the sandbox, retry it with `unsandboxed` set to a short reason; it may need approval.";

    let root = tempfile::tempdir().unwrap();
    let available = || Availability::Available(Backend::Seatbelt);
    let cases = [
        (SandboxMode::Off, available(), ""),
        (
            SandboxMode::On,
            Availability::Unavailable("none".into()),
            "",
        ),
        (SandboxMode::On, available(), TRUSTED),
        (SandboxMode::On, available(), UNTRUSTED),
    ];
    for (mode, availability, limits) in cases {
        let trust = if limits == UNTRUSTED {
            DirectoryTrust::Untrusted
        } else {
            DirectoryTrust::Trusted
        };
        let sandbox = sandbox_trusting(mode, availability, root.path(), trust);
        assert_eq!(
            tool(root.path(), sandbox).definition().description,
            format!("{INTRO}{RULES}{limits}"),
            "{mode:?} {trust:?}"
        );
    }
}

#[tokio::test]
async fn a_sandboxed_command_is_gated_by_the_rules() {
    let root = tempfile::tempdir().unwrap();
    let tool = Arc::new(active(root.path()));
    let prompted = gate_of(tool.clone(), json!({"command": "rm -rf build"}))
        .await
        .unwrap()
        .expect("prompts");
    assert_eq!(prompted.title, "Run shell command");
    let shell = prompted.subject.shell().unwrap();
    assert!(shell.justification.is_none());
    assert_eq!(shell.offer.len(), 1);
    let permitted = gate_of(tool, json!({"command": "touch a"})).await.unwrap();
    assert_eq!(permitted, None);
}

#[tokio::test]
async fn an_unsandboxed_request_is_gated_by_the_rules_and_carries_its_reason() {
    let root = tempfile::tempdir().unwrap();
    let tool = Arc::new(active(root.path()));
    // `touch *` is a Config rule, which covers the request too.
    let permitted = gate_of(
        tool.clone(),
        json!({"command": "touch a", "unsandboxed": "needs network"}),
    )
    .await
    .unwrap();
    assert_eq!(permitted, None);
    // `cat *` is a Default rule, which does not.
    for command in ["rm -rf build", "cat Cargo.toml"] {
        let approval = gate_of(
            tool.clone(),
            json!({"command": command, "unsandboxed": " needs network "}),
        )
        .await
        .unwrap()
        .expect("prompts");
        assert_eq!(approval.title, "Run shell command");
        assert_eq!(approval.details["justification"], "needs network");
        let shell = approval.subject.shell().unwrap();
        let offer: Vec<String> = shell.offer.iter().map(ToString::to_string).collect();
        assert_eq!(offer, [command]);
        assert_eq!(
            shell.justification.as_ref().unwrap().as_str(),
            "needs network"
        );
        assert_eq!(shell.command, command);
    }
}

#[tokio::test]
async fn an_unsandboxed_request_without_an_active_sandbox_is_a_tool_input_error() {
    let root = tempfile::tempdir().unwrap();
    let off = sandbox(
        SandboxMode::Off,
        Availability::Available(Backend::Seatbelt),
        root.path(),
    );
    let missing = sandbox(
        SandboxMode::On,
        Availability::Unavailable("no bwrap".into()),
        root.path(),
    );
    for sandbox in [off, missing] {
        let tool = Arc::new(tool(root.path(), sandbox));
        let error = gate_of(tool, json!({"command": "ls", "unsandboxed": "why"}))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, ToolError::Failure { code, .. } if code == "invalid_arguments"),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn an_off_sandbox_gates_exactly_as_before() {
    let root = tempfile::tempdir().unwrap();
    let tool = Arc::new(tool(
        root.path(),
        sandbox(
            SandboxMode::Off,
            Availability::Available(Backend::Seatbelt),
            root.path(),
        ),
    ));
    let approval = gate_of(tool.clone(), json!({"command": "rm x"}))
        .await
        .unwrap()
        .expect("prompts");
    assert_eq!(approval.title, "Run shell command");
    assert!(approval.subject.shell().unwrap().justification.is_none());
    assert_eq!(
        gate_of(tool, json!({"command": "touch a"})).await.unwrap(),
        None
    );
}

#[test]
fn unsandboxed_is_a_parameter_only_while_a_sandbox_is_active() {
    let root = tempfile::tempdir().unwrap();
    let definition = |mode, availability| {
        tool(root.path(), sandbox(mode, availability, root.path()))
            .definition()
            .clone()
    };
    let active = definition(SandboxMode::On, Availability::Available(Backend::Seatbelt));
    assert!(active.parameters["properties"]["unsandboxed"].is_object());

    for inactive in [
        definition(SandboxMode::Off, Availability::Available(Backend::Seatbelt)),
        definition(SandboxMode::On, Availability::Unavailable("x".into())),
    ] {
        assert!(inactive.parameters["properties"]["unsandboxed"].is_null());
    }
}

#[tokio::test]
async fn a_child_registry_shares_the_sandbox() {
    let root = tempfile::tempdir().unwrap();
    let registry: ToolRegistry = crate::tools::runtime_tools(
        root.path().to_path_buf(),
        "/bin/sh".into(),
        miso_core::project::ClientEnv::capture(),
        &ToolLimits::default(),
        Arc::default(),
        &[],
        crate::tools::ShellGate {
            permissions: ShellPermissions::prompt_always(),
            sandbox: sandbox(
                SandboxMode::On,
                Availability::Available(Backend::Seatbelt),
                root.path(),
            ),
        },
    )
    .unwrap();
    let child = registry.for_child("build", None);
    // Without the Sandbox this would be an `invalid_arguments` error, not a question.
    let arguments = json!({"command": "rm -rf build", "unsandboxed": "why"});
    let shell = child.lookup("shell", &arguments, "build").unwrap();
    assert!(gate_of(shell, arguments).await.unwrap().is_some());
}

/// Yolo Mode on, with the workspace at `root`.
pub(super) fn yolo_permissions(root: &Path) -> ShellPermissions {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        miso_core::workspace_scope::WorkspaceScope::new(root.to_path_buf()),
    );
    let mut session = miso_core::types::Session::default();
    miso_core::types::apply_decider(&mut session, |s| s.set_yolo(true)).unwrap();
    writer.sync(&session);
    permissions
}

/// Built as the root's start, `/reload` and a Subagent build it: from a `ShellGate`.
#[tokio::test]
async fn under_yolo_mode_the_temp_dir_is_open_only_to_calls_in_an_active_sandbox() {
    let root = tempfile::tempdir().unwrap();
    let permissions = yolo_permissions(root.path());
    let available = || Availability::Available(Backend::Seatbelt);
    let gate = |mode, availability, arguments: Value| {
        let registry = crate::tools::runtime_tools(
            root.path().to_path_buf(),
            "/bin/sh".into(),
            miso_core::project::ClientEnv::capture(),
            &ToolLimits::default(),
            Arc::default(),
            &[],
            crate::tools::ShellGate {
                permissions: permissions.clone(),
                sandbox: sandbox(mode, availability, root.path()),
            },
        )
        .unwrap();
        let shell = registry
            .for_child("build", None)
            .lookup("shell", &arguments, "build")
            .unwrap();
        gate_of(shell, arguments)
    };
    let command = "make > /tmp/x.log 2>&1; tail /tmp/x.log";

    let plain = || json!({"command": command});
    assert_eq!(gate(SandboxMode::On, available(), plain()).await, Ok(None));
    for refused in [
        gate(SandboxMode::Off, available(), plain()).await,
        gate(
            SandboxMode::On,
            Availability::Unavailable("none".into()),
            plain(),
        )
        .await,
        gate(
            SandboxMode::On,
            available(),
            json!({"command": command, "unsandboxed": "why"}),
        )
        .await,
    ] {
        assert!(
            matches!(&refused, Err(ToolError::Failure { code, .. }) if code == "yolo_refused"),
            "{refused:?}"
        );
    }
    // The reader a loop rechecks waiting calls with was not told, whatever Sandbox came later.
    assert!(matches!(
        permissions.evaluate(command, DefaultRules::Apply),
        Verdict::Refused(_)
    ));
}

#[tokio::test]
async fn a_yolo_refusal_errors_in_every_sandbox_mode() {
    let root = tempfile::tempdir().unwrap();
    for mode in [SandboxMode::On, SandboxMode::Off] {
        let tool = ShellTool::with_sandbox(
            root.path().to_path_buf(),
            "/bin/sh".into(),
            miso_core::project::ClientEnv::capture(),
            &ToolLimits::default(),
            yolo_permissions(root.path()),
            sandbox(
                mode,
                Availability::Available(Backend::Seatbelt),
                root.path(),
            ),
        );
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let result = tool
            .execute(json!({"command": "cat /etc/hosts"}), context)
            .await;
        match result {
            Err(ToolError::Failure { code, .. }) => assert_eq!(code, "yolo_refused", "{mode:?}"),
            other => panic!("{mode:?}: {other:?}"),
        }
        assert!(
            runtime.requests.try_recv().is_err(),
            "{mode:?} asked the gate"
        );
    }
}
