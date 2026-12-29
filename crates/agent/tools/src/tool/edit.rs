use super::diff::file_diff;
use crate::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope, WorkspaceResolver,
};
use crate::tool::{ResolvedPath, ToolCancellation, ToolFailure};
use crate::tools::sandbox::hooks_read::FileProtection;
#[cfg(test)]
use miso_core::config::ToolLimits;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct EditArguments {
    pub(crate) path: String,
    pub(crate) old_string: String,
    pub(crate) new_string: String,
    #[serde(default)]
    pub(crate) replace_all: bool,
}

impl EditArguments {
    pub(crate) fn validate(&self) -> Result<(), ToolFailure> {
        if self.path.trim().is_empty()
            || self.old_string.is_empty()
            || self.old_string == self.new_string
        {
            Err(ToolFailure::InvalidArguments)
        } else {
            Ok(())
        }
    }
}

pub(crate) struct EditTool {
    definition: ToolDefinition,
    resolver: WorkspaceResolver,
    protected: Option<FileProtection>,
    source_bytes: usize,
    result_bytes: usize,
}

impl EditTool {
    pub(crate) fn new(
        root: impl AsRef<Path>,
        limits: &miso_core::config::ToolLimits,
    ) -> Result<Self, ToolError> {
        Ok(Self {
            definition: edit_definition(limits),
            resolver: WorkspaceResolver::new(root)?,
            protected: None,
            source_bytes: limits.edit_source_bytes.get(),
            result_bytes: limits.edit_result_bytes.get(),
        })
    }

    pub(crate) fn protecting(mut self, protected: FileProtection) -> Self {
        self.protected = Some(protected);
        self
    }
}

pub(crate) fn edit_definition(limits: &miso_core::config::ToolLimits) -> ToolDefinition {
    ToolDefinition {
        name: "edit".into(),
        description: format!(
            "Replace exact text in a UTF-8 workspace file (source at most {} bytes; result at most {} bytes).",
            limits.edit_source_bytes, limits.edit_result_bytes
        ),
        eligibility: ToolEligibility::NonPlanModes,
        scope: ToolScope::AllSessions,
        parameters: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "path": { "type": "string", "minLength": 1 },
                "old_string": { "type": "string", "minLength": 1 },
                "new_string": { "type": "string" },
                "replace_all": { "type": "boolean" }
            },
            "required": ["path", "old_string", "new_string"]
        }),
    }
}

#[async_trait::async_trait]
impl Tool for EditTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let arguments: EditArguments = serde_json::from_value(arguments)
            .map_err(|_| ToolError::failure("invalid_arguments", "invalid edit arguments"))?;
        arguments.validate()?;
        context.check_cancelled()?;
        let mut resolver = self.resolver.clone();
        if let Some(protected) = &self.protected {
            resolver = resolver.protecting(protected.paths().await?);
        }
        let path = resolver.resolve_for_mutation(&arguments.path)?;
        let mut gate = GateRequest::new(json!(arguments));
        gate.exclusive_resource = Some(path.mutation_key().to_path_buf());
        context.permission(gate).await?;
        let cancellation = context.cancellation().clone();
        let (source_bytes, result_bytes) = (self.source_bytes, self.result_bytes);
        tokio::task::spawn_blocking(move || {
            edit_file_with_cancellation(
                &arguments,
                &path,
                &cancellation,
                source_bytes,
                result_bytes,
            )
        })
        .await
        .map_err(|error| ToolError::failure("io", error.to_string()))?
        .map_err(ToolError::from)
    }
}

#[cfg(test)]
pub(crate) fn edit_file(
    arguments: &EditArguments,
    path: &ResolvedPath,
) -> Result<String, ToolFailure> {
    let limits = ToolLimits::default();
    edit_file_with_cancellation(
        arguments,
        path,
        &ToolCancellation::new(),
        limits.edit_source_bytes.get(),
        limits.edit_result_bytes.get(),
    )
    .map(|output| output.text)
}

pub(crate) fn edit_file_with_cancellation(
    arguments: &EditArguments,
    path: &ResolvedPath,
    cancellation: &ToolCancellation,
    max_source_bytes: usize,
    max_result_bytes: usize,
) -> Result<ToolOutput, ToolFailure> {
    cancellation.check()?;
    let target = path.execution_path();
    let metadata = fs::metadata(target).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => ToolFailure::NotFound,
        _ => ToolFailure::Io,
    })?;
    if !metadata.is_file() {
        return Err(ToolFailure::NotAFile);
    }
    let source = read_source(target, ToolFailure::NotFound, max_source_bytes)?;
    let text = std::str::from_utf8(&source).map_err(|_| ToolFailure::InvalidUtf8)?;
    let matches = text.match_indices(&arguments.old_string).count();
    if matches == 0 {
        return Err(ToolFailure::NoMatch);
    }
    if matches > 1 && !arguments.replace_all {
        return Err(ToolFailure::AmbiguousMatch);
    }

    let replacement_count = if arguments.replace_all { matches } else { 1 };
    if replacement_len(
        source.len(),
        arguments.old_string.len(),
        arguments.new_string.len(),
        replacement_count,
    )? > max_result_bytes
    {
        return Err(ToolFailure::TooLarge);
    }
    let replacement = if arguments.replace_all {
        text.replace(&arguments.old_string, &arguments.new_string)
    } else {
        text.replacen(&arguments.old_string, &arguments.new_string, 1)
    };
    let parent = target.parent().ok_or(ToolFailure::OutsideWorkspace)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|_| ToolFailure::Io)?;
    temporary
        .write_all(replacement.as_bytes())
        .and_then(|_| temporary.flush())
        .map_err(|_| ToolFailure::Io)?;
    temporary
        .as_file()
        .set_permissions(metadata.permissions())
        .map_err(|_| ToolFailure::Io)?;
    persist_if_unchanged(temporary, target, &source, cancellation, max_source_bytes)?;

    Ok(file_diff(text, &replacement).into_output(format!(
        "Edited {} ({} replacement{}).",
        path.relative_path().display(),
        replacement_count,
        if replacement_count == 1 { "" } else { "s" }
    )))
}

fn replacement_len(
    source_len: usize,
    old_len: usize,
    new_len: usize,
    replacements: usize,
) -> Result<usize, ToolFailure> {
    let removed = old_len
        .checked_mul(replacements)
        .ok_or(ToolFailure::TooLarge)?;
    let added = new_len
        .checked_mul(replacements)
        .ok_or(ToolFailure::TooLarge)?;
    source_len
        .checked_sub(removed)
        .and_then(|length| length.checked_add(added))
        .ok_or(ToolFailure::TooLarge)
}

fn read_source(
    path: &std::path::Path,
    not_found: ToolFailure,
    max_source_bytes: usize,
) -> Result<Vec<u8>, ToolFailure> {
    let file = fs::File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => not_found,
        _ => ToolFailure::Io,
    })?;
    let mut source = Vec::new();
    file.take(
        u64::try_from(max_source_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1),
    )
    .read_to_end(&mut source)
    .map_err(|_| ToolFailure::Io)?;
    (source.len() <= max_source_bytes)
        .then_some(source)
        .ok_or(ToolFailure::TooLarge)
}

fn persist_if_unchanged(
    temporary: tempfile::NamedTempFile,
    target: &std::path::Path,
    source: &[u8],
    cancellation: &ToolCancellation,
    max_source_bytes: usize,
) -> Result<(), ToolFailure> {
    if read_source(target, ToolFailure::Io, max_source_bytes)? != source {
        return Err(ToolFailure::StaleFile);
    }
    cancellation.begin_commit()?;
    temporary.persist(target).map_err(|_| ToolFailure::Io)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::EditArguments;
    use super::{EditTool, edit_file, edit_file_with_cancellation, persist_if_unchanged};
    use crate::tool::{
        Tool, ToolCancellation, ToolContext, ToolError, ToolFailure, WorkspaceResolver,
    };
    use miso_core::config::ToolLimits;
    use miso_core::tool::{FileDiff, ToolOutput};
    use serde_json::json;
    use std::fs;
    use tempfile::tempdir;

    fn edit(path: &str, old_string: &str, new_string: &str, replace_all: bool) -> EditArguments {
        EditArguments {
            path: path.to_string(),
            old_string: old_string.to_string(),
            new_string: new_string.to_string(),
            replace_all,
        }
    }

    #[test]
    fn replaces_the_one_exact_match() {
        let workspace = tempdir().unwrap();
        fs::write(workspace.path().join("file.txt"), "one two three").unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = edit("file.txt", "two", "four", false);

        let output = edit_file(&arguments, &resolver.resolve(&arguments.path).unwrap()).unwrap();

        assert_eq!(output, "Edited file.txt (1 replacement).");
        assert_eq!(
            fs::read_to_string(workspace.path().join("file.txt")).unwrap(),
            "one four three"
        );
    }

    #[tokio::test]
    async fn the_result_carries_a_diff_with_a_hunk_per_distant_change() {
        let workspace = tempdir().unwrap();
        let line = |n: usize| {
            if n % 20 == 5 {
                "old\n".into()
            } else {
                format!("{n}\n")
            }
        };
        let source: String = (1..=30).map(line).collect();
        fs::write(workspace.path().join("file.txt"), source).unwrap();

        let arguments = json!(edit("file.txt", "old", "new", true));
        let output = call(workspace.path(), arguments).await.unwrap();

        assert_eq!(
            FileDiff::from_output(&output).unwrap().diff,
            "@@ -2,7 +2,7 @@\n 2\n 3\n 4\n-old\n+new\n 6\n 7\n 8\n\
             @@ -22,7 +22,7 @@\n 22\n 23\n 24\n-old\n+new\n 26\n 27\n 28"
        );
        assert_eq!(output.model_content(), "Edited file.txt (2 replacements).");
    }

    #[test]
    fn rejects_missing_and_ambiguous_matches_without_changing_the_file() {
        let workspace = tempdir().unwrap();
        let path = workspace.path().join("file.txt");
        fs::write(&path, "repeat repeat").unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();

        let missing = edit("file.txt", "missing", "new", false);
        assert_eq!(
            edit_file(&missing, &resolver.resolve(&missing.path).unwrap()),
            Err(ToolFailure::NoMatch)
        );
        let ambiguous = edit("file.txt", "repeat", "new", false);
        assert_eq!(
            edit_file(&ambiguous, &resolver.resolve(&ambiguous.path).unwrap()),
            Err(ToolFailure::AmbiguousMatch)
        );

        assert_eq!(fs::read_to_string(path).unwrap(), "repeat repeat");
    }

    #[test]
    fn replaces_all_non_overlapping_matches() {
        let workspace = tempdir().unwrap();
        let path = workspace.path().join("file.txt");
        fs::write(&path, "aaaa").unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = edit("file.txt", "aa", "b", true);

        let output = edit_file(&arguments, &resolver.resolve(&arguments.path).unwrap()).unwrap();

        assert_eq!(output, "Edited file.txt (2 replacements).");
        assert_eq!(fs::read_to_string(path).unwrap(), "bb");
    }

    #[test]
    fn rejects_a_changed_source_before_commit() {
        let workspace = tempdir().unwrap();
        let path = workspace.path().join("file.txt");
        fs::write(&path, "before").unwrap();
        let temporary = tempfile::NamedTempFile::new_in(workspace.path()).unwrap();
        fs::write(&path, "changed").unwrap();

        assert_eq!(
            persist_if_unchanged(
                temporary,
                &path,
                b"before",
                &ToolCancellation::new(),
                ToolLimits::default().edit_source_bytes.get(),
            ),
            Err(ToolFailure::StaleFile)
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "changed");
    }

    #[test]
    fn rejects_an_oversized_stale_source_before_commit() {
        let workspace = tempdir().unwrap();
        let path = workspace.path().join("file.txt");
        fs::write(&path, vec![b'x'; 10 * 1024 * 1024 + 1]).unwrap();
        let temporary = tempfile::NamedTempFile::new_in(workspace.path()).unwrap();

        assert_eq!(
            persist_if_unchanged(
                temporary,
                &path,
                b"before",
                &ToolCancellation::new(),
                ToolLimits::default().edit_source_bytes.get(),
            ),
            Err(ToolFailure::TooLarge)
        );
    }

    #[test]
    fn rejects_an_oversized_source_before_editing() {
        let workspace = tempdir().unwrap();
        let path = workspace.path().join("file.txt");
        fs::write(&path, vec![b'x'; 10 * 1024 * 1024 + 1]).unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = edit("file.txt", "x", "y", true);

        assert_eq!(
            edit_file(&arguments, &resolver.resolve(&arguments.path).unwrap()),
            Err(ToolFailure::TooLarge)
        );
        assert_eq!(fs::metadata(path).unwrap().len(), 10 * 1024 * 1024 + 1);
    }

    #[test]
    fn rejects_a_replacement_that_would_exceed_the_result_limit() {
        let workspace = tempdir().unwrap();
        let path = workspace.path().join("file.txt");
        fs::write(&path, "x").unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = edit("file.txt", "x", &"y".repeat(10 * 1024 * 1024 + 1), false);

        assert_eq!(
            edit_file(&arguments, &resolver.resolve(&arguments.path).unwrap()),
            Err(ToolFailure::TooLarge)
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "x");
    }

    #[test]
    fn configured_source_limit_is_honored() {
        let workspace = tempdir().unwrap();
        let path = workspace.path().join("file.txt");
        fs::write(&path, "four").unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = edit("file.txt", "four", "five", false);

        assert_eq!(
            edit_file_with_cancellation(
                &arguments,
                &resolver.resolve(&arguments.path).unwrap(),
                &ToolCancellation::new(),
                3,
                usize::MAX,
            ),
            Err(ToolFailure::TooLarge)
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "four");
    }

    #[test]
    fn configured_result_limit_is_honored() {
        let workspace = tempdir().unwrap();
        let path = workspace.path().join("file.txt");
        fs::write(&path, "x").unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = edit("file.txt", "x", "four", false);

        assert_eq!(
            edit_file_with_cancellation(
                &arguments,
                &resolver.resolve(&arguments.path).unwrap(),
                &ToolCancellation::new(),
                usize::MAX,
                3,
            ),
            Err(ToolFailure::TooLarge)
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "x");
    }

    async fn call(
        root: &std::path::Path,
        arguments: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let tool = EditTool::new(root, &ToolLimits::default()).unwrap();
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move { tool.execute(arguments, context).await });
        if let Some(gate) = runtime.requests.recv().await {
            gate.decision.send(Ok(())).unwrap();
        }
        task.await.unwrap()
    }

    fn args(path: &str) -> serde_json::Value {
        json!({"path": path, "old_string": "old", "new_string": "new"})
    }

    #[tokio::test]
    async fn an_edit_under_a_protected_path_is_refused() {
        let workspace = tempdir().unwrap();
        fs::create_dir_all(workspace.path().join(".git/hooks")).unwrap();
        fs::write(workspace.path().join(".git/hooks/pre-commit"), "old").unwrap();
        fs::create_dir_all(workspace.path().join(".miso/agents")).unwrap();
        fs::write(workspace.path().join(".miso/agents/x.md"), "old").unwrap();

        for path in [".git/hooks/pre-commit", ".miso/agents/x.md"] {
            let error = call(workspace.path(), args(path)).await.unwrap_err();
            assert!(
                matches!(&error, ToolError::Failure { code, message }
                    if code == "protected_path" && message.contains("unsandboxed")),
                "{path}: {error:?}"
            );
            assert_eq!(
                fs::read_to_string(workspace.path().join(path)).unwrap(),
                "old"
            );
        }
    }

    #[tokio::test]
    async fn an_edit_under_a_differently_cased_protected_name_is_refused() {
        let workspace = tempdir().unwrap();

        for path in [".MISO/agents/x.md", ".GIT/hooks/x"] {
            let error = call(workspace.path(), args(path)).await.unwrap_err();
            assert!(
                matches!(&error, ToolError::Failure { code, .. } if code == "protected_path"),
                "{path}: {error:?}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_edit_through_a_symlink_into_the_git_dir_is_refused() {
        let workspace = tempdir().unwrap();
        fs::create_dir_all(workspace.path().join(".git/hooks")).unwrap();
        fs::write(workspace.path().join(".git/hooks/x"), "old").unwrap();
        std::os::unix::fs::symlink(".git", workspace.path().join("link")).unwrap();

        assert!(call(workspace.path(), args("link/hooks/x")).await.is_err());
        assert_eq!(
            fs::read_to_string(workspace.path().join(".git/hooks/x")).unwrap(),
            "old"
        );
    }

    #[tokio::test]
    async fn a_normal_file_still_edits() {
        let workspace = tempdir().unwrap();
        fs::create_dir_all(workspace.path().join(".git")).unwrap();
        fs::write(workspace.path().join("a.txt"), "old").unwrap();

        call(workspace.path(), args("a.txt")).await.unwrap();

        assert_eq!(
            fs::read_to_string(workspace.path().join("a.txt")).unwrap(),
            "new"
        );
    }
}
