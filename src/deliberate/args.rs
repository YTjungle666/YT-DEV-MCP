use super::state::{State, Store};
use serde_json::Value;
use std::collections::HashSet;

pub(super) fn validate_key(key: &str) -> Result<&str, String> {
    let key = key.trim();
    let Some((kind, anchor)) = key.split_once(':') else {
        return Err("key 格式必须是 <kind>:<anchor>".into());
    };
    if kind.is_empty()
        || anchor.is_empty()
        || !kind
            .chars()
            .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_')
        || key.chars().any(char::is_control)
    {
        return Err(format!("key 格式不合法: {key:?}"));
    }
    Ok(key)
}

pub(super) fn resolve_status(a: &Value) -> Result<Option<&'static str>, String> {
    match a.get("resolve").and_then(Value::as_str) {
        None => Ok(None),
        Some("accept") => Ok(Some("accepted")),
        Some("reject") => Ok(Some("rejected")),
        Some("escalate") => Ok(Some("escalated")),
        Some(other) => Err(format!(
            "resolve 只能是 accept / reject / escalate，收到 {other:?}"
        )),
    }
}

pub(super) fn optional_max_rounds(a: &Value) -> Result<Option<u32>, String> {
    let Some(raw) = a.get("max_rounds").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let n = raw
        .as_u64()
        .ok_or("max_rounds 必须是正整数")?
        .try_into()
        .map_err(|_| "max_rounds 过大")?;
    if n == 0 {
        return Err("max_rounds 必须至少为 1".into());
    }
    Ok(Some(n))
}

pub(super) fn required_str<'a>(a: &'a Value, name: &str) -> Result<&'a str, String> {
    a.get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("缺少非空参数 {name}"))
}

pub(super) fn required_u64(a: &Value, name: &str) -> Result<u64, String> {
    a.get(name)
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("{name} 必须是正整数"))
}

pub(super) fn ensure_chars(value: &str, name: &str, max: usize) -> Result<(), String> {
    let len = value.chars().count();
    if len > max {
        return Err(format!("{name} 长度 {len} 超过上限 {max}"));
    }
    Ok(())
}

pub(super) fn string_array(a: &Value, name: &str) -> Result<Vec<String>, String> {
    let values = optional_string_array(a, name).map_err(|_| format!("{name} 必须是字符串数组"))?;
    if values.is_empty() {
        return Err(format!("{name} 至少需要一个 agent"));
    }
    Ok(values)
}

pub(super) fn optional_string_array(a: &Value, name: &str) -> Result<Vec<String>, String> {
    let Some(values) = a.get(name).filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let values = values
        .as_array()
        .ok_or_else(|| format!("{name} 必须是字符串数组"))?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let agent = value
            .as_str()
            .map(str::trim)
            .filter(|agent| !agent.is_empty())
            .ok_or_else(|| format!("{name} 只能包含非空字符串"))?;
        if seen.insert(agent.to_string()) {
            out.push(agent.to_string());
        }
    }
    Ok(out)
}

pub(super) fn ensure_participant(state: &State, agent: &str) -> Result<(), String> {
    if state.participants.iter().any(|item| item == agent) {
        Ok(())
    } else {
        Err(format!("{agent} 不在 participants 中"))
    }
}

pub(super) fn ensure_actor(actor: &str, agent: &str) -> Result<(), String> {
    if !actor.trim().is_empty() && actor.trim() == agent {
        Ok(())
    } else {
        Err(format!(
            "agent={agent:?} 与 YT_DEV_AGENT={:?} 不一致",
            actor.trim()
        ))
    }
}

pub(super) fn ensure_review_phase(state: &State) -> Result<(), String> {
    if state.phase == "review" {
        Ok(())
    } else {
        Err(format!("账本已 {}，不能再 raise/ack", state.phase))
    }
}

pub(super) fn ensure_round_open(state: &State) -> Result<(), String> {
    // Only block once the final round has been fully reviewed and still has
    // open issues. Resolving those issues is part of the final round, and a
    // max_rounds=1 ledger must still accept its first issue.
    if state.round >= state.max_rounds && state.all_acked_current() && state.has_open() {
        Err(format!(
            "已到 max_rounds={}，不能再新增或改状态；先 converge 升级 YT",
            state.max_rounds
        ))
    } else {
        Ok(())
    }
}

pub(super) fn ensure_meta_object(state: &State) -> Result<(), String> {
    if state.meta.is_object() {
        Ok(())
    } else {
        Err("state meta 必须是 JSON object".into())
    }
}

pub(super) fn require_moderator(store: &Store, actor: &str) -> Result<(), String> {
    if !actor.trim().is_empty() && actor.trim() == store.moderator {
        Ok(())
    } else {
        Err(format!(
            "仅 moderator={:?} 可执行；当前 YT_DEV_AGENT={:?}",
            store.moderator,
            actor.trim()
        ))
    }
}
