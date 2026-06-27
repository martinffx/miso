use crate::prompt::canonicalize_prompt_body;

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum InstructionScope {
    Global,
    RepositoryRoot,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionFile {
    scope: InstructionScope,
    path_label: String,
    body: String,
}

impl InstructionFile {
    pub fn new(scope: InstructionScope, path_label: impl Into<String>, body: &str) -> Self {
        Self {
            scope,
            path_label: path_label.into(),
            body: canonicalize_prompt_body(body),
        }
    }

    pub fn scope(&self) -> InstructionScope {
        self.scope
    }

    pub fn path_label(&self) -> &str {
        &self.path_label
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn rendered(&self) -> String {
        format!(
            "## Instruction File: {} - {}\n\n{}## End Instruction File: {} - {}\n",
            self.scope.label(),
            self.path_label,
            self.body,
            self.scope.label(),
            self.path_label
        )
    }
}

impl InstructionScope {
    pub fn label(self) -> &'static str {
        match self {
            InstructionScope::Global => "global",
            InstructionScope::RepositoryRoot => "repository root",
            InstructionScope::Local => "local",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstructionSet {
    files: Vec<InstructionFile>,
}

impl InstructionSet {
    pub fn new(files: Vec<InstructionFile>) -> Self {
        let mut files = files;
        files.sort_by(|left, right| {
            left.scope
                .cmp(&right.scope)
                .then_with(|| filename_rank(&left.path_label).cmp(&filename_rank(&right.path_label)))
                .then_with(|| left.path_label.cmp(&right.path_label))
        });
        Self { files }
    }

    pub fn files(&self) -> &[InstructionFile] {
        &self.files
    }

    pub fn rendered(&self) -> String {
        self.files
            .iter()
            .map(InstructionFile::rendered)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub const INSTRUCTION_FILENAMES: &[&str] = &["AGENTS.md", "CLAUDE.md"];

pub(crate) fn filename_rank(path: &str) -> usize {
    let filename = Path::new(path)
        .file_name()
        .and_then(|filename| filename.to_str())
        .unwrap_or(path);
    INSTRUCTION_FILENAMES
        .iter()
        .position(|known_filename| *known_filename == filename)
        .unwrap_or(INSTRUCTION_FILENAMES.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_instruction_bodies() {
        let file = InstructionFile::new(InstructionScope::Global, "AGENTS.md", "one\r\ntwo\r\n  \n");

        assert_eq!(file.body(), "one\ntwo\n");
        assert_eq!(
            file.rendered(),
            "## Instruction File: global - AGENTS.md\n\none\ntwo\n## End Instruction File: global - AGENTS.md\n"
        );
    }

    #[test]
    fn orders_agents_before_claude_within_one_scope() {
        let set = InstructionSet::new(vec![
            InstructionFile::new(InstructionScope::Global, "CLAUDE.md", "claude"),
            InstructionFile::new(InstructionScope::Global, "AGENTS.md", "agents"),
        ]);

        let labels: Vec<&str> = set.files().iter().map(InstructionFile::path_label).collect();
        assert_eq!(labels, vec!["AGENTS.md", "CLAUDE.md"]);
    }

    #[test]
    fn renders_deterministic_delimiters_with_scope_and_path_labels() {
        let set = InstructionSet::new(vec![
            InstructionFile::new(InstructionScope::Local, "src/AGENTS.md", "local"),
            InstructionFile::new(InstructionScope::RepositoryRoot, "AGENTS.md", "repo"),
            InstructionFile::new(InstructionScope::Global, "AGENTS.md", "global"),
        ]);

        assert_eq!(
            set.rendered(),
            concat!(
                "## Instruction File: global - AGENTS.md\n\n",
                "global\n",
                "## End Instruction File: global - AGENTS.md\n\n",
                "## Instruction File: repository root - AGENTS.md\n\n",
                "repo\n",
                "## End Instruction File: repository root - AGENTS.md\n\n",
                "## Instruction File: local - src/AGENTS.md\n\n",
                "local\n",
                "## End Instruction File: local - src/AGENTS.md\n"
            )
        );
    }
}
