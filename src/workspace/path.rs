//! Channel ↔ local filesystem resolution.
//!
//! `workspace_roots` remains the machine-local persistence input. Callers do
//! not query it directly: ancestry and host-path lookup are one policy here.

use anyhow::Result;

pub(crate) fn channel_for_path(path: &std::path::Path) -> Result<String> {
    super::resolve(path)
}

pub(crate) fn channel_for_path_optional(path: &std::path::Path) -> Result<Option<String>> {
    super::resolve_optional(path)
}

pub(crate) fn channel_for_path_or_unscoped(path: &std::path::Path) -> Result<String> {
    Ok(channel_for_path_optional(path)?.unwrap_or_default())
}

pub(crate) fn channel_for_path_or_bail(path: &std::path::Path) -> Result<String> {
    super::resolve_or_bail(path)
}

pub(crate) fn root_path_for(path: &std::path::Path) -> Result<Option<std::path::PathBuf>> {
    super::workspace_dir(path)
}

pub(crate) struct WorkspacePathResolver<'a> {
    store: &'a crate::state::Store,
    view: &'a crate::fabric::nip29::view::Nip29View,
}

impl<'a> WorkspacePathResolver<'a> {
    pub(crate) fn new(
        store: &'a crate::state::Store,
        view: &'a crate::fabric::nip29::view::Nip29View,
    ) -> Self {
        Self { store, view }
    }

    pub(crate) fn root_for_channel(&self, channel_h: &str) -> Result<String> {
        root_for_store(self.store, self.view, channel_h)
    }

    pub(crate) fn path_for_channel(&self, channel_h: &str) -> Result<Option<String>> {
        let root = self.root_for_channel(channel_h)?;
        self.store.workspace_path(&root)
    }

    pub(crate) fn bindings(&self) -> Result<Vec<crate::state::WorkspaceBinding>> {
        self.store.list_workspace_bindings()
    }

    pub(crate) fn root_for_session(&self, session: &crate::state::Session) -> Result<String> {
        Ok(session.work_root.clone())
    }

    pub(crate) fn bind_root_path(&self, root: &str, path: &std::path::Path, at: u64) -> Result<()> {
        self.store
            .upsert_workspace(root, &path.to_string_lossy(), at)
    }
}

pub(crate) fn root_for_store(
    store: &crate::state::Store,
    view: &crate::fabric::nip29::view::Nip29View,
    channel_h: &str,
) -> Result<String> {
    if channel_h.is_empty() {
        return Ok(String::new());
    }
    if let Some(root) = view.groups().root_channel_of(channel_h)? {
        return Ok(root);
    }
    if store.workspace_path(channel_h)?.is_some() {
        return Ok(channel_h.to_string());
    }
    Err(anyhow::anyhow!(
        "workspace resolver: incomplete ancestry for channel {channel_h:?}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fabric::nip29::view::{Nip29ViewStore, TestGroup, TestGroupDelivery};

    #[test]
    fn descendant_resolves_through_root_binding() {
        let store = crate::state::Store::open_memory().unwrap();
        let view = Nip29ViewStore::default();
        view.install_test_group_delivery(TestGroupDelivery::new([
            TestGroup::new("root").metadata("root", "", "", 1),
            TestGroup::new("child").metadata("child", "", "root", 1),
        ]));
        let snap = view.current();
        let resolver = WorkspacePathResolver::new(&store, &snap);
        resolver
            .bind_root_path("root", std::path::Path::new("/repo"), 2)
            .unwrap();

        assert_eq!(resolver.root_for_channel("child").unwrap(), "root");
        assert_eq!(
            resolver.path_for_channel("child").unwrap().as_deref(),
            Some("/repo")
        );
    }

    #[test]
    fn broken_ancestry_is_an_error_instead_of_a_root_fallback() {
        let store = crate::state::Store::open_memory().unwrap();
        let view = Nip29ViewStore::default();
        view.install_test_group_delivery(TestGroupDelivery::new([
            TestGroup::new("child").metadata("child", "", "missing-parent", 1)
        ]));
        let snap = view.current();
        let resolver = WorkspacePathResolver::new(&store, &snap);

        let error = resolver.root_for_channel("child").unwrap_err();
        assert!(
            error.to_string().contains("incomplete ancestry"),
            "error = {error:#}"
        );
    }

    #[test]
    fn binding_enumeration_stays_behind_the_resolver() {
        let store = crate::state::Store::open_memory().unwrap();
        let view = Nip29ViewStore::default();
        let snap = view.current();
        let resolver = WorkspacePathResolver::new(&store, &snap);
        resolver
            .bind_root_path("zeta", std::path::Path::new("/work/zeta"), 1)
            .unwrap();
        resolver
            .bind_root_path("alpha", std::path::Path::new("/work/alpha"), 2)
            .unwrap();

        let bindings = resolver.bindings().unwrap();
        assert_eq!(
            bindings
                .iter()
                .map(|binding| binding.channel_h.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "zeta"]
        );
    }

    #[test]
    fn empty_channel_is_the_unscoped_root() {
        let store = crate::state::Store::open_memory().unwrap();
        let view = Nip29ViewStore::default();
        let snap = view.current();
        let resolver = WorkspacePathResolver::new(&store, &snap);

        assert_eq!(resolver.root_for_channel("").unwrap(), "");
    }
}
