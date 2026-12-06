use regex::Regex;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
}

pub fn plan_root() -> PathBuf {
    crate::config::cfg().paths.plan_root.clone()
}

pub fn epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Unique run id: epoch-pid-9-digit nanos. Same second, same machine, and even
/// a same-second restart cannot collide; `create_new` still guards the write.
pub fn new_run_id() -> String {
    let nanos = nanos9();
    format!("{}-{}-{nanos:09}", epoch(), std::process::id())
}

/// A `/tmp` file name that two agents cannot share: pid + nanosecond.
pub fn tmp_path(prefix: &str) -> PathBuf {
    let nanos = nanos9();
    let p = std::env::temp_dir().join(format!(
        "yt-dev-{prefix}-{}-{nanos:09}.json",
        std::process::id()
    ));
    // Clear any residue at this name so a reader never parses a stale report.
    let _ = std::fs::remove_file(&p);
    p
}

static SEQ: AtomicU32 = AtomicU32::new(0);

/// Sub-second nanos mixed with a process-local counter, so two calls in the
/// same clock tick still differ.
fn nanos9() -> u32 {
    let base = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    (base.wrapping_add(SEQ.fetch_add(1, Ordering::Relaxed))) % 1_000_000_000
}

pub fn age_secs(t: SystemTime) -> i64 {
    t.elapsed().map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn run(program: &str, args: &[&str], cwd: Option<&Path>) -> Output {
    let mut c = Command::new(program);
    c.args(args);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    c.output().unwrap_or_else(|e| {
        let mut fallback = Command::new("false").spawn().ok();
        if let Some(f) = fallback.as_mut() {
            let _ = f.wait();
        }
        Output {
            status: std::process::ExitStatus::default(),
            stdout: Vec::new(),
            stderr: format!("spawn {program}: {e}").into_bytes(),
        }
    })
}

pub fn out_str(o: &Output) -> String {
    let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
    let e = String::from_utf8_lossy(&o.stderr);
    if !e.trim().is_empty() {
        s.push_str(&e);
    }
    s
}

pub fn which(bin: &str) -> Option<PathBuf> {
    let p = Path::new(bin);
    if p.is_absolute() && p.exists() {
        return Some(p.to_path_buf());
    }
    for d in std::env::var("PATH").unwrap_or_default().split(':') {
        if d.is_empty() {
            continue;
        }
        let c = Path::new(d).join(bin);
        if c.is_file() {
            return Some(c);
        }
    }
    None
}

pub fn selftest() -> i32 {
    let cfg_path = crate::config::file();
    match std::fs::read_to_string(&cfg_path) {
        Ok(t) => match toml::from_str::<crate::config::Config>(&t) {
            Ok(_) => println!("ok       config {}", cfg_path.display()),
            Err(e) => println!("ERROR    config {} — {e}", cfg_path.display()),
        },
        Err(_) => println!(
            "ok       config {} (缺省，用代码默认值)",
            cfg_path.display()
        ),
    }
    let mut bad = 0;
    for req in &crate::config::cfg().selftest.required {
        match which(&req.name) {
            Some(p) => println!("ok       {} -> {}", req.name, p.display()),
            None => {
                println!("MISSING  {}  ({})", req.name, req.hint);
                bad += 1;
            }
        }
    }
    let plans = std::fs::read_dir(plan_root())
        .map(|d| d.filter_map(|e| e.ok()).count())
        .unwrap_or(0);
    println!("ok       {} entries: {plans}", plan_root().display());
    if bad > 0 {
        eprintln!("\n{bad} required binaries missing");
    }
    i32::from(bad > 0)
}

/// Keep report text out of the model's context: secrets never leave verbatim.
pub fn redact(s: &str) -> String {
    let s = s.trim();
    if s.len() <= 4 {
        return "***".into();
    }
    let head: String = s.chars().take(4).collect();
    format!("{head}…({} chars)", s.chars().count())
}

pub fn cap_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    if lines.len() <= n {
        return s.to_string();
    }
    let tail: Vec<&str> = lines[lines.len() - n..].to_vec();
    format!("…({} lines omitted)\n{}", lines.len() - n, tail.join("\n"))
}

/// Parse the repo path a PLAN.md declares, e.g. ``仓库目标位置：`/home/x/repo` ``.
pub fn repo_from_plan(text: &str) -> Option<String> {
    let markers = &crate::config::cfg().plan.repo_markers;
    let alt: Vec<String> = markers.iter().map(|m| regex::escape(m)).collect();
    let re = Regex::new(&format!(r"(?:{})\s*[：:]\s*`([^`]+)`", alt.join("|"))).ok()?;
    let raw = re.captures(text)?.get(1)?.as_str().trim().to_string();

    if raw.starts_with('/') {
        return Some(raw);
    }
    // `owner/name` slug -> ~/name, else the bare name.
    let name = raw.rsplit('/').next()?.to_string();
    let cand = home().join(&name);
    Some(cand.to_string_lossy().into_owned())
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let o = run("git", args, Some(dir));
    out_str(&o).trim().to_string()
}

// ------------------------------------------------------------ workflows

/// `$XDG_STATE_HOME/yt-dev`，否则 `~/.local/state/yt-dev`。能力层产物只落这里，
/// 与 ~/Plan 无关，所以对任意仓库都能用。
pub fn state_root() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/state"))
        .join("yt-dev")
}

/// 仓库的稳定短 id（FNV-1a 16 hex，规范化绝对路径）；不引依赖，跨进程稳定。
pub fn repo_id(repo: &Path) -> String {
    let canon = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in canon.to_string_lossy().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

pub fn repo_state_dir(repo: &Path) -> PathBuf {
    state_root().join(repo_id(repo))
}

/// 一个仓库的产物目录：runs/ + actions/ + meta.json。
pub fn runs_dir_for(repo: &Path) -> PathBuf {
    repo_state_dir(repo).join("runs")
}

/// 所有 run 记录（跨仓库），按 started 倒序。
pub fn all_runs() -> Vec<(String, serde_json::Value)> {
    let mut out = Vec::new();
    let Ok(dirs) = std::fs::read_dir(state_root()) else {
        return out;
    };
    for d in dirs.filter_map(|e| e.ok()) {
        collect_runs(&d.path().join("runs"), &mut out);
    }
    out.sort_by_key(|(_, v)| -v["started"].as_i64().unwrap_or(0));
    out
}

/// 单个仓库的 run 记录。
pub fn runs_of(repo: &Path) -> Vec<(String, serde_json::Value)> {
    let mut out = Vec::new();
    collect_runs(&runs_dir_for(repo), &mut out);
    out.sort_by_key(|(_, v)| -v["started"].as_i64().unwrap_or(0));
    out
}

fn collect_runs(rd: &Path, out: &mut Vec<(String, serde_json::Value)>) {
    let Ok(files) = std::fs::read_dir(rd) else {
        return;
    };
    for f in files.filter_map(|e| e.ok()) {
        let path = f.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        if let Ok(t) = std::fs::read_to_string(&path) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) {
                let id = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                out.push((id, v));
            }
        }
    }
}

pub fn pid_alive(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    // A zombie (`Z`) still owns /proc/<pid>, so existence alone is wrong:
    // an exited-but-unreaped worker would pin a quota slot forever.
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => s
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .map(|state| state != "Z")
            .unwrap_or(false),
        Err(_) => false,
    }
}

pub fn cap1(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}…")
    } else {
        t
    }
}

/// CPU% and RSS(MB) of a pid, read from ps so no /proc parsing is needed.
pub fn proc_stats(pid: i64) -> (f64, u64) {
    let o = run("ps", &["-o", "%cpu=,rss=", "-p", &pid.to_string()], None);
    let s = out_str(&o);
    let mut it = s.split_whitespace();
    let cpu = it.next().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    let rss_kb = it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    (cpu, rss_kb / 1024)
}

/// Apparent size of a path in bytes; 0 when it does not exist.
pub fn dir_bytes(p: &Path) -> u64 {
    if !p.exists() {
        return 0;
    }
    let o = run("du", &["-sb", p.to_str().unwrap_or(".")], None);
    out_str(&o)
        .split_whitespace()
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// `[limits]` from config.toml → (max_store_mb, keep_runs).
/// 仓库级 limits（`<repo>/.yt-dev.toml` 可覆盖）。
pub fn config_limits_for(c: &crate::config::Config) -> (u64, usize) {
    (c.limits.max_store_mb, c.limits.keep_runs.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_id_and_tmp_names_are_unique() {
        let a = new_run_id();
        let b = new_run_id();
        assert_ne!(a, b, "run id 撞了");
        let parts: Vec<&str> = a.split('-').collect();
        assert_eq!(parts.len(), 3, "run id 应为 epoch-pid-nanos: {a}");
        assert_eq!(parts[2].len(), 9, "纳秒应是 9 位: {a}");

        let t1 = tmp_path("review");
        let t2 = tmp_path("review");
        assert_ne!(t1, t2, "/tmp 名字撞了");
        assert!(t1
            .to_string_lossy()
            .contains(&std::process::id().to_string()));
    }
}
