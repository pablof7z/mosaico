use super::PresentationSnapshot;
use anyhow::{Context, Result};

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct SupervisorExitReport {
    pub(crate) pty_id: String,
    pub(crate) instance_token: String,
    pub(crate) supervisor_pid: u32,
    pub(crate) child_success: Option<bool>,
    pub(crate) child_exit_code: Option<u32>,
    #[serde(default)]
    pub(crate) command: Vec<String>,
    #[serde(default)]
    pub(crate) diagnostic_tail: String,
    pub(crate) presentation: PresentationSnapshot,
    pub(crate) recorded_at: u64,
}

pub(crate) fn persist(report: &SupervisorExitReport) -> Result<()> {
    let directory = super::session_dir();
    std::fs::create_dir_all(&directory)?;
    let destination = path(&report.pty_id, &report.instance_token);
    let temporary = directory.join(format!(
        ".{}.{}.exit-{}.tmp",
        report.pty_id,
        report.instance_token,
        std::process::id()
    ));
    let file = std::fs::File::create(&temporary)
        .with_context(|| format!("creating {}", temporary.display()))?;
    serde_json::to_writer(file, report)?;
    std::fs::rename(&temporary, &destination)
        .with_context(|| format!("publishing {}", destination.display()))?;
    Ok(())
}

pub(crate) fn remove(report: &SupervisorExitReport) {
    let _ = std::fs::remove_file(path(&report.pty_id, &report.instance_token));
}

pub(crate) fn read_one(pty_id: &str, instance_token: &str) -> Option<SupervisorExitReport> {
    if !valid_component(pty_id) || !valid_component(instance_token) {
        return None;
    }
    let bytes = std::fs::read(path(pty_id, instance_token)).ok()?;
    let report = serde_json::from_slice::<SupervisorExitReport>(&bytes).ok()?;
    (report.pty_id == pty_id && report.instance_token == instance_token).then_some(report)
}

pub(crate) fn read_all() -> Vec<SupervisorExitReport> {
    let Ok(entries) = std::fs::read_dir(super::session_dir()) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".exit.json"))
        .filter_map(|entry| {
            let bytes = std::fs::read(entry.path()).ok()?;
            serde_json::from_slice(&bytes).ok()
        })
        .collect()
}

fn path(pty_id: &str, instance_token: &str) -> std::path::PathBuf {
    super::session_dir().join(format!("{pty_id}.{instance_token}.exit.json"))
}

fn valid_component(value: &str) -> bool {
    !value.is_empty() && !value.contains('/') && !value.contains('\\')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(pty_id: &str, instance_token: &str) -> SupervisorExitReport {
        SupervisorExitReport {
            pty_id: pty_id.into(),
            instance_token: instance_token.into(),
            supervisor_pid: 42,
            child_success: Some(true),
            child_exit_code: Some(0),
            command: Vec::new(),
            diagnostic_tail: String::new(),
            presentation: PresentationSnapshot::default(),
            recorded_at: 1,
        }
    }

    #[test]
    fn old_exit_cleanup_preserves_replacement_exit_report() {
        let home = tempfile::tempdir().unwrap();
        let _guard = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
        let old = report("reused-pty", "old-token");
        let replacement = report("reused-pty", "new-token");
        persist(&old).unwrap();
        persist(&replacement).unwrap();

        remove(&old);

        assert!(read_one("reused-pty", "old-token").is_none());
        assert_eq!(read_one("reused-pty", "new-token"), Some(replacement));
    }
}
