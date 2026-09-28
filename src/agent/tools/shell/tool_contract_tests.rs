use super::*;
use crate::tool::{Tool, ToolContext, ToolError, ToolResult, ToolStatus};
use serde_json::json;
use std::path::PathBuf;

#[tokio::test]
async fn reviewed_facts_are_retained_and_denial_never_spawns() {
    let root = tempfile::tempdir().unwrap();
    let tool = ShellTool::new(root.path().to_path_buf(), PathBuf::from("/bin/sh"));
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
    let tool = ShellTool::new(root.path().to_path_buf(), PathBuf::from("/bin/sh"));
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
    let tool = ShellTool::new(root.path().to_path_buf(), PathBuf::from("/bin/sh"));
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
    let tool = ShellTool::new(root.path().to_path_buf(), interpreter.clone());
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let command = "printf original > executed; pwd";
    let task = tokio::spawn(async move {
        tool.execute(json!({"command":command,"timeout_ms":1000}), context)
            .await
    });
    let gate = runtime.requests.recv().await.unwrap();
    let details = gate.request.approval.as_ref().unwrap().details.clone();
    assert_eq!(details["command"], command);
    assert_eq!(details["timeout_ms"], 1000);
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
