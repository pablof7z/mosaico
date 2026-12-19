use super::{
    absolute::describe_missing_channel, absolute::resolve_absolute_channel_ref,
    absolute::root_channel, absolute::root_channel_by_slug, channel_reference_for, resolve_locally,
    ChannelResolution,
};
use crate::fabric::nip29::view::{Nip29View, Nip29ViewStore, TestGroup, TestGroupDelivery};
use std::sync::Arc;

#[path = "tests/selectors.rs"]
mod selectors;

fn view_with_channels(groups: &[(&str, &str, &str)]) -> Arc<Nip29View> {
    let view = Nip29ViewStore::default();
    view.install_test_group_delivery(TestGroupDelivery::new(
        groups
            .iter()
            .map(|(id, name, parent)| TestGroup::new(id).metadata(name, "", parent, 1)),
    ));
    view.current()
}

/// A bare `launch` (no --channel) scopes to the channel root by resolving
/// `name == parent == slug`. On a COLD cache (post-reset, root kind:39000 not yet
/// materialized) this must resolve to the root slug itself and mint NOTHING —
/// the name-vs-id double-create regression (a spurious opaque child under root).
#[test]
fn root_slug_resolves_to_itself_on_cold_cache_without_minting() {
    let view = Nip29View::default();
    // Empty cache: the channel root's kind:39000 has not materialized.
    assert!(
        view.get_channel("mosaico").is_none(),
        "precondition: root must be absent from the cold cache"
    );
    assert_eq!(
        resolve_locally(&view, "mosaico", "mosaico"),
        Some("mosaico".to_string()),
        "name==parent (the root asking for itself) must resolve to the slug, not mint a child"
    );
    assert!(
        view.get_channel("mosaico").is_none(),
        "resolve_locally must never mint a channel"
    );
}

/// Known names resolve locally; a genuine human name with no row does not.
#[test]
fn known_name_resolves_locally_but_unknown_name_does_not() {
    let view = view_with_channels(&[("h-root", "proj", ""), ("h-plan", "planning", "h-root")]);
    // An existing (parent, name) row wins.
    assert_eq!(
        resolve_locally(&view, "h-root", "planning"),
        Some("h-plan".to_string())
    );
    // A genuine human name with no local row is unresolved here.
    assert_eq!(resolve_locally(&view, "h-root", "backlog-work"), None);
}

#[test]
fn absolute_path_resolves_within_its_workspace() {
    let view = view_with_channels(&[
        ("workspace", "general", ""),
        ("h-plan", "planning", "workspace"),
    ]);
    match resolve_absolute_channel_ref(&view, "#workspace/planning") {
        ChannelResolution::Unique(id) => assert_eq!(id, "h-plan"),
        _ => panic!("expected unique match"),
    }
}

#[test]
fn bare_relative_names_no_longer_resolve() {
    let view = view_with_channels(&[
        ("workspace", "general", ""),
        ("h-plan", "planning", "workspace"),
    ]);
    assert!(matches!(
        resolve_absolute_channel_ref(&view, "planning"),
        ChannelResolution::NotFound
    ));
    assert!(matches!(
        resolve_absolute_channel_ref(&view, "workspace/planning"),
        ChannelResolution::NotFound
    ));
}

#[test]
fn a_full_path_is_exact_not_a_fuzzy_suffix_match() {
    let view = view_with_channels(&[
        ("workspace", "general", ""),
        ("h-plan", "planning", "workspace"),
        ("h-epic", "epic999", "workspace"),
        ("h-epic-plan", "planning", "h-epic"),
    ]);

    // A full path names exactly one channel: no ambiguity, no suffix-matching
    // a deeper "planning" elsewhere in the tree.
    assert!(matches!(
        resolve_absolute_channel_ref(&view, "#workspace/planning"),
        ChannelResolution::Unique(ref id) if id == "h-plan"
    ));
    assert!(matches!(
        resolve_absolute_channel_ref(&view, "#workspace/epic999/planning"),
        ChannelResolution::Unique(ref id) if id == "h-epic-plan"
    ));
}

#[test]
fn dots_are_not_aliases() {
    let view = view_with_channels(&[
        ("workspace", "general", ""),
        ("h-epic", "epic", "workspace"),
        ("h-plan", "planning", "h-epic"),
    ]);
    assert!(matches!(
        resolve_absolute_channel_ref(&view, "#workspace/epic.planning"),
        ChannelResolution::NotFound
    ));
}

#[test]
fn workspace_itself_resolves_by_slug() {
    let view = view_with_channels(&[
        ("workspace", "general", ""),
        ("h-plan", "planning", "workspace"),
    ]);

    assert!(matches!(
        resolve_absolute_channel_ref(&view, "#workspace"),
        ChannelResolution::Unique(ref id) if id == "workspace"
    ));
    assert!(matches!(
        resolve_absolute_channel_ref(&view, "#workspace/general"),
        ChannelResolution::NotFound
    ));
}

#[test]
fn resolution_is_global_across_workspaces() {
    let view = view_with_channels(&[
        ("fava", "fava", ""),
        ("other", "other", ""),
        ("h-child", "qa", "other"),
    ]);

    // A session "belonging" to /fava can still resolve a path into /other
    // directly — there is no caller-scoped workspace restriction.
    assert!(matches!(
        resolve_absolute_channel_ref(&view, "#other/qa"),
        ChannelResolution::Unique(ref id) if id == "h-child"
    ));
    assert_eq!(
        root_channel_by_slug(&view, "other").as_deref(),
        Some("other")
    );
    assert_eq!(root_channel_by_slug(&view, "nonexistent"), None);
    assert_eq!(root_channel_by_slug(&view, "OTHER"), None);
}

#[test]
fn channel_reference_prefers_unique_relative_path() {
    let store = crate::state::Store::open_memory().unwrap();
    let view = view_with_channels(&[
        ("h-root", "proj", ""),
        ("h-epic", "epic", "h-root"),
        ("h-plan", "planning", "h-epic"),
    ]);

    assert_eq!(
        channel_reference_for(&store, &view, "h-plan").unwrap(),
        "#h-root/epic/planning"
    );
}

#[test]
fn channel_reference_hides_internal_ids_when_ancestry_is_invalid() {
    let store = crate::state::Store::open_memory().unwrap();
    let view = view_with_channels(&[("opaque-a", "a", "opaque-b"), ("opaque-b", "b", "opaque-a")]);

    let error = channel_reference_for(&store, &view, "opaque-a")
        .unwrap_err()
        .to_string();
    assert_eq!(error, "channel has no complete agent-facing path");
    assert!(!error.contains("opaque-a"));
    assert!(!error.contains("opaque-b"));
}
