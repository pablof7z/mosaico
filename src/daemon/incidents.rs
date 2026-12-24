//! Atomic, cooldown-gated incident artifact writer shared by daemon and CLI clients.
//!
//! Writes `incident-<ts_ms>-<sanitized_fingerprint>.json` into
//! [`super::incidents_dir()`] under a non-blocking advisory lock so concurrent
//! failing hooks never stall or produce file storms.

use super::telemetry_types::IncidentReport;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

const COOLDOWN_LOCK_FILE: &str = ".cooldown.lock";
const MAX_RETAINED_INCIDENTS: usize = 50;

/// Attempt to write `report` into `dir` if `report.fingerprint` has not been
/// emitted within `cooldown`.
///
/// Uses a non-blocking exclusive file lock (`File::try_lock`): if another
/// process is actively writing an incident, returns `Ok(false)` immediately so
/// timed-out hook clients never block on disk contention.
pub(crate) fn try_write_incident_with_cooldown(
    dir: &Path,
    report: &IncidentReport,
    cooldown: Duration,
) -> Result<bool> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("creating incidents dir {}", dir.display()))?;

    let lock_path = dir.join(COOLDOWN_LOCK_FILE);
    let mut lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("opening {}", lock_path.display()))?;

    match lock_file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(false),
        Err(std::fs::TryLockError::Error(err)) => {
            return Err(err).with_context(|| format!("locking {}", lock_path.display()));
        }
    }

    let mut raw_state = String::new();
    let _ = lock_file.read_to_string(&mut raw_state);
    let mut cooldowns: BTreeMap<String, u64> = serde_json::from_str(&raw_state).unwrap_or_default();

    let cooldown_ms = cooldown.as_millis() as u64;
    if let Some(&last_ts_ms) = cooldowns.get(&report.fingerprint) {
        if report.ts_ms.saturating_sub(last_ts_ms) < cooldown_ms {
            return Ok(false);
        }
    }

    let filename = format!(
        "incident-{}-{}.json",
        report.ts_ms,
        sanitize_fingerprint(&report.fingerprint)
    );
    let final_path = dir.join(&filename);
    let tmp_path = dir.join(format!(".{filename}.{}.tmp", std::process::id()));
    let body = serde_json::to_vec_pretty(report)?;
    std::fs::write(&tmp_path, &body)
        .with_context(|| format!("writing temp incident {}", tmp_path.display()))?;
    std::fs::rename(&tmp_path, &final_path).with_context(|| {
        let _ = std::fs::remove_file(&tmp_path);
        format!(
            "renaming {} -> {}",
            tmp_path.display(),
            final_path.display()
        )
    })?;

    cooldowns.insert(report.fingerprint.clone(), report.ts_ms);
    let _ = write_cooldown_state(&mut lock_file, &cooldowns);
    let _ = prune_old_incidents(dir, MAX_RETAINED_INCIDENTS);

    Ok(true)
}

fn write_cooldown_state(file: &mut File, cooldowns: &BTreeMap<String, u64>) -> Result<()> {
    let encoded = serde_json::to_vec(cooldowns)?;
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&encoded)?;
    file.flush()?;
    Ok(())
}

fn sanitize_fingerprint(fp: &str) -> String {
    let sanitized: String = fp
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    if sanitized.is_empty() {
        "incident".to_string()
    } else {
        sanitized
    }
}

fn prune_old_incidents(dir: &Path, max_files: usize) -> Result<()> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.starts_with("incident-") && name.ends_with(".json"))
        })
        .collect();
    if files.len() <= max_files {
        return Ok(());
    }
    files.sort();
    let excess = files.len() - max_files;
    for path in &files[..excess] {
        let _ = std::fs::remove_file(path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::protocol::CallerKind;
    use crate::daemon::telemetry_types::IncidentPayload;
    use tempfile::TempDir;

    fn sample_report(ts_ms: u64, fp: &str) -> IncidentReport {
        IncidentReport {
            ts_ms,
            fingerprint: fp.to_string(),
            summary: format!("summary for {fp}"),
            payload: IncidentPayload::ClientDeadlineBreach {
                caller: CallerKind::Hook,
                operation: "agy/pre-invocation".to_string(),
                method: "session_start".to_string(),
                trace_id: "trace-1".to_string(),
                budget_ms: 4500,
                elapsed_ms: 4501,
                error: "deadline exceeded".to_string(),
            },
        }
    }

    #[test]
    fn cooldown_deduplicates_within_window_and_allows_after() {
        let dir = TempDir::new().unwrap();
        let cooldown = Duration::from_secs(60);

        assert!(try_write_incident_with_cooldown(
            dir.path(),
            &sample_report(10_000, "hook:agy"),
            cooldown
        )
        .unwrap());
        assert!(!try_write_incident_with_cooldown(
            dir.path(),
            &sample_report(30_000, "hook:agy"),
            cooldown
        )
        .unwrap());
        assert!(try_write_incident_with_cooldown(
            dir.path(),
            &sample_report(75_000, "hook:agy"),
            cooldown
        )
        .unwrap());
    }

    #[test]
    fn prunes_oldest_incidents_beyond_cap() {
        let dir = TempDir::new().unwrap();
        for i in 0..55u64 {
            assert!(try_write_incident_with_cooldown(
                dir.path(),
                &sample_report(1_000 + i, &format!("fp-{i}")),
                Duration::ZERO,
            )
            .unwrap());
        }
        let count = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("incident-") && n.ends_with(".json"))
            })
            .count();
        assert_eq!(count, MAX_RETAINED_INCIDENTS);
    }
}
