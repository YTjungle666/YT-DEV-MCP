use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct State {
    pub topic: String,
    pub chair: String,
    pub participants: Vec<String>,
    pub phase: String,
    pub round: u32,
    pub max_rounds: u32,
    pub version: u64,
    pub meta: Value,
    pub issues: Vec<Issue>,
    pub acks: BTreeMap<String, Ack>,
    pub cursors: BTreeMap<String, u64>,
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Issue {
    pub id: String,
    pub key: String,
    pub owner: String,
    pub text: String,
    #[serde(default)]
    pub answer: String,
    pub status: String,
    pub created_version: u64,
    pub updated_version: u64,
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Ack {
    pub version: u64,
    pub verdict: String,
    pub ts: u64,
}

impl State {
    pub fn has_open(&self) -> bool {
        self.issues.iter().any(|issue| issue.status == "open")
    }

    pub fn open_owned_by(&self, agent: &str) -> usize {
        self.issues
            .iter()
            .filter(|issue| issue.owner == agent && issue.status == "open")
            .count()
    }

    pub fn all_acked_current(&self) -> bool {
        self.acked_current_count() == self.participants.len()
    }

    pub fn acked_current_count(&self) -> usize {
        self.participants
            .iter()
            .filter(|agent| {
                self.acks
                    .get(*agent)
                    .is_some_and(|ack| ack.version == self.version)
            })
            .count()
    }

    pub fn turn_agent(&self) -> Option<&str> {
        if self.phase == "frozen" {
            return None;
        }
        self.participants
            .iter()
            .find(|agent| self.open_owned_by(agent) > 0)
            .or_else(|| {
                self.participants.iter().find(|agent| {
                    !self
                        .acks
                        .get(*agent)
                        .is_some_and(|ack| ack.version == self.version)
                })
            })
            .map(String::as_str)
    }

    /// 全员看完当前版但仍有分歧时，下一次内容变更进入下一轮。
    pub fn enter_next_round_if_due(&mut self) {
        if self.has_open() && self.all_acked_current() && self.round < self.max_rounds {
            self.round += 1;
        }
    }
}

#[derive(Clone)]
pub(super) struct Store {
    pub state_root: PathBuf,
    pub render_root: PathBuf,
    pub moderator: String,
    pub default_max_rounds: u32,
    pub max_items: usize,
    pub text_chars: usize,
    pub lock_timeout_ms: u64,
}

impl Store {
    pub fn from_config() -> Self {
        let c = crate::config::cfg();
        let state_root = config_path(&c.paths.state_dir, &c.consensus.delib_subdir);
        let render_root = config_path(&c.paths.plan_root, &c.consensus.render_subdir);
        Self {
            state_root,
            render_root,
            moderator: c.consensus.moderator.trim().into(),
            default_max_rounds: c.consensus.max_rounds.max(1),
            max_items: c.limits.max_items.max(1),
            text_chars: c.limits.slice_max_chars.max(1),
            lock_timeout_ms: c.limits.lock_timeout_ms,
        }
    }

    pub fn create(&self, slug: &str, state: &State) -> Result<Option<String>, String> {
        validate_slug(slug)?;
        let dir = self.topic_dir(slug);
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建账本目录失败: {e}"))?;
        let _lock = self.lock(&dir)?;
        let path = dir.join("state.json");
        if path.exists() {
            return Err(format!("账本已存在: {slug}"));
        }
        self.persist(slug, &dir, state, true)
    }

    pub fn mutate<T>(
        &self,
        slug: &str,
        render_doc: bool,
        f: impl FnOnce(&mut State) -> Result<T, String>,
    ) -> Result<(T, Option<String>), String> {
        validate_slug(slug)?;
        let dir = self.topic_dir(slug);
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建账本目录失败: {e}"))?;
        let _lock = self.lock(&dir)?;
        let mut state = self.load(&dir)?;
        let out = f(&mut state)?;
        let warning = self.persist(slug, &dir, &state, render_doc)?;
        Ok((out, warning))
    }

    fn lock(&self, dir: &Path) -> Result<crate::lock::FileLock, String> {
        crate::lock::dir_flock(&dir.join(".lock"), self.lock_timeout_ms)
            .map_err(|e| format!("获取评审账本锁失败: {e}"))
    }

    fn load(&self, dir: &Path) -> Result<State, String> {
        let path = dir.join("state.json");
        let data =
            std::fs::read(&path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
        serde_json::from_slice(&data).map_err(|e| format!("{} 格式错误: {e}", path.display()))
    }

    fn persist(
        &self,
        slug: &str,
        dir: &Path,
        state: &State,
        render_doc: bool,
    ) -> Result<Option<String>, String> {
        let data = serde_json::to_vec_pretty(state).map_err(|e| format!("序列化账本失败: {e}"))?;
        let path = dir.join("state.json");
        crate::atomic::write(&path, &data)
            .map_err(|e| format!("原子写入 {} 失败: {e}", path.display()))?;
        if render_doc {
            let md = super::render::markdown(state);
            let render_path = self.render_root.join(format!("{slug}.md"));
            if let Err(e) = crate::atomic::write_str(&render_path, &md) {
                return Ok(Some(format!(
                    "账本已提交，但只读渲染 {} 写入失败: {e}",
                    render_path.display()
                )));
            }
        }
        Ok(None)
    }

    fn topic_dir(&self, slug: &str) -> PathBuf {
        self.state_root.join(slug)
    }
}

pub(super) fn slugify(topic: &str) -> String {
    let mut slug = String::new();
    let mut separator = false;
    for ch in topic.trim().chars() {
        if ch.is_alphanumeric() || ch == '_' {
            slug.extend(ch.to_lowercase());
            separator = false;
        } else if !separator && !slug.is_empty() {
            slug.push('-');
            separator = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        format!("topic-{:016x}", fnv1a(topic.as_bytes()))
    } else {
        slug
    }
}

fn validate_slug(slug: &str) -> Result<(), String> {
    if slug.is_empty()
        || !slug
            .chars()
            .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(format!("slug 不合法: {slug:?}"));
    }
    Ok(())
}

fn expand(path: &Path) -> PathBuf {
    match path.to_string_lossy().strip_prefix("~/") {
        Some(rest) => crate::util::home().join(rest),
        None => path.to_path_buf(),
    }
}

fn config_path(root: &Path, configured: &Path) -> PathBuf {
    let configured = expand(configured);
    if configured.is_absolute() {
        configured
    } else {
        root.join(configured)
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
