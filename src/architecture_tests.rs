//! Architectural layering and cycle-prevention guards.
//!
//! Scans production Rust sources under `src/` (excluding `tests/` trees,
//! `tests.rs`, and inline `#[cfg(test)]` sections) so broken module cycles
//! cannot quietly creep back in.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// `(from_module, forbidden_dependencies)` rules enforced across production code.
const FORBIDDEN_EDGES: &[(&str, &[&str])] = &[
    (
        "domain",
        &[
            "state",
            "fabric",
            "fabric_provider",
            "nostr_runtime",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
    (
        "fabric",
        &[
            "state",
            "fabric_provider",
            "nostr_runtime",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
    (
        "state",
        &[
            "fabric_provider",
            "nostr_runtime",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
    ("pty", &["daemon", "session_host", "cli"]),
    ("session_host", &["daemon", "cli"]),
    ("profile", &["daemon", "session_host", "cli"]),
    (
        "fabric_context",
        &["daemon", "reconcile", "session_host", "cli"],
    ),
    ("reconcile", &["daemon", "session_host", "cli"]),
    ("workspace", &["daemon", "session_host", "cli"]),
    (
        "group_snapshot",
        &[
            "state",
            "fabric",
            "fabric_provider",
            "nostr_runtime",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
    (
        "group_projection",
        &[
            "fabric",
            "fabric_provider",
            "nostr_runtime",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
    (
        "nostr_runtime",
        &[
            "state",
            "fabric_provider",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
    (
        "presence_publisher",
        &["daemon", "session_host", "cli", "pty"],
    ),
    (
        "who_aggregation",
        &["daemon", "session_host", "cli", "pty", "fabric_provider"],
    ),
    (
        "who_snapshot",
        &["daemon", "session_host", "cli", "pty", "fabric_provider"],
    ),
    (
        "rpc_harness",
        &[
            "state",
            "fabric",
            "fabric_provider",
            "nostr_runtime",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
    (
        "harness",
        &[
            "state",
            "fabric",
            "fabric_provider",
            "nostr_runtime",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
    (
        "identity",
        &[
            "fabric_provider",
            "nostr_runtime",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
    (
        "config",
        &[
            "state",
            "fabric_provider",
            "nostr_runtime",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
    (
        "client_ops",
        &[
            "state",
            "fabric_provider",
            "nostr_runtime",
            "daemon",
            "session_host",
            "cli",
            "pty",
        ],
    ),
];

#[test]
fn production_module_layers_preserve_acyclic_boundaries() {
    let source_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = production_rust_sources(&source_root);
    assert!(
        !files.is_empty(),
        "architecture scan found no production Rust files"
    );

    let mut violations = Vec::new();
    for path in files {
        let Some(owner) = top_level_module(&source_root, &path) else {
            continue;
        };
        let Some((_, forbidden)) = FORBIDDEN_EDGES.iter().find(|(from, _)| *from == owner) else {
            continue;
        };
        let source = std::fs::read_to_string(&path).expect("read production Rust source");
        let refs = referenced_top_modules(&production_portion(&source));
        for target in *forbidden {
            if refs.contains(*target) {
                violations.push(format!(
                    "{} (module `{owner}`) references forbidden module `crate::{target}`",
                    path.strip_prefix(&source_root).unwrap_or(&path).display()
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "architectural layering violations detected:\n{}",
        violations.join("\n")
    );
}

#[test]
fn pi_extension_protocol_constant_matches_daemon_protocol_version() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("integrations/pi/daemon.ts");
    let source = std::fs::read_to_string(&path).expect("read integrations/pi/daemon.ts");
    let expected = format!(
        "export const PROTOCOL = {}",
        crate::daemon::protocol::PROTOCOL_VERSION_BASE
    );
    assert!(
        source.lines().any(|line| line.trim() == expected),
        "{} must declare `{expected}` to match Rust daemon protocol version",
        path.display()
    );
}

/// Mechanical state-authority guards preventing local SQLite state from
/// bypassing relay reads, authorizing relay metadata overwrites, or
/// reintroducing retired relay-cache tables.
#[test]
fn state_authority_guards_prevent_local_db_from_overriding_relay_truth() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));

    let readiness = std::fs::read_to_string(manifest_dir.join("src/fabric_provider/readiness.rs"))
        .expect("read readiness.rs");
    let readiness_prod = production_portion(&readiness);
    assert!(
        !readiness_prod.contains("is_managed_channel"),
        "src/fabric_provider/readiness.rs must not consult local `is_managed_channel` to bypass relay reads"
    );

    let root_names =
        std::fs::read_to_string(manifest_dir.join("src/daemon/server/group_records/root_names.rs"))
            .expect("read root_names.rs");
    let root_names_prod = production_portion(&root_names);
    assert!(
        !root_names_prod.contains("WorkspacePathResolver")
            && !root_names_prod.contains("workspace_roots"),
        "src/daemon/server/group_records/root_names.rs must authorize 9002 renames solely from relay-reported admins, never local workspace bindings"
    );

    let publish_gate =
        std::fs::read_to_string(manifest_dir.join("src/fabric_provider/publish_gate.rs"))
            .expect("read publish_gate.rs");
    let publish_gate_prod = production_portion(&publish_gate);
    assert!(
        !publish_gate_prod.contains("with_store"),
        "src/fabric_provider/publish_gate.rs must read Nip29ViewStore directly on the publish hot path instead of locking SQLite Store"
    );

    let readiness_verify =
        std::fs::read_to_string(manifest_dir.join("src/fabric_provider/readiness/verify.rs"))
            .expect("read readiness/verify.rs");
    let readiness_verify_prod = production_portion(&readiness_verify);
    assert!(
        !readiness_verify_prod.contains("with_store"),
        "src/fabric_provider/readiness/verify.rs must read Nip29ViewStore directly instead of locking SQLite Store"
    );

    let readiness_admins =
        std::fs::read_to_string(manifest_dir.join("src/fabric_provider/readiness/admins.rs"))
            .expect("read readiness/admins.rs");
    let readiness_admins_prod = production_portion(&readiness_admins);
    assert!(
        !readiness_admins_prod.contains("remove_members_published")
            && !readiness_admins_prod.contains("Policy::Exact"),
        "src/fabric_provider/readiness/admins.rs must remain strictly additive and never revoke relay-reported admins"
    );
    // Retired relay-cache SQL table absence is enforced by
    // `src/state/schema/tests/relay_state_authority.rs`.
}

#[test]
fn state_schema_doc_matches_code_schema_version() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let version_src = std::fs::read_to_string(manifest_dir.join("src/state/schema/version.rs"))
        .expect("read version.rs");
    let version = version_src
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            let rest = trimmed.strip_prefix("pub(super) const SCHEMA_VERSION: i32 = ")?;
            rest.strip_suffix(';')?.trim().parse::<i32>().ok()
        })
        .expect("parse SCHEMA_VERSION from src/state/schema/version.rs");
    let doc = std::fs::read_to_string(manifest_dir.join("docs/state-schema.md"))
        .expect("read docs/state-schema.md");
    let expected = format!("## Current schema: {version}");
    assert!(
        doc.lines().any(|line| line.trim() == expected),
        "docs/state-schema.md must declare `{expected}` to match src/state/schema/version.rs"
    );
}

fn top_level_module(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let first = rel.components().next()?.as_os_str().to_str()?;
    Some(first.strip_suffix(".rs").unwrap_or(first).to_string())
}

fn production_portion(source: &str) -> String {
    let mut out = String::new();
    for line in source.lines() {
        let trimmed = line.trim_start();
        if trimmed == "#[cfg(test)]" || trimmed.starts_with("#[cfg(test)]") {
            break;
        }
        if trimmed.starts_with("//") {
            continue;
        }
        out.push_str(strip_line_comment(line));
        out.push('\n');
    }
    out
}

fn strip_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_string = false;
    let mut escaped = false;
    let mut idx = 0;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            idx += 1;
        } else if byte == b'"' {
            in_string = true;
            idx += 1;
        } else if byte == b'/' && bytes.get(idx + 1) == Some(&b'/') {
            return &line[..idx];
        } else {
            idx += 1;
        }
    }
    line
}

fn referenced_top_modules(source: &str) -> BTreeSet<String> {
    let mut modules = BTreeSet::new();
    let bytes = source.as_bytes();
    let needle = b"crate::";
    let mut idx = 0;
    while idx + needle.len() < bytes.len() {
        if &bytes[idx..idx + needle.len()] == needle {
            let start = idx + needle.len();
            if bytes.get(start) == Some(&b'{') {
                // Parse grouped `use crate::{mod_a::..., mod_b};` imports.
                let mut depth = 0usize;
                let mut cursor = start;
                while cursor < bytes.len() {
                    match bytes[cursor] {
                        b'{' => depth += 1,
                        b'}' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                let inner = &source[start + 1..cursor];
                                for item in inner.split(',') {
                                    let ident: String = item
                                        .trim()
                                        .chars()
                                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                                        .collect();
                                    if !ident.is_empty() {
                                        modules.insert(ident);
                                    }
                                }
                                cursor += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    cursor += 1;
                }
                idx = cursor;
            } else {
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
                if end > start {
                    modules.insert(source[start..end].to_string());
                }
                idx = end;
            }
        } else {
            idx += 1;
        }
    }
    modules
}

fn production_rust_sources(root: &Path) -> Vec<PathBuf> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(path) = pending.pop() {
        for entry in std::fs::read_dir(&path).expect("walk source tree") {
            let entry = entry.expect("read source entry");
            let path = entry.path();
            if path.is_dir() {
                if !is_test_path(root, &path) {
                    pending.push(path);
                }
            } else if path.extension().is_some_and(|extension| extension == "rs")
                && path.file_name().is_none_or(|name| {
                    name != "tests.rs"
                        && name != "test_support.rs"
                        && name != "architecture_tests.rs"
                })
            {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn is_test_path(root: &Path, path: &Path) -> bool {
    let relative = path.strip_prefix(root).expect("source path under root");
    relative
        .components()
        .any(|part| part.as_os_str() == "tests")
}
