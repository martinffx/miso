use crate::config::ToolLimits;
use crate::tool::context::{GateRequest, ToolContext};
use crate::tool::protocol::{Tool, ToolDefinition, ToolEligibility, ToolError, ToolScope};
use crate::tool::{ResolvedPath, ToolFailure, ToolOutput, WorkspaceResolver};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct ReadArguments {
    pub(crate) path: String,
    #[serde(default = "default_offset")]
    pub(crate) offset: u64,
    #[serde(default = "default_limit")]
    pub(crate) limit: u64,
}

impl ReadArguments {
    pub(crate) fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            offset: default_offset(),
            limit: default_limit(),
        }
    }
}

fn default_offset() -> u64 {
    1
}

fn default_limit() -> u64 {
    ToolLimits::default().read_lines.get() as u64
}

pub struct ReadTool {
    definition: ToolDefinition,
    resolver: WorkspaceResolver,
    limits: ToolLimits,
}

impl ReadTool {
    #[cfg(test)]
    pub fn new(root: impl AsRef<Path>) -> Result<Self, ToolError> {
        Self::with_limits(root, &ToolLimits::default())
    }

    #[cfg(test)]
    pub fn with_limits(root: impl AsRef<Path>, limits: &ToolLimits) -> Result<Self, ToolError> {
        Self::with_read_roots(root, limits, &[])
    }

    pub fn with_read_roots(
        root: impl AsRef<Path>,
        limits: &ToolLimits,
        roots: &[std::path::PathBuf],
    ) -> Result<Self, ToolError> {
        Ok(Self {
            definition: read_definition(limits),
            limits: limits.clone(),
            resolver: WorkspaceResolver::with_read_roots(root, roots)?,
        })
    }
}

pub(crate) fn read_definition(limits: &ToolLimits) -> ToolDefinition {
    ToolDefinition {
        name: "read".into(),
        description: format!(
            "Read a bounded range of UTF-8 text from a workspace file (source at most {} bytes; output at most {} bytes; lines truncated after {} characters).",
            limits.read_source_bytes, limits.read_output_bytes, limits.read_line_chars
        ),
        eligibility: ToolEligibility::AllModes,
        scope: ToolScope::AllSessions,
        parameters: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "path": { "type": "string", "minLength": 1 },
                "offset": { "type": "integer", "minimum": 1 },
                "limit": { "type": "integer", "minimum": 1, "maximum": limits.read_lines.get(), "default": limits.read_lines.get() }
            },
            "required": ["path"]
        }),
    }
}

#[async_trait::async_trait]
impl Tool for ReadTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        mut arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        if let Some(object) = arguments.as_object_mut() {
            object
                .entry("limit")
                .or_insert(json!(self.limits.read_lines.get()));
        }
        let arguments: ReadArguments = serde_json::from_value(arguments)
            .map_err(|_| ToolError::failure("invalid_arguments", "invalid read arguments"))?;
        if arguments.path.trim().is_empty()
            || arguments.offset == 0
            || !(1..=self.limits.read_lines.get() as u64).contains(&arguments.limit)
        {
            return Err(ToolError::failure(
                "invalid_arguments",
                "invalid read arguments",
            ));
        }
        context.check_cancelled()?;
        let path = self.resolver.resolve_read(&arguments.path)?;
        let canonical = serde_json::to_value(&arguments)
            .map_err(|error| ToolError::failure("invalid_arguments", error.to_string()))?;
        context.permission(GateRequest::new(canonical)).await?;
        let cancellation = context.cancellation.clone();
        let limits = self.limits.clone();
        let output = tokio::task::spawn_blocking(move || {
            cancellation.check()?;
            read_file_with_metadata(&arguments, &path, &limits)
        })
        .await
        .map_err(|error| ToolError::failure("io", error.to_string()))??;
        context.check_cancelled()?;
        Ok(output)
    }
}

#[cfg(test)]
fn read_file(arguments: &ReadArguments, path: &ResolvedPath) -> Result<String, ToolFailure> {
    read_file_with_metadata(arguments, path, &ToolLimits::default()).map(|output| output.text)
}

pub(crate) fn read_file_with_metadata(
    arguments: &ReadArguments,
    path: &ResolvedPath,
    limits: &ToolLimits,
) -> Result<ToolOutput, ToolFailure> {
    let metadata = fs::metadata(path.execution_path()).map_err(map_io_error)?;
    if !metadata.is_file() {
        return Err(ToolFailure::NotAFile);
    }
    if metadata.len() > limits.read_source_bytes.get() as u64 {
        return Err(ToolFailure::TooLarge);
    }

    let mut bytes = Vec::new();
    fs::File::open(path.execution_path())
        .map_err(map_io_error)?
        .take((limits.read_source_bytes.get() as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(map_io_error)?;
    if bytes.len() as u64 > limits.read_source_bytes.get() as u64 {
        return Err(ToolFailure::TooLarge);
    }
    let source_sha256 = Some(format!("{:x}", Sha256::digest(&bytes)));
    let output = bounded_text(
        arguments,
        String::from_utf8(bytes).map_err(|_| ToolFailure::InvalidUtf8)?,
        limits,
    );
    Ok(ToolOutput {
        text: output,
        source_sha256,
        ..ToolOutput::default()
    })
}

fn bounded_text(arguments: &ReadArguments, text: String, limits: &ToolLimits) -> String {
    if text.is_empty() {
        return truncate_output("File is empty.".to_string(), limits.read_output_bytes.get());
    }

    let start = usize::try_from(arguments.offset.saturating_sub(1)).unwrap_or(usize::MAX);
    let mut lines = text.lines().enumerate().skip(start);
    let Some(first_line) = lines.next() else {
        return truncate_output(
            format!("No lines available at offset {}.", arguments.offset),
            limits.read_output_bytes.get(),
        );
    };

    let mut output = String::new();
    let mut next_offset = None;
    for (index, line) in std::iter::once(first_line).chain(lines) {
        if index - start >= usize::try_from(arguments.limit).unwrap_or(usize::MAX) {
            next_offset = Some(index as u64 + 1);
            break;
        }
        let line = bounded_line(line, limits.read_line_chars.get());
        let numbered = format!("{}: {line}", index + 1);
        let separator = (!output.is_empty()).then_some('\n');
        let required = numbered.len() + usize::from(separator.is_some());
        if output
            .len()
            .saturating_add(required)
            .saturating_add((limits.read_output_bytes.get() / 4).min(80))
            > limits.read_output_bytes.get()
        {
            next_offset = Some(index as u64 + 1);
            break;
        }
        if let Some(separator) = separator {
            output.push(separator);
        }
        output.push_str(&numbered);
    }

    if let Some(next_offset) = next_offset {
        output.push_str(&format!("\n... [truncated; use offset {next_offset}]"));
    }
    truncate_output(output, limits.read_output_bytes.get())
}

fn truncate_output(mut output: String, max_bytes: usize) -> String {
    let mut boundary = max_bytes.min(output.len());
    while !output.is_char_boundary(boundary) {
        boundary -= 1;
    }
    output.truncate(boundary);
    output
}

fn bounded_line(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_string();
    }
    format!(
        "{}... [line truncated]",
        line.chars().take(max_chars).collect::<String>()
    )
}

fn map_io_error(error: std::io::Error) -> ToolFailure {
    if error.kind() == std::io::ErrorKind::NotFound {
        ToolFailure::NotFound
    } else {
        ToolFailure::Io
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::context::ToolContext;
    use crate::tool::protocol::ToolError;
    use crate::tool::{ReadArguments, ToolFailure, WorkspaceResolver};
    use crate::tool::{Tool, ToolRegistry};
    use serde_json::json;
    use sha2::Digest;
    use std::fs;
    use std::sync::Arc;
    use tempfile::tempdir;

    #[tokio::test]
    async fn skill_roots_allow_only_bounded_reads_in_every_mode() {
        let workspace = tempdir().unwrap();
        let global = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(global.path().join("resource"), "guidance").unwrap();
        fs::write(outside.path().join("secret"), "secret").unwrap();
        std::os::unix::fs::symlink(global.path(), workspace.path().join("skill-link")).unwrap();
        std::os::unix::fs::symlink(outside.path(), global.path().join("escape")).unwrap();
        let mut registry = ToolRegistry::default();
        registry
            .register_all(
                crate::tool::file_tools_with_read_roots(
                    workspace.path(),
                    &ToolLimits::default(),
                    &[global.path().to_path_buf()],
                )
                .unwrap(),
            )
            .unwrap();
        for mode in ["plan", "code", "custom"] {
            for path in [
                global.path().join("resource"),
                std::path::PathBuf::from("skill-link/resource"),
            ] {
                let args = json!({"path":path});
                let tool = registry.lookup("read", &args, mode).unwrap();
                let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
                let task = tokio::spawn(async move { tool.execute(args, context).await });
                runtime
                    .requests
                    .recv()
                    .await
                    .unwrap()
                    .decision
                    .send(Ok(()))
                    .unwrap();
                assert_eq!(task.await.unwrap().unwrap().text, "1: guidance");
            }
        }
        for (name, args) in [
            ("read", json!({"path":global.path().join("escape/secret")})),
            (
                "write",
                json!({"path":global.path().join("resource"), "content":"changed"}),
            ),
            (
                "edit",
                json!({"path":"skill-link/resource", "old_string":"guidance", "new_string":"changed"}),
            ),
        ] {
            let tool = registry.lookup(name, &args, "code").unwrap();
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            assert!(
                matches!(tool.execute(args, context).await, Err(ToolError::Failure { code, .. }) if code == "outside_workspace")
            );
            assert!(runtime.requests.recv().await.is_none());
        }
        assert_eq!(
            fs::read_to_string(global.path().join("resource")).unwrap(),
            "guidance"
        );
    }

    #[tokio::test]
    async fn registered_read_waits_for_gate_and_reads_fresh_contents_and_hash() {
        let workspace = tempdir().unwrap();
        let mut registry = ToolRegistry::default();
        registry
            .register(Arc::new(ReadTool::new(workspace.path()).unwrap()))
            .unwrap();
        let arguments = json!({"path": "created-after-gate.txt"});
        assert!(
            registry
                .lookup("read", &json!({"path": "x", "offset": 0}), "plan")
                .is_err()
        );
        assert!(
            registry
                .lookup("read", &json!({"path": "x", "unknown": true}), "plan")
                .is_err()
        );
        for contents in ["first", "changed"] {
            let tool = registry.lookup("read", &arguments, "plan").unwrap();
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            let input = arguments.clone();
            let task = tokio::spawn(async move { tool.execute(input, context).await });
            let request = runtime.requests.recv().await.unwrap();
            assert_eq!(
                request.request.arguments,
                json!({"path": "created-after-gate.txt", "offset": 1, "limit": 2000})
            );
            assert!(!task.is_finished());
            fs::write(workspace.path().join("created-after-gate.txt"), contents).unwrap();
            request.decision.send(Ok(())).unwrap();
            let output = task.await.unwrap().unwrap();
            assert_eq!(output.text, format!("1: {contents}"));
            assert_eq!(
                output.source_sha256,
                Some(format!("{:x}", Sha256::digest(contents.as_bytes())))
            );
        }
    }

    #[tokio::test]
    async fn read_rejects_invalid_or_unconfined_input_before_requesting_permission() {
        let workspace = tempdir().unwrap();
        let tool = ReadTool::new(workspace.path()).unwrap();
        for (arguments, code) in [
            (json!({"path": "   "}), "invalid_arguments"),
            (json!({"path": "../escape"}), "outside_workspace"),
        ] {
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            assert!(
                matches!(tool.execute(arguments, context).await, Err(ToolError::Failure { code: actual, .. }) if actual == code)
            );
            assert!(runtime.requests.recv().await.is_none());
        }
    }

    #[tokio::test]
    async fn cancelled_read_does_not_start_after_permission() {
        let workspace = tempdir().unwrap();
        let tool = ReadTool::new(workspace.path()).unwrap();
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task =
            tokio::spawn(async move { tool.execute(json!({"path": "missing"}), context).await });
        let request = runtime.requests.recv().await.unwrap();
        runtime.cancellation.cancel();
        let _ = request.decision.send(Ok(()));
        assert_eq!(task.await.unwrap(), Err(ToolError::cancelled()));
    }

    #[test]
    fn hash_covers_bytes_outside_the_bounded_snapshot() {
        let workspace = tempdir().unwrap();
        let file = workspace.path().join("notes.txt");
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let path = resolver.resolve("notes.txt").unwrap();
        let arguments = ReadArguments {
            path: "notes.txt".into(),
            offset: 1,
            limit: 1,
        };
        fs::write(&file, "first\nsecond").unwrap();
        let first = read_file_with_metadata(&arguments, &path, &ToolLimits::default()).unwrap();
        fs::write(&file, "first\nchanged").unwrap();
        let changed = read_file_with_metadata(&arguments, &path, &ToolLimits::default()).unwrap();
        assert_eq!(first.text, changed.text);
        assert_ne!(first.source_sha256, changed.source_sha256);
        assert_eq!(
            changed.source_sha256,
            Some(format!("{:x}", sha2::Sha256::digest(b"first\nchanged")))
        );
    }

    #[test]
    fn hashes_empty_files_and_files_with_no_selected_lines() {
        let workspace = tempdir().unwrap();
        let file = workspace.path().join("notes.txt");
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let path = resolver.resolve("notes.txt").unwrap();
        let arguments = ReadArguments {
            path: "notes.txt".into(),
            offset: 9,
            limit: 1,
        };
        for (bytes, expected) in [
            ("", "File is empty."),
            ("one", "No lines available at offset 9."),
        ] {
            fs::write(&file, bytes).unwrap();
            let output =
                read_file_with_metadata(&arguments, &path, &ToolLimits::default()).unwrap();
            assert_eq!(output.text, expected);
            assert_eq!(
                output.source_sha256,
                Some(format!("{:x}", Sha256::digest(bytes.as_bytes())))
            );
        }
    }

    #[test]
    fn reads_line_numbered_text_with_offsets_and_bounds() {
        let workspace = tempdir().unwrap();
        fs::write(workspace.path().join("notes.txt"), "one\ntwo\nthree\n").unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let path = resolver.resolve("notes.txt").unwrap();

        let output = read_file(
            &ReadArguments {
                path: "notes.txt".to_string(),
                offset: 2,
                limit: 1,
            },
            &path,
        )
        .unwrap();

        assert_eq!(output, "2: two\n... [truncated; use offset 3]");
    }

    #[test]
    fn rejects_non_text_and_oversized_files_without_content() {
        let workspace = tempdir().unwrap();
        fs::create_dir(workspace.path().join("directory")).unwrap();
        fs::write(workspace.path().join("bytes.bin"), [0xff]).unwrap();
        fs::write(
            workspace.path().join("large.txt"),
            vec![b'x'; 10 * 1024 * 1024 + 1],
        )
        .unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();

        assert_eq!(
            read_file(
                &ReadArguments {
                    path: "directory".to_string(),
                    offset: 1,
                    limit: 1
                },
                &resolver.resolve("directory").unwrap(),
            ),
            Err(ToolFailure::NotAFile)
        );
        assert_eq!(
            read_file(
                &ReadArguments {
                    path: "bytes.bin".to_string(),
                    offset: 1,
                    limit: 1
                },
                &resolver.resolve("bytes.bin").unwrap(),
            ),
            Err(ToolFailure::InvalidUtf8)
        );
        assert_eq!(
            read_file(
                &ReadArguments {
                    path: "large.txt".to_string(),
                    offset: 1,
                    limit: 1
                },
                &resolver.resolve("large.txt").unwrap(),
            ),
            Err(ToolFailure::TooLarge)
        );
    }

    #[test]
    fn truncates_long_lines_and_total_output() {
        let workspace = tempdir().unwrap();
        fs::write(workspace.path().join("long.txt"), "x".repeat(2_001)).unwrap();
        fs::write(
            workspace.path().join("many.txt"),
            (0..700)
                .map(|_| "x".repeat(100))
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();

        let long = read_file(
            &ReadArguments {
                path: "long.txt".to_string(),
                offset: 1,
                limit: 1,
            },
            &resolver.resolve("long.txt").unwrap(),
        )
        .unwrap();
        assert!(long.contains("[line truncated]"));

        let many = read_file(
            &ReadArguments {
                path: "many.txt".to_string(),
                offset: 1,
                limit: 2_000,
            },
            &resolver.resolve("many.txt").unwrap(),
        )
        .unwrap();
        assert!(many.len() <= 50 * 1024);
        assert!(many.contains("[truncated; use offset"));
    }

    #[test]
    fn reads_dense_empty_lines_at_the_requested_offset() {
        let workspace = tempdir().unwrap();
        fs::write(
            workspace.path().join("dense.txt"),
            format!("{}last", "\n".repeat(10_000)),
        )
        .unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();

        let output = read_file(
            &ReadArguments {
                path: "dense.txt".to_string(),
                offset: 10_000,
                limit: 1,
            },
            &resolver.resolve("dense.txt").unwrap(),
        )
        .unwrap();

        assert_eq!(output, "10000: \n... [truncated; use offset 10001]");
    }
}
