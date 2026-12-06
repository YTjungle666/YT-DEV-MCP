//! Run liveness, placeholder reservation and admission control. One liveness
//! rule is shared by dedup, prune, status, list and projects: a run occupies a
//! slot iff state is pending/running and (pending has not timed out, or the
//! pid plus its start tick is still alive).
use crate::config::Limits;
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const PENDING: &str = "pending";
pub const RUNNING: &str = "running";
pub const FAILED: &str = "failed";

pub fn agent_env() -> String {
    std::env::var("YT_DEV_AGENT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

/// `/proc/<pid>/stat` field 22 (starttime, in clock ticks). `comm` may contain
/// spaces and parentheses, so parse from the last `)`.
pub fn pid_start_ticks(pid: i64) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = s.rsplit_once(')')?.1;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// True when the stored start tick matches the live process. Unknown stored
/// values (legacy runs) are allowed so old records keep working.
pub fn start_ticks_match(stored: Option<u64>, pid: i64) -> bool {
    match stored {
        Some(s) => s > 0 && pid_start_ticks(pid) == Some(s),
        None => true,
    }
}

pub fn is_live(m: &Value, now: i64, pending_timeout_secs: u64) -> bool {
    let state = m["state"].as_str().unwrap_or(RUNNING);
    match state {
        PENDING => {
            let started = m["started"].as_i64().unwrap_or(now);
            let age = now - started;
            if age <= pending_timeout_secs as i64 {
                return true;
            }
            // Worktree checkout / build / systemd-run can outlast the TTL. Keep
            // the slot while the launcher process is alive (bounded by grace).
            if age <= crate::config::cfg().limits.startup_grace_secs as i64 {
                let lp = m["launcher_pid"].as_i64().unwrap_or(0);
                if lp > 0
                    && crate::util::pid_alive(lp)
                    && start_ticks_match(m["launcher_start_ticks"].as_u64(), lp)
                {
                    return true;
                }
            }
            false
        }
        RUNNING => {
            let pid = m["pid"].as_i64().unwrap_or(0);
            crate::util::pid_alive(pid) && start_ticks_match(m["pid_start_ticks"].as_u64(), pid)
        }
        FAILED => false,
        _ => {
            let pid = m["pid"].as_i64().unwrap_or(0);
            crate::util::pid_alive(pid) && start_ticks_match(m["pid_start_ticks"].as_u64(), pid)
        }
    }
}

pub fn project_key(m: &Value) -> String {
    m["project"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| m["name"].as_str())
        .or_else(|| m["label"].as_str())
        .unwrap_or("")
        .to_string()
}

pub fn find_dup(
    runs: &[(String, Value)],
    project: &str,
    task: &str,
    l: &Limits,
    now: i64,
) -> Option<String> {
    runs.iter()
        .find(|(_, m)| {
            is_live(m, now, l.pending_timeout_secs)
                && project_key(m) == project
                && m["task"].as_str() == Some(task)
        })
        .map(|(id, _)| id.clone())
}

pub struct Admission {
    pub agent: String,
    pub mem_mb: u64,
    pub cpu_pct: u32,
}

/// Sum live workers inside the caller's L1 lock and reject when a cap is hit.
pub fn admit(
    runs: &[(String, Value)],
    req: &Admission,
    l: &Limits,
    now: i64,
) -> Result<(), String> {
    let mut count = 0usize;
    let mut mine = 0usize;
    let mut mem = 0u64;
    let mut cpu = 0u64;
    for (_, m) in runs {
        if !is_live(m, now, l.pending_timeout_secs) {
            continue;
        }
        count += 1;
        if m["agent"].as_str().unwrap_or("unknown") == req.agent {
            mine += 1;
        }
        mem += m["mem_mb"].as_u64().unwrap_or(0);
        cpu += m["cpu_pct"].as_u64().unwrap_or(0);
    }
    if l.global_max_workers > 0 && count >= l.global_max_workers {
        return Err(format!(
            "全局 worker 名额已满：{count}/{} 占用中（agent {}）",
            l.global_max_workers, req.agent
        ));
    }
    if l.per_agent_max > 0 && mine >= l.per_agent_max {
        return Err(format!(
            "agent {} 名额已满：{mine}/{}",
            req.agent, l.per_agent_max
        ));
    }
    if l.global_mem_mb > 0 && mem + req.mem_mb > l.global_mem_mb {
        return Err(format!(
            "全局内存超限：已占 {mem}MB + 本次 {}MB > {}MB",
            req.mem_mb, l.global_mem_mb
        ));
    }
    if l.global_cpu_pct > 0 && cpu + req.cpu_pct as u64 > l.global_cpu_pct {
        return Err(format!(
            "全局 CPU 超限：已占 {cpu}% + 本次 {}% > {}%",
            req.cpu_pct, l.global_cpu_pct
        ));
    }
    Ok(())
}

pub fn meta_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

/// `create_new` placeholder: fails with Ok(false) if the id already exists.
pub fn reserve(dir: &Path, id: &str, m: &Value) -> std::io::Result<bool> {
    std::fs::create_dir_all(dir)?;
    let p = meta_path(dir, id);
    match OpenOptions::new().write(true).create_new(true).open(&p) {
        Ok(mut f) => {
            let body = serde_json::to_string_pretty(m).unwrap_or_else(|_| "{}".into());
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn write_meta(dir: &Path, id: &str, m: &Value) -> Result<(), String> {
    let body = serde_json::to_string_pretty(m).map_err(|e| e.to_string())?;
    crate::atomic::write_str(&meta_path(dir, id), &body).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pending(started: i64) -> Value {
        json!({"state": "pending", "pid": 0, "started": started, "mem_mb": 100, "cpu_pct": 10,
               "agent": "codex", "name": "demo", "task": ""})
    }

    #[test]
    fn admission_rejects_when_placeholders_fill_the_quota() {
        let now = 10_000;
        let l = Limits {
            global_max_workers: 2,
            ..Default::default()
        };
        let runs = vec![
            ("a".to_string(), pending(now)),
            ("b".to_string(), pending(now)),
        ];
        let req = Admission {
            agent: "codex".into(),
            mem_mb: 100,
            cpu_pct: 10,
        };
        assert!(admit(&runs, &req, &l, now).is_err(), "占位已满仍放行");
        assert!(
            find_dup(&runs, "demo", "", &l, now).is_some(),
            "pending 应算存活"
        );
        assert!(
            find_dup(&runs, "demo", "", &l, now + 301).is_none(),
            "pending 超时后不该再算存活"
        );
    }

    #[test]
    fn pid_reuse_is_rejected_by_start_ticks() {
        let pid = i64::from(std::process::id());
        let actual = pid_start_ticks(pid).expect("当前进程应在 /proc");
        assert!(start_ticks_match(Some(actual), pid));
        assert!(!start_ticks_match(Some(actual + 1), pid), "pid 复用应拒发");
        let m =
            json!({"state": "running", "pid": pid, "pid_start_ticks": actual + 1, "started": 0});
        assert!(!is_live(&m, 1, 300), "starttime 不符不能算活");
    }

    #[test]
    fn pending_with_live_launcher_survives_ttl() {
        let now = 10_000;
        let me = i64::from(std::process::id());
        let mut m = pending(now);
        m["launcher_pid"] = json!(me);
        m["launcher_start_ticks"] = json!(pid_start_ticks(me));
        assert!(
            is_live(&m, now + 301, 300),
            "launcher 活着时 pending 不应因 TTL 被判死"
        );
        let mut dead = pending(now);
        dead["launcher_pid"] = json!(999_999_999i64);
        assert!(!is_live(&dead, now + 301, 300), "launcher 不在应判死");
    }

    #[test]
    fn reserve_is_create_new_and_never_overwrites() {
        let dir = std::env::temp_dir().join("yt-dev-reserve-test");
        let _ = std::fs::remove_dir_all(&dir);
        let m = json!({"id": "abc", "state": "pending", "pid": 0});
        assert!(reserve(&dir, "abc", &m).unwrap(), "首次占位应成功");
        assert!(!reserve(&dir, "abc", &m).unwrap(), "同 id 不得覆盖");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
