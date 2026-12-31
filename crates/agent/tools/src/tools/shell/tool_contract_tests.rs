use super::*;
use crate::tool::{Tool, ToolContext, ToolError, ToolResult, ToolStatus};
use miso_core::shell_permissions::{PermissionRule, ShellPermissions, ShellRules};
use serde_json::json;
use std::path::{Path, PathBuf};

/// The rules "don't ask again" would add for a shell approval.
fn offered(approval: &crate::tool::ApprovalRequest) -> Vec<String> {
    let shell = approval.subject.shell().expect("a shell approval");
    shell.offer.iter().map(ToString::to_string).collect()
}

/// A tool that prompts for every command.
fn shell_tool(root: &Path, interpreter: PathBuf) -> ShellTool {
    ShellTool::with_permissions(
        root.to_path_buf(),
        interpreter,
        miso_core::project::ClientEnv::capture(),
        &miso_core::config::ToolLimits::default(),
        ShellPermissions::prompt_always(),
    )
}

#[tokio::test]
async fn reviewed_facts_are_retained_and_denial_never_spawns() {
    let root = tempfile::tempdir().unwrap();
    let tool = shell_tool(root.path(), PathBuf::from("/bin/sh"));
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let task = tokio::spawn(async move {
        tool.execute(json!({"command":"touch denied","timeout_ms":1000}), context)
            .await
    });
    let gate = runtime.requests.recv().await.unwrap();
    assert_eq!(
        gate.request.arguments,
        json!({"command":"touch denied","timeout_ms":1000})
    );
    let details = gate.request.approval.unwrap().details;
    assert_eq!(details["workspace_root"], root.path().to_str().unwrap());
    assert_eq!(details["shell"], "/bin/sh");
    assert!(!root.path().join("denied").exists());
    gate.decision.send(Err(ToolError::denied("no"))).unwrap();
    assert!(matches!(task.await.unwrap(), Err(ToolError::Denied { .. })));
    assert!(!root.path().join("denied").exists());
}

#[tokio::test]
async fn completed_nonzero_exit_keeps_structured_process_facts() {
    let root = tempfile::tempdir().unwrap();
    let tool = shell_tool(root.path(), PathBuf::from("/bin/sh"));
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let task = tokio::spawn(async move {
        tool.execute(
            json!({"command":"printf out; printf err >&2; exit 7"}),
            context,
        )
        .await
    });
    let gate = runtime.requests.recv().await.unwrap();
    assert_eq!(gate.request.arguments["timeout_ms"], 120000);
    gate.decision.send(Ok(())).unwrap();
    let result = ToolResult::from_execution(task.await.unwrap(), true);
    assert_eq!(result.status(), ToolStatus::Completed);
    let data = result.output().unwrap().data.clone().unwrap();
    assert_eq!(data["exit_code"], 7);
    assert_eq!(data["stdout"], "out");
    assert_eq!(data["stderr"], "err");
    assert_eq!(data["timed_out"], false);
}

#[tokio::test]
async fn cancellation_keeps_partial_output_and_structured_progress() {
    let root = tempfile::tempdir().unwrap();
    let tool = shell_tool(root.path(), PathBuf::from("/bin/sh"));
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let task = tokio::spawn(async move {
        tool.execute(json!({"command":"printf partial; sleep 30"}), context)
            .await
    });
    runtime
        .requests
        .recv()
        .await
        .unwrap()
        .decision
        .send(Ok(()))
        .unwrap();
    let progress = tokio::time::timeout(Duration::from_secs(3), runtime.progress.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(progress.data.is_some());
    runtime.cancellation.cancel();
    let result = ToolResult::from_execution(task.await.unwrap(), true);
    assert_eq!(result.status(), ToolStatus::Interrupted);
    assert_eq!(
        result.output().unwrap().data.clone().unwrap()["stdout"],
        "partial"
    );
}
#[cfg(unix)]
#[tokio::test]
async fn admission_executes_the_reviewed_command_root_and_interpreter() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let interpreter = root.path().join("interpreter");
    std::fs::write(
        &interpreter,
        "#!/bin/sh\nprintf 'chosen\\n'\nexec /bin/sh \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&interpreter, std::fs::Permissions::from_mode(0o700)).unwrap();
    let tool = shell_tool(root.path(), interpreter.clone());
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let command = "printf original > executed; pwd";
    let task = tokio::spawn(async move {
        tool.execute(json!({"command":command,"timeout_ms":10000}), context)
            .await
    });
    let gate = runtime.requests.recv().await.unwrap();
    let details = gate.request.approval.as_ref().unwrap().details.clone();
    assert_eq!(details["command"], command);
    assert_eq!(details["timeout_ms"], 10000);
    assert_eq!(
        details["workspace_root"],
        authority_path_display(root.path())
    );
    assert_eq!(details["shell"], authority_path_display(&interpreter));
    assert!(!root.path().join("executed").exists());
    assert!(!task.is_finished());
    gate.decision.send(Ok(())).unwrap();
    let output = task.await.unwrap().unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("executed")).unwrap(),
        "original"
    );
    assert_eq!(
        output.data.unwrap()["stdout"],
        format!(
            "chosen\n{}\n",
            root.path().canonicalize().unwrap().display()
        )
    );
}
#[test]
fn captured_streams_project_once_with_exit_metadata() {
    let process = ShellResult::completed(
        "stdout marker",
        "stderr marker",
        Some(7),
        None,
        false,
        false,
        false,
    );
    let expected = serde_json::to_value(&process).unwrap();
    let output = shell_execution_result(process).unwrap();
    assert_eq!(output.model_content(), expected.to_string());
    assert!(output.text.is_empty());
    assert_eq!(output.data.as_deref(), Some(&expected));
}

#[test]
fn interrupted_result_retains_structured_partial_output() {
    let process = ShellResult::interrupted("partial stdout", "partial stderr");
    let expected = serde_json::to_value(&process).unwrap();
    let Err(ToolError::Cancelled {
        output: Some(output),
    }) = shell_execution_result(process)
    else {
        panic!("expected partial interruption")
    };
    assert!(output.text.is_empty());
    assert_eq!(output.data.as_deref(), Some(&expected));
}

fn rules(texts: &[&str]) -> ShellRules {
    ShellRules::try_from(
        texts
            .iter()
            .map(|text| PermissionRule::try_from((*text).to_owned()).unwrap())
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

fn tool_with(root: &std::path::Path, config: &[&str], session: &[&str]) -> ShellTool {
    let (permissions, _writer) = ShellPermissions::new(
        rules(config),
        rules(session),
        miso_core::workspace_scope::WorkspaceScope::new(root.to_path_buf()),
    );
    ShellTool::with_permissions(
        root.to_path_buf(),
        PathBuf::from("/bin/sh"),
        miso_core::project::ClientEnv::capture(),
        &miso_core::config::ToolLimits::default(),
        permissions,
    )
}

/// Runs `command` through the tool and returns the gate request the runtime would see, plus
/// the still-running task so the caller can decide it.
async fn gate_for(
    tool: ShellTool,
    command: &str,
) -> (
    crate::tool::context::GateMessage,
    tokio::task::JoinHandle<Result<crate::tool::ToolOutput, ToolError>>,
    crate::tool::context::ToolRuntime,
) {
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let command = command.to_owned();
    let task = tokio::spawn(async move {
        tool.execute(json!({"command": command, "timeout_ms": 10000}), context)
            .await
    });
    let gate = runtime.requests.recv().await.unwrap();
    (gate, task, runtime)
}

#[tokio::test]
async fn flag_bearing_tools_prompt_by_default() {
    // Each of these once matched a Default rule and ran with no prompt: rg --pre, fd -x/-X,
    // git's --output and tree -o run programs or write files.
    let root = tempfile::tempdir().unwrap();
    for command in [
        "rg --pre ./pre.sh needle a.txt",
        "rg needle",
        "fd . -x rm",
        "fd -X rm -rf",
        "git diff --output=out.txt a b",
        "git diff",
        "git log --output=out.txt",
        "git show --output=out.txt HEAD",
        "tree -o out.txt",
    ] {
        let (gate, task, _runtime) = gate_for(tool_with(root.path(), &[], &[]), command).await;
        assert!(gate.request.approval.is_some(), "{command:?} must prompt");
        gate.decision.send(Err(ToolError::denied("no"))).unwrap();
        let _ = task.await;
    }
}

#[tokio::test]
async fn path_leaving_the_workspace_prompts_through_the_real_shell_tool() {
    let root = tempfile::tempdir().unwrap();
    // `cat` and `ls` are Default rules, and a Config rule even names the very command; the guard
    // still asks, and offers no rule because none could take effect.
    for command in [
        "cat /etc/passwd",
        "cat ../x",
        "ls /",
        "grep -r token /Users/me",
    ] {
        let tool = tool_with(root.path(), &["cat /etc/passwd"], &[]);
        let (gate, task, _runtime) = gate_for(tool, command).await;
        let approval = gate
            .request
            .approval
            .as_ref()
            .unwrap_or_else(|| panic!("{command:?}"));
        assert_eq!(offered(approval), Vec::<String>::new(), "{command:?}");
        gate.decision.send(Err(ToolError::denied("no"))).unwrap();
        let _ = task.await;
    }
    // Inside the workspace the same programs still skip the prompt.
    for command in ["ls", "cat Cargo.toml", "ls src/../src", "git status"] {
        let tool = tool_with(root.path(), &[], &[]);
        let (gate, task, _runtime) = gate_for(tool, command).await;
        assert!(
            gate.request.approval.is_none(),
            "{command:?} should not prompt"
        );
        gate.decision.send(Ok(())).unwrap();
        let _ = task.await;
    }
}

#[tokio::test]
async fn permitted_command_sends_gate_without_approval() {
    let root = tempfile::tempdir().unwrap();
    // `pwd` is a Default Permission.
    let (gate, task, _runtime) = gate_for(tool_with(root.path(), &[], &[]), "pwd").await;
    assert!(gate.request.approval.is_none());
    gate.decision.send(Ok(())).unwrap();
    let output = task.await.unwrap().unwrap();
    assert_eq!(output.data.unwrap()["exit_code"], 0);
}

#[tokio::test]
async fn config_and_session_rules_permit_commands_without_approval() {
    let root = tempfile::tempdir().unwrap();
    let (gate, task, _runtime) = gate_for(
        tool_with(root.path(), &["touch *"], &[]),
        "touch from_config",
    )
    .await;
    assert!(gate.request.approval.is_none());
    gate.decision.send(Ok(())).unwrap();
    task.await.unwrap().unwrap();
    assert!(root.path().join("from_config").exists());

    let (gate, task, _runtime) = gate_for(
        tool_with(root.path(), &[], &["touch *"]),
        "touch from_session",
    )
    .await;
    assert!(gate.request.approval.is_none());
    gate.decision.send(Ok(())).unwrap();
    task.await.unwrap().unwrap();
    assert!(root.path().join("from_session").exists());
}

#[tokio::test]
async fn unmatched_command_attaches_proposed_rules() {
    let root = tempfile::tempdir().unwrap();
    let (gate, task, _runtime) = gate_for(tool_with(root.path(), &[], &[]), "touch made").await;
    let approval = gate.request.approval.as_ref().expect("prompts");
    assert_eq!(approval.title, "Run shell command");
    assert_eq!(approval.details["command"], "touch made");
    assert_eq!(offered(approval), ["touch made"]);
    assert_eq!(
        approval.details["workspace_root"],
        root.path().to_str().unwrap()
    );
    gate.decision.send(Err(ToolError::denied("no"))).unwrap();
    assert!(matches!(task.await.unwrap(), Err(ToolError::Denied { .. })));
    assert!(!root.path().join("made").exists());
}

#[tokio::test]
async fn rejected_parse_attaches_empty_proposals() {
    let root = tempfile::tempdir().unwrap();
    for command in [
        "echo $(date)",
        "pwd; (ls)",
        "ls > out.txt",
        "if true; then ls; fi",
    ] {
        let (gate, task, _runtime) = gate_for(tool_with(root.path(), &[], &[]), command).await;
        let approval = gate
            .request
            .approval
            .as_ref()
            .unwrap_or_else(|| panic!("{command}"));
        assert_eq!(offered(approval), Vec::<String>::new(), "{command}");
        gate.decision.send(Err(ToolError::denied("no"))).unwrap();
        let _ = task.await.unwrap();
    }
}

#[tokio::test]
async fn partially_permitted_sequence_still_prompts() {
    let root = tempfile::tempdir().unwrap();
    let (gate, task, _runtime) =
        gate_for(tool_with(root.path(), &[], &[]), "pwd && touch made").await;
    let approval = gate.request.approval.as_ref().expect("prompts");
    // Only the unmatched segment is proposed.
    assert_eq!(offered(approval), ["touch made"]);
    gate.decision.send(Err(ToolError::denied("no"))).unwrap();
    let _ = task.await.unwrap();
    assert!(!root.path().join("made").exists());
}

#[tokio::test]
async fn prompt_always_prompts_even_for_default_permitted_commands() {
    let root = tempfile::tempdir().unwrap();
    let tool = shell_tool(root.path(), PathBuf::from("/bin/sh"));
    let (gate, task, _runtime) = gate_for(tool, "pwd").await;
    assert!(gate.request.approval.is_some());
    gate.decision.send(Err(ToolError::denied("no"))).unwrap();
    let _ = task.await.unwrap();
}

/// A tool whose permissions were synced from a root Session with Yolo Mode on.
fn yolo_tool(root: &std::path::Path) -> ShellTool {
    let (permissions, writer) = ShellPermissions::new(
        rules(&[]),
        rules(&[]),
        miso_core::workspace_scope::WorkspaceScope::new(root.to_path_buf()),
    );
    let mut session = miso_core::types::Session::default();
    miso_core::types::apply_decider(&mut session, |s| s.set_yolo(true)).unwrap();
    writer.sync(&session);
    ShellTool::with_permissions(
        root.to_path_buf(),
        PathBuf::from("/bin/sh"),
        miso_core::project::ClientEnv::capture(),
        &miso_core::config::ToolLimits::default(),
        permissions,
    )
}

#[tokio::test]
async fn yolo_refuses_unreadable_and_outside_commands_without_asking_or_running() {
    let root = tempfile::tempdir().unwrap();
    for command in ["echo $(date)", "cat /etc/hosts"] {
        let tool = yolo_tool(root.path());
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let result = tool
            .execute(json!({"command": command, "timeout_ms": 10000}), context)
            .await;
        match result {
            Err(ToolError::Failure { code, message }) => {
                assert_eq!(code, "yolo_refused", "{command}");
                assert!(
                    message.contains("Yolo Mode refused"),
                    "{command}: {message}"
                );
            }
            other => panic!("{command}: {other:?}"),
        }
        assert!(
            runtime.requests.try_recv().is_err(),
            "{command} asked the gate"
        );
    }
}

#[tokio::test]
async fn yolo_runs_a_readable_in_workspace_command_without_an_approval_request() {
    let root = tempfile::tempdir().unwrap();
    // `touch` is in no default rule: without Yolo Mode it asks.
    let (gate, task, _runtime) = gate_for(tool_with(root.path(), &[], &[]), "touch made").await;
    assert!(gate.request.approval.is_some());
    gate.decision.send(Err(ToolError::denied("no"))).unwrap();
    let _ = task.await.unwrap();

    let (gate, task, _runtime) = gate_for(yolo_tool(root.path()), "touch made").await;
    assert!(gate.request.approval.is_none());
    gate.decision.send(Ok(())).unwrap();
    let result = ToolResult::from_execution(task.await.unwrap(), true);
    assert_eq!(result.status(), ToolStatus::Completed);
    assert!(root.path().join("made").exists());
}

#[tokio::test]
async fn a_shell_spawn_waits_for_another_spawn_to_finish() {
    let runtime = tokio::runtime::Handle::current();
    let other_spawn = spawn_lock();
    let (spawned, done) = std::sync::mpsc::channel();
    let shell = std::thread::spawn(move || {
        let _runtime = runtime.enter();
        let process = spawn_shell(Command::new("/usr/bin/true"), std::path::Path::new("/"));
        spawned.send(process.is_ok()).unwrap();
    });

    assert!(done.recv_timeout(Duration::from_millis(200)).is_err());
    drop(other_spawn);
    assert_eq!(done.recv_timeout(Duration::from_secs(10)), Ok(true));
    shell.join().unwrap();
}
