#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileReferenceFailureKind {
    EmptyPath,
    AbsolutePath,
    Traversal,
    UnsupportedCharacter,
}

pub(crate) fn normalize_path(path: &str) -> Result<String, FileReferenceFailureKind> {
    if path.is_empty() {
        return Err(FileReferenceFailureKind::EmptyPath);
    }
    if path.starts_with('/') || (cfg!(windows) && path.starts_with('\\')) {
        return Err(FileReferenceFailureKind::AbsolutePath);
    }
    if cfg!(windows) && path.as_bytes().get(1) == Some(&b':') {
        return Err(FileReferenceFailureKind::AbsolutePath);
    }
    if path.contains('"') || path.chars().any(char::is_control) {
        return Err(FileReferenceFailureKind::UnsupportedCharacter);
    }

    let mut normalized = Vec::new();
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    for component in path.split(separators) {
        match component {
            "" | "." => {}
            ".." => return Err(FileReferenceFailureKind::Traversal),
            component => normalized.push(component),
        }
    }
    (!normalized.is_empty())
        .then(|| normalized.join("/"))
        .ok_or(FileReferenceFailureKind::EmptyPath)
}
