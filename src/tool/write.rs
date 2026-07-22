use crate::tool::{ResolvedPath, ToolCancellation, ToolFailure, WriteArguments};
use std::fs;
use std::io::Write;

#[cfg(test)]
pub(crate) fn write_file(
    arguments: &WriteArguments,
    path: &ResolvedPath,
) -> Result<String, ToolFailure> {
    write_file_with_cancellation(arguments, path, &ToolCancellation::new())
}

pub(crate) fn write_file_with_cancellation(
    arguments: &WriteArguments,
    path: &ResolvedPath,
    cancellation: &ToolCancellation,
) -> Result<String, ToolFailure> {
    cancellation.check()?;
    let target = path.execution_path();
    let parent = target.parent().ok_or(ToolFailure::OutsideWorkspace)?;
    let existing_permissions = match fs::metadata(target) {
        Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
        Ok(_) => return Err(ToolFailure::NotAFile),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(ToolFailure::Io),
    };
    let created = existing_permissions.is_none();
    fs::create_dir_all(parent).map_err(|_| ToolFailure::Io)?;

    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|_| ToolFailure::Io)?;
    temporary
        .write_all(arguments.content.as_bytes())
        .and_then(|_| temporary.flush())
        .map_err(|_| ToolFailure::Io)?;
    if let Some(permissions) = existing_permissions {
        temporary
            .as_file()
            .set_permissions(permissions)
            .map_err(|_| ToolFailure::Io)?;
    }
    cancellation.begin_commit()?;
    temporary.persist(target).map_err(|_| ToolFailure::Io)?;

    let action = if created { "Created" } else { "Replaced" };
    Ok(format!(
        "{action} {} ({} bytes).",
        path.relative_path().display(),
        arguments.content.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::{write_file, write_file_with_cancellation};
    use crate::tool::{ToolCancellation, ToolFailure, WorkspaceResolver, WriteArguments};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn creates_missing_parents_with_exact_content_and_reports_creation() {
        let workspace = tempdir().unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "generated/nested/file.txt".to_string(),
            content: "created\nexactly".to_string(),
        };

        let output = write_file(&arguments, &resolver.resolve(&arguments.path).unwrap()).unwrap();

        assert_eq!(output, "Created generated/nested/file.txt (15 bytes).");
        assert_eq!(
            fs::read_to_string(workspace.path().join("generated/nested/file.txt")).unwrap(),
            arguments.content
        );
    }

    #[cfg(unix)]
    #[test]
    fn replaces_existing_files_preserving_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let workspace = tempdir().unwrap();
        let path = workspace.path().join("existing.txt");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "existing.txt".to_string(),
            content: "replacement".to_string(),
        };

        let output = write_file(&arguments, &resolver.resolve(&arguments.path).unwrap()).unwrap();

        assert_eq!(output, "Replaced existing.txt (11 bytes).");
        assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[cfg(unix)]
    #[test]
    fn replaces_an_in_workspace_symlink_target() {
        use std::os::unix::fs::symlink;

        let workspace = tempdir().unwrap();
        fs::write(workspace.path().join("target.txt"), "old").unwrap();
        symlink("target.txt", workspace.path().join("link.txt")).unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "link.txt".to_string(),
            content: "new".to_string(),
        };

        write_file(&arguments, &resolver.resolve(&arguments.path).unwrap()).unwrap();

        assert_eq!(
            fs::read_to_string(workspace.path().join("link.txt")).unwrap(),
            "new"
        );
        assert!(
            fs::symlink_metadata(workspace.path().join("link.txt"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn does_not_mutate_when_resolution_rejects_an_escaping_path() {
        let workspace = tempdir().unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "../outside.txt".to_string(),
            content: "blocked".to_string(),
        };

        assert_eq!(
            resolver.resolve(&arguments.path),
            Err(ToolFailure::OutsideWorkspace)
        );
        assert!(
            !workspace
                .path()
                .parent()
                .unwrap()
                .join("outside.txt")
                .exists()
        );
    }

    #[test]
    fn rejects_an_existing_directory_without_creating_parents() {
        let workspace = tempdir().unwrap();
        fs::create_dir(workspace.path().join("directory")).unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "directory".to_string(),
            content: "blocked".to_string(),
        };

        assert_eq!(
            write_file(&arguments, &resolver.resolve(&arguments.path).unwrap()),
            Err(ToolFailure::NotAFile)
        );
        assert!(workspace.path().join("directory").is_dir());
    }

    #[test]
    fn cancellation_before_commit_leaves_the_target_unchanged() {
        let workspace = tempdir().unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "cancelled.txt".to_string(),
            content: "blocked".to_string(),
        };
        let cancellation = ToolCancellation::new();
        cancellation.cancel();

        assert_eq!(
            write_file_with_cancellation(
                &arguments,
                &resolver.resolve(&arguments.path).unwrap(),
                &cancellation,
            ),
            Err(ToolFailure::Cancelled)
        );
        assert!(!workspace.path().join("cancelled.txt").exists());
    }
}
