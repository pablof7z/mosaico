//! Antigravity CLI (`agy`) global hook-group installer (`~/.gemini/config/hooks.json`).
//!
//! AGY's `hooks.json` maps top-level hook group names directly to flat handler
//! arrays for lifecycle events (`SessionStart`, `PreInvocation`, `Stop`).
//! Mosaico owns only the `"mosaico"` top-level key and leaves unrelated groups
//! untouched. Malformed or non-object JSON fails explicitly without rewriting.

use super::config::Harness;
use super::io::print_json_preview;
use super::InstallOpts;
use anyhow::{bail, Context, Result};
use std::path::Path;

const GROUP_KEY: &str = "mosaico";

fn expected_group() -> serde_json::Value {
    let handler = |hook_type: &str| {
        serde_json::json!([{
            "type": "command",
            "command": format!("mosaico harness hook agy --type {hook_type}"),
            "timeout": 5,
        }])
    };
    serde_json::json!({
        "SessionStart": handler("session-start"),
        "PreInvocation": handler("pre-invocation"),
        "Stop": handler("stop"),
    })
}

fn read_strict_object(path: &Path) -> Result<serde_json::Map<String, serde_json::Value>> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::Map::new()),
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    let parsed: serde_json::Value = serde_json::from_str(&content).with_context(|| {
        format!(
            "{} is not valid JSON; refusing to overwrite it",
            path.display()
        )
    })?;
    match parsed {
        serde_json::Value::Object(map) => Ok(map),
        _ => bail!(
            "{} must contain a JSON object; refusing to overwrite it",
            path.display()
        ),
    }
}

fn write_json_atomic(path: &Path, value: &serde_json::Value) -> Result<()> {
    let parent = path
        .parent()
        .context("AGY hooks.json path has no parent directory")?;
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let pretty = serde_json::to_string_pretty(value)? + "\n";
    let tmp = parent.join(format!(".hooks.json.mosaico-{}.tmp", std::process::id()));
    std::fs::write(&tmp, pretty).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| {
        let _ = std::fs::remove_file(&tmp);
        format!("replacing {}", path.display())
    })?;
    Ok(())
}

pub(super) fn preflight(h: &Harness) -> Result<()> {
    read_strict_object(&h.config_path)?;
    Ok(())
}

pub(super) fn is_installed(h: &Harness) -> bool {
    let Ok(map) = read_strict_object(&h.config_path) else {
        return false;
    };
    let Some(group) = map.get(GROUP_KEY) else {
        return false;
    };
    let expected = [
        (
            "SessionStart",
            "mosaico harness hook agy --type session-start",
        ),
        (
            "PreInvocation",
            "mosaico harness hook agy --type pre-invocation",
        ),
        ("Stop", "mosaico harness hook agy --type stop"),
    ];
    expected.iter().all(|(event, cmd)| {
        group
            .get(*event)
            .and_then(|v| v.as_array())
            .is_some_and(|handlers| {
                handlers.iter().any(|handler| {
                    handler
                        .get("command")
                        .and_then(|v| v.as_str())
                        .is_some_and(|actual| actual == *cmd)
                })
            })
    })
}

pub(super) fn install(h: &Harness, opts: &InstallOpts, render: bool) -> Result<()> {
    if opts.uninstall && !h.config_path.exists() {
        if render {
            println!("  nothing to remove");
        }
        return Ok(());
    }

    let mut map = read_strict_object(&h.config_path)?;
    let removed = map.remove(GROUP_KEY).is_some();
    if !opts.uninstall {
        map.insert(GROUP_KEY.to_string(), expected_group());
    }
    let root = serde_json::Value::Object(map);

    if opts.dry_run {
        if render {
            let action = if opts.uninstall {
                if removed {
                    "would remove 1 hook group"
                } else {
                    "would remove 0 hook groups"
                }
            } else {
                "would write 1 hook group (mosaico)"
            };
            println!("  {action} in {}", h.config_path.display());
            print_json_preview(&root)?;
        }
        return Ok(());
    }

    write_json_atomic(&h.config_path, &root)?;
    if render {
        if opts.uninstall {
            println!("  removed {} hook group(s)", usize::from(removed));
        } else {
            println!("  wrote {}", h.config_path.display());
        }
    }
    Ok(())
}
