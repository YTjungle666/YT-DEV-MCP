//! Release safety checks shared by `dev_release` and `dev_publish`.

use crate::util::{out_str, run};
use std::path::Path;

/// Return the checked-out branch, rejecting detached HEADs.
pub(crate) fn current_branch(repo: &Path) -> Result<String, String> {
    let out = run(
        "git",
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        Some(repo),
    );
    if !out.status.success() {
        return Err("无法确认当前分支（detached HEAD 或不是 git 仓库），拒绝发布".into());
    }
    let branch = out_str(&out).trim().to_string();
    if branch.is_empty() {
        return Err("无法确认当前分支，拒绝发布".into());
    }
    Ok(branch)
}

/// Require the checkout to already be on the configured release branch.
pub(crate) fn require_target_branch(repo: &Path, target: &str) -> Result<String, String> {
    let branch = current_branch(repo)?;
    if branch != target {
        return Err(format!(
            "当前分支 {branch} 不是发布目标分支 {target}；拒绝发布（不会重命名分支）"
        ));
    }
    Ok(branch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::process::Command;

    fn temp_repo(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yt-dev-{name}-{}-{}",
            std::process::id(),
            crate::util::new_run_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-b", "release"]);
        git(&dir, &["config", "user.name", "release-test"]);
        git(
            &dir,
            &["config", "user.email", "release-test@example.invalid"],
        );
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"release-test\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(dir.join(".yt-dev.toml"), "[publish]\nbranch = \"main\"\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-m", "initial"]);
        dir
    }

    fn git(repo: &Path, args: &[&str]) -> std::process::Output {
        let out = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn refs(repo: &Path) -> String {
        String::from_utf8(
            git(
                repo,
                &[
                    "for-each-ref",
                    "--format=%(refname) %(objectname)",
                    "refs/heads",
                    "refs/tags",
                ],
            )
            .stdout,
        )
        .unwrap()
    }

    fn assert_unchanged(repo: &Path, before: &str) {
        assert_eq!(current_branch(repo).unwrap(), "release");
        assert_eq!(refs(repo), before);
        assert!(!repo.join("LICENSE").exists());
        assert!(!repo.join(".github").exists());
    }

    #[test]
    fn publish_rejects_wrong_branch_in_dry_run_and_live() {
        let repo = temp_repo("publish-branch");
        let before = refs(&repo);
        for dry_run in [true, false] {
            let err = crate::publish::run_publish(&json!({
                "path": repo.to_str().unwrap(),
                "repo": "owner/repo",
                "dry_run": dry_run
            }))
            .unwrap_err();
            assert!(err.contains("不是发布目标分支 main"), "{err}");
            assert_unchanged(&repo, &before);
        }
        let _ = std::fs::remove_dir_all(repo);
    }

    #[test]
    fn release_precheck_rejects_wrong_branch_without_changing_refs() {
        let repo = temp_repo("release-branch");
        let before = refs(&repo);
        let err = crate::tools::release(&json!({
            "path": repo.to_str().unwrap(),
            "version": "0.1.0"
        }))
        .unwrap_err();
        assert!(err.contains("不是发布目标分支 main"), "{err}");
        assert_unchanged(&repo, &before);
        let _ = std::fs::remove_dir_all(repo);
    }
}
