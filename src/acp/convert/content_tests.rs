//! Prompt blocks to the text miso submits, and the Skills offered as commands.

use super::*;
use crate::acp::thread::Workspace;
use crate::agent::file_reference::{
    ParsedFileReference, parse_file_references, parse_file_references_with_catalog,
};
use crate::command::registry::commands;
use agent_client_protocol::ErrorCode;
use agent_client_protocol::v1::schema::{
    AudioContent, EmbeddedResource, EmbeddedResourceResource, ImageContent, ResourceLink,
    TextContent, TextResourceContents,
};
use std::fs;
use url::Url;

fn text(text: &str) -> ContentBlock {
    ContentBlock::Text(TextContent::new(text))
}

fn uri(uri: &str) -> ContentBlock {
    ContentBlock::ResourceLink(ResourceLink::new("link", uri))
}

fn file(path: &Path) -> ContentBlock {
    uri(Url::from_file_path(path).unwrap().as_str())
}

/// A workspace root with `src/a.rs` and `my file.rs` in it, as the Daemon names roots: canonical.
fn workspace() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/a.rs"), "a").unwrap();
    fs::write(root.join("my file.rs"), "b").unwrap();
    (dir, root)
}

/// What the blocks are sent as, with files resolved against the real `root`.
fn sent(blocks: &[ContentBlock], root: &Path) -> String {
    let workspace = Workspace {
        root: root.to_path_buf(),
        agents: AgentCatalog::default(),
    };
    prompt_text(blocks, &|path| workspace.file(path), &workspace.agents).unwrap()
}

fn refused(blocks: &[ContentBlock]) -> Error {
    prompt_text(blocks, &|_| None, &AgentCatalog::default()).unwrap_err()
}

// ---- text and links

#[test]
fn text_is_joined_as_the_user_wrote_it() {
    let (_dir, root) = workspace();
    let blocks = [text("fix\n"), text("the build "), text("now")];
    assert_eq!(sent(&blocks, &root), "fix\nthe build now");
}

#[test]
fn a_link_to_a_file_inside_the_root_is_a_file_reference() {
    let (_dir, root) = workspace();
    let blocks = [text("look at "), file(&root.join("src/a.rs")), text(" now")];
    assert_eq!(sent(&blocks, &root), "look at @src/a.rs now");
}

#[test]
fn a_percent_encoded_path_is_decoded_and_quoted_when_it_needs_it() {
    let (_dir, root) = workspace();
    let blocks = [uri(&format!("file://{}/my%20file.rs", root.display()))];
    assert_eq!(sent(&blocks, &root), "@\"my file.rs\"");
}

#[test]
fn a_link_outside_the_root_is_its_uri() {
    let (_dir, root) = workspace();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("x.rs"), "x").unwrap();
    let there = Url::from_file_path(outside.path().canonicalize().unwrap().join("x.rs")).unwrap();
    assert_eq!(
        sent(&[text("see "), uri(there.as_str())], &root),
        format!("see {there}")
    );
    for other in [
        "https://example.com/a?b=c",
        "zed:///agent/thing",
        "no scheme",
    ] {
        assert_eq!(sent(&[uri(other)], &root), other);
    }
}

#[test]
fn a_link_that_climbs_out_of_the_root_is_its_uri() {
    let holder = tempfile::tempdir().unwrap();
    let holder = holder.path().canonicalize().unwrap();
    fs::create_dir_all(holder.join("root/src")).unwrap();
    fs::write(holder.join("secret.rs"), "x").unwrap();
    let climbing = format!("file://{}/root/../secret.rs", holder.display());
    assert_eq!(sent(&[uri(&climbing)], &holder.join("root")), climbing);
}

#[test]
fn a_symlink_out_of_the_root_is_its_uri_and_one_within_it_is_its_target() {
    let (_dir, root) = workspace();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("x.rs"), "x").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("escape")).unwrap();
    std::os::unix::fs::symlink(root.join("src"), root.join("alias")).unwrap();

    let escaped = Url::from_file_path(root.join("escape/x.rs")).unwrap();
    assert_eq!(sent(&[uri(escaped.as_str())], &root), escaped.as_str());
    let aliased = file(&root.join("alias/a.rs"));
    assert_eq!(sent(&[aliased], &root), "@src/a.rs");
}

#[test]
fn a_file_that_does_not_exist_or_is_a_directory_is_its_uri() {
    let (_dir, root) = workspace();
    for path in [root.join("missing.rs"), root.join("src"), root.clone()] {
        let link = Url::from_file_path(&path).unwrap();
        assert_eq!(sent(&[uri(link.as_str())], &root), link.as_str());
    }
}

#[test]
fn a_line_range_stays_with_its_reference_and_a_query_makes_it_a_uri() {
    let (_dir, root) = workspace();
    let base = Url::from_file_path(root.join("src/a.rs")).unwrap();
    assert_eq!(
        sent(&[uri(&format!("{base}#L3:9")), text(" is odd")], &root),
        "@src/a.rs (#L3:9) is odd"
    );
    let query = format!("{base}?x=1");
    assert_eq!(sent(&[uri(&query)], &root), query);
}

#[test]
fn a_reference_is_set_apart_from_the_words_around_it() {
    let (_dir, root) = workspace();
    let a = || file(&root.join("src/a.rs"));
    for (blocks, expected) in [
        (vec![text("see"), a()], "see @src/a.rs"),
        (vec![a(), text("is odd")], "@src/a.rs is odd"),
        (vec![a(), text(".")], "@src/a.rs ."),
        (vec![a(), text(", ok")], "@src/a.rs, ok"),
        (vec![text("("), a(), text(")")], "(@src/a.rs)"),
        (vec![a(), a()], "@src/a.rs @src/a.rs"),
        (
            vec![text("see "), uri("https://x.y"), text("z")],
            "see https://x.yz",
        ),
    ] {
        assert_eq!(sent(&blocks, &root), expected, "{blocks:?}");
    }
}

#[test]
fn an_empty_text_block_does_not_close_a_reference() {
    let (_dir, root) = workspace();
    let a = || file(&root.join("src/a.rs"));
    assert_eq!(
        sent(&[a(), text(""), text("is odd")], &root),
        "@src/a.rs is odd"
    );
}

#[test]
fn a_plain_link_after_a_reference_is_set_apart_and_keeps_its_at_sign_defused() {
    let (_dir, root) = workspace();
    let a = file(&root.join("src/a.rs"));
    assert_eq!(
        sent(&[a.clone(), uri("https://example.com/x")], &root),
        "@src/a.rs https://example.com/x"
    );
    assert_eq!(
        sent(&[a, uri("@secret.txt")], &root),
        "@src/a.rs %40secret.txt"
    );
}

#[test]
fn what_is_written_reads_back_as_the_file_through_the_agents_parser() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let names = [
        "plain.rs", "a b.rs", "a,b.rs", "a;b.rs", "a:b.rs", "a!b.rs", "a?b.rs", "a(b).rs",
        "a[b].rs", "a{b}.rs", "a@b.rs", "é ü.rs", "-dash.rs", "100%.rs", "a#b.rs", "it's.rs",
        ".hidden",
    ];
    for name in names {
        fs::write(root.join(name), "x").unwrap();
        let written = sent(
            &[text("see "), file(&root.join(name)), text(" please")],
            &root,
        );
        let read: Vec<_> = parse_file_references(&written)
            .into_iter()
            .map(|parsed| match parsed {
                ParsedFileReference::Reference(reference) => reference.path,
                ParsedFileReference::Failure(failure) => panic!("{name:?}: {failure:?}"),
            })
            .collect();
        assert_eq!(read, [name], "{name:?} was written as {written:?}");
        assert!(written.ends_with(" please"), "{written:?}");
    }
}

#[test]
fn a_path_that_cannot_be_written_as_a_reference_is_its_uri() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["say \"hi\".rs", "new\nline.rs", "tab\there.rs"] {
        fs::write(root.join(name), "x").unwrap();
        let link = Url::from_file_path(root.join(name)).unwrap();
        assert_eq!(
            sent(&[uri(link.as_str())], &root),
            link.as_str(),
            "{name:?}"
        );
    }
}

// ---- unsupported blocks

#[test]
fn images_audio_and_embedded_resources_are_refused_by_kind() {
    let embedded = EmbeddedResource::new(EmbeddedResourceResource::TextResourceContents(
        TextResourceContents::new("body", "file:///x"),
    ));
    for (block, kind) in [
        (
            ContentBlock::Image(ImageContent::new("AA", "image/png")),
            "image",
        ),
        (
            ContentBlock::Audio(AudioContent::new("AA", "audio/wav")),
            "audio",
        ),
        (ContentBlock::Resource(embedded), "embedded resource"),
    ] {
        let error = refused(&[text("a "), block]);
        assert_eq!(error.code, ErrorCode::INVALID_PARAMS);
        assert!(error.message.contains(kind), "{}", error.message);
    }
}

// ---- built-ins

#[test]
fn every_builtin_and_alias_is_refused_with_or_without_arguments() {
    for command in commands() {
        for name in std::iter::once(&command.name).chain(command.aliases) {
            for typed in [format!("/{name}"), format!("/{name} extra words")] {
                let error = refused(&[text(&typed)]);
                assert_eq!(error.code, ErrorCode::INVALID_PARAMS, "{typed}");
                assert!(
                    error.message.contains(&format!("/{name}")),
                    "{}",
                    error.message
                );
            }
        }
    }
}

#[test]
fn a_bare_slash_and_a_command_split_over_blocks_are_refused() {
    assert_eq!(refused(&[text("/")]).code, ErrorCode::INVALID_PARAMS);
    assert_eq!(
        refused(&[text("/cl"), text("ear")]).code,
        ErrorCode::INVALID_PARAMS
    );
}

#[test]
fn clear_says_to_start_a_new_thread_and_the_others_to_use_the_tui() {
    assert!(refused(&[text("/clear")]).message.contains("new thread"));
    assert!(refused(&[text("/model")]).message.contains("miso TUI"));
}

#[test]
fn only_what_the_user_typed_first_counts_as_a_command() {
    let (_dir, root) = workspace();
    for typed in [
        " /clear",
        "so /clear",
        "!ls /clear",
        "!ls",
        "/review src",
        "/skill:help",
        "/unknown",
        "a/b",
    ] {
        assert_eq!(sent(&[text(typed)], &root), typed);
    }
}

#[test]
fn what_the_agent_would_parse_as_a_built_in_is_refused_whichever_blocks_made_it() {
    for blocks in [
        vec![uri("/clear")],
        vec![uri("/model")],
        vec![text(""), uri("/clear")],
        vec![text("/cl"), uri("ear")],
    ] {
        assert_eq!(refused(&blocks).code, ErrorCode::INVALID_PARAMS);
    }
}

// ---- Skills as commands

fn catalog(skills: &[(&str, &str)]) -> (tempfile::TempDir, SkillCatalog) {
    let root = tempfile::tempdir().unwrap();
    for (name, extra) in skills {
        let path = root.path().join(".agents/skills").join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Does {name}\n{extra}---\nBody"),
        )
        .unwrap();
    }
    let skills = SkillCatalog::discover(
        None,
        root.path(),
        None,
        &crate::config::ToolLimits::default(),
    );
    (root, skills)
}

#[test]
fn only_user_invocable_skills_are_offered_with_their_description_and_hint() {
    let (_root, skills) = catalog(&[
        ("review", "argument-hint: files\n"),
        ("deploy", ""),
        ("hidden", "user-invocable: false\n"),
        ("help", ""),
    ]);
    let update = skill_commands(&skills).unwrap();
    let offered: Vec<_> = update
        .available_commands
        .iter()
        .map(|command| {
            let hint = command.input.as_ref().map(|input| match input {
                AvailableCommandInput::Unstructured(input) => input.hint.as_str(),
                _ => unreachable!(),
            });
            (command.name.as_str(), command.description.as_str(), hint)
        })
        .collect();
    assert_eq!(
        offered,
        [
            ("deploy", "Does deploy", None),
            ("review", "Does review", Some("files"))
        ]
    );
}

#[test]
fn nothing_is_sent_when_no_skill_is_offered() {
    let (_root, skills) = catalog(&[("hidden", "user-invocable: false\n"), ("exit", "")]);
    assert_eq!(skill_commands(&skills), None);
    assert_eq!(skill_commands(&SkillCatalog::default()), None);
}

#[test]
fn a_file_named_like_an_agent_is_written_so_the_agent_reads_it_as_the_file() {
    let (_dir, root) = workspace();
    fs::write(root.join("general"), "x").unwrap();
    let written = sent(&[file(&root.join("general"))], &root);
    assert_eq!(written, "@./general");
    let agents = AgentCatalog::default();
    // The same name written bare is taken for the agent, so only this form reads the file.
    assert!(parse_file_references_with_catalog("@general", Some(&agents)).is_empty());
    let read = parse_file_references_with_catalog(&written, Some(&agents));
    assert!(
        matches!(read.as_slice(), [ParsedFileReference::Reference(r)] if r.normalized_path == "general"),
        "{read:?}"
    );
    // Another file keeps the plain form.
    assert_eq!(sent(&[file(&root.join("src/a.rs"))], &root), "@src/a.rs");
}

// ---- Only links we turned into references are read as references

/// The File References the Agent finds in `text`.
fn references(text: &str) -> usize {
    parse_file_references(text).len()
}

#[test]
fn an_at_sign_in_a_link_never_starts_a_file_reference() {
    let (_dir, root) = workspace();
    for uri_text in [
        "https://h/x (@secret.txt)",
        "https://h/x [@secret.txt]",
        "https://h/x\n@secret.txt",
        "@secret.txt",
    ] {
        let sent = sent(&[text("see "), uri(uri_text)], &root);
        assert_eq!(references(&sent), 0, "{sent}");
    }
    // A file link whose fragment has that shape is one reference, the one we made.
    let base = Url::from_file_path(root.join("src/a.rs")).unwrap();
    let sent = sent(&[uri(&format!("{base}#(@secret.txt)"))], &root);
    assert_eq!(sent, "@src/a.rs (#(%40secret.txt))");
    assert_eq!(references(&sent), 1);
}

#[test]
fn an_ordinary_at_sign_in_a_link_is_left_as_it_is() {
    let (_dir, root) = workspace();
    assert_eq!(
        sent(&[uri("https://user@host/x"), uri("mailto:a@b.c")], &root),
        "https://user@host/xmailto:a@b.c"
    );
}

#[test]
fn what_the_user_typed_is_never_changed() {
    let (_dir, root) = workspace();
    assert_eq!(
        sent(&[text("read @src/a.rs (@x)")], &root),
        "read @src/a.rs (@x)"
    );
}
