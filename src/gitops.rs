//! git worktree operations. Every mutating call runs under the per-repo L2
//! lock and disables auto gc so a big repo checkout cannot trigger a slow gc.
use crate::config::{cfg, Config};
use crate::util::{cap_lines, out_str, run};
use std::path::{Path, PathBuf};

pub fn worktree_root() -> PathBuf {
    cfg().paths.state_dir.join(&cfg().worker.worktree_subdir)
}

/// Retry a git command with linear backoff; returns the last attempt.
pub fn git_retry(
    repo: &Path,
    args: &[&str],
    retries: u32,
    backoff_ms: u64,
) -> std::process::Output {
    let mut last = None;
    for attempt in 0..=retries {
        let o = run("git", args, Some(repo));
        if o.status.success() {
            return o;
        }
        last = Some(o);
        if attempt < retries {
            std::thread::sleep(std::time::Duration::from_millis(
                backoff_ms * u64::from(attempt + 1),
            ));
        }
    }
    last.expect("at least one attempt")
}

pub fn prune_git_worktrees(repo: &Path, c: &Config) {
    if let Ok(_l2) = crate::lock::l2(repo) {
        let _ = git_retry(
            repo,
            &["-c", "gc.auto=0", "worktree", "prune"],
            c.limits.git_lock_retries,
            c.limits.git_retry_backoff_ms,
        );
    }
}

pub fn create_worktree(repo: &Path, id: &str, c: &Config) -> Result<(PathBuf, String), String> {
    let wt = worktree_root().join(id);
    let br = format!("{}{id}", c.worker.branch_prefix);
    if let Some(p) = wt.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let _l2 = crate::lock::l2(repo)?;
    let out = git_retry(
        repo,
        &[
            "-c",
            "gc.auto=0",
            "worktree",
            "add",
            "-b",
            &br,
            wt.to_str().unwrap_or(""),
            "HEAD",
        ],
        c.limits.git_lock_retries,
        c.limits.git_retry_backoff_ms,
    );
    if !out.status.success() {
        return Err(format!(
            "git worktree add: {}",
            cap_lines(&out_str(&out), 5)
        ));
    }
    Ok((wt, br))
}
