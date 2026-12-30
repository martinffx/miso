use super::*;
use miso_core::project::Project;
use miso_core::tool::TextEditError;
use std::os::unix::fs::{PermissionsExt, symlink};
use tempfile::tempdir;

#[test]
fn linked_worktrees_share_drafts_and_reads_see_external_edits() {
    let home = tempdir().unwrap();
    let git = home.path().join("repo/.git");
    let main = Project::from_git_paths(&home.path().join("repo"), &git, None).unwrap();
    let other = Project::from_git_paths(&home.path().join("other"), &git, None).unwrap();
    let plans = PlanFile::new(home.path(), main.key()).unwrap();
    let name = plans.start("../../Fix Login! 💡", "draft").unwrap();
    assert!(name.ends_with("-fix-login.md"));
    let path = home
        .path()
        .join(".miso/plans")
        .join(main.key().as_str())
        .join(&name);
    assert_eq!(plans.path(&name).unwrap(), path);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let linked = PlanFile::new(home.path(), other.key()).unwrap();
    assert_eq!(linked.read(&name).unwrap(), "draft");
    fs::write(&path, "edited outside").unwrap();
    assert_eq!(linked.read(&name).unwrap(), "edited outside");
    linked.update(&name, "new").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    fs::remove_file(&path).unwrap();
    assert!(linked.update(&name, "lost").is_err());
    assert!(linked.read(&name).is_err());
    assert!(!path.exists());
}

#[test]
fn collisions_keep_all_drafts() {
    let home = tempdir().unwrap();
    let project = Project::from_cwd(home.path()).unwrap();
    let plans = PlanFile::new(home.path(), project.key()).unwrap();
    let mut names = vec![];
    for i in 0..=ADJECTIVES.len() * FOODS.len() {
        names.push(plans.start("...", &i.to_string()).unwrap());
    }
    for (i, name) in names.iter().enumerate() {
        assert_eq!(plans.read(name).unwrap(), i.to_string());
    }
}

#[test]
fn traversal_and_links_cannot_reach_another_file() {
    let home = tempdir().unwrap();
    let project = Project::from_cwd(home.path()).unwrap();
    let plans = PlanFile::new(home.path(), project.key()).unwrap();
    let name = plans.start("fix", "test").unwrap();
    let path = plans.path(&name).unwrap();
    let outside = home.path().join("outside.md");
    fs::write(&outside, "private").unwrap();
    for bad in [
        "../../../outside.md",
        outside.to_str().unwrap(),
        "a/b.md",
        ".",
        "..",
    ] {
        assert!(plans.read(bad).is_err());
        assert!(plans.update(bad, "changed").is_err());
        assert!(plans.edit(bad, "private", "changed", false).is_err());
    }
    fs::remove_file(&path).unwrap();
    symlink(&outside, &path).unwrap();
    assert!(plans.read(&name).is_err());
    assert!(plans.update(&name, "changed").is_err());
    assert!(plans.edit(&name, "private", "changed", false).is_err());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "private");
    assert!(path.is_symlink());
    fs::remove_file(&path).unwrap();
    fs::hard_link(&outside, &path).unwrap();
    assert!(plans.read(&name).is_err());
    assert!(plans.update(&name, "changed").is_err());
    assert!(plans.edit(&name, "private", "changed", false).is_err());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "private");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(plans.update(&name, "changed").is_err());
    assert!(path.is_dir());
}

#[test]
fn refuse_links_at_every_directory_even_after_start() {
    for depth in 1..=3 {
        let home = tempdir().unwrap();
        let project = Project::from_cwd(home.path()).unwrap();
        let plans = PlanFile::new(home.path(), project.key()).unwrap();
        let name = plans.start("fix", "first").unwrap();
        let path = plans.path(&name).unwrap();
        let dir = path.ancestors().nth(depth).unwrap();
        let outside = home.path().join("elsewhere");
        fs::rename(dir, &outside).unwrap();
        symlink(&outside, dir).unwrap();
        assert!(plans.read(&name).is_err());
        assert!(plans.update(&name, "changed").is_err());
        assert!(plans.edit(&name, "first", "changed", false).is_err());
        assert!(plans.start("other", "second").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "first");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }
}

#[test]
fn sparse_plan_larger_than_transport_is_refused_before_reading() {
    let home = tempdir().unwrap();
    let project = Project::from_cwd(home.path()).unwrap();
    let plans = PlanFile::new(home.path(), project.key()).unwrap();
    let name = plans.start("large", "draft").unwrap();
    let path = plans.path(&name).unwrap();
    File::create(&path)
        .unwrap()
        .set_len(64 * 1024 * 1024)
        .unwrap();
    assert!(plans.read(&name).is_err());
    assert!(matches!(
        plans.edit(&name, "a", "b", false),
        Err(PlanEditError::Io(_))
    ));
    assert_eq!(fs::metadata(&path).unwrap().len(), 64 * 1024 * 1024);
    plans.update(&name, "short").unwrap();
    assert_eq!(plans.read(&name).unwrap(), "short");
}

#[test]
fn plans_allow_one_mib_of_utf8_and_replace_oversized_external_edits() {
    let home = tempdir().unwrap();
    let project = Project::from_cwd(home.path()).unwrap();
    let plans = PlanFile::new(home.path(), project.key()).unwrap();
    let exact = "é".repeat(512 * 1024);
    let over = format!("{exact}a");
    assert!(plans.start("topic", &over).is_err());
    assert!(!home.path().join(".miso").exists());
    let name = plans.start("topic", &exact).unwrap();
    assert_eq!(plans.read(&name).unwrap(), exact);
    assert!(plans.update(&name, &over).is_err());
    assert_eq!(plans.read(&name).unwrap(), exact);
    plans.update(&name, &exact).unwrap();
    let path = plans.path(&name).unwrap();
    fs::write(&path, &over).unwrap();
    assert!(plans.read(&name).is_err());
    assert!(plans.update(&name, &over).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), over);
    plans.update(&name, "short").unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "short");
}

#[test]
fn an_edit_replaces_text_in_the_draft_as_it_is_now() {
    let home = tempdir().unwrap();
    let project = Project::from_cwd(home.path()).unwrap();
    let plans = PlanFile::new(home.path(), project.key()).unwrap();
    let name = plans.start("fix", "draft").unwrap();
    fs::write(plans.path(&name).unwrap(), "one two two").unwrap();
    plans.edit(&name, "one", "1", false).unwrap();
    assert_eq!(plans.read(&name).unwrap(), "1 two two");
    plans.edit(&name, "two", "2", true).unwrap();
    assert_eq!(plans.read(&name).unwrap(), "1 2 2");
}

#[test]
fn a_refused_edit_says_why_and_leaves_the_draft_unchanged() {
    let home = tempdir().unwrap();
    let project = Project::from_cwd(home.path()).unwrap();
    let plans = PlanFile::new(home.path(), project.key()).unwrap();
    let draft = "a".repeat(PlanFile::MAX_BYTES);
    let name = plans.start("fix", &draft).unwrap();
    for (old, new, replace_all, expected) in [
        ("", "b", true, TextEditError::Invalid),
        ("a", "a", true, TextEditError::Invalid),
        ("missing", "b", false, TextEditError::NoMatch),
        ("a", "b", false, TextEditError::AmbiguousMatch),
        ("a", "bb", true, TextEditError::TooLarge),
    ] {
        let error = plans.edit(&name, old, new, replace_all).unwrap_err();
        assert!(
            matches!(error, PlanEditError::Text(actual) if actual == expected),
            "{expected:?}: {error}"
        );
        assert_eq!(plans.read(&name).unwrap(), draft);
    }
}
