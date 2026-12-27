use crate::miso_core::protected_paths::ProtectedPaths;
use crate::miso_core::tool::{ToolError, ToolFailure};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedPath {
    execution_path: PathBuf,
    mutation_key: PathBuf,
    relative_path: PathBuf,
}

impl ResolvedPath {
    pub(crate) fn execution_path(&self) -> &Path {
        &self.execution_path
    }

    pub(crate) fn mutation_key(&self) -> &Path {
        &self.mutation_key
    }

    pub(crate) fn relative_path(&self) -> &Path {
        &self.relative_path
    }
}

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceResolver {
    root: PathBuf,
    read_roots: Vec<PathBuf>,
    /// Refused to a mutation besides the root's own Protected Paths, which are read each time.
    protected: ProtectedPaths,
}

impl WorkspaceResolver {
    pub(crate) fn new(root: impl AsRef<Path>) -> Result<Self, ToolFailure> {
        let root = fs::canonicalize(root).map_err(|_| ToolFailure::Io)?;
        if !root.is_dir() {
            return Err(ToolFailure::NotAFile);
        }
        Ok(Self {
            root,
            read_roots: Vec::new(),
            protected: ProtectedPaths::default(),
        })
    }

    pub(crate) fn protecting(mut self, protected: ProtectedPaths) -> Self {
        self.protected = protected;
        self
    }

    pub(crate) fn with_read_roots(
        root: impl AsRef<Path>,
        roots: &[PathBuf],
    ) -> Result<Self, ToolFailure> {
        let mut resolver = Self::new(root)?;
        for path in roots {
            let path = fs::canonicalize(path).map_err(|_| ToolFailure::Io)?;
            if !path.is_dir() {
                return Err(ToolFailure::NotAFile);
            }
            if !resolver.read_roots.contains(&path) {
                resolver.read_roots.push(path);
            }
        }
        Ok(resolver)
    }

    pub(crate) fn resolve(&self, path: impl AsRef<Path>) -> Result<ResolvedPath, ToolFailure> {
        self.resolve_path(path.as_ref(), false)
    }

    /// Like `resolve`, for a path a tool is about to write: a Protected Path (the workspace's
    /// `.git`, its gitdir target and common dir, `.miso`, and those of `protecting`) is refused, whatever the Sandbox Mode (`.git` and `.miso` match in any case).
    pub(crate) fn resolve_for_mutation(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<ResolvedPath, ToolError> {
        let resolved = self.resolve(path)?;
        if ProtectedPaths::names_protected_dir(resolved.relative_path())
            || ProtectedPaths::of(&self.root).contains(resolved.execution_path())
            || self.protected.contains(resolved.execution_path())
            || self.protected.contains_missing(resolved.execution_path())
        {
            return Err(ToolError::failure(
                "protected_path",
                format!(
                    "{} is a Protected Path; use the shell tool (set `unsandboxed` with a reason when a sandbox is active)",
                    resolved.relative_path().display()
                ),
            ));
        }
        Ok(resolved)
    }

    pub(crate) fn resolve_read(&self, path: impl AsRef<Path>) -> Result<ResolvedPath, ToolFailure> {
        self.resolve_path(path.as_ref(), true)
    }

    fn resolve_path(
        &self,
        path: &Path,
        allow_read_roots: bool,
    ) -> Result<ResolvedPath, ToolFailure> {
        if path
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return Err(ToolFailure::OutsideWorkspace);
        }

        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        };
        let (ancestor, missing) = nearest_existing_ancestor(candidate)?;
        let ancestor = fs::canonicalize(ancestor).map_err(|_| ToolFailure::Io)?;
        if !(ancestor.starts_with(&self.root)
            || (allow_read_roots
                && self
                    .read_roots
                    .iter()
                    .any(|root| ancestor.starts_with(root))))
        {
            return Err(ToolFailure::OutsideWorkspace);
        }

        let execution_path = missing
            .into_iter()
            .rev()
            .fold(ancestor, |mut path, component| {
                path.push(component);
                path
            });
        let relative_path = execution_path
            .strip_prefix(&self.root)
            .unwrap_or(&execution_path)
            .to_path_buf();

        Ok(ResolvedPath {
            mutation_key: execution_path.clone(),
            execution_path,
            relative_path,
        })
    }
}

fn nearest_existing_ancestor(
    mut candidate: PathBuf,
) -> Result<(PathBuf, Vec<OsString>), ToolFailure> {
    let mut missing = Vec::new();
    loop {
        match fs::symlink_metadata(&candidate) {
            Ok(_) => return Ok((candidate, missing)),
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let component = candidate
                    .file_name()
                    .ok_or(ToolFailure::OutsideWorkspace)?
                    .to_os_string();
                if !candidate.pop() {
                    return Err(ToolFailure::OutsideWorkspace);
                }
                missing.push(component);
            }
            Err(_) => return Err(ToolFailure::Io),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::miso_core::tool::ToolFailure;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn resolves_existing_and_prospective_paths_under_the_workspace() {
        let workspace = tempdir().unwrap();
        fs::create_dir_all(workspace.path().join("src")).unwrap();
        fs::write(workspace.path().join("src/lib.rs"), "lib").unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let root = fs::canonicalize(workspace.path()).unwrap();

        let existing = resolver.resolve("src/lib.rs").unwrap();
        assert_eq!(existing.relative_path(), std::path::Path::new("src/lib.rs"));
        assert_eq!(existing.execution_path(), root.join("src/lib.rs"));
        assert_eq!(existing.mutation_key(), existing.execution_path());

        let prospective = resolver.resolve("generated/nested/file.rs").unwrap();
        assert_eq!(
            prospective.execution_path(),
            root.join("generated/nested/file.rs")
        );
    }

    #[test]
    fn rejects_lexical_and_canonical_workspace_escapes() {
        let workspace = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();

        assert_eq!(
            resolver.resolve("../outside"),
            Err(ToolFailure::OutsideWorkspace)
        );
        assert_eq!(
            resolver.resolve(outside.path()),
            Err(ToolFailure::OutsideWorkspace)
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_existing_symlinks_that_escape_the_workspace() {
        use std::os::unix::fs::symlink;

        let workspace = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        symlink(outside.path(), workspace.path().join("escape")).unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();

        assert_eq!(
            resolver.resolve("escape/secret.txt"),
            Err(ToolFailure::OutsideWorkspace)
        );
    }
}
