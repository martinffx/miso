use super::*;
use crate::config::project_servers::{ProjectServerDecisions, ProjectServerStanding};
use std::path::Path;

fn key(path: &str) -> TrustKey {
    TrustKey::new(Path::new(path)).unwrap()
}

fn decision(answer: ServerAnswer, file: &[u8]) -> ProjectServerDecision {
    ProjectServerDecision {
        answer,
        hash: FileHash::of(file),
    }
}

fn saved(contents: &str) -> SavedDefaults {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    Config::load_with_state_from(&path, &ModelNames::default())
        .unwrap()
        .saved
}

fn save(path: &Path, setting: &Setting) -> Result<SavedDefaults, ConfigError> {
    edit::save(
        path,
        setting,
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
}

#[test]
fn a_decision_round_trips_through_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    let approved = decision(ServerAnswer::Approved, b"{}");
    save(&path, &Setting::ProjectServers(key("/work/app"), approved)).unwrap();
    let declined = decision(ServerAnswer::Declined, b"{\"a\":1}");
    let after = save(&path, &Setting::ProjectServers(key("/work/b"), declined)).unwrap();

    assert_eq!(
        after.project_servers,
        ProjectServerDecisions::from([(key("/work/app"), approved), (key("/work/b"), declined)])
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("[projects]"), "{text}");
    assert!(
        text.contains(&format!(
            "mcp_json = {{ decision = \"approved\", sha256 = \"{}\" }}",
            String::from(approved.hash)
        )),
        "{text}"
    );
    assert_eq!(saved(&text).project_servers, after.project_servers);
}

#[test]
fn saving_one_of_trust_and_the_decision_keeps_the_other_and_comments() {
    let start = "# keep\n[projects.\"/work/app\"]\ntrust = \"trusted\" # why\n";
    let approved = decision(ServerAnswer::Approved, b"one");
    let with_decision =
        edit::set(start, &Setting::ProjectServers(key("/work/app"), approved)).unwrap();
    assert!(
        with_decision.starts_with("# keep\n[projects.\"/work/app\"]\ntrust = \"trusted\" # why\n"),
        "{with_decision}"
    );

    let declined = decision(ServerAnswer::Declined, b"two");
    let replaced = edit::set(
        &with_decision,
        &Setting::ProjectServers(key("/work/app"), declined),
    )
    .unwrap();
    let both = edit::set(
        &replaced,
        &Setting::ProjectTrust(key("/work/app"), DirectoryTrust::Untrusted),
    )
    .unwrap();

    assert!(both.contains("trust = \"untrusted\" # why"), "{both}");
    assert!(both.starts_with("# keep\n"), "{both}");
    let after = saved(&both);
    assert_eq!(
        after.projects,
        Projects::from([(key("/work/app"), DirectoryTrust::Untrusted)])
    );
    assert_eq!(
        after.project_servers,
        ProjectServerDecisions::from([(key("/work/app"), declined)])
    );
}

#[test]
fn a_decision_without_a_trust_decision_leaves_the_root_undecided() {
    let text = edit::set(
        "",
        &Setting::ProjectServers(key("/work/app"), decision(ServerAnswer::Approved, b"x")),
    )
    .unwrap();
    let after = saved(&text);
    assert!(after.projects.is_empty());
    assert_eq!(after.project_servers.len(), 1);
}

#[test]
fn an_entry_that_does_not_parse_is_no_answer() {
    let hash = String::from(FileHash::of(b"x"));
    let ok = format!("mcp_json = {{ decision = \"approved\", sha256 = \"{hash}\" }}");
    let after = saved(&format!(
        "[projects.\"relative/dir\"]\n{ok}\n\
         [projects.\"/work/maybe\"]\ntrust = \"trusted\"\n\
         mcp_json = {{ decision = \"maybe\", sha256 = \"{hash}\" }}\n\
         [projects.\"/work/short\"]\nmcp_json = {{ decision = \"approved\", sha256 = \"abc\" }}\n\
         [projects.\"/work/no-hash\"]\nmcp_json = {{ decision = \"approved\" }}\n\
         [projects.\"/work/string\"]\nmcp_json = \"approved\"\n\
         [projects.\"/work/none\"]\ntrust = \"trusted\"\n\
         [projects.\"/work/ok\"]\n{ok}\n"
    ));
    assert_eq!(
        after.project_servers,
        ProjectServerDecisions::from([(key("/work/ok"), decision(ServerAnswer::Approved, b"x"))])
    );
    assert_eq!(
        after.projects,
        Projects::from([
            (key("/work/maybe"), DirectoryTrust::Trusted),
            (key("/work/none"), DirectoryTrust::Trusted)
        ])
    );
    assert!(saved("projects = 5\n").project_servers.is_empty());
    assert!(saved("").project_servers.is_empty());
}

#[test]
fn a_hash_is_64_hex_digits() {
    let hash = FileHash::of(b"hello");
    let text = String::from(hash);
    assert_eq!(
        text,
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
    assert_eq!(FileHash::try_from(text.to_uppercase()), Ok(hash));
    for bad in ["", "abc", &"g".repeat(64), &"a".repeat(63), &"a".repeat(65)] {
        assert!(FileHash::try_from(bad.to_owned()).is_err(), "{bad}");
    }
}

#[test]
fn the_decision_is_pinned_on_the_wire() {
    let setting =
        Setting::ProjectServers(key("/work/app"), decision(ServerAnswer::Declined, b"hello"));
    let wire = serde_json::to_value(&setting).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({"ProjectServers": ["/work/app", {
            "decision": "declined",
            "sha256": "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        }]})
    );
    assert_eq!(serde_json::from_value::<Setting>(wire).unwrap(), setting);
    assert_eq!(setting.key(), SettingKey::ProjectTrust);
}

#[test]
fn a_config_state_from_an_older_daemon_still_decodes() {
    let mut state = ConfigState::for_test(Default::default(), Path::new("/m.toml"));
    std::sync::Arc::make_mut(&mut state.saved)
        .project_servers
        .insert(key("/work/app"), decision(ServerAnswer::Approved, b"hello"));
    let mut wire = serde_json::to_value(&state).unwrap();
    assert!(wire["saved"]["project_servers"]["/work/app"].is_object());
    wire["saved"]
        .as_object_mut()
        .unwrap()
        .remove("project_servers");

    let decoded: ConfigState = serde_json::from_value(wire).unwrap();
    assert!(decoded.saved.project_servers.is_empty());
}

#[test]
fn standing_of_a_root_and_its_file() {
    use ProjectServerStanding::{Approved, Ask, Blocked, Declined};
    let home = Path::new("/home/me");
    let file = b"current";
    let projects = Projects::from([
        (key("/work/denied"), DirectoryTrust::Untrusted),
        (key("/work/trusted"), DirectoryTrust::Trusted),
    ]);
    let answers = [
        ("/work/denied", Some(decision(ServerAnswer::Approved, file))),
        ("/home/me", Some(decision(ServerAnswer::Approved, file))),
        ("/home", Some(decision(ServerAnswer::Approved, file))),
        ("/work/new", None),
        ("/work/new", Some(decision(ServerAnswer::Approved, file))),
        ("/work/new", Some(decision(ServerAnswer::Declined, file))),
        ("/work/new", Some(decision(ServerAnswer::Approved, b"old"))),
        ("/work/new", Some(decision(ServerAnswer::Declined, b"old"))),
        ("/work/trusted", None),
        (
            "/work/trusted",
            Some(decision(ServerAnswer::Approved, file)),
        ),
    ];
    let want = [
        Blocked, Blocked, Blocked, Ask, Approved, Declined, Ask, Ask, Ask, Approved,
    ];
    for ((root, saved), want) in answers.iter().zip(want) {
        let trust = TrustStanding::of(Path::new(root), Some(home), &projects);
        let got = ProjectServerStanding::of(&trust, saved.as_ref(), &FileHash::of(file));
        assert_eq!(got, want, "{root} {saved:?}");
    }
}
