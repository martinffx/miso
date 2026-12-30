//! Markdown drafts scoped to a Project, shared by its worktrees.

use miso_core::fs_private::{repair_open_file, repair_private_directory, replace_private_file};
use miso_core::project::ProjectKey;
use miso_core::tool::{TextEdit, TextEditError};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[cfg(test)]
mod tests;

const ADJECTIVES: &[&str] = &["bouncy", "cozy", "dizzy", "jolly", "sleepy", "wobbly"];
const FOODS: &[&str] = &["tofu", "taco", "mochi", "muffin", "pickle", "waffle"];

/// Why a draft edit changed nothing.
#[derive(Debug, thiserror::Error)]
pub enum PlanEditError {
    #[error("{}", next_step(*.0))]
    Text(TextEditError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn next_step(error: TextEditError) -> &'static str {
    match error {
        TextEditError::Invalid => "old_string must not be empty and must differ from new_string.",
        TextEditError::NoMatch => {
            "old_string is not in the draft. Read the draft and copy the text exactly."
        }
        TextEditError::AmbiguousMatch => {
            "old_string matches more than once. Add surrounding text or set replace_all."
        }
        TextEditError::TooLarge => "The edit would make the plan exceed 1 MiB. Shorten the plan.",
    }
}

pub struct PlanFile {
    plans: PathBuf,
    project: ProjectKey,
}

impl PlanFile {
    /// Inclusive UTF-8 byte limit for one Markdown draft.
    pub const MAX_BYTES: usize = 1024 * 1024;

    fn check_size(bytes: u64) -> io::Result<()> {
        if bytes > Self::MAX_BYTES as u64 {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "Plan exceeds 1 MiB. Shorten it on disk or write a shorter one.",
            ));
        }
        Ok(())
    }

    pub fn new(home: &Path, project: &ProjectKey) -> io::Result<Self> {
        if !home.is_absolute() {
            return Err(io::Error::other("plans need an absolute home directory"));
        }
        Ok(Self {
            plans: home.join(".miso/plans"),
            project: project.clone(),
        })
    }

    /// Check each directory before descending into it, including on later accesses.
    fn directory(&self, create: bool) -> io::Result<PathBuf> {
        let project = self.plans.join(self.project.as_str());
        let miso = self.plans.parent().unwrap();
        for dir in [miso, &self.plans, &project] {
            if create {
                match fs::DirBuilder::new().mode(0o700).create(dir) {
                    Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                    _ => {}
                }
            }
            if !fs::symlink_metadata(dir)?.is_dir() {
                return Err(io::Error::other("expected a plan directory"));
            }
            if dir != miso {
                repair_private_directory(dir)?;
            }
        }
        Ok(project)
    }

    pub fn start(&self, topic: &str, markdown: &str) -> io::Result<String> {
        Self::check_size(markdown.len() as u64)?;
        let dir = self.directory(true)?;
        let topic = safe_topic(topic);
        let seed = Uuid::new_v4().as_u128() as usize;
        let pairs = ADJECTIVES.len() * FOODS.len();
        for attempt in 0..1024 {
            let index = seed.wrapping_add(attempt) % pairs;
            let adjective = ADJECTIVES[index / FOODS.len()];
            let food = FOODS[index % FOODS.len()];
            let name = if attempt < pairs {
                format!("{adjective}-{food}-{topic}.md")
            } else {
                format!("{adjective}-{food}-{topic}-{attempt}.md")
            };
            let path = dir.join(&name);
            match File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(mut file) => {
                    if let Err(error) = file.write_all(markdown.as_bytes()) {
                        let _ = fs::remove_file(path);
                        return Err(error);
                    }
                    return Ok(name);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no unused plan name",
        ))
    }

    /// Return the path of an existing draft only. Never accept a path from a caller.
    pub fn path(&self, name: &str) -> io::Result<PathBuf> {
        if !name.ends_with(".md") || Path::new(name).file_name() != Some(name.as_ref()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid plan name",
            ));
        }
        let path = self.directory(false)?.join(name);
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(io::Error::other(
                "expected a regular plan file with a single link",
            ));
        }
        Ok(path)
    }

    pub fn read(&self, name: &str) -> io::Result<String> {
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(name)?)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(io::Error::other(
                "expected a regular plan file with a single link",
            ));
        }
        repair_open_file(&file)?;
        Self::check_size(metadata.len())?;
        // The extra byte detects growth since opening, including a split UTF-8 character.
        let mut bytes = Vec::new();
        file.take(Self::MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::check_size(bytes.len() as u64)?;
        String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub fn update(&self, name: &str, markdown: &str) -> io::Result<()> {
        Self::check_size(markdown.len() as u64)?;
        let path = self.path(name)?;
        replace_private_file(&path, markdown.as_bytes())
    }

    /// Replace exact text in a draft, rereading it first. A refused edit leaves the file as it was.
    pub fn edit(
        &self,
        name: &str,
        old_string: &str,
        new_string: &str,
        replace_all: bool,
    ) -> Result<(), PlanEditError> {
        let edit =
            TextEdit::new(old_string, new_string, replace_all).map_err(PlanEditError::Text)?;
        let (text, _) = edit
            .apply(&self.read(name)?, Self::MAX_BYTES)
            .map_err(PlanEditError::Text)?;
        replace_private_file(&self.path(name)?, text.as_bytes())?;
        Ok(())
    }
}

fn safe_topic(topic: &str) -> String {
    let mut slug = String::new();
    for ch in topic.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() == 64 {
            break;
        }
    }
    if slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() { "plan".into() } else { slug }
}
