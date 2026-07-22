use crate::tool::{EditArguments, ResolvedPath, ToolCancellation, ToolFailure};
use std::fs;
use std::io::Write;

#[cfg(test)]
pub(crate) fn edit_file(
    arguments: &EditArguments,
    path: &ResolvedPath,
) -> Result<String, ToolFailure> {
    edit_file_with_cancellation(arguments, path, &ToolCancellation::new())
}

pub(crate) fn edit_file_with_cancellation(
    arguments: &EditArguments,
    path: &ResolvedPath,
    cancellation: &ToolCancellation,
) -> Result<String, ToolFailure> {
    cancellation.check()?;
    let target = path.execution_path();
    let source = fs::read(target).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => ToolFailure::NotFound,
        _ => ToolFailure::Io,
    })?;
    let metadata = fs::metadata(target).map_err(|_| ToolFailure::Io)?;
    if !metadata.is_file() {
        return Err(ToolFailure::NotAFile);
    }
    let text = std::str::from_utf8(&source).map_err(|_| ToolFailure::InvalidUtf8)?;
    let matches = text.match_indices(&arguments.old_string).count();
    if matches == 0 {
        return Err(ToolFailure::NoMatch);
    }
    if matches > 1 && !arguments.replace_all {
        return Err(ToolFailure::AmbiguousMatch);
    }

    let replacement_count = if arguments.replace_all { matches } else { 1 };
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
    persist_if_unchanged(temporary, target, &source, cancellation)?;

    Ok(format!(
        "Edited {} ({} replacement{}).",
        path.relative_path().display(),
        replacement_count,
        if replacement_count == 1 { "" } else { "s" }
    ))
}

fn persist_if_unchanged(
    temporary: tempfile::NamedTempFile,
    target: &std::path::Path,
    source: &[u8],
    cancellation: &ToolCancellation,
) -> Result<(), ToolFailure> {
    if fs::read(target).map_err(|_| ToolFailure::Io)? != source {
        return Err(ToolFailure::StaleFile);
    }
    cancellation.begin_commit()?;
    temporary.persist(target).map_err(|_| ToolFailure::Io)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{edit_file, persist_if_unchanged};
    use crate::tool::{EditArguments, ToolCancellation, ToolFailure, WorkspaceResolver};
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
            persist_if_unchanged(temporary, &path, b"before", &ToolCancellation::new()),
            Err(ToolFailure::StaleFile)
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "changed");
    }
}
