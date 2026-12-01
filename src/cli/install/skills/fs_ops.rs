use super::bundle::SKILL_FILES;
use anyhow::{Context, Result};
use std::path::Path;

pub(super) fn write_bundled_skill(target: &Path) -> Result<()> {
    let parent = target
        .parent()
        .context("bundled skill target has no parent directory")?;
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let staging = parent.join(format!(".mosaico.install-{}", std::process::id()));
    if staging.symlink_metadata().is_ok() {
        remove_skill(&staging)?;
    }
    for (relative, contents) in SKILL_FILES {
        let path = staging.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(&path, contents).with_context(|| format!("writing {}", path.display()))?;
    }
    if target.symlink_metadata().is_ok() {
        remove_skill(target)?;
    }
    std::fs::rename(&staging, target)
        .with_context(|| format!("installing bundled skill at {}", target.display()))?;
    Ok(())
}

pub(super) fn link_skill(link: &Path, source: &Path) -> Result<()> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    if link.symlink_metadata().is_ok() {
        remove_skill(link)?;
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(source, link)
        .with_context(|| format!("linking {} -> {}", link.display(), source.display()))?;
    #[cfg(not(unix))]
    anyhow::bail!("skill symlinks are only supported on Unix");
    Ok(())
}

pub(super) fn remove_skill(path: &Path) -> Result<()> {
    let meta = path
        .symlink_metadata()
        .with_context(|| format!("reading {}", path.display()))?;
    if meta.file_type().is_symlink() || meta.is_file() {
        std::fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
    } else {
        std::fs::remove_dir_all(path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(())
}
