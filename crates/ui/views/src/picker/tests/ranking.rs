use super::commands::types;
use super::*;
use miso_core::config::ToolLimits;

/// Gives the Picker these Skills, each `(name, description)`.
pub(super) fn with_skills(fixture: &mut Fixture, skills: &[(&str, &str)]) {
    let root = fixture._root.path().join("described");
    for (name, description) in skills {
        let package = root.join(".agents/skills").join(name);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\nBody"),
        )
        .unwrap();
    }
    let skills = SkillCatalog::discover(None, &root, None, &ToolLimits::default());
    fixture
        .picker
        .reload(Arc::new(skills), Default::default(), Arc::default());
}

/// The command each drawn row offers, top first.
pub(super) fn offered(fixture: &mut Fixture) -> Vec<String> {
    fixture
        .drawn()
        .lines()
        .filter_map(|row| row.split_whitespace().find(|word| word.starts_with('/')))
        .map(str::to_string)
        .collect()
}

#[test]
fn a_name_is_listed_without_the_rows_that_only_describe_it() {
    let mut fixture = fixture();
    with_skills(
        &mut fixture,
        &[
            ("oracle-grill-me", "Grill the user about a plan"),
            ("spec-brainstorm", "Design before a plan is written"),
            ("spec-implement", "Execute an approved plan"),
            ("spec-plan", "Write approved implementation plans"),
        ],
    );
    fixture.opens_after("/");

    types(&mut fixture, "plan");

    assert_eq!(offered(&mut fixture), ["/plan", "/spec-plan"]);
}

#[test]
fn descriptions_are_searched_when_no_name_matches() {
    let mut fixture = fixture();
    with_skills(
        &mut fixture,
        &[
            ("zeta", "Tidy the Changelog"),
            ("alpha", "Write a changelog entry"),
        ],
    );
    fixture.opens_after("/");

    types(&mut fixture, "CHANGELOG");

    assert_eq!(
        offered(&mut fixture),
        ["/alpha", "/zeta"],
        "in catalogue order"
    );
}

#[test]
fn names_that_match_alike_are_listed_shortest_first_then_in_catalogue_order() {
    let mut fixture = fixture();
    fixture.opens_after("/");

    types(&mut fixture, "re");

    assert_eq!(
        offered(&mut fixture)[..3],
        ["/reload", "/review", "/restart"]
    );
}

#[test]
fn the_highlight_stays_while_the_query_does_and_returns_to_the_top_when_it_changes() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    fixture.forwards(PickerKey::Next);

    fixture.edits("/clear ", 7);
    assert!(fixture.drawn().contains("> /clear"), "{}", fixture.drawn());

    types(&mut fixture, "re");
    assert!(fixture.drawn().contains("> /reload"), "{}", fixture.drawn());
}
