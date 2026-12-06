//! Cross-process file locks for shared state. Two layers, fixed order:
//! L1 global state (small json only) then L2 per-repo git (worktree add/prune).
//! Never acquire them in reverse and never hold two at once. `du`, cargo,
//! codex and gh always run outside every lock.
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::time::{Duration, Instant};

pub struct FileLock {
    file: File,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Open with the platform default `O_CLOEXEC` (std does this on Unix) and poll
/// `try_lock` until `timeout`. A timeout of 0 means one non-blocking attempt.
fn acquire(path: &Path, timeout: Duration) -> Result<FileLock, String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("mkdir {}: {e}", p.display()))?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("open lock {}: {e}", path.display()))?;
    let deadline = Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(FileLock { file }),
            Err(e) => {
                if Instant::now() >= deadline {
                    return Err(format!(
                        "lock {} busy (waited {}ms): {e}",
                        path.display(),
                        timeout.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// Per-directory state lock used by features with their own isolated store.
pub(crate) fn dir_flock(path: &Path, timeout_ms: u64) -> Result<FileLock, String> {
    acquire(path, Duration::from_millis(timeout_ms))
}

/// L1: global state lock. Only run id / run meta / quota / placeholder work.
pub fn l1() -> Result<FileLock, String> {
    let c = crate::config::cfg();
    dir_flock(
        &crate::util::state_root().join("state.lock"),
        c.limits.lock_timeout_ms,
    )
}

/// L2: per-repo git lock. Only `git worktree add/prune` runs under it.
pub fn l2(repo: &Path) -> Result<FileLock, String> {
    let c = crate::config::cfg();
    dir_flock(
        &crate::util::repo_state_dir(repo).join("git.lock"),
        c.limits.git_lock_timeout_ms,
    )
}

/// per-repo publish lock; non-blocking so a second publisher fails fast.
pub fn publish(repo: &Path) -> Result<FileLock, String> {
    let c = crate::config::cfg();
    dir_flock(
        &crate::util::repo_state_dir(repo).join("publish.lock"),
        c.limits.publish_lock_timeout_ms,
    )
}
