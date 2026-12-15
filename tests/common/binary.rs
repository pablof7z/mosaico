use std::path::PathBuf;

/// Cargo supplies an absolute path while Bazel supplies a runfile-relative one.
#[allow(dead_code)]
pub(crate) fn path() -> PathBuf {
    let configured = PathBuf::from(env!("CARGO_BIN_EXE_mosaico"));
    if configured.is_absolute() {
        return configured;
    }

    if let (Some(runfiles), Some(workspace)) = (
        std::env::var_os("RUNFILES_DIR"),
        std::env::var_os("TEST_WORKSPACE"),
    ) {
        let candidate = PathBuf::from(runfiles).join(workspace).join(&configured);
        if candidate.is_file() {
            return candidate;
        }
    }

    let candidate = std::env::current_exe()
        .expect("locate test executable")
        .parent()
        .expect("test executable has a parent")
        .join(&configured);
    assert!(
        candidate.is_file(),
        "Mosaico test binary not found at {}",
        candidate.display()
    );
    candidate
}
