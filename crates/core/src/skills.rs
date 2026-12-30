use crate::config::ToolLimits;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct SkillMetadata {
    pub name: String,
    pub description: String,
    #[serde(default = "default_user_invocable", rename = "user-invocable")]
    pub user_invocable: bool,
    #[serde(default, rename = "disable-model-invocation")]
    pub disable_model_invocation: bool,
    #[serde(default, rename = "argument-hint")]
    pub argument_hint: Option<String>,
}

fn default_user_invocable() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Skill {
    metadata: SkillMetadata,
    base_directory: PathBuf,
    #[serde(default)]
    source: SkillSource,
}

/// The package's discovery scope and display label. A user Skill without a known
/// GitHub repository is local, including Skills from older Daemons.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SkillSource {
    User(Option<String>),
    Project(String),
}

impl Default for SkillSource {
    fn default() -> Self {
        Self::User(None)
    }
}

impl Skill {
    pub fn metadata(&self) -> &SkillMetadata {
        &self.metadata
    }
    pub fn base_directory(&self) -> &Path {
        &self.base_directory
    }
    pub fn source(&self) -> &SkillSource {
        &self.source
    }
}

fn installer_metadata(home: &Path) -> Option<serde_json::Value> {
    let path = home.join(".agents/.skill-lock.json");
    let text = read_bounded_regular_file(&path, 1024 * 1024, false).ok()?;
    serde_json::from_str(&text).ok()
}

fn repository(lock: &serde_json::Value, name: &str) -> Option<String> {
    let entry = lock.get("skills")?.get(name)?;
    if entry.get("sourceType")? != "github" {
        return None;
    }
    let source = entry.get("source")?.as_str()?;
    let (owner, repo) = source.split_once('/')?;
    if !(1..=39).contains(&owner.len())
        || owner.starts_with('-')
        || owner.ends_with('-')
        || !owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || !(1..=100).contains(&repo.len())
        || matches!(repo, "." | "..")
        || !repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return None;
    }
    Some(source.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SkillDiagnostic {
    pub path: PathBuf,
    pub name: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SkillCatalog {
    skills: BTreeMap<String, Skill>,
    blocked: BTreeSet<String>,
    diagnostics: Vec<SkillDiagnostic>,
}

impl SkillCatalog {
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.get(name)
    }
    pub fn is_blocked(&self, name: &str) -> bool {
        self.blocked.contains(name)
    }
    pub fn skills(&self) -> impl Iterator<Item = &Skill> {
        self.skills.values()
    }
    pub fn read_roots(&self) -> impl Iterator<Item = &Path> {
        self.skills().map(Skill::base_directory)
    }
    pub fn diagnostics(&self) -> &[SkillDiagnostic] {
        &self.diagnostics
    }

    /// The caller supplies the resolved Git worktree root, or None outside Git.
    pub fn discover(
        home: Option<&Path>,
        launch: &Path,
        git_root: Option<&Path>,
        limits: &ToolLimits,
    ) -> Self {
        let mut catalog = Self::default();
        let lock = home.and_then(installer_metadata);
        let mut roots = Vec::new();
        let project_dirs = (|| -> Result<Vec<PathBuf>, std::io::Error> {
            let launch = launch.canonicalize()?;
            if let Some(root) = git_root {
                let root = root.canonicalize()?;
                if !launch.starts_with(&root) {
                    return Err(std::io::Error::other(
                        "launch directory is outside the Git worktree",
                    ));
                }
                let mut dirs: Vec<_> = launch
                    .ancestors()
                    .take_while(|dir| dir.starts_with(&root))
                    .map(Path::to_path_buf)
                    .collect();
                dirs.reverse();
                Ok(dirs)
            } else {
                Ok(vec![launch])
            }
        })();
        let dirs = project_dirs.unwrap_or_else(|error| {
            catalog.diagnostics.push(SkillDiagnostic {
                path: launch.into(),
                name: None,
                message: error.to_string(),
            });
            Vec::new()
        });
        let personal = home.and_then(|path| path.canonicalize().ok());
        // A home on the walk already has a place in discovery precedence.
        if let Some(home) = home
            && !personal.as_ref().is_some_and(|path| dirs.contains(path))
        {
            roots.push((home.join(".agents/skills"), None));
        }
        let mut relative = Vec::new();
        for dir in &dirs {
            let name = dir
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|s| !s.contains(char::is_control))
                .unwrap_or("Local");
            // Only repeated names need the path below the worktree root.
            let repeated = relative.contains(&name);
            relative.push(name);
            let label = if personal.as_ref() == Some(dir) {
                None
            } else if repeated {
                Some(format!("./{}", relative[1..].join("/")))
            } else {
                Some(name.to_owned())
            };
            roots.push((dir.join(".agents/skills"), label));
        }
        let mut candidates = BTreeMap::new();
        for (root, project) in roots {
            let entries = match fs::read_dir(&root) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    catalog.diagnostics.push(SkillDiagnostic {
                        path: root,
                        name: None,
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        catalog.diagnostics.push(SkillDiagnostic {
                            path: root.clone(),
                            name: None,
                            message: error.to_string(),
                        });
                        continue;
                    }
                };
                let path = entry.path();
                if entry
                    .file_type()
                    .is_ok_and(|kind| !kind.is_dir() && !kind.is_symlink())
                {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    catalog.diagnostics.push(SkillDiagnostic {
                        path,
                        name: None,
                        message: "skill directory name must be UTF-8".into(),
                    });
                    continue;
                };
                candidates.insert(name, (path, project.clone()));
            }
        }
        for (name, (path, project)) in candidates {
            let result = (|| -> Result<Skill, String> {
                let base_directory = path.canonicalize().map_err(|e| e.to_string())?;
                if !base_directory.is_dir() {
                    return Err("skill package must be a directory".into());
                }
                let source = read_skill_source(&base_directory, limits.skill_source_bytes.get())
                    .map_err(|e| e.to_string())?;
                let (yaml, _) = split_frontmatter(&source)?;
                let metadata = parse_metadata(yaml, &name)?;
                let source = match project {
                    Some(label) => SkillSource::Project(label),
                    None => {
                        SkillSource::User(lock.as_ref().and_then(|lock| repository(lock, &name)))
                    }
                };
                Ok(Skill {
                    metadata,
                    base_directory,
                    source,
                })
            })();
            match result {
                Ok(skill) => {
                    catalog.skills.insert(name, skill);
                }
                Err(message) => {
                    catalog.blocked.insert(name.clone());
                    catalog.diagnostics.push(SkillDiagnostic {
                        path,
                        name: Some(name),
                        message,
                    });
                }
            }
        }
        catalog
            .diagnostics
            .sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.message.cmp(&b.message)));
        catalog
    }
}

pub(crate) fn valid_skill_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'-')
}

fn parse_metadata(yaml: &str, directory_name: &str) -> Result<SkillMetadata, String> {
    let metadata: SkillMetadata =
        serde_saphyr::from_str(yaml).map_err(|e| format!("invalid skill metadata: {e}"))?;
    if !valid_skill_name(&metadata.name) || metadata.name != directory_name {
        return Err("skill name must match its directory and use 1–64 lowercase letters, digits, or single hyphens".into());
    }
    if metadata.description.trim().is_empty() || metadata.description.chars().count() > 1024 {
        return Err("skill description must be nonblank and at most 1024 characters".into());
    }
    Ok(metadata)
}

pub fn split_frontmatter(source: &str) -> Result<(&str, &str), String> {
    let mut lines = source.split_inclusive('\n');
    let first = lines.next().ok_or("missing YAML frontmatter")?;
    if first.trim_end_matches(['\r', '\n']) != "---" {
        return Err("missing YAML frontmatter".into());
    }
    let start = first.len();
    let mut offset = start;
    for line in lines {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return Ok((&source[start..offset], &source[offset + line.len()..]));
        }
        offset += line.len();
    }
    Err("unterminated YAML frontmatter".into())
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct SkillLoadError {
    pub code: &'static str,
    pub message: String,
}

pub fn read_skill_source(base: &Path, max_bytes: usize) -> Result<String, SkillLoadError> {
    read_bounded_regular_file(&base.join("SKILL.md"), max_bytes, true)
}

/// Reads a bounded, regular-file source without waiting for a writer (FIFOs are
/// rejected immediately rather than blocking the caller). When `follow_symlinks`
/// is false, a symlinked path is refused rather than followed, for sources that
/// may come from untrusted, repo-controlled input.
pub(crate) fn read_bounded_regular_file(
    path: &Path,
    max_bytes: usize,
    follow_symlinks: bool,
) -> Result<String, SkillLoadError> {
    let io_error = |error: std::io::Error| SkillLoadError {
        code: if error.kind() == std::io::ErrorKind::NotFound {
            "not_found"
        } else {
            "io"
        },
        message: format!("failed to read {}: {error}", path.display()),
    };
    let mut open_flags = libc::O_NONBLOCK;
    if !follow_symlinks {
        open_flags |= libc::O_NOFOLLOW;
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(open_flags)
        .open(path)
        .map_err(io_error)?;
    let metadata = file.metadata().map_err(io_error)?;
    if !metadata.is_file() {
        return Err(SkillLoadError {
            code: "not_a_file",
            message: format!("{} must be a regular file", path.display()),
        });
    }
    let too_large = || SkillLoadError {
        code: "too_large",
        message: format!(
            "{} exceeds the {max_bytes}-byte source limit",
            path.display()
        ),
    };
    if metadata.len() > max_bytes as u64 {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() > max_bytes {
        return Err(too_large());
    }
    String::from_utf8(bytes).map_err(|_| SkillLoadError {
        code: "invalid_utf8",
        message: format!("{} must be UTF-8 text", path.display()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn package(root: &Path, name: &str, metadata: &str) -> PathBuf {
        let dir = root.join(".agents/skills").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: useful\n{metadata}---\nBody\n"),
        )
        .unwrap();
        dir
    }

    #[test]
    fn special_sources_are_rejected_without_waiting_for_a_writer() {
        let dir = tempdir().unwrap();
        let fifo = dir.path().join("SKILL.md");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        let base = dir.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || tx.send(read_skill_source(&base, 512)).unwrap());
        let result = rx.recv_timeout(std::time::Duration::from_secs(1));
        // Release a regressed blocking open so a failing test leaves no worker behind.
        if result.is_err() {
            let _release = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&fifo)
                .unwrap();
            worker.join().unwrap();
        } else {
            worker.join().unwrap();
        }
        assert_eq!(
            result
                .expect("non-files must be rejected before opening")
                .unwrap_err()
                .code,
            "not_a_file"
        );
    }

    #[test]
    fn only_a_matching_user_skill_gets_a_safe_installer_label_on_rediscovery() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        package(home.path(), "review", "");
        package(home.path(), "other", "");
        let lock = home.path().join(".agents/.skill-lock.json");
        let discover = || {
            SkillCatalog::discover(
                Some(home.path()),
                project.path(),
                None,
                &ToolLimits::default(),
            )
        };
        let source = || discover().get("review").unwrap().source().clone();
        assert_eq!(source(), SkillSource::User(None));
        fs::write(&lock, "broken").unwrap();
        assert_eq!(source(), SkillSource::User(None));
        for (kind, label) in [
            ("github", "https://token@github.com/org/repo"),
            ("github", "org/name\n"),
            ("github", "../repo"),
            ("github", "org/nested/name"),
            ("github", "org/"),
            ("local", "org/repo"),
        ] {
            let data = serde_json::json!({"skills":{"review":{"sourceType":kind,"source":label}}});
            fs::write(&lock, data.to_string()).unwrap();
            assert_eq!(source(), SkillSource::User(None));
        }
        let valid = r#"{"version":3,"skills":{"review":{
            "sourceType":"github",
            "source":"Team-1/repo.v2_X",
            "sourceUrl":"https://SECRET@github.com/Team-1/repo.v2_X"
        },"other":null}}"#;
        fs::write(&lock, valid).unwrap();
        let catalog = discover();
        assert_eq!(
            catalog.get("review").unwrap().source(),
            &SkillSource::User(Some("Team-1/repo.v2_X".into()))
        );
        assert_eq!(
            catalog.get("other").unwrap().source(),
            &SkillSource::User(None)
        );
        assert!(!serde_json::to_string(&catalog).unwrap().contains("SECRET"));
        assert!(catalog.diagnostics().is_empty());
        fs::write(&lock, " ".repeat(1024 * 1024) + valid).unwrap();
        assert_eq!(source(), SkillSource::User(None));
    }

    #[test]
    fn launching_from_a_home_alias_keeps_user_skills_personal() {
        let home = tempdir().unwrap();
        package(home.path(), "review", "");
        let alias = home.path().join("alias");
        std::os::unix::fs::symlink(home.path(), &alias).unwrap();
        let catalog =
            SkillCatalog::discover(Some(&alias), home.path(), None, &ToolLimits::default());
        assert_eq!(
            catalog.get("review").unwrap().source(),
            &SkillSource::User(None)
        );
    }

    #[test]
    fn home_inside_a_worktree_overrides_ancestor_skills_even_when_invalid() {
        let root = tempdir().unwrap();
        let home = root.path().join("home");
        package(root.path(), "review", "");
        let winner = package(&home, "review", "");
        let discover = || {
            SkillCatalog::discover(
                Some(&home),
                &home,
                Some(root.path()),
                &ToolLimits::default(),
            )
        };
        let catalog = discover();
        let skill = catalog.get("review").unwrap();
        assert_eq!(skill.base_directory(), winner.canonicalize().unwrap());
        assert_eq!(skill.source(), &SkillSource::User(None));

        fs::write(winner.join("SKILL.md"), "broken").unwrap();
        let catalog = discover();
        assert!(catalog.is_blocked("review"));
        assert!(catalog.get("review").is_none());
    }

    #[test]
    fn repeated_project_names_are_relative_to_the_worktree_even_when_it_is_home() {
        let home = tempdir().unwrap();
        let launch = home.path().join("a/a");
        package(&launch, "inner", "");
        let catalog = SkillCatalog::discover(
            Some(home.path()),
            &launch,
            Some(home.path()),
            &ToolLimits::default(),
        );
        assert_eq!(
            catalog.get("inner").unwrap().source(),
            &SkillSource::Project("./a/a".into())
        );
    }

    #[test]
    fn repeated_project_names_show_distinct_safe_labels_within_the_worktree() {
        let parent = tempdir().unwrap();
        let root = parent.path().join("tools");
        let launch = root.join("private\nname/tools");
        package(&root, "outer", "");
        package(&launch, "inner", "");
        let catalog = SkillCatalog::discover(None, &launch, Some(&root), &ToolLimits::default());
        assert_eq!(
            catalog.get("outer").unwrap().source(),
            &SkillSource::Project("tools".into())
        );
        assert_eq!(
            catalog.get("inner").unwrap().source(),
            &SkillSource::Project("./Local/tools".into())
        );
    }

    #[test]
    fn nearest_project_wins_and_invalid_winner_blocks_fallback() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        let launch = project.path().join("src/deep");
        fs::create_dir_all(&launch).unwrap();
        package(home.path(), "review", "");
        package(project.path(), "review", "");
        let nearest = package(
            &project.path().join("src"),
            "review",
            "argument-hint: files\n",
        );
        let discover = || {
            SkillCatalog::discover(
                Some(home.path()),
                &launch,
                Some(project.path()),
                &ToolLimits::default(),
            )
        };
        let catalog = discover();
        let skill = catalog.get("review").unwrap();
        assert_eq!(skill.source(), &SkillSource::Project("src".into()));
        assert_eq!(skill.base_directory(), nearest.canonicalize().unwrap());
        assert_eq!(skill.metadata().argument_hint.as_deref(), Some("files"));
        fs::write(nearest.join("SKILL.md"), "broken").unwrap();
        let catalog = discover();
        assert!(catalog.get("review").is_none());
        assert!(catalog.is_blocked("review"));
        assert_eq!(catalog.diagnostics().len(), 1);
        assert_eq!(catalog.read_roots().count(), 0);
    }

    #[test]
    fn outside_git_discovers_only_launch_and_global_direct_packages() {
        let home = tempdir().unwrap();
        let parent = tempdir().unwrap();
        let launch = parent.path().join("launch");
        fs::create_dir(&launch).unwrap();
        package(home.path(), "global", "");
        package(parent.path(), "ancestor", "");
        let local = package(&launch, "local", "");
        package(&local, "nested", "");
        let catalog =
            SkillCatalog::discover(Some(home.path()), &launch, None, &ToolLimits::default());
        assert_eq!(
            catalog
                .skills()
                .map(|s| s.metadata().name.as_str())
                .collect::<Vec<_>>(),
            ["global", "local"]
        );
        assert!(catalog.diagnostics().is_empty());
    }

    #[test]
    fn metadata_validates_names_description_types_and_flags() {
        for name in ["a", "one-two", &"a".repeat(64)] {
            assert!(valid_skill_name(name));
        }
        for name in ["", "A", "a_b", "-a", "a-", "a--b", "é", &"a".repeat(65)] {
            assert!(!valid_skill_name(name));
        }
        for user in [false, true] {
            for model_disabled in [false, true] {
                let metadata = parse_metadata(&format!("name: review\ndescription: test\nuser-invocable: {user}\ndisable-model-invocation: {model_disabled}\nignored: [anything]"), "review").unwrap();
                assert_eq!(metadata.user_invocable, user);
                assert_eq!(metadata.disable_model_invocation, model_disabled);
            }
        }
        let defaults = parse_metadata("name: review\ndescription: test", "review").unwrap();
        assert!(defaults.user_invocable && !defaults.disable_model_invocation);
        assert!(
            parse_metadata(
                &format!("name: review\ndescription: {}", "é".repeat(1024)),
                "review"
            )
            .is_ok()
        );
        for yaml in [
            "name: other\ndescription: test".into(),
            "name: review\ndescription: ' '".into(),
            "name: review".into(),
            "name: review\ndescription: test\nuser-invocable: 'false'".into(),
            format!("name: review\ndescription: {}", "a".repeat(1025)),
            "[not: metadata".into(),
        ] {
            assert!(parse_metadata(&yaml, "review").is_err(), "{yaml}");
        }
    }

    #[test]
    fn yaml_frontmatter_keeps_multiline_and_extension_metadata_compatible() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".agents/skills/review");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("SKILL.md");
        let source = "---\nname: review\ndescription: |\n  Review code.\n  Explain findings.\nargument-hint: files\nextension: [one, two]\n---\nBody";
        fs::write(&path, source).unwrap();
        let catalog = SkillCatalog::discover(None, dir.path(), None, &ToolLimits::default());
        assert_eq!(
            catalog.get("review").unwrap().metadata().description,
            "Review code.\nExplain findings.\n"
        );
        for invalid in [
            source.replace("name: review", "name: review\nname: review"),
            source.replace("extension: [one, two]", "extension: ["),
            source.replace("name: review", "name: Reviewer"),
        ] {
            fs::write(&path, invalid).unwrap();
            let catalog = SkillCatalog::discover(None, dir.path(), None, &ToolLimits::default());
            assert!(catalog.get("review").is_none());
            assert_eq!(catalog.diagnostics().len(), 1);
        }
    }

    #[test]
    fn source_limit_counts_whole_file_and_body_preserves_bytes() {
        let launch = tempdir().unwrap();
        let dir = package(launch.path(), "review", "");
        let len = fs::metadata(dir.join("SKILL.md")).unwrap().len() as usize;
        let limits = ToolLimits {
            skill_source_bytes: std::num::NonZeroUsize::new(len).unwrap(),
            ..Default::default()
        };
        assert!(
            SkillCatalog::discover(None, launch.path(), None, &limits)
                .get("review")
                .is_some()
        );
        let limits = ToolLimits {
            skill_source_bytes: std::num::NonZeroUsize::new(len - 1).unwrap(),
            ..limits
        };
        assert!(SkillCatalog::discover(None, launch.path(), None, &limits).is_blocked("review"));
        let (yaml, body) = split_frontmatter("---\r\nname: review\r\n---\r\n\r\nbody\r\n").unwrap();
        assert_eq!(yaml, "name: review\r\n");
        assert_eq!(body, "\r\nbody\r\n");
        assert!(split_frontmatter("---\nunterminated").is_err());
        fs::write(dir.join("SKILL.md"), [0xff]).unwrap();
        assert!(
            SkillCatalog::discover(None, launch.path(), None, &ToolLimits::default())
                .is_blocked("review")
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_packages_use_alias_name_and_canonical_directory() {
        let launch = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let target = package(outside.path(), "review", "");
        let root = launch.path().join(".agents/skills");
        fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&target, root.join("review")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("missing"), root.join("broken")).unwrap();
        let catalog = SkillCatalog::discover(None, launch.path(), None, &ToolLimits::default());
        let project = launch.path().file_name().unwrap().to_str().unwrap();
        assert_eq!(
            catalog.get("review").unwrap().source(),
            &SkillSource::Project(project.into())
        );
        assert_eq!(
            catalog.get("review").unwrap().base_directory(),
            target.canonicalize().unwrap()
        );
        assert!(catalog.is_blocked("broken"));
    }
}
