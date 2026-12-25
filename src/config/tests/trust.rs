use super::*;
use std::path::Path;

fn key(path: &str) -> TrustKey {
    TrustKey::new(Path::new(path)).unwrap()
}

fn saved_projects(contents: &str) -> Projects {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    Config::load_with_state_from(&path, &ModelNames::default())
        .unwrap()
        .saved
        .projects
}

#[test]
fn a_saved_decision_round_trips_through_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    edit::save(
        &path,
        &Setting::ProjectTrust(key("/work/app"), DirectoryTrust::Trusted),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    let saved = edit::save(
        &path,
        &Setting::ProjectTrust(key("/work/other"), DirectoryTrust::Untrusted),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        saved.projects,
        Projects::from([
            (key("/work/app"), DirectoryTrust::Trusted),
            (key("/work/other"), DirectoryTrust::Untrusted),
        ])
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("[projects]"), "{text}");
    assert_eq!(saved_projects(&text), saved.projects);
}

#[test]
fn a_new_decision_replaces_the_old_one_and_keeps_comments() {
    let out = edit::set(
        "# keep\n[projects.\"/work/app\"]\ntrust = \"untrusted\" # why\n",
        &Setting::ProjectTrust(key("/work/app"), DirectoryTrust::Trusted),
    )
    .unwrap();
    assert_eq!(
        out,
        "# keep\n[projects.\"/work/app\"]\ntrust = \"trusted\" # why\n"
    );
}

#[test]
fn reading_skips_relative_keys_and_unknown_values() {
    let projects = saved_projects(
        "[projects.\"relative/dir\"]\ntrust = \"trusted\"\n\
         [projects.\"/work/odd\"]\ntrust = \"maybe\"\n\
         [projects.\"/work/none\"]\n\
         [projects.\"/work/ok\"]\ntrust = \"trusted\"\n",
    );
    assert_eq!(
        projects,
        Projects::from([(key("/work/ok"), DirectoryTrust::Trusted)])
    );
}

#[test]
fn without_a_projects_table_nothing_is_decided() {
    assert!(saved_projects("").is_empty());
}

#[test]
fn the_setting_applies_on_restart_and_is_named_projects() {
    assert!(SettingKey::ProjectTrust.applies_on_restart());
    assert_eq!(SettingKey::ProjectTrust.to_string(), "projects");
    assert_eq!(
        Setting::ProjectTrust(key("/a"), DirectoryTrust::Trusted).key(),
        SettingKey::ProjectTrust
    );
}

#[test]
fn a_relative_key_is_not_a_trust_key() {
    assert_eq!(TrustKey::new(Path::new("a/b")), None);
    assert!(serde_json::from_str::<TrustKey>(r#""a/b""#).is_err());
}

#[test]
fn standing_of_a_root() {
    let home = Path::new("/home/me");
    let projects = Projects::from([
        (key("/work/app"), DirectoryTrust::Trusted),
        (key("/work/denied"), DirectoryTrust::Untrusted),
        (key("/home/me"), DirectoryTrust::Trusted),
        (key("/"), DirectoryTrust::Trusted),
        (key("/home"), DirectoryTrust::Trusted),
    ]);
    let of = |root: &str, home: Option<&Path>| TrustStanding::of(Path::new(root), home, &projects);
    use DirectoryTrust::{Trusted, Untrusted};
    let cases = [
        (
            "/home/me",
            Some(home),
            TrustStanding::Untrustable,
            Untrusted,
        ),
        ("/home", Some(home), TrustStanding::Untrustable, Untrusted),
        ("/", Some(home), TrustStanding::Untrustable, Untrusted),
        (
            "/home/me/code",
            Some(home),
            TrustStanding::Undecided(key("/home/me/code")),
            Untrusted,
        ),
        (
            "/work/app",
            Some(home),
            TrustStanding::Decided(key("/work/app"), Trusted),
            Trusted,
        ),
        (
            "/work/denied",
            Some(home),
            TrustStanding::Decided(key("/work/denied"), Untrusted),
            Untrusted,
        ),
        (
            "/work/new",
            Some(home),
            TrustStanding::Undecided(key("/work/new")),
            Untrusted,
        ),
        (
            "/home/me",
            None,
            TrustStanding::Decided(key("/home/me"), Trusted),
            Trusted,
        ),
        // `/` is saved as trusted above.
        ("/", None, TrustStanding::Untrustable, Untrusted),
    ];
    for (root, home, standing, effective) in cases {
        let got = of(root, home);
        assert_eq!(got, standing, "{root}");
        assert_eq!(got.effective(), effective, "{root}");
    }
    assert_eq!(of("/work/app", Some(home)).key(), Some(&key("/work/app")));
    assert_eq!(of("/", Some(home)).key(), None);
    let undecided = TrustStanding::of(Path::new("/"), None, &Projects::new());
    assert_eq!(undecided, TrustStanding::Untrustable);
}

#[cfg(unix)]
#[test]
fn a_non_utf8_root_is_untrustable() {
    use std::os::unix::ffi::OsStrExt;
    let root = Path::new(std::ffi::OsStr::from_bytes(b"/work/\xff"));
    let standing = TrustStanding::of(root, Some(Path::new("/home/me")), &Projects::new());
    assert_eq!(standing, TrustStanding::Untrustable);
}

#[test]
fn home_is_the_canonical_home_of_the_client_environment() {
    let dir = tempfile::tempdir().unwrap();
    let env = crate::project::ClientEnv::from_vars([("HOME", dir.path())]);
    assert_eq!(home_of(&env), Some(dir.path().canonicalize().unwrap()));
    assert_eq!(home_of(&crate::project::ClientEnv::default()), None);
    let missing = crate::project::ClientEnv::from_vars([("HOME", dir.path().join("gone"))]);
    assert_eq!(home_of(&missing), None);
}
