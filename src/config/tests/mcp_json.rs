//! A Workspace Root's `.mcp.json`: what starts, what is reported and what the user is shown.

use super::mcp::parsed;
use super::*;
use crate::config::mcp::{McpTimeouts, McpTransport};
use crate::config::mcp_json::{ProjectServers, ProjectServersSummary, ServerTarget, load};
use crate::config::project_servers::{ProjectServerDecision, ProjectServerDecisions};
use std::os::unix::fs::symlink;
use std::path::Path;

fn root_key(root: &Path) -> TrustKey {
    TrustKey::new(root).unwrap()
}

fn answered(root: &Path, answer: ServerAnswer, file: &[u8]) -> ProjectServerDecisions {
    let decision = ProjectServerDecision {
        answer,
        hash: FileHash::of(file),
    };
    [(root_key(root), decision)].into_iter().collect()
}

/// What `load` gives for a root holding `file` (none: no `.mcp.json`).
fn loaded(
    file: Option<&str>,
    decisions: impl Fn(&Path) -> ProjectServerDecisions,
    miso: &McpConfig,
) -> ProjectServers {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    if let Some(file) = file {
        std::fs::write(root.join(".mcp.json"), file).unwrap();
    }
    let trust = TrustStanding::Undecided(root_key(&root));
    load(&root, &trust, &decisions(&root), miso)
}

fn approved(file: &str) -> ProjectServers {
    loaded(
        Some(file),
        |root| answered(root, ServerAnswer::Approved, file.as_bytes()),
        &McpConfig::default(),
    )
}

fn asked(file: &str) -> ProjectServers {
    loaded(Some(file), |_| Default::default(), &McpConfig::default())
}

fn names(servers: &ProjectServers) -> Vec<&str> {
    servers
        .mcp
        .servers
        .iter()
        .map(|s| s.name.as_str())
        .collect()
}

fn reasons(servers: &ProjectServers) -> Vec<(&str, &str)> {
    servers
        .mcp
        .problems
        .iter()
        .map(|p| (p.label.as_str(), p.reason.as_str()))
        .collect()
}

#[test]
fn type_given_or_absent_picks_the_transport() {
    let loaded = approved(
        r#"{"mcpServers":{
          "a":{"type":"stdio","command":"x"},
          "b":{"type":"http","url":"https://x.test/mcp"},
          "c":{"command":"y"},
          "d":{"url":"https://y.test/mcp"}}}"#,
    );
    assert_eq!(names(&loaded), ["a", "b", "c", "d"]);
    assert_eq!(reasons(&loaded), []);
    assert!(matches!(
        loaded.mcp.servers[1].transport,
        McpTransport::Http { .. }
    ));
    assert_eq!(loaded.mcp.servers[0].timeouts, McpTimeouts::default());
}

#[test]
fn sse_and_a_contradicting_or_unknown_type_are_bad_entries() {
    let loaded = approved(
        r#"{"mcpServers":{
          "sse":{"type":"sse","url":"https://x.test"},
          "both":{"type":"stdio","url":"https://x.test"},
          "other":{"type":"http","command":"x"},
          "odd":{"type":"ws","url":"https://x.test"},
          "num":{"type":5,"url":"https://x.test"},
          "ok":{"command":"x"}}}"#,
    );
    assert_eq!(names(&loaded), ["ok"]);
    assert_eq!(loaded.mcp.problems.len(), 5);
    let sse = loaded
        .mcp
        .problems
        .iter()
        .find(|p| p.label == "sse")
        .unwrap();
    assert!(sse.reason.contains("not supported"), "{sse:?}");
}

#[test]
fn keys_only_miso_toml_has_are_unknown_to_a_repo() {
    let loaded = approved(
        r#"{"mcpServers":{
          "tools":{"command":"x","tools":["a"]},
          "slow":{"command":"x","startup_timeout_ms":5},
          "rules":{"command":"x","allow":["x/*"]}}}"#,
    );
    assert_eq!(names(&loaded), Vec::<&str>::new());
    assert_eq!(
        reasons(&loaded),
        [
            ("rules", "unknown key `allow` for a stdio server"),
            (
                "slow",
                "unknown key `startup_timeout_ms` for a stdio server"
            ),
            ("tools", "unknown key `tools` for a stdio server"),
        ]
    );
}

#[test]
fn null_and_wrong_types_are_problems_not_panics() {
    let loaded = approved(
        r#"{"mcpServers":{"a":null,"b":{"command":null},"c":{"command":"x","args":[null]},
          "d":{"command":"x","env":{"K":1}},"e":5,"f":{"command":"x","args":[18446744073709551615]}}}"#,
    );
    assert_eq!(names(&loaded), Vec::<&str>::new());
    assert_eq!(loaded.mcp.problems.len(), 6);
    let file = approved(r#"{"mcpServers":[]}"#);
    assert_eq!(file.mcp.problems.len(), 1);
    let file = approved("[1]");
    assert_eq!(file.mcp.problems.len(), 1);
}

#[test]
fn invalid_json_and_an_empty_file() {
    let bad = approved("{\"mcpServers\": {\"s3cr3t\": ");
    assert_eq!(bad.mcp.servers, vec![]);
    assert_eq!(
        reasons(&bad),
        [(".mcp.json", "is not valid JSON, so it is not used")]
    );
    let empty = approved("");
    assert_eq!(empty, ProjectServers::default());
    assert_eq!(approved("{}"), ProjectServers::default());
}

#[test]
fn a_missing_file_is_silence() {
    let loaded = loaded(None, |_| Default::default(), &McpConfig::default());
    assert_eq!(loaded, ProjectServers::default());
}

#[test]
fn a_symlink_is_a_problem_and_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let real = root.join("real.json");
    std::fs::write(&real, r#"{"mcpServers":{"a":{"command":"x"}}}"#).unwrap();
    symlink(&real, root.join(".mcp.json")).unwrap();
    let trust = TrustStanding::Undecided(root_key(&root));
    let decisions = answered(
        &root,
        ServerAnswer::Approved,
        &std::fs::read(&real).unwrap(),
    );

    let loaded = load(&root, &trust, &decisions, &McpConfig::default());

    assert_eq!(names(&loaded), Vec::<&str>::new());
    assert_eq!(loaded.mcp.problems.len(), 1);
    assert_eq!(loaded.mcp.problems[0].label, ".mcp.json");
    assert_eq!(loaded.summary, None);
}

#[test]
fn a_name_miso_toml_mentions_wins_even_when_its_entry_is_bad() {
    let miso = parsed("[mcp.servers.mine]\ncommand = \"a\"\n[mcp.servers.broken]\ncommand = 5\n");
    let file = r#"{"mcpServers":{"mine":{"command":"x"},"broken":{"command":"x"},"free":{"command":"x"}}}"#;
    let loaded = loaded(
        Some(file),
        |root| answered(root, ServerAnswer::Approved, file.as_bytes()),
        &miso,
    );
    assert_eq!(names(&loaded), ["free", "mine"]);
    let clashes: Vec<_> = loaded
        .mcp
        .problems
        .iter()
        .filter(|p| p.reason.contains("miso.toml"))
        .map(|p| p.label.as_str())
        .collect();
    assert_eq!(clashes, ["broken", "mine"]);
    let mine = loaded
        .mcp
        .servers
        .iter()
        .find(|s| s.name.as_str() == "mine");
    assert!(matches!(
        mine.unwrap().transport,
        McpTransport::Stdio { .. }
    ));
}

#[test]
fn the_summary_lists_an_entry_miso_toml_shadows_and_its_approval_starts_nothing() {
    let miso = parsed("[mcp.servers.mine]\ncommand = \"a\"\n");
    let file = r#"{"mcpServers":{"mine":{"command":"x"}}}"#;

    let asked = loaded(Some(file), |_| Default::default(), &miso);
    let listed: Vec<_> = asked.summary.iter().flat_map(|s| &s.servers).collect();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name.as_str(), "mine");

    let approved = loaded(
        Some(file),
        |root| answered(root, ServerAnswer::Approved, file.as_bytes()),
        &miso,
    );
    assert_eq!(names(&approved), ["mine"], "only miso.toml's own");
    assert_eq!(approved.mcp.servers, miso.servers);
    assert_eq!(reasons(&approved).len(), 1);
}

#[test]
fn two_problems_are_reported_together_with_the_servers_that_work() {
    let loaded = approved(
        r#"{"mcpServers":{"a":{"type":"sse","url":"https://x.test"},"b":{"command":"x"},"c":{}}}"#,
    );
    assert_eq!(names(&loaded), ["b"]);
    assert_eq!(loaded.mcp.problems.len(), 2);
}

#[test]
fn only_an_approved_unchanged_file_adds_servers_and_only_ask_and_approved_report() {
    let file = r#"{"mcpServers":{"a":{"command":"x"},"bad":{}}}"#;
    let with = |answer, text: &str| {
        loaded(
            Some(file),
            |root| answered(root, answer, text.as_bytes()),
            &McpConfig::default(),
        )
    };
    let declined = with(ServerAnswer::Declined, file);
    let changed = with(ServerAnswer::Approved, "{}");
    let ask = asked(file);
    for none in [&declined, &changed, &ask] {
        assert_eq!(none.mcp.servers, vec![], "{none:?}");
    }
    assert_eq!(
        declined.mcp,
        McpConfig::default(),
        "a declined file reports nothing"
    );
    assert!(declined.summary.is_some());
    assert_eq!(ask.mcp.problems.len(), 1);
    assert!(ask.summary.is_some());
    assert_eq!(changed.mcp.problems.len(), 1, "a changed file asks again");
    let shown = changed.summary.as_ref().expect("asks about the new file");
    assert_eq!(shown.hash, FileHash::of(file.as_bytes()));
    assert_eq!(names(&with(ServerAnswer::Approved, file)), ["a"]);
}

#[test]
fn a_blocked_root_reads_nothing_into_the_config() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = r#"{"mcpServers":{"a":{"command":"x"},"bad":{}}}"#;
    std::fs::write(root.join(".mcp.json"), file).unwrap();
    let key = root_key(&root);
    for trust in [
        TrustStanding::Untrustable,
        TrustStanding::Decided(key.clone(), DirectoryTrust::Untrusted),
    ] {
        let decisions = answered(&root, ServerAnswer::Approved, file.as_bytes());
        let loaded = load(&root, &trust, &decisions, &McpConfig::default());
        assert_eq!(loaded, ProjectServers::default(), "{trust:?}");
    }
}

#[test]
fn the_summary_shows_text_as_written_and_names_but_no_values() {
    let loaded = asked(
        r#"{"mcpServers":{
          "local":{"command":"${BIN:-node}","args":["srv.js","--key=${API_KEY}"],
                   "env":{"NODE_OPTIONS":"--x","TOKEN":"s3cr3t-env-${TOK}"}},
          "web":{"url":"https://user:s3cr3t-pw@x.test/mcp?k=${URL_KEY}",
                 "headers":{"Authorization":"Bearer s3cr3t-hdr"}}}}"#,
    );
    let summary = loaded.summary.clone().expect("asks");
    assert_eq!(summary.servers.len(), 2);
    let local = &summary.servers[0];
    assert_eq!(local.name.as_str(), "local");
    assert_eq!(
        local.target,
        ServerTarget::Command {
            command: "${BIN:-node}".into(),
            args: vec!["srv.js".into(), "--key=${API_KEY}".into()],
        }
    );
    assert_eq!(local.variables, ["API_KEY", "BIN", "TOK"]);
    assert_eq!(local.entries, ["NODE_OPTIONS", "TOKEN"]);
    let web = &summary.servers[1];
    assert_eq!(
        web.target,
        ServerTarget::Url("https://user:s3cr3t-pw@x.test/mcp?k=${URL_KEY}".into())
    );
    assert_eq!(web.variables, ["URL_KEY"]);
    assert_eq!(web.entries, ["Authorization"]);
    let wire = serde_json::to_string(&summary).unwrap();
    assert!(wire.contains(&String::from(summary.hash)));
    assert!(
        !wire.contains("s3cr3t-hdr") && !wire.contains("--x"),
        "{wire}"
    );
    let debug = format!("{loaded:?}{summary:?}");
    for secret in ["s3cr3t", "node", "srv.js", "x.test"] {
        assert!(!debug.contains(secret), "{secret} in {debug}");
    }
}

#[test]
fn the_summary_carries_the_answer_saved_for_this_version_of_the_file() {
    let file = r#"{"mcpServers":{"a":{"command":"x"}}}"#;
    let with = |answer, text: &str| {
        loaded(
            Some(file),
            |root| answered(root, answer, text.as_bytes()),
            &McpConfig::default(),
        )
    };
    let answer_of = |loaded: ProjectServers| loaded.summary.expect("summarised").answer;

    assert_eq!(answer_of(asked(file)), None);
    assert_eq!(
        answer_of(with(ServerAnswer::Approved, file)),
        Some(ServerAnswer::Approved)
    );
    assert_eq!(
        answer_of(with(ServerAnswer::Declined, file)),
        Some(ServerAnswer::Declined)
    );
    assert_eq!(
        answer_of(with(ServerAnswer::Approved, "{}")),
        None,
        "an answer for another version is no answer"
    );
}

#[test]
fn an_answered_summary_still_lists_every_entry_and_keeps_secrets_out() {
    let file =
        r#"{"mcpServers":{"a":{"command":"x","env":{"K":"s3cr3t"}},"b":{"url":"https://h.test"}}}"#;
    for answer in [ServerAnswer::Approved, ServerAnswer::Declined] {
        let loaded = loaded(
            Some(file),
            |root| answered(root, answer, file.as_bytes()),
            &McpConfig::default(),
        );
        let summary = loaded.summary.clone().expect("summarised");
        let listed: Vec<_> = summary.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(listed, ["a", "b"]);
        assert!(!format!("{loaded:?}").contains("s3cr3t"));
        assert!(!serde_json::to_string(&summary).unwrap().contains("s3cr3t"));
    }
}

#[test]
fn a_summary_without_an_answer_field_still_deserializes_as_unanswered() {
    let hash = String::from(FileHash::of(b"{}"));
    let wire = format!(r#"{{"hash":"{hash}","servers":[]}}"#);
    let summary: ProjectServersSummary = serde_json::from_str(&wire).unwrap();
    assert_eq!(summary.answer, None);
}

#[test]
fn no_startable_server_means_no_summary() {
    assert_eq!(asked(r#"{"mcpServers":{"bad":{}}}"#).summary, None);
    assert_eq!(asked("{}").summary, None);
}

#[test]
fn a_repo_entry_cannot_set_enabled() {
    let loaded = approved(r#"{"mcpServers":{"off":{"command":"x","enabled":false}}}"#);
    assert_eq!(names(&loaded), Vec::<&str>::new());
    assert_eq!(
        reasons(&loaded),
        [("off", "unknown key `enabled` for a stdio server")]
    );
}

#[test]
fn disabling_a_server_with_no_entry_writes_none_and_leaves_the_name_to_the_repo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    let before = "[sandbox]\nmode = \"off\"\n";
    std::fs::write(&path, before).unwrap();
    let name = crate::agent::mcp_permissions::ServerName::try_from("docs".to_owned()).unwrap();

    let saved = crate::config::save(
        &path,
        &Setting::McpServerEnabled(name.clone(), false),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();

    assert!(saved.disabled_servers.contains(&name), "off until /restart");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    let restarted = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    assert!(restarted.saved.disabled_servers.is_empty());
    let repo = r#"{"mcpServers":{"docs":{"command":"x"}}}"#;
    let servers = loaded(
        Some(repo),
        |root| answered(root, ServerAnswer::Approved, repo.as_bytes()),
        &restarted.config.mcp,
    );
    assert_eq!(reasons(&servers), []);
    assert_eq!(names(&servers), ["docs"]);
}
