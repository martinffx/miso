//! The Shell Tool under a Sandbox, driven through its gate as the scheduler does.

use super::*;
use crate::agent::shell_permissions::{PermissionRule, ShellRules};
use crate::agent::tools::sandbox::launch::ShellSandbox;
use crate::agent::tools::sandbox::plan::{Availability, Backend};
use crate::agent::tools::sandbox::policy::SandboxPolicy;
use crate::config::{DirectoryTrust, SandboxMode};
use crate::tool::ToolContext;
use crate::tool::ToolRegistry;
use serde_json::json;
use std::path::Path;

fn sandbox(mode: SandboxMode, availability: Availability, root: &Path) -> Arc<ShellSandbox> {
    let env = crate::project::ClientEnv::capture();
    Arc::new(
        ShellSandbox::new(mode, availability, || {
            SandboxPolicy::new(
                root,
                &env,
                &root.join("data/auth.json"),
                &root.join("run"),
                DirectoryTrust::Trusted,
            )
        })
        .unwrap(),
    )
}

/// Prompts for everything except `touch *`.
fn permissions() -> ShellPermissions {
    let rules = ShellRules::try_from(vec![
        PermissionRule::try_from("touch *".to_owned()).unwrap(),
    ])
    .unwrap();
    ShellPermissions::new(
        rules,
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::new(PathBuf::from("/")),
    )
    .0
}

fn tool(root: &Path, sandbox: Arc<ShellSandbox>) -> ShellTool {
    ShellTool::with_sandbox(
        root.to_path_buf(),
        "/bin/sh".into(),
        crate::project::ClientEnv::capture(),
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

fn active(root: &Path, mode: SandboxMode) -> ShellTool {
    tool(
        root,
        sandbox(mode, Availability::Available(Backend::Seatbelt), root),
    )
}

#[tokio::test]
async fn on_mode_runs_a_prompting_command_without_a_gate() {
    let root = tempfile::tempdir().unwrap();
    let tool = Arc::new(active(root.path(), SandboxMode::On));
    let approval = gate_of(tool, json!({"command": "rm -rf build"}))
        .await
        .unwrap();
    assert_eq!(approval, None);
}

#[tokio::test]
async fn prompt_mode_applies_the_rules() {
    let root = tempfile::tempdir().unwrap();
    let tool = Arc::new(active(root.path(), SandboxMode::Prompt));
    let prompted = gate_of(tool.clone(), json!({"command": "rm -rf build"}))
        .await
        .unwrap()
        .expect("prompts");
    assert_eq!(prompted.title, "Run shell command");
    assert!(prompted.subject.shell().unwrap().justification.is_none());
    let permitted = gate_of(tool, json!({"command": "touch a"})).await.unwrap();
    assert_eq!(permitted, None);
}

#[tokio::test]
async fn an_unsandboxed_request_always_reaches_the_user_with_no_offer() {
    let root = tempfile::tempdir().unwrap();
    for mode in [SandboxMode::On, SandboxMode::Prompt] {
        let tool = Arc::new(active(root.path(), mode));
        // `touch *` is a rule that would permit it; the request ignores rules.
        let approval = gate_of(
            tool,
            json!({"command": "touch a", "unsandboxed": " needs network "}),
        )
        .await
        .unwrap()
        .expect("always prompts");
        assert_eq!(approval.title, "Run unsandboxed");
        assert_eq!(approval.details["justification"], "needs network");
        let shell = approval.subject.shell().unwrap();
        assert!(shell.offer.is_empty());
        assert_eq!(
            shell.justification.as_ref().unwrap().as_str(),
            "needs network"
        );
        assert!(shell.command == "touch a");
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
fn the_definition_tells_the_truth_for_each_mode() {
    const STALE: &str = "Commands not covered by a permission rule require user approval.";
    let root = tempfile::tempdir().unwrap();
    let definition = |mode, availability| {
        tool(root.path(), sandbox(mode, availability, root.path()))
            .definition()
            .clone()
    };
    let on = definition(SandboxMode::On, Availability::Available(Backend::Seatbelt));
    assert!(on.parameters["properties"]["unsandboxed"].is_object());
    assert!(!on.description.contains(STALE));
    assert!(on.description.contains("without user approval"));

    let prompt = definition(
        SandboxMode::Prompt,
        Availability::Available(Backend::Seatbelt),
    );
    assert!(prompt.parameters["properties"]["unsandboxed"].is_object());
    assert!(!prompt.description.contains(STALE));
    assert!(prompt.description.contains("permission rule"));

    for inactive in [
        definition(SandboxMode::Off, Availability::Available(Backend::Seatbelt)),
        definition(SandboxMode::On, Availability::Unavailable("x".into())),
    ] {
        assert!(inactive.parameters["properties"]["unsandboxed"].is_null());
        assert!(inactive.description.contains(STALE));
    }
}

#[tokio::test]
async fn a_child_registry_shares_the_sandbox() {
    let root = tempfile::tempdir().unwrap();
    let registry: ToolRegistry = crate::agent::tools::runtime_tools(
        root.path().to_path_buf(),
        "/bin/sh".into(),
        crate::project::ClientEnv::capture(),
        &ToolLimits::default(),
        Arc::default(),
        &[],
        crate::agent::tools::ShellGate {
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
    let arguments = json!({"command": "rm -rf build"});
    let shell = child.lookup("shell", &arguments, "build").unwrap();
    assert_eq!(gate_of(shell, arguments).await.unwrap(), None);
}

/// Yolo Mode on, with the workspace at `root`.
fn yolo_permissions(root: &Path) -> ShellPermissions {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::new(root.to_path_buf()),
    );
    let mut session = crate::agent::types::Session::default();
    crate::agent::types::apply_decider(&mut session, |s| s.set_yolo(true)).unwrap();
    writer.sync(&session);
    permissions
}

#[tokio::test]
async fn a_yolo_refusal_errors_in_every_sandbox_mode() {
    let root = tempfile::tempdir().unwrap();
    for mode in [SandboxMode::On, SandboxMode::Prompt, SandboxMode::Off] {
        let tool = ShellTool::with_sandbox(
            root.path().to_path_buf(),
            "/bin/sh".into(),
            crate::project::ClientEnv::capture(),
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
