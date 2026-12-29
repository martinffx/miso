use super::*;
use crate::types::apply_decider;

fn rule(text: &str) -> PermissionRule {
    PermissionRule::try_from(text.to_owned()).expect("valid rule")
}

fn seg(words: &[&str]) -> Segment {
    Segment {
        words: words.iter().map(|word| (*word).to_owned()).collect(),
    }
}

fn shell_rules(texts: &[&str]) -> ShellRules {
    ShellRules::try_from(texts.iter().map(|text| rule(text)).collect::<Vec<_>>())
        .expect("within bounds")
}

#[test]
fn trailing_star_matches_zero_or_more_words() {
    let r = rule("cargo test *");
    assert!(r.matches(&seg(&["cargo", "test"])));
    assert!(r.matches(&seg(&["cargo", "test", "--lib"])));
    assert!(r.matches(&seg(&["cargo", "test", "--lib", "foo"])));
    assert!(!r.matches(&seg(&["cargo"])));
    assert!(!r.matches(&seg(&["cargo", "build"])));
    assert!(!r.matches(&seg(&["xcargo", "test"])));
}

#[test]
fn bare_rules_match_exact_invocation_only() {
    let pwd = rule("pwd");
    assert!(pwd.matches(&seg(&["pwd"])));
    assert!(!pwd.matches(&seg(&["pwd", "-L"])));
    let branch = rule("git branch");
    assert!(branch.matches(&seg(&["git", "branch"])));
    assert!(!branch.matches(&seg(&["git", "branch", "-a"])));
    assert!(!branch.matches(&seg(&["git"])));
}

#[test]
fn a_lone_star_matches_every_command() {
    let any = rule("*");
    assert!(any.matches(&seg(&["rm", "-rf", "x"])));
}

#[test]
fn cargo_test_rule_does_not_permit_cargo_publish() {
    let rules = [rule("cargo test *")];
    assert!(permits(&rules, &[seg(&["cargo", "test", "--lib"])]));
    assert!(!permits(&rules, &[seg(&["cargo", "publish"])]));
}

#[test]
fn every_segment_must_match() {
    let rules = default_rules();
    assert!(permits(&rules, &[seg(&["git", "status"])]));
    assert!(permits(
        &rules,
        &[seg(&["git", "status"]), seg(&["ls", "-la"])]
    ));
    assert!(!permits(
        &rules,
        &[seg(&["git", "status"]), seg(&["rm", "-rf", "/tmp/x"])]
    ));
}

#[test]
fn no_segments_is_never_permitted() {
    assert!(!permits(&[rule("*")], &[]));
}

#[test]
fn default_rules_are_the_minimal_flagless_set() {
    // Every Default must be safe with ANY arguments, so only programs with no switch that
    // runs another program or writes a file belong here (ADR-0005).
    assert_eq!(
        texts(&default_rules()),
        [
            "ls *",
            "pwd",
            "cat *",
            "head *",
            "tail *",
            "wc *",
            "grep *",
            "which *",
            "echo *",
            "git status *",
            "git branch",
        ]
    );
}

#[test]
fn default_rules_cover_routine_read_only_commands() {
    let defaults = default_rules();
    assert_eq!(defaults.len(), READ_DEFAULTS.len() + REPO_DEFAULTS.len());
    for command in [
        &["ls"][..],
        &["ls", "-la", "src"],
        &["pwd"],
        &["cat", "Cargo.toml"],
        &["grep", "-rn", "todo", "src"],
        &["git", "status"],
        &["git", "branch"],
    ] {
        assert!(permits(&defaults, &[seg(command)]), "{command:?}");
    }
    for command in [
        &["pwd", "-L"][..],
        &["git", "branch", "-a"],
        &["git", "push"],
        &["rm", "x"],
        &["cargo", "test"],
        // Tools with switches that run programs or write files are not Defaults.
        &["rg", "--pre", "./pre.sh", "needle", "a.txt"],
        &["rg", "foo", "src"],
        &["fd", ".", "-x", "rm"],
        &["fd", "-X", "rm", "-rf"],
        &["git", "diff", "--output=out.txt", "a", "b"],
        &["git", "log", "-5"],
        &["git", "show", "HEAD"],
        &["tree", "-o", "out.txt"],
    ] {
        assert!(!permits(&defaults, &[seg(command)]), "{command:?}");
    }
}

#[test]
fn rule_try_from_normalizes_whitespace_and_round_trips_display() {
    assert_eq!(rule("  cargo   test \t*  ").to_string(), "cargo test *");
    assert_eq!(rule("pwd").to_string(), "pwd");
    assert_eq!(rule("*").to_string(), "*");
}

#[test]
fn rule_try_from_rejects_blank_oversized_and_misplaced_star() {
    for blank in ["", "   ", "\t\n"] {
        assert_eq!(
            PermissionRule::try_from(blank.to_owned()),
            Err(PermissionRuleError::Blank),
            "{blank:?}"
        );
    }
    for misplaced in [
        "* test",
        "cargo * test",
        "cargo te*",
        "ca*go test",
        "**",
        "cargo test **",
    ] {
        assert_eq!(
            PermissionRule::try_from(misplaced.to_owned()),
            Err(PermissionRuleError::MisplacedStar),
            "{misplaced:?}"
        );
    }
    let oversized = "a".repeat(MAX_PERMISSION_RULE_BYTES + 1);
    assert_eq!(
        PermissionRule::try_from(oversized),
        Err(PermissionRuleError::TooLong {
            len: MAX_PERMISSION_RULE_BYTES + 1
        })
    );
    assert!(PermissionRule::try_from("a".repeat(MAX_PERMISSION_RULE_BYTES)).is_ok());
}

#[test]
fn rule_serde_parses_at_the_boundary() {
    let parsed: PermissionRule = serde_json::from_str("\"cargo  test *\"").expect("valid");
    assert_eq!(
        serde_json::to_string(&parsed).expect("serializes"),
        "\"cargo test *\""
    );
    assert!(serde_json::from_str::<PermissionRule>("\"\"").is_err());
    assert!(serde_json::from_str::<PermissionRule>("\"a * b\"").is_err());
}

#[test]
fn shell_rules_reject_oversized_sets_and_dedupe() {
    let deduped = shell_rules(&["ls *", "pwd", "ls  *", "pwd"]);
    assert_eq!(deduped.iter().count(), 2);
    assert_eq!(
        deduped.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["ls *", "pwd"]
    );

    let at_limit: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
        .map(|n| rule(&format!("cmd{n}")))
        .collect();
    assert_eq!(
        ShellRules::try_from(at_limit.clone()).map(|r| r.iter().count()),
        Ok(MAX_SESSION_PERMISSION_RULES)
    );
    let mut over = at_limit;
    over.push(rule("one-too-many"));
    assert_eq!(
        ShellRules::try_from(over),
        Err(RuleSetError::TooMany {
            count: MAX_SESSION_PERMISSION_RULES + 1
        })
    );
}

#[test]
fn duplicates_do_not_count_toward_the_bound() {
    let many_dupes = vec![rule("ls *"); MAX_SESSION_PERMISSION_RULES * 2];
    assert_eq!(
        ShellRules::try_from(many_dupes).map(|r| r.iter().count()),
        Ok(1)
    );
}

fn proposals(segments: &[&[&str]]) -> Vec<String> {
    let segments: Vec<Segment> = segments.iter().map(|words| seg(words)).collect();
    propose_rules(&default_rules(), &segments)
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn proposes_the_exact_segment_never_a_wildcard() {
    // A wildcard on a launcher or interpreter would approve arbitrary code.
    assert_eq!(
        proposals(&[&["cargo", "publish", "--dry-run"]]),
        ["cargo publish --dry-run"]
    );
    assert_eq!(proposals(&[&["python", "build.py"]]), ["python build.py"]);
    assert_eq!(proposals(&[&["sh", "x.sh"]]), ["sh x.sh"]);
    assert_eq!(proposals(&[&["rm", "-rf", "/tmp/x"]]), ["rm -rf /tmp/x"]);
    assert_eq!(proposals(&[&["make"]]), ["make"]);
    assert_eq!(proposals(&[&["git"]]), ["git"]);
}

#[test]
fn skips_already_matched_segments_and_dedupes() {
    assert_eq!(
        proposals(&[
            &["git", "status"],
            &["cargo", "publish"],
            &["rm", "a"],
            &["cargo", "publish"],
            &["rm", "b"],
        ]),
        ["cargo publish", "rm a", "rm b"]
    );
    assert!(proposals(&[&["git", "status"], &["ls", "-la"]]).is_empty());
    assert!(proposals(&[]).is_empty());
}

#[test]
fn unexpressible_segments_withhold_the_whole_offer() {
    // `rm -rf '*'` removes a file literally named `*`; an "exact" rule `rm -rf *` would be
    // the glob that matches every argument.
    assert!(proposals(&[&["rm", "-rf", "*"]]).is_empty());
    assert!(proposals(&[&["rm", "-f", "*.o"]]).is_empty());
    assert!(proposals(&[&["make", "a*b"]]).is_empty());
    // An exact rule for `rm -f "a b"` would split into three words and never match.
    assert!(proposals(&[&["rm", "-f", "a b"]]).is_empty());
    assert!(proposals(&[&["curl", "x"], &["rm", "-f", "a b"]]).is_empty());
    // A program word containing a space cannot be a rule word either.
    assert!(proposals(&[&["my prog", "x"]]).is_empty());
}

#[test]
fn every_proposal_permits_the_command_it_came_from() {
    let segments = [
        seg(&["cargo", "publish", "--dry-run"]),
        seg(&["rm", "-rf", "/tmp/x"]),
        seg(&["curl", "https://example.com"]),
    ];
    let proposed = propose_rules(&default_rules(), &segments);
    assert!(!permits(&default_rules(), &segments));
    assert!(permits(&proposed, &segments));
}

fn texts(rules: &[PermissionRule]) -> Vec<String> {
    rules.iter().map(ToString::to_string).collect()
}

fn permitted(permissions: &ShellPermissions, command: &str) -> bool {
    permissions.evaluate(command, DefaultRules::Apply) == Verdict::Permitted
}

fn offer(permissions: &ShellPermissions, command: &str) -> Vec<String> {
    match permissions.evaluate(command, DefaultRules::Apply) {
        Verdict::Prompt { offer } => texts(&offer),
        other => panic!("{command:?} was {other:?}"),
    }
}

/// A root Session holding exactly `rules`, with yolo as given.
fn session_with(rules: &[&str], yolo: bool) -> Session {
    let mut session = Session::default();
    let added: Vec<PermissionRule> = rules.iter().map(|text| rule(text)).collect();
    apply_decider(&mut session, |s| s.add_shell_rules(&added)).unwrap();
    apply_decider(&mut session, |s| s.set_yolo(yolo)).unwrap();
    session
}

fn for_tests(config: ShellRules, session: ShellRules) -> (ShellPermissions, SessionRuleWriter) {
    ShellPermissions::new(
        config,
        session,
        crate::workspace_scope::WorkspaceScope::for_tests(),
    )
}

#[test]
fn prompt_always_permits_nothing() {
    let permissions = ShellPermissions::prompt_always();
    assert!(!permitted(&permissions, "ls"));
    assert!(!permitted(&permissions, "git status"));
    assert_eq!(offer(&permissions, "ls"), ["ls"]);
}

#[test]
fn evaluate_permits_the_union_of_default_config_and_session() {
    let (permissions, _writer) =
        for_tests(shell_rules(&["cargo test *"]), shell_rules(&["npm run *"]));
    assert!(permitted(&permissions, "git status"));
    assert!(permitted(&permissions, "cargo test --lib"));
    assert!(permitted(&permissions, "npm run build"));
    assert!(permitted(
        &permissions,
        "git status && cargo test && npm run x"
    ));
    assert!(!permitted(&permissions, "cargo publish"));
    assert!(!permitted(&permissions, "git status && cargo publish"));
    assert!(!permitted(&permissions, "npm publish"));
}

#[test]
fn offer_skips_segments_any_source_already_permits() {
    let (permissions, _writer) = for_tests(shell_rules(&["cargo test *"]), ShellRules::default());
    assert_eq!(
        offer(&permissions, "git status && cargo test && rm x"),
        ["rm x"]
    );
}

// --- the workspace-boundary guard and the single `evaluate` entry point (ADR-0005) ---------

fn prompt(offer: &[&str]) -> Verdict {
    Verdict::Prompt {
        offer: offer.iter().map(|text| rule(text)).collect(),
    }
}

fn permissions_in(
    workspace: &std::path::Path,
    config: &[&str],
    session: &[&str],
) -> ShellPermissions {
    ShellPermissions::new(
        shell_rules(config),
        shell_rules(session),
        WorkspaceScope::new(workspace.to_path_buf()),
    )
    .0
}

#[test]
fn absolute_and_parent_paths_always_prompt() {
    let workspace = tempfile::tempdir().unwrap();
    // Even with rules that match every one of these commands.
    let permissions = permissions_in(workspace.path(), &["cd *", "sudo *"], &["tool *"]);
    for command in [
        "cat /etc/passwd",
        "cat ../x",
        "ls /",
        "ls ..",
        "cat a/../../x",
        "grep -r secret /Users/me",
        "head -n1 /etc/hosts",
        "cd ..",
        "cd /tmp",
        "tool /etc/passwd",
        "ls && cat /etc/passwd",
    ] {
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Apply),
            prompt(&[]),
            "{command:?}"
        );
    }
}

#[test]
fn relative_paths_inside_the_workspace_still_skip() {
    let workspace = tempfile::tempdir().unwrap();
    let permissions = permissions_in(workspace.path(), &["cd *"], &[]);
    for command in [
        "ls",
        "ls src",
        "cat src/main.rs",
        "cat ./src/main.rs",
        "grep -rn todo .",
        "ls a/../b",
        "git status",
        "echo hello",
        "cd sub && ls",
        "echo https://example.com/a/../b",
    ] {
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Apply),
            Verdict::Permitted,
            "{command:?}"
        );
    }
}

#[test]
fn guard_beats_a_matching_session_rule() {
    let workspace = tempfile::tempdir().unwrap();
    // A user rule that names the very command still cannot skip the prompt.
    let permissions = permissions_in(workspace.path(), &[], &["cat /etc/passwd", "rm *"]);
    assert_eq!(
        permissions.evaluate("cat /etc/passwd", DefaultRules::Apply),
        prompt(&[])
    );
    assert_eq!(
        permissions.evaluate("rm /tmp/x", DefaultRules::Apply),
        prompt(&[])
    );
    assert_eq!(
        permissions.evaluate("rm build/x", DefaultRules::Apply),
        Verdict::Permitted
    );
}

#[test]
fn guard_prompt_offers_no_rule() {
    let workspace = tempfile::tempdir().unwrap();
    let permissions = permissions_in(workspace.path(), &[], &[]);
    // Inside the workspace an unmatched command offers a rule; outside it never does,
    // because a rule could not take effect.
    assert_eq!(
        permissions.evaluate("rm build/x", DefaultRules::Apply),
        prompt(&["rm build/x"])
    );
    assert_eq!(
        permissions.evaluate("rm /tmp/x", DefaultRules::Apply),
        prompt(&[])
    );
    assert_eq!(
        permissions.evaluate("rm build/x && cat /etc/passwd", DefaultRules::Apply),
        prompt(&[])
    );
}

#[test]
fn unreadable_commands_and_program_paths_keep_their_old_behaviour() {
    let workspace = tempfile::tempdir().unwrap();
    let permissions = permissions_in(workspace.path(), &[], &[]);
    assert_eq!(
        permissions.evaluate("echo $(date)", DefaultRules::Apply),
        prompt(&[])
    );
    assert_eq!(permissions.evaluate("", DefaultRules::Apply), prompt(&[]));
    // An absolute program path is not a path argument; rules just do not match it.
    assert_eq!(
        permissions.evaluate("/usr/bin/git status", DefaultRules::Apply),
        prompt(&["/usr/bin/git status"])
    );
}

#[test]
fn prompt_always_offers_rules_but_permits_nothing() {
    let permissions = ShellPermissions::prompt_always();
    assert_eq!(
        permissions.evaluate("ls", DefaultRules::Apply),
        prompt(&["ls"])
    );
    assert_eq!(
        permissions.evaluate("git status", DefaultRules::Apply),
        prompt(&["git status"])
    );
}

#[test]
fn sync_is_visible_to_clones_and_wakes_subscribers() {
    let (permissions, writer) = for_tests(ShellRules::default(), ShellRules::default());
    let clone = permissions.clone();
    let mut changes = clone.subscribe();
    assert!(!permitted(&clone, "make build"));
    assert!(!changes.has_changed().unwrap());

    writer.sync(&session_with(&["make *"], false));
    assert!(permitted(&clone, "make build"));
    assert!(permitted(&permissions, "make build"));
    assert!(changes.has_changed().unwrap());
    changes.mark_unchanged();

    writer.sync(&session_with(&[], false));
    assert!(!permitted(&clone, "make build"));
    assert!(changes.has_changed().unwrap());
}

#[test]
fn an_identical_sync_wakes_nobody() {
    let (permissions, writer) = for_tests(ShellRules::default(), shell_rules(&["make *"]));
    let changes = permissions.subscribe();
    writer.sync(&session_with(&["make *"], false));
    assert!(!changes.has_changed().unwrap());
}

#[test]
fn a_yolo_change_wakes_subscribers_once() {
    let (permissions, writer) = for_tests(ShellRules::default(), ShellRules::default());
    let mut changes = permissions.subscribe();
    writer.sync(&session_with(&[], true));
    assert!(changes.has_changed().unwrap());
    changes.mark_unchanged();
    writer.sync(&session_with(&[], true));
    assert!(!changes.has_changed().unwrap());
}

fn yolo_permissions() -> ShellPermissions {
    let (permissions, writer) = for_tests(ShellRules::default(), ShellRules::default());
    writer.sync(&session_with(&[], true));
    permissions
}

#[test]
fn yolo_permits_readable_in_workspace_commands() {
    let permissions = yolo_permissions();
    assert_eq!(
        permissions.evaluate("ls", DefaultRules::Apply),
        Verdict::Permitted
    );
    assert_eq!(
        permissions.evaluate("make build", DefaultRules::Apply),
        Verdict::Permitted
    );
}

#[test]
fn yolo_refuses_what_it_cannot_read() {
    assert_eq!(
        yolo_permissions().evaluate("echo $(date)", DefaultRules::Apply),
        Verdict::Refused(RefusalReason::Unreadable)
    );
}

#[test]
fn yolo_refuses_what_leaves_the_workspace() {
    assert_eq!(
        yolo_permissions().evaluate("cat /etc/hosts", DefaultRules::Apply),
        Verdict::Refused(RefusalReason::OutsideWorkspace)
    );
}

/// Commands only a contained call under Yolo Mode may run: temp paths and redirects to files.
const SCRATCH_COMMANDS: &[&str] = &[
    "cargo fmt --all && make lint > /tmp/miso-lint.log 2>&1; tail -40 /tmp/miso-lint.log",
    "cat /private/tmp/miso-lint.log",
    "rm -f /tmp/miso-lint.log",
    "make lint > target/lint.log 2>&1",
    "make lint 2> err.log",
];

#[test]
fn contained_yolo_calls_may_use_the_temp_dir_and_redirect_to_files() {
    let permissions = yolo_permissions().with_active_sandbox(true);
    for command in SCRATCH_COMMANDS {
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Apply),
            Verdict::Permitted,
            "{command:?}"
        );
    }
    for command in [
        "rm -rf /tmp",
        "rm -rf /private/tmp/",
        "ls /tmp/.",
        "cat /tmp/../etc/passwd",
        "cat /tmpfoo/x",
        "cat ../tmp/x",
        "echo x > /etc/hosts",
        "echo x > /tmp",
        "echo x > ../x",
        "echo x > /dev/tcp/example.com/80",
        "cat /tmp/x /etc/passwd",
    ] {
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Apply),
            Verdict::Refused(RefusalReason::OutsideWorkspace),
            "{command:?}"
        );
    }
    for command in ["echo x > /tmp/$(date)", "rm -rf /tmp/*", "echo x >> log"] {
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Apply),
            Verdict::Refused(RefusalReason::Unreadable),
            "{command:?}"
        );
    }
    // A program there is still vetted by the rules.
    assert_eq!(
        permissions.evaluate("/tmp/x.sh", DefaultRules::Apply),
        prompt(&["/tmp/x.sh"])
    );
}

#[test]
fn a_call_outside_the_sandbox_gets_no_temp_dir_and_no_redirects() {
    let sandboxed = yolo_permissions().with_active_sandbox(true);
    let without_sandbox = yolo_permissions();
    for command in SCRATCH_COMMANDS {
        for (permissions, defaults) in [
            (&without_sandbox, DefaultRules::Apply),
            // An Unsandboxed Request.
            (&sandboxed, DefaultRules::Ignore),
        ] {
            let verdict = permissions.evaluate(command, defaults);
            assert!(matches!(verdict, Verdict::Refused(_)), "{command:?}");
        }
    }
}

#[test]
fn without_yolo_an_active_sandbox_changes_no_verdict() {
    let (permissions, _writer) = for_tests(ShellRules::default(), shell_rules(&["*"]));
    let permissions = permissions.with_active_sandbox(true);
    for command in SCRATCH_COMMANDS {
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Apply),
            prompt(&[]),
            "{command:?}"
        );
    }
}

#[test]
fn a_contained_call_may_not_redirect_into_a_read_root() {
    let read = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let root = crate::workspace_scope::ReadRoot::resolve(
        read.path().to_string_lossy().into_owned(),
        &crate::project::ClientEnv::default(),
    )
    .unwrap();
    let file = root.path().join("x").display().to_string();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        WorkspaceScope::for_tests().with_read_roots(&[root]),
    );
    let permissions = permissions.with_active_sandbox(true);
    writer.sync(&session_with(&[], true));
    assert_eq!(
        permissions.evaluate(&format!("cat {file} > /tmp/copy"), DefaultRules::Apply),
        Verdict::Permitted
    );
    assert_eq!(
        permissions.evaluate(&format!("echo x > {file}"), DefaultRules::Apply),
        Verdict::Refused(RefusalReason::OutsideWorkspace)
    );
}

#[test]
fn without_yolo_the_same_commands_prompt_as_before() {
    let (permissions, _writer) = for_tests(ShellRules::default(), ShellRules::default());
    assert_eq!(
        permissions.evaluate("ls", DefaultRules::Apply),
        Verdict::Permitted
    );
    assert_eq!(
        permissions.evaluate("echo $(date)", DefaultRules::Apply),
        prompt(&[])
    );
    assert_eq!(
        permissions.evaluate("cat /etc/hosts", DefaultRules::Apply),
        prompt(&[])
    );
    assert_eq!(
        permissions.evaluate("make build", DefaultRules::Apply),
        prompt(&["make build"])
    );
}

#[test]
fn refusal_messages_name_the_reason() {
    assert_eq!(
        RefusalReason::Unreadable.message(),
        "Yolo Mode refused this command: it could not be read. Rewrite it as plain commands, without reaching outside the workspace."
    );
    assert_eq!(
        RefusalReason::OutsideWorkspace.message(),
        "Yolo Mode refused this command: it reaches outside the workspace. Work within the workspace; if the task needs something outside it, tell the user."
    );
}

#[test]
fn sync_touches_only_session_rules() {
    let (permissions, writer) = for_tests(shell_rules(&["cargo test *"]), shell_rules(&["make *"]));
    writer.sync(&session_with(&[], false));
    assert!(permitted(&permissions, "cargo test"));
    assert!(permitted(&permissions, "git status"));
    assert!(!permitted(&permissions, "make all"));
}

#[test]
fn with_added_dedupes_and_is_bounded() {
    let added = ShellRules::default()
        .with_added(&[rule("make *"), rule("make  *"), rule("just *")])
        .expect("within bounds");
    assert_eq!(
        texts(&added.iter().cloned().collect::<Vec<_>>()),
        ["make *", "just *"]
    );
    assert_eq!(added.with_added(&[rule("make *")]).as_ref(), Ok(&added));

    let full = ShellRules::try_from(
        (0..MAX_SESSION_PERMISSION_RULES)
            .map(|n| rule(&format!("cmd{n}")))
            .collect::<Vec<_>>(),
    )
    .expect("at the limit");
    assert_eq!(
        full.with_added(&[rule("one-too-many")]),
        Err(RuleSetError::TooMany {
            count: MAX_SESSION_PERMISSION_RULES + 1
        })
    );
    // A rule that is already present still fits.
    assert_eq!(full.with_added(&[rule("cmd0")]).as_ref(), Ok(&full));
}

#[test]
fn without_removes_exactly_one_rule() {
    let rules = shell_rules(&["make *", "just *"]);
    // `make` is not `make *`.
    assert_eq!(rules.without(&rule("make")), None);
    assert_eq!(
        rules.without(&rule("make *")),
        Some(shell_rules(&["just *"]))
    );
}

#[tokio::test]
async fn subscribers_are_woken_by_a_change() {
    let (permissions, writer) = for_tests(ShellRules::default(), ShellRules::default());
    let mut changes = permissions.subscribe();
    writer.sync(&session_with(&["make *"], false));
    changes.changed().await.expect("sender alive");
    assert_eq!(changes.borrow_and_update().rules, shell_rules(&["make *"]));
}

#[test]
fn shell_rules_serde_round_trips() {
    let json = serde_json::to_string(&shell_rules(&["ls *", "pwd"])).expect("serializes");
    assert_eq!(json, "[\"ls *\",\"pwd\"]");
    assert_eq!(
        serde_json::from_str::<ShellRules>(&json).expect("round trips"),
        shell_rules(&["ls *", "pwd"])
    );
}

#[test]
fn stored_rules_that_no_longer_parse_are_dropped_not_fatal() {
    let loaded: ShellRules =
        serde_json::from_str("[\"ls *\",\"\",\"a*b\",\"ls *\",\"pwd\"]").expect("lenient");
    assert_eq!(loaded, shell_rules(&["ls *", "pwd"]));
    assert!(serde_json::from_str::<ShellRules>("[1]").is_err());
}

#[test]
fn stored_rules_past_the_bound_are_dropped_not_fatal() {
    let oversized = serde_json::to_string(
        &(0..=MAX_SESSION_PERMISSION_RULES)
            .map(|n| format!("cmd{n}"))
            .collect::<Vec<_>>(),
    )
    .expect("serializes");
    let loaded: ShellRules = serde_json::from_str(&oversized).expect("lenient");
    assert_eq!(loaded.iter().count(), MAX_SESSION_PERMISSION_RULES);
    assert!(
        loaded
            .iter()
            .all(|rule| rule.to_string() != format!("cmd{MAX_SESSION_PERMISSION_RULES}"))
    );
}

#[test]
fn only_file_reading_defaults_may_touch_a_read_only_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let other_path = std::fs::canonicalize(other.path()).unwrap();
    let read_root = crate::workspace_scope::ReadRoot::resolve(
        other_path.display().to_string(),
        &crate::project::ClientEnv::default(),
    )
    .unwrap();
    let (permissions, _writer) = ShellPermissions::new(
        shell_rules(&["rm *", "git log *"]),
        shell_rules(&["touch *"]),
        WorkspaceScope::new(workspace.path().to_path_buf()).with_read_roots(&[read_root]),
    );
    let file = format!("{}/lib.rs", other_path.display());
    for command in [
        format!("cat {file}"),
        format!("grep -rn todo {other_path:?}"),
    ] {
        assert_eq!(
            permissions.evaluate(&command, DefaultRules::Apply),
            Verdict::Permitted,
            "{command}"
        );
    }
    // Writing, running or repository commands there still ask, even with a matching rule,
    // and offer nothing: a rule could not change the answer.
    for command in [
        format!("rm {file}"),
        format!("touch {file}"),
        format!("git log {file}"),
        format!("cat {file} | rm x"),
        format!("cat {}-x/f", other_path.display()),
    ] {
        assert_eq!(
            permissions.evaluate(&command, DefaultRules::Apply),
            prompt(&[]),
            "{command}"
        );
    }
}

#[test]
fn yolo_sends_a_program_path_outside_the_workspace_through_the_rules() {
    let permissions = yolo_permissions();
    for command in ["/usr/bin/git status", "../other/deploy.sh"] {
        assert!(
            matches!(
                permissions.evaluate(command, DefaultRules::Apply),
                Verdict::Prompt { .. }
            ),
            "{command}"
        );
    }
    for command in ["./scripts/x.sh", "cargo test", "bin/tool"] {
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Apply),
            Verdict::Permitted,
            "{command}"
        );
    }

    let (permissions, writer) = for_tests(ShellRules::default(), ShellRules::default());
    writer.sync(&session_with(&["/usr/bin/git *"], true));
    assert_eq!(
        permissions.evaluate("/usr/bin/git status", DefaultRules::Apply),
        Verdict::Permitted
    );
    assert!(matches!(
        permissions.evaluate("/usr/bin/git status | ../x/run", DefaultRules::Apply),
        Verdict::Prompt { .. }
    ));
}

#[test]
fn yolo_with_a_read_only_root_allows_only_file_reading_and_prompts_for_its_programs() {
    let workspace = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let other_path = std::fs::canonicalize(other.path()).unwrap();
    let read_root = crate::workspace_scope::ReadRoot::resolve(
        other_path.display().to_string(),
        &crate::project::ClientEnv::default(),
    )
    .unwrap();
    let (permissions, writer) = ShellPermissions::new(
        shell_rules(&["rm *"]),
        shell_rules(&["touch *"]),
        WorkspaceScope::new(workspace.path().to_path_buf()).with_read_roots(&[read_root]),
    );
    writer.sync(&session_with(&[], true));
    let root = other_path.display();
    assert_eq!(
        permissions.evaluate(&format!("cat {root}/f"), DefaultRules::Apply),
        Verdict::Permitted
    );
    for command in [format!("rm {root}/f"), format!("touch {root}/f")] {
        assert_eq!(
            permissions.evaluate(&command, DefaultRules::Apply),
            Verdict::Refused(RefusalReason::OutsideWorkspace),
            "{command}"
        );
    }
    // A read root never excuses a program word: it goes through the rules and prompts.
    assert!(matches!(
        permissions.evaluate(&format!("{root}/bin/tool"), DefaultRules::Apply),
        Verdict::Prompt { .. }
    ));
}

// --- a call that asks to run unsandboxed: Default rules never clear it ----------------------

#[test]
fn a_default_rule_does_not_clear_a_call_the_defaults_are_ignored_for() {
    let permissions = permissions_in(std::path::Path::new("/repo"), &[], &[]);
    for command in ["git status", "cat Cargo.toml", "ls"] {
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Apply),
            Verdict::Permitted,
            "{command}"
        );
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Ignore),
            prompt(&[command]),
            "{command}"
        );
    }
}

#[test]
fn config_and_session_rules_still_clear_a_call_the_defaults_are_ignored_for() {
    let permissions = permissions_in(
        std::path::Path::new("/repo"),
        &["git status"],
        &["cargo fetch"],
    );
    for command in ["git status", "cargo fetch", "git status && cargo fetch"] {
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Ignore),
            Verdict::Permitted,
            "{command}"
        );
    }
    // Only the segment no Config or Session rule matches is offered.
    assert_eq!(
        permissions.evaluate("git status && ls", DefaultRules::Ignore),
        prompt(&["ls"])
    );
}

#[test]
fn ignoring_the_defaults_leaves_the_workspace_guard_and_yolo_mode_as_they_were() {
    let permissions = permissions_in(std::path::Path::new("/repo"), &["cat *", "echo *"], &[]);
    for command in ["cat /etc/passwd", "echo $(date)"] {
        assert_eq!(
            permissions.evaluate(command, DefaultRules::Ignore),
            prompt(&[]),
            "{command}"
        );
    }
    assert_eq!(
        yolo_permissions().evaluate("cat Cargo.toml", DefaultRules::Ignore),
        Verdict::Permitted
    );
}
