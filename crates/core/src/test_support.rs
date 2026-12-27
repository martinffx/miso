//! Fixtures shared by the crates' tests.

use crate::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome, Session,
};

/// A delegated child of `root` running `definition`, settled with `outcome` if given.
pub fn child_with_outcome(
    root: &Session,
    definition: &str,
    outcome: Option<RunOutcome>,
) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            definition.into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "assignment".into(),
            },
            format!("{definition} label"),
        )
        .with_outcome(outcome),
    )
}

/// A Skill catalog discovered from `SKILL.md` packages written under `root`: each is `(name,
/// extra front matter lines)`, the extra ending in a line break when present.
pub fn skill_catalog(
    root: &std::path::Path,
    packages: &[(&str, &str)],
) -> crate::skills::SkillCatalog {
    for (name, extra) in packages {
        let package = root.join(".agents/skills").join(name);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Review code\n{extra}---\nBody"),
        )
        .unwrap();
    }
    crate::skills::SkillCatalog::discover(None, root, None, &crate::config::ToolLimits::default())
}
