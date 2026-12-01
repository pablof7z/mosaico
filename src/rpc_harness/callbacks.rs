//! Agent->client request handling: permission auto-allow + jailed fs bridge.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::protocol::RpcErrorObject;

/// Policy for `session/request_permission`.
#[derive(Clone)]
pub enum PermissionPolicy {
    /// Auto-allow every request: pick the first allow-shaped option, else the
    /// first option. This is the daemon's headless posture — no human is
    /// attached to answer a prompt (mirrors the PTY path launching with
    /// `--dangerously-skip-permissions`).
    AllowAll,
    /// Escape hatch for future policy.
    #[allow(clippy::type_complexity)]
    Custom(Arc<dyn Fn(&serde_json::Value) -> Option<String> + Send + Sync>),
}

impl std::fmt::Debug for PermissionPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PermissionPolicy::AllowAll => f.write_str("AllowAll"),
            PermissionPolicy::Custom(_) => f.write_str("Custom(..)"),
        }
    }
}

/// Filesystem bridge for `fs/read_text_file` / `fs/write_text_file`, jailed
/// under `root` (the session cwd).
#[derive(Clone, Debug)]
pub struct FsBridge {
    pub root: PathBuf,
}

/// The full callback bundle handed to the reader task.
#[derive(Clone, Debug)]
pub struct Callbacks {
    pub permission: PermissionPolicy,
    pub fs: FsBridge,
}

impl Callbacks {
    pub fn allow_all(root: PathBuf) -> Self {
        Self {
            permission: PermissionPolicy::AllowAll,
            fs: FsBridge { root },
        }
    }
}

impl PermissionPolicy {
    /// Choose an `optionId` for a `session/request_permission` params object.
    pub fn choose(&self, params: &serde_json::Value) -> Option<String> {
        match self {
            PermissionPolicy::Custom(f) => f(params),
            PermissionPolicy::AllowAll => {
                let options = params.get("options")?.as_array()?;
                // Prefer an allow-kind option, else the first.
                let allow = options.iter().find(|o| {
                    let kind = o
                        .get("kind")
                        .or_else(|| o.get("optionId"))
                        .and_then(|k| k.as_str())
                        .unwrap_or("");
                    kind.starts_with("allow")
                });
                let chosen = allow.or_else(|| options.first())?;
                chosen
                    .get("optionId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            }
        }
    }
}

impl FsBridge {
    /// Resolve a requested path against/within `root`. Absolute paths are
    /// jailed under `root`; escapes are refused.
    fn resolve(&self, requested: &str) -> Result<PathBuf, RpcErrorObject> {
        use std::path::Component;

        let escaped = |requested: &str| RpcErrorObject {
            code: -32001,
            message: format!("path {requested:?} escapes session root"),
            data: None,
        };
        let canon_root = self.root.canonicalize().map_err(|e| RpcErrorObject {
            code: -32001,
            message: format!("session root {:?} is not accessible: {e}", self.root),
            data: None,
        })?;
        let p = Path::new(requested);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root.join(p)
        };

        // Walk upward to the deepest existing ancestor and canonicalize it
        // (fail closed — never fall back to an un-normalized lexical path).
        // Reject any `..`, root, or prefix component in the non-existent tail
        // so `newdir/../../tmp/pwn` cannot bypass `starts_with(&canon_root)`.
        let mut cursor = joined.as_path();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        let canon_ancestor = loop {
            match cursor.canonicalize() {
                Ok(canon) => break canon,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    let Some(name) = cursor.file_name() else {
                        return Err(escaped(requested));
                    };
                    let Some(parent) = cursor.parent() else {
                        return Err(escaped(requested));
                    };
                    // `Path::file_name()` returns None for `..`, root, or prefix,
                    // so checking the raw trailing component explicitly rejects
                    // any traversal before moving upward.
                    match cursor.components().next_back() {
                        Some(Component::Normal(_)) => {
                            tail.push(name.to_os_string());
                            cursor = parent;
                        }
                        _ => return Err(escaped(requested)),
                    }
                }
                Err(_) => return Err(escaped(requested)),
            }
        };

        if !canon_ancestor.starts_with(&canon_root) {
            return Err(escaped(requested));
        }
        // Also verify the raw requested relative tail contains no `..` that
        // could resolve differently once intermediate directories exist.
        if !p.is_absolute()
            && p.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            // Relative `..` is only allowed when the entire target already
            // existed and resolved cleanly inside `canon_root`.
            if !tail.is_empty() {
                return Err(escaped(requested));
            }
        }

        let mut resolved = canon_ancestor;
        for part in tail.into_iter().rev() {
            resolved.push(part);
        }
        if !resolved.starts_with(&canon_root) {
            return Err(escaped(requested));
        }
        Ok(resolved)
    }

    pub async fn read_text(
        &self,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, RpcErrorObject> {
        let path = params
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| bad("fs/read_text_file missing path"))?;
        let resolved = self.resolve(path)?;
        match tokio::fs::read_to_string(&resolved).await {
            Ok(content) => Ok(serde_json::json!({ "content": content })),
            Err(e) => Err(RpcErrorObject {
                code: -32002,
                message: format!("reading {path:?}: {e}"),
                data: None,
            }),
        }
    }

    pub async fn write_text(
        &self,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, RpcErrorObject> {
        let path = params
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| bad("fs/write_text_file missing path"))?;
        let content = params
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let resolved = self.resolve(path)?;
        if let Some(parent) = resolved.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| RpcErrorObject {
                    code: -32003,
                    message: format!("creating parent dir for {path:?}: {e}"),
                    data: None,
                })?;
            let canon_root = self.root.canonicalize().map_err(|e| RpcErrorObject {
                code: -32001,
                message: format!("session root {:?} is not accessible: {e}", self.root),
                data: None,
            })?;
            let canon_parent = parent.canonicalize().map_err(|e| RpcErrorObject {
                code: -32003,
                message: format!("verifying parent dir for {path:?}: {e}"),
                data: None,
            })?;
            if !canon_parent.starts_with(&canon_root) {
                return Err(RpcErrorObject {
                    code: -32001,
                    message: format!("path {path:?} escapes session root"),
                    data: None,
                });
            }
        }
        match tokio::fs::write(&resolved, content).await {
            Ok(()) => Ok(serde_json::json!({})),
            Err(e) => Err(RpcErrorObject {
                code: -32003,
                message: format!("writing {path:?}: {e}"),
                data: None,
            }),
        }
    }
}

fn bad(msg: &str) -> RpcErrorObject {
    RpcErrorObject {
        code: -32602,
        message: msg.to_string(),
        data: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fs_bridge_rejects_parent_traversal_through_nonexistent_dir() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("workspace");
        std::fs::create_dir(&root).unwrap();
        let bridge = FsBridge { root: root.clone() };

        let err = bridge
            .write_text(&serde_json::json!({
                "path": "newdir/../../escaped.txt",
                "content": "pwn",
            }))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32001);
        assert!(!parent.path().join("escaped.txt").exists());
    }

    #[tokio::test]
    async fn fs_bridge_allows_creating_nested_file_inside_root() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = FsBridge {
            root: dir.path().to_path_buf(),
        };
        bridge
            .write_text(&serde_json::json!({
                "path": "nested/dir/ok.txt",
                "content": "hello",
            }))
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("nested/dir/ok.txt")).unwrap(),
            "hello"
        );
    }
}
