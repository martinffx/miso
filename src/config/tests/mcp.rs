use super::*;
use crate::agent::mcp_permissions::ServerName;
use crate::config::mcp::{
    McpServer, McpTimeouts, McpTransport, ResolvedTransport, parse as parse_mcp,
};
use crate::project::ClientEnv;
use std::time::Duration;

fn parsed(text: &str) -> McpConfig {
    let table: toml::Table = text.parse().unwrap();
    parse_mcp(table.get("mcp"))
}

fn only_server(text: &str) -> McpServer {
    let mcp = parsed(text);
    assert_eq!(mcp.problems, vec![], "{text}");
    let [server] = <[McpServer; 1]>::try_from(mcp.servers).expect("one server");
    server
}

fn only_problem(text: &str) -> McpProblem {
    let mcp = parsed(text);
    assert_eq!(mcp.servers, vec![], "{text}");
    let [problem] = <[McpProblem; 1]>::try_from(mcp.problems).expect("one problem");
    problem
}

fn entry(body: &str) -> String {
    format!("[mcp.servers.demo]\n{body}\n")
}

fn env(vars: &[(&str, &str)]) -> ClientEnv {
    ClientEnv::from_vars(vars.iter().copied())
}

fn name(text: &str) -> ServerName {
    ServerName::try_from(text.to_owned()).unwrap()
}

#[test]
fn a_stdio_entry_parses_with_default_timeouts() {
    let server = only_server(&entry(
        "command = \"github-mcp-server\"\nargs = [\"stdio\"]\nenv = { GITHUB_TOKEN = \"${GITHUB_TOKEN}\" }\ntools = [\"get_issue\", \"search_code\"]",
    ));
    assert_eq!(server.name, name("demo"));
    assert!(matches!(server.transport, McpTransport::Stdio { .. }));
    assert_eq!(
        server.tools,
        Some(vec!["get_issue".to_owned(), "search_code".to_owned()])
    );
    assert_eq!(
        server.timeouts,
        McpTimeouts {
            startup: Duration::from_millis(10_000),
            tool: Duration::from_millis(300_000),
        }
    );
}

#[test]
fn an_http_entry_parses_with_its_own_timeouts_and_every_tool() {
    let server = only_server(&entry(
        "url = \"https://mcp.example.com/mcp\"\nheaders = { KEY = \"${KEY}\" }\nstartup_timeout_ms = 2500\ntool_timeout_ms = 60000",
    ));
    assert!(matches!(server.transport, McpTransport::Http { .. }));
    assert_eq!(server.tools, None);
    assert_eq!(server.timeouts.startup, Duration::from_millis(2500));
    assert_eq!(server.timeouts.tool, Duration::from_millis(60_000));
}

#[test]
fn a_missing_mcp_table_has_no_servers_and_no_problems() {
    assert_eq!(parsed("theme = \"x\""), McpConfig::default());
    assert_eq!(parsed("[mcp.servers]"), McpConfig::default());
}

#[test]
fn one_bad_entry_does_not_affect_the_others() {
    let mcp = parsed(
        "[mcp.servers.good]\ncommand = \"a\"\n[mcp.servers.bad]\ncommand = 5\n[mcp.servers.fine]\nurl = \"http://localhost:1/mcp\"\n",
    );
    let names: Vec<_> = mcp.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["fine", "good"]);
    assert_eq!(mcp.problems.len(), 1);
    assert_eq!(mcp.problems[0].label, "bad");
    assert_eq!(mcp.problems[0].reason, "`command` must be a string");
}

#[test]
fn command_and_url_together_or_neither_is_a_problem() {
    let both = only_problem(&entry("command = \"a\"\nurl = \"https://x.test\""));
    assert_eq!(both.label, "demo");
    assert_eq!(both.reason, "set `command` or `url`, not both");
    let neither = only_problem(&entry("args = []"));
    assert_eq!(neither.reason, "needs `command` (stdio) or `url` (HTTP)");
}

#[test]
fn an_invalid_server_name_is_a_bounded_label() {
    let long = "x".repeat(200);
    let problem = only_problem(&format!("[mcp.servers.\"{long}\"]\ncommand = \"a\"\n"));
    assert_eq!(problem.label.chars().count(), 65);
    assert!(problem.label.ends_with('…'));
    let problem = only_problem("[mcp.servers.\"a b\"]\ncommand = \"a\"\n");
    assert_eq!(problem.label, "a b");
    assert!(problem.reason.contains("letters, digits"), "{problem:?}");
    let problem = only_problem("[mcp.servers.\"a__b\"]\ncommand = \"a\"\n");
    assert!(problem.reason.contains("__"), "{problem:?}");
}

#[test]
fn an_unknown_key_names_the_key_and_the_server_kind() {
    let problem = only_problem(&entry("command = \"a\"\nbogus = 1"));
    assert_eq!(problem.reason, "unknown key `bogus` for a stdio server");
    let problem = only_problem(&entry("url = \"https://x.test\"\nargs = []"));
    assert_eq!(problem.reason, "unknown key `args` for a HTTP server");
}

#[test]
fn a_wrongly_typed_key_names_the_key_and_type() {
    for (body, reason) in [
        (
            "command = \"a\"\nargs = \"x\"",
            "`args` must be an array of strings",
        ),
        (
            "command = \"a\"\nargs = [1]",
            "`args` must be an array of strings",
        ),
        (
            "command = \"a\"\nenv = [\"A\"]",
            "`env` must be a table of strings",
        ),
        (
            "command = \"a\"\nenv = { A = 1 }",
            "`env` must be a table of strings",
        ),
        (
            "url = \"https://x.test\"\nheaders = 5",
            "`headers` must be a table of strings",
        ),
        ("url = 5", "`url` must be a string"),
        (
            "command = \"a\"\ntools = \"x\"",
            "`tools` must be an array of strings",
        ),
    ] {
        assert_eq!(only_problem(&entry(body)).reason, reason, "{body}");
    }
    let problem = only_problem("[mcp.servers]\ndemo = 5\n");
    assert_eq!(problem.reason, "the entry must be a table");
}

#[test]
fn timeouts_must_be_positive_integers() {
    for bad in ["0", "-5", "1.5", "\"10\"", "true"] {
        for key in ["startup_timeout_ms", "tool_timeout_ms"] {
            let problem = only_problem(&entry(&format!("command = \"a\"\n{key} = {bad}")));
            assert!(
                problem.reason.starts_with(&format!("`{key}` must be")),
                "{key} = {bad}: {problem:?}"
            );
        }
    }
}

#[test]
fn a_wrongly_typed_mcp_table_is_one_problem_and_the_load_still_works() {
    for (text, label) in [
        ("mcp = 5", "mcp"),
        ("mcp = \"secret\"", "mcp"),
        ("[mcp]\nservers = [\"secret\"]", "mcp.servers"),
        ("[mcp]\nservers = 1", "mcp.servers"),
    ] {
        let config = load_with_env(text, &[]).expect("a mistyped mcp table does not fail the load");
        assert_eq!(config.mcp.servers, vec![]);
        assert_eq!(config.mcp.problems.len(), 1, "{text}");
        assert_eq!(config.mcp.problems[0].label, label);
        assert!(!config.mcp.problems[0].reason.contains("secret"), "{text}");
    }
    let problem = only_problem("[mcp.server.demo]\ncommand = \"a\"\n");
    assert_eq!(problem.label, "mcp");
    assert_eq!(problem.reason, "unknown key `server` in `mcp`");
}

#[test]
fn a_config_load_carries_the_servers_and_problems() {
    let config = load_with_env(
        "model = \"openai/gpt-5.5\"\n[mcp.servers.ok]\ncommand = \"a\"\n[mcp.servers.bad]\ncommand = 1\n",
        &[("MISO_MODEL", "openai/gpt-5.5")],
    )
    .unwrap();
    assert_eq!(config.mcp.servers.len(), 1);
    assert_eq!(config.mcp.problems.len(), 1);
}

#[test]
fn a_mistyped_headers_value_with_a_secret_is_echoed_nowhere() {
    let secret = "sk-live-0123456789";
    let text = format!(
        "[mcp.servers.docs]\nurl = \"https://x.test/mcp\"\nheaders = \"{secret}\"\n[mcp.servers.other]\ncommand = \"run\"\nenv = {{ A = 5 }}\nargs = [\"--key={secret}\", 1]\n[mcp.servers.third]\nurl = \"ftp://x.test/?key={secret}\"\nheaders = {{ Authorization = \"Bearer {secret}\" }}\n"
    );
    let mcp = parsed(&text);
    assert_eq!(mcp.problems.len(), 2);
    assert!(!format!("{mcp:?}").contains(secret), "{mcp:?}");
    let config = load_with_env(&text, &[]).unwrap();
    assert!(!format!("{config:?}").contains(secret), "{config:?}");
    let third = &config.mcp.servers[0];
    assert_eq!(third.name.as_str(), "third");
    let resolved = third.resolve(&ClientEnv::default()).unwrap_err();
    assert!(!format!("{resolved:?}").contains(secret), "{resolved:?}");
}

#[test]
fn debug_of_both_forms_hides_values() {
    let server = only_server(&entry(
        "command = \"/opt/hidden-bin\"\nargs = [\"--token=hidden-arg\"]\nenv = { HIDDEN_NAME = \"hidden-value\" }",
    ));
    let resolved = server.resolve(&ClientEnv::default()).unwrap();
    for debug in [format!("{server:?}"), format!("{resolved:?}")] {
        for hidden in ["hidden-bin", "hidden-arg", "HIDDEN_NAME", "hidden-value"] {
            assert!(!debug.contains(hidden), "{debug}");
        }
    }
    let http = only_server(&entry(
        "url = \"https://host.test/?key=hidden-url\"\nheaders = { X-Key = \"hidden-header\" }",
    ));
    let resolved = http.resolve(&ClientEnv::default()).unwrap();
    for debug in [format!("{http:?}"), format!("{resolved:?}")] {
        for hidden in ["host.test", "hidden-url", "X-Key", "hidden-header"] {
            assert!(!debug.contains(hidden), "{debug}");
        }
    }
}

#[test]
fn variables_expand_with_defaults_in_every_field() {
    let server = only_server(&entry(
        "command = \"${BIN}\"\nargs = [\"--a=${A}\", \"${MISSING:-fallback}\", \"${EMPTY:-from-default}\", \"${EMPTY}\", \"$PLAIN\"]\nenv = { \"${KEY_NAME}\" = \"x-${A}-y\" }",
    ));
    let resolved = server
        .resolve(&env(&[
            ("BIN", "tool"),
            ("A", "1"),
            ("EMPTY", ""),
            ("KEY_NAME", "TOKEN"),
        ]))
        .unwrap();
    assert_eq!(
        resolved.transport,
        ResolvedTransport::Stdio {
            command: "tool".to_owned(),
            args: ["--a=1", "fallback", "from-default", "", "$PLAIN"]
                .map(str::to_owned)
                .to_vec(),
            env: vec![("TOKEN".to_owned(), "x-1-y".to_owned())],
        }
    );
    assert_eq!(resolved.name, name("demo"));
    assert_eq!(resolved.timeouts, server.timeouts);
}

#[test]
fn an_http_server_resolves_its_url_and_headers() {
    let server = only_server(&entry(
        "url = \"https://${HOST:-mcp.example.com}/mcp\"\nheaders = { X-Api-Key = \"${KEY}\" }\ntools = [\"a\"]",
    ));
    let resolved = server.resolve(&env(&[("KEY", "k-1")])).unwrap();
    assert_eq!(resolved.tools, Some(vec!["a".to_owned()]));
    let ResolvedTransport::Http { url, headers } = resolved.transport else {
        panic!("http");
    };
    assert_eq!(url.as_str(), "https://mcp.example.com/mcp");
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].0.as_str(), "x-api-key");
    assert_eq!(headers[0].1.to_str().unwrap(), "k-1");
    assert!(headers[0].1.is_sensitive());
}

#[test]
fn a_missing_variable_names_it_and_the_field() {
    let server = only_server(&entry(
        "command = \"a\"\nenv = { TOKEN = \"${GITHUB_TOKEN}\" }",
    ));
    let problem = server.resolve(&ClientEnv::default()).unwrap_err();
    assert_eq!(problem.label, "demo");
    assert_eq!(
        problem.reason,
        "variable `GITHUB_TOKEN` is not set (used in `env`)"
    );
}

#[test]
fn a_variable_that_is_not_text_is_a_problem() {
    use std::os::unix::ffi::OsStringExt;
    let server = only_server(&entry("command = \"${BIN}\""));
    let env = ClientEnv::from_vars([(
        std::ffi::OsString::from("BIN"),
        std::ffi::OsString::from_vec(vec![0xff, 0xfe]),
    )]);
    let problem = server.resolve(&env).unwrap_err();
    assert_eq!(
        problem.reason,
        "variable `BIN` is not valid text (used in `command`)"
    );
}

#[test]
fn a_malformed_variable_reference_is_a_problem_at_parse_time() {
    for (body, reason) in [
        (
            "command = \"${A\"",
            "`command` has a `${` with no closing `}`",
        ),
        (
            "command = \"a\"\nargs = [\"${}\"]",
            "`args` has a `${...}` whose name is not letters, digits and `_`",
        ),
        (
            "command = \"a\"\nenv = { K = \"${1X:-d}\" }",
            "`env` has a `${...}` whose name is not letters, digits and `_`",
        ),
        (
            "command = \"a\"\nargs = [\"${A:-${B}}\"]",
            "`args` has a `${` inside a default, which is not supported",
        ),
    ] {
        assert_eq!(only_problem(&entry(body)).reason, reason, "{body}");
    }
}

#[test]
fn values_are_checked_after_expansion_without_quoting_them() {
    let secret = "s3cr3t\nvalue";
    let cases = [
        (
            "url = \"${U}\"",
            "not a url",
            "`url` must be an http or https URL after expanding variables",
        ),
        (
            "url = \"${U}\"",
            "ftp://host/",
            "`url` must be an http or https URL after expanding variables",
        ),
        (
            "url = \"${U}\"",
            "file:///etc/passwd",
            "`url` must be an http or https URL after expanding variables",
        ),
        (
            "url = \"https://x.test\"\nheaders = { K = \"${U}\" }",
            secret,
            "a `headers` value is not a valid header value",
        ),
        (
            "url = \"https://x.test\"\nheaders = { \"${U}\" = \"v\" }",
            "bad name",
            "a `headers` name is not a valid header name",
        ),
        (
            "command = \"a\"\nenv = { \"${U}\" = \"v\" }",
            "A=B",
            "an `env` entry is not valid after expanding variables",
        ),
        (
            "command = \"a\"\nenv = { K = \"${U}\" }",
            "nul\0byte",
            "an `env` entry is not valid after expanding variables",
        ),
        (
            "command = \"${U}\"",
            "",
            "`command` is empty or not valid after expanding variables",
        ),
    ];
    for (body, value, reason) in cases {
        let server = only_server(&entry(body));
        let problem = server.resolve(&env(&[("U", value)])).unwrap_err();
        assert_eq!(problem.reason, reason, "{body}");
        assert!(
            value.is_empty() || !format!("{problem:?}").contains(value),
            "{problem:?}"
        );
    }
}

#[test]
fn definitions_never_enter_saved_defaults_or_a_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    let original = "theme = \"x\"\n\n[mcp.servers.docs]\nurl = \"https://x.test\"\nheaders = { K = \"${SECRET_KEY}\" }\n";
    std::fs::write(&path, original).unwrap();

    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    assert_eq!(loaded.config.mcp.servers.len(), 1);
    assert!(!format!("{:?}", loaded.saved).contains("docs"));

    edit::save(
        &path,
        &Setting::Theme("dracula".into()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("[mcp.servers.docs]"), "{text}");
    assert!(
        text.contains("headers = { K = \"${SECRET_KEY}\" }"),
        "{text}"
    );
    assert_eq!(
        Config::load_with_state_from(&path, &ModelNames::default())
            .unwrap()
            .config
            .mcp,
        loaded.config.mcp
    );
}

mod project_file {
    use super::*;
    use crate::config::mcp_json::{ServerTarget, load};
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
        let miso =
            parsed("[mcp.servers.mine]\ncommand = \"a\"\n[mcp.servers.broken]\ncommand = 5\n");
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
        assert_eq!(declined, ProjectServers::default());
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
    fn no_startable_server_means_no_summary() {
        assert_eq!(asked(r#"{"mcpServers":{"bad":{}}}"#).summary, None);
        assert_eq!(asked("{}").summary, None);
    }
}
