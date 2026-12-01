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
    ("profile", &["daemon", "session_host", "cli"]),
    (
        "fabric_context",
        &["daemon", "reconcile", "session_host", "cli"],
    ),
    ("reconcile", &["daemon", "session_host", "cli"]),
    ("workspace", &["daemon", "session_host", "cli"]),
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
        "const PROTOCOL = {}",
        crate::daemon::protocol::PROTOCOL_VERSION_BASE
    );
    assert!(
        source.lines().any(|line| line.trim() == expected),
        "{} must declare `{expected}` to match Rust daemon protocol version",
        path.display()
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
        let code = line.split("//").next().unwrap_or(line);
        out.push_str(code);
        out.push('\n');
    }
    out
}

fn referenced_top_modules(source: &str) -> BTreeSet<String> {
    let mut modules = BTreeSet::new();
    let bytes = source.as_bytes();
    let needle = b"crate::";
    let mut idx = 0;
    while idx + needle.len() < bytes.len() {
        if &bytes[idx..idx + needle.len()] == needle {
            let start = idx + needle.len();
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            if end > start {
                modules.insert(source[start..end].to_string());
            }
            idx = end;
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
