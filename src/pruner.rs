//! Disk-cap pruning. pending/running runs are never cut; finished runs and
//! stale worktrees go to a trash directory first, then are deleted off-lock.
use crate::config::cfg;
use crate::gitops::{git_retry, worktree_root};
use crate::util::{all_runs, dir_bytes, epoch};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) const MB: u64 = 1024 * 1024;

fn store_roots() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if crate::util::state_root().is_dir() {
        v.push(crate::util::state_root());
    }
    let wt = worktree_root();
    if wt.is_dir() {
        v.push(wt);
    }
    v
}

pub(crate) fn store_bytes() -> u64 {
    store_roots().iter().map(|p| dir_bytes(p)).sum()
}

fn remove_run_files(id: &str, m: &Value, removed: &mut Vec<String>) -> u64 {
    let dir = m["dir"]
        .as_str()
        .map(PathBuf::from)
        .or_else(|| {
            m["repo"]
                .as_str()
                .map(|r| crate::util::runs_dir_for(Path::new(r)))
        })
        .unwrap_or_default();
    let mut freed = 0;
    for name in [format!("{id}.log"), format!("{id}.json")] {
        let p = dir.join(name);
        let b = std::fs::metadata(&p).map(|x| x.len()).unwrap_or(0);
        // rename into .trash first, then delete the trashed copy (fast unlink).
        if let Some(t) = crate::atomic::trash_move(&p) {
            if std::fs::remove_file(&t).is_ok() {
                freed += b;
            }
        }
    }
    if freed > 0 {
        removed.push(format!("run:{id}"));
    }
    freed
}

/// Keep the newest `keep_runs` runs per repo, then drop oldest finished runs and
/// stale worktrees until the total footprint fits `cap_mb`.
pub fn prune_store(cap_mb: u64, keep_runs: usize) -> (u64, u64, Vec<String>) {
    let cap = cap_mb * MB;
    let before = store_bytes();
    let mut total = before;
    let mut removed = Vec::new();
    let pending = cfg().limits.pending_timeout_secs;
    let now = epoch();
    // Removing run files must be atomic against concurrent reservations: a new
    // pending can appear between an is_live check and the unlink. Hold L1 for
    // the whole decide-and-remove step; if the lock is busy, skip pruning.
    {
        let Ok(_l1) = crate::lock::l1() else {
            return (before, total, removed);
        };
        let runs = all_runs();
        let mut kept: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for (id, m) in &runs {
            let repo = m["repo"].as_str().unwrap_or("").to_string();
            let n = kept.entry(repo).or_insert(0);
            *n += 1;
            if crate::runs::is_live(m, now, pending) {
                continue;
            }
            if *n > keep_runs {
                total = total.saturating_sub(remove_run_files(id, m, &mut removed));
            }
        }
        if total > cap {
            let mut oldest = runs.clone();
            oldest.reverse();
            for (id, m) in &oldest {
                if total <= cap {
                    break;
                }
                if crate::runs::is_live(m, now, pending) {
                    continue;
                }
                total = total.saturating_sub(remove_run_files(id, m, &mut removed));
            }
        }
    }
    if total > cap {
        total = prune_worktrees(total, cap, now, pending, &mut removed);
    }
    (before, total, removed)
}

fn prune_worktrees(
    mut total: u64,
    cap: u64,
    now: i64,
    pending: u64,
    removed: &mut Vec<String>,
) -> u64 {
    let wtdir = worktree_root();
    let Ok(rd) = std::fs::read_dir(&wtdir) else {
        return total;
    };
    let mut dirs: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    let runs = all_runs();
    let by_id: std::collections::HashMap<&str, &Value> =
        runs.iter().map(|(id, m)| (id.as_str(), m)).collect();
    let mut touched: Vec<PathBuf> = Vec::new();
    for d in dirs {
        if total <= cap {
            break;
        }
        let id = d
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let Some(m) = by_id.get(id.as_str()).copied() else {
            continue; // dir name is not a known run id: not ours to delete
        };
        if crate::runs::is_live(m, now, pending) {
            continue;
        }
        let repo = PathBuf::from(m["repo"].as_str().unwrap_or(""));
        let b = dir_bytes(&d); // du outside locks
        let dir = m["dir"].as_str().map(PathBuf::from).unwrap_or_default();
        // Deleting a worktree needs L2 and a fresh liveness re-check; if L2 is
        // busy, skip rather than risk deleting a live worker's tree.
        let trashed = {
            let Ok(_l2) = crate::lock::l2(&repo) else {
                continue;
            };
            // Re-read the run meta under L2 instead of trusting a stale snapshot.
            let fresh = std::fs::read_to_string(dir.join(format!("{id}.json")))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok());
            let cur = fresh.as_ref().unwrap_or(m);
            if crate::runs::is_live(cur, epoch(), pending) {
                continue;
            }
            crate::atomic::trash_move(&d)
        };
        if let Some(t) = trashed {
            if std::fs::remove_dir_all(&t).is_ok() {
                total = total.saturating_sub(b);
                removed.push(format!("wt:{id}"));
                touched.push(repo);
            }
        }
    }
    let c = cfg();
    for repo in touched {
        if repo.as_os_str().is_empty() {
            continue;
        }
        if let Ok(_l2) = crate::lock::l2(&repo) {
            let _ = git_retry(
                &repo,
                &["-c", "gc.auto=0", "worktree", "prune"],
                c.limits.git_lock_retries,
                c.limits.git_retry_backoff_ms,
            );
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mb_is_one_megabyte() {
        assert_eq!(MB, 1_048_576);
    }
}
