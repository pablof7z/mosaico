use super::*;

#[test]
fn discovers_both_agy_markdown_layouts_and_skips_malformed_or_deep_entries() {
    let home = tempfile::tempdir().unwrap();
    let flat = home.path().join(".gemini/config/agents/auditor.md");
    write(
        &flat,
        "---\nname: auditor\ndescription: Audits security boundaries\n---\nAudit carefully",
    );
    let nested = home.path().join(".gemini/config/agents/code-rev/agent.md");
    write(
        &nested,
        "---\nname: code-reviewer\ndescription: Reviews diffs strictly\n---\nReview diffs",
    );
    // Malformed: missing frontmatter, missing name, missing description.
    write(
        &home.path().join(".gemini/config/agents/broken.md"),
        "not frontmatter",
    );
    write(
        &home.path().join(".gemini/config/agents/no-name.md"),
        "---\ndescription: Missing name\n---\nPrompt",
    );
    write(
        &home.path().join(".gemini/config/agents/no-desc/agent.md"),
        "---\nname: no-desc\n---\nPrompt",
    );
    // Too deep: two levels under agents/ must not be scanned.
    write(
        &home.path().join(".gemini/config/agents/team/deep/agent.md"),
        "---\nname: too-deep\ndescription: Nested too deep\n---\nPrompt",
    );

    let catalog = AgentCatalog::discover(&roots(home.path()), &[]).unwrap();
    let auditor = catalog
        .resolve("auditor", None, Some(Harness::Agy))
        .unwrap();
    assert_eq!(auditor.path, flat);
    assert_eq!(auditor.use_criteria, "Audits security boundaries");
    assert_eq!(
        auditor.activation().unwrap(),
        NativeAgentActivation::NativeSelector {
            name: "auditor".into()
        }
    );

    let reviewer = catalog
        .resolve("code-reviewer", None, Some(Harness::Agy))
        .unwrap();
    assert_eq!(reviewer.path, nested);
    assert_eq!(reviewer.use_criteria, "Reviews diffs strictly");
    assert_eq!(
        reviewer.activation().unwrap(),
        NativeAgentActivation::NativeSelector {
            name: "code-reviewer".into()
        }
    );

    assert!(catalog.resolve("broken", None, Some(Harness::Agy)).is_err());
    assert!(catalog
        .resolve("no-name", None, Some(Harness::Agy))
        .is_err());
    assert!(catalog
        .resolve("no-desc", None, Some(Harness::Agy))
        .is_err());
    assert!(catalog
        .resolve("too-deep", None, Some(Harness::Agy))
        .is_err());
}

#[test]
fn workspace_agy_profile_overrides_global_and_traverses_ancestors_to_git_root() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir(repo.path().join(".git")).unwrap();
    let sub = repo.path().join("services/api");
    std::fs::create_dir_all(&sub).unwrap();

    let global_path = home.path().join(".gemini/config/agents/reviewer.md");
    write(
        &global_path,
        "---\nname: reviewer\ndescription: Global AGY reviewer\n---\nGlobal",
    );
    let root_only = repo.path().join(".agents/agents/repo-arch/agent.md");
    write(
        &root_only,
        "---\nname: repo-arch\ndescription: Repo root architect\n---\nRoot",
    );
    let root_reviewer = repo.path().join(".agents/agents/reviewer/agent.md");
    write(
        &root_reviewer,
        "---\nname: reviewer\ndescription: Repo root reviewer\n---\nRepo root",
    );
    let sub_reviewer = sub.join(".agents/agents/reviewer.md");
    write(
        &sub_reviewer,
        "---\nname: reviewer\ndescription: Subdir AGY reviewer\n---\nSubdir",
    );

    let catalog = AgentCatalog::discover(&roots(home.path()), std::slice::from_ref(&sub)).unwrap();
    // Outside workspace -> global copy remains selected.
    let global = catalog
        .resolve("reviewer", None, Some(Harness::Agy))
        .unwrap();
    assert_eq!(global.path, global_path);
    assert_eq!(global.use_criteria, "Global AGY reviewer");

    // Inside subdir -> subdir copy beats repo root and global; repo-arch is inherited from ancestor.
    let scoped = catalog
        .resolve("reviewer", Some(&sub), Some(Harness::Agy))
        .unwrap();
    assert_eq!(scoped.path, sub_reviewer);
    assert_eq!(scoped.use_criteria, "Subdir AGY reviewer");

    let inherited = catalog
        .resolve("repo-arch", Some(&sub), Some(Harness::Agy))
        .unwrap();
    assert_eq!(inherited.path, root_only);
}

#[test]
fn cross_harness_same_name_profile_requires_explicit_qualification() {
    let home = tempfile::tempdir().unwrap();
    write(
        &home.path().join(".gemini/config/agents/reviewer/agent.md"),
        "---\nname: reviewer\ndescription: AGY reviewer\n---\nAGY",
    );
    write(
        &home.path().join(".claude/agents/reviewer.md"),
        "---\nname: reviewer\ndescription: Claude reviewer\n---\nClaude",
    );

    let catalog = AgentCatalog::discover(&roots(home.path()), &[]).unwrap();
    let err = catalog.resolve("reviewer", None, None).unwrap_err();
    assert!(err.to_string().contains("multiple harnesses"));
    assert_eq!(
        catalog
            .resolve("reviewer", None, Some(Harness::Agy))
            .unwrap()
            .harness,
        Harness::Agy
    );
}
