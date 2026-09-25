use crate::tool::{ReadArguments, ResolvedPath, ToolFailure, ToolOutput};
use sha2::{Digest, Sha256};
use std::fs;

const MAX_SOURCE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 50 * 1024;
const MAX_LINE_CHARS: usize = 2_000;
const TRUNCATION_RESERVE: usize = 80;

#[cfg(test)]
fn read_file(arguments: &ReadArguments, path: &ResolvedPath) -> Result<String, ToolFailure> {
    read_file_with_metadata(arguments, path).map(|output| output.text)
}

pub(crate) fn read_file_with_metadata(
    arguments: &ReadArguments,
    path: &ResolvedPath,
) -> Result<ToolOutput, ToolFailure> {
    let metadata = fs::metadata(path.execution_path()).map_err(map_io_error)?;
    if !metadata.is_file() {
        return Err(ToolFailure::NotAFile);
    }
    if metadata.len() > MAX_SOURCE_BYTES {
        return Err(ToolFailure::TooLarge);
    }

    let bytes = fs::read(path.execution_path()).map_err(map_io_error)?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return Err(ToolFailure::TooLarge);
    }
    let source_sha256 = Some(format!("{:x}", Sha256::digest(&bytes)));
    let output = bounded_text(
        arguments,
        String::from_utf8(bytes).map_err(|_| ToolFailure::InvalidUtf8)?,
    );
    Ok(ToolOutput {
        text: output,
        source_sha256,
    })
}

fn bounded_text(arguments: &ReadArguments, text: String) -> String {
    if text.is_empty() {
        return "File is empty.".to_string();
    }

    let start = usize::try_from(arguments.offset.saturating_sub(1)).unwrap_or(usize::MAX);
    let mut lines = text.lines().enumerate().skip(start);
    let Some(first_line) = lines.next() else {
        return format!("No lines available at offset {}.", arguments.offset);
    };

    let mut output = String::new();
    let mut next_offset = None;
    for (index, line) in std::iter::once(first_line).chain(lines) {
        if index - start >= usize::try_from(arguments.limit).unwrap_or(usize::MAX) {
            next_offset = Some(index as u64 + 1);
            break;
        }
        let line = bounded_line(line);
        let numbered = format!("{}: {line}", index + 1);
        let separator = (!output.is_empty()).then_some('\n');
        let required = numbered.len() + usize::from(separator.is_some());
        if output.len() + required + TRUNCATION_RESERVE > MAX_OUTPUT_BYTES {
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
    output
}

fn bounded_line(line: &str) -> String {
    if line.chars().count() <= MAX_LINE_CHARS {
        return line.to_string();
    }
    format!(
        "{}... [line truncated]",
        line.chars().take(MAX_LINE_CHARS).collect::<String>()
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
    use crate::tool::{ReadArguments, ToolFailure, WorkspaceResolver};
    use sha2::Digest;
    use std::fs;
    use tempfile::tempdir;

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
        let first = read_file_with_metadata(&arguments, &path).unwrap();
        fs::write(&file, "first\nchanged").unwrap();
        let changed = read_file_with_metadata(&arguments, &path).unwrap();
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
            let output = read_file_with_metadata(&arguments, &path).unwrap();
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
