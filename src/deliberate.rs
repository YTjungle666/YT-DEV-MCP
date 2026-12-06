//! Multi-agent deliberation ledger. State is the single source of truth;
//! every mutation holds one per-topic lock and uses temp-file + rename.

mod args;
mod render;
mod report;
mod state;

#[cfg(test)]
mod tests;

use args::{
    ensure_actor, ensure_chars, ensure_meta_object, ensure_participant, ensure_review_phase,
    ensure_round_open, optional_max_rounds, optional_string_array, require_moderator, required_str,
    required_u64, resolve_status, string_array, validate_key,
};
use report::{escalation_report, get_report};
use serde_json::{json, Value};
use state::{Ack, Issue, State, Store};
use std::collections::HashMap;

pub(crate) fn run_action(a: &Value) -> Result<String, String> {
    let actor = std::env::var("YT_DEV_AGENT").unwrap_or_default();
    dispatch(&Store::from_config(), a, &actor)
}

fn dispatch(store: &Store, a: &Value, actor: &str) -> Result<String, String> {
    match a["action"].as_str().unwrap_or("") {
        "open" => open(store, a, actor),
        "get" => get(store, a, actor),
        "raise" => raise(store, a, actor),
        "ack" => ack(store, a, actor),
        "converge" => converge(store, a, actor),
        other => Err(format!(
            "未知 action {other:?}（open / get / raise / ack / converge）"
        )),
    }
}

fn open(store: &Store, a: &Value, actor: &str) -> Result<String, String> {
    require_moderator(store, actor)?;
    let topic = required_str(a, "topic")?.trim();
    if topic.is_empty() {
        return Err("open 需要非空 topic".into());
    }
    ensure_chars(topic, "topic", store.text_chars)?;
    let participants = string_array(a, "participants")?;
    if participants.len() > store.max_items {
        return Err(format!(
            "participants 数量 {} 超过上限 {}",
            participants.len(),
            store.max_items
        ));
    }
    let max_rounds = optional_max_rounds(a)?.unwrap_or(store.default_max_rounds);
    let slug = state::slugify(topic);
    let now = crate::util::epoch().max(0) as u64;
    let state = State {
        topic: topic.into(),
        chair: actor.trim().into(),
        participants,
        phase: "review".into(),
        round: 1,
        max_rounds,
        version: 1,
        meta: json!({"created_at": now, "opened_by": actor.trim()}),
        issues: Vec::new(),
        acks: Default::default(),
        cursors: Default::default(),
    };
    let warning = store.create(&slug, &state)?;
    Ok(with_warning(
        format!(
        "opened: {slug}\nchair: {}\nparticipants: {}\nversion: 1 · round: 1/{max_rounds}\nstate: {}",
        state.chair,
        state.participants.join(", "),
        store.state_root.join(&slug).join("state.json").display()
        ),
        warning,
    ))
}

fn get(store: &Store, a: &Value, actor: &str) -> Result<String, String> {
    let slug = required_str(a, "slug")?;
    let agent = required_str(a, "agent")?.trim();
    ensure_actor(actor, agent)?;
    let (out, warning) = store.mutate(slug, true, |state| {
        ensure_participant(state, agent)?;
        let cursor = state.cursors.get(agent).copied().unwrap_or(0);
        let (report, next_cursor) = get_report(
            state,
            slug,
            agent,
            cursor,
            store.max_items,
            store.text_chars,
        );
        state.cursors.insert(agent.into(), next_cursor);
        Ok(report)
    })?;
    Ok(with_warning(out, warning))
}

fn raise(store: &Store, a: &Value, actor: &str) -> Result<String, String> {
    let slug = required_str(a, "slug")?;
    let agent = required_str(a, "agent")?.trim();
    ensure_actor(actor, agent)?;
    let key = validate_key(required_str(a, "key")?)?;
    let text = required_str(a, "text")?.trim();
    if text.is_empty() {
        return Err("raise 需要非空 text".into());
    }
    ensure_chars(key, "key", store.text_chars)?;
    ensure_chars(text, "text", store.text_chars)?;
    let status = resolve_status(a)?;
    let (out, warning) = store.mutate(slug, true, |state| {
        ensure_review_phase(state)?;
        ensure_participant(state, agent)?;
        let result = apply_raise(state, agent, key, text, status)?;
        Ok(format!(
            "raise: {}\nkey: {key}\nstatus: {}\ndedup: {}\nversion: {} · round: {}",
            result.id,
            result.status,
            if result.dedup { "是" } else { "否" },
            result.version,
            result.round
        ))
    })?;
    Ok(with_warning(out, warning))
}

struct RaiseResult {
    id: String,
    status: String,
    dedup: bool,
    version: u64,
    round: u32,
}

fn apply_raise(
    state: &mut State,
    agent: &str,
    key: &str,
    text: &str,
    status: Option<&'static str>,
) -> Result<RaiseResult, String> {
    let Some(index) = state.issues.iter().position(|issue| issue.key == key) else {
        return add_issue(state, agent, key, text, status);
    };
    if status.is_none() || state.issues[index].status == status.unwrap_or_default() {
        let issue = &state.issues[index];
        return Ok(RaiseResult {
            id: issue.id.clone(),
            status: issue.status.clone(),
            dedup: true,
            version: state.version,
            round: state.round,
        });
    }
    ensure_round_open(state)?;
    state.enter_next_round_if_due();
    state.version = state
        .version
        .checked_add(1)
        .ok_or("state version 已到上限")?;
    let issue = &mut state.issues[index];
    issue.status = status.unwrap_or_default().into();
    issue.answer = text.into();
    issue.updated_version = state.version;
    Ok(RaiseResult {
        id: issue.id.clone(),
        status: issue.status.clone(),
        dedup: false,
        version: state.version,
        round: state.round,
    })
}

fn add_issue(
    state: &mut State,
    agent: &str,
    key: &str,
    text: &str,
    status: Option<&'static str>,
) -> Result<RaiseResult, String> {
    ensure_round_open(state)?;
    state.enter_next_round_if_due();
    state.version = state
        .version
        .checked_add(1)
        .ok_or("state version 已到上限")?;
    let issue = Issue {
        id: next_issue_id(&state.issues),
        key: key.into(),
        owner: agent.into(),
        text: text.into(),
        answer: String::new(),
        status: status.unwrap_or("open").into(),
        created_version: state.version,
        updated_version: state.version,
    };
    let result = RaiseResult {
        id: issue.id.clone(),
        status: issue.status.clone(),
        dedup: false,
        version: state.version,
        round: state.round,
    };
    state.issues.push(issue);
    Ok(result)
}

fn ack(store: &Store, a: &Value, actor: &str) -> Result<String, String> {
    let slug = required_str(a, "slug")?;
    let agent = required_str(a, "agent")?.trim();
    ensure_actor(actor, agent)?;
    let version = required_u64(a, "version")?;
    let verdict = required_str(a, "verdict")?;
    if !matches!(verdict, "accept" | "object") {
        return Err("verdict 只能是 accept 或 object".into());
    }
    let issue_ids = optional_string_array(a, "issue_ids")?;
    if verdict == "object" && issue_ids.is_empty() {
        return Err("object 必须至少带一个 issue id".into());
    }
    if issue_ids.len() > store.max_items {
        return Err(format!(
            "issue_ids 数量 {} 超过上限 {}",
            issue_ids.len(),
            store.max_items
        ));
    }
    let (out, warning) = store.mutate(slug, true, |state| {
        apply_ack(state, agent, version, verdict, &issue_ids)
    })?;
    Ok(with_warning(out, warning))
}

fn apply_ack(
    state: &mut State,
    agent: &str,
    version: u64,
    verdict: &str,
    issue_ids: &[String],
) -> Result<String, String> {
    ensure_review_phase(state)?;
    ensure_participant(state, agent)?;
    if version != state.version {
        return Err(format!(
            "ack version {version} 已过期；当前 version 是 {}",
            state.version
        ));
    }
    validate_ack_issues(state, verdict, issue_ids)?;
    if let Some(old) = state.acks.get(agent).filter(|ack| ack.version == version) {
        if old.verdict != verdict {
            return Err(format!(
                "{agent} 已以 {} ack v{version}；幂等调用必须使用相同 verdict",
                old.verdict
            ));
        }
        return Ok(format!(
            "ack 幂等: {agent} 已 ack v{version}（{}）",
            old.verdict
        ));
    }
    let open = state.open_owned_by(agent);
    if verdict == "accept" && open > 0 {
        return Err(format!(
            "{agent} 名下仍有 {open} 个 open issue，先 raise resolve 再 accept"
        ));
    }
    state.acks.insert(
        agent.into(),
        Ack {
            version,
            verdict: verdict.into(),
            ts: crate::util::epoch().max(0) as u64,
        },
    );
    Ok(format!(
        "ack: {agent} v{version} {verdict}\nversion: {} · round: {}/{}\n已 ack: {}/{}",
        state.version,
        state.round,
        state.max_rounds,
        state.acked_current_count(),
        state.participants.len()
    ))
}

fn validate_ack_issues(state: &State, verdict: &str, issue_ids: &[String]) -> Result<(), String> {
    if verdict != "object" {
        return Ok(());
    }
    let known: HashMap<&str, &Issue> = state
        .issues
        .iter()
        .map(|issue| (issue.id.as_str(), issue))
        .collect();
    for id in issue_ids {
        let issue = known
            .get(id.as_str())
            .ok_or_else(|| format!("未知 issue id: {id}"))?;
        if issue.status != "open" {
            return Err(format!("issue {id} 当前不是 open，不能用于 object"));
        }
    }
    Ok(())
}

fn converge(store: &Store, a: &Value, actor: &str) -> Result<String, String> {
    require_moderator(store, actor)?;
    let slug = required_str(a, "slug")?;
    let (out, warning) = store.mutate(slug, true, |state| {
        if state.phase == "frozen" {
            return Ok(format!("已冻结: {slug} · version {}", state.version));
        }
        ensure_meta_object(state)?;
        let open = state
            .issues
            .iter()
            .filter(|issue| issue.status == "open")
            .count();
        if !state.has_open() && state.all_acked_current() {
            state.phase = "frozen".into();
            state.meta["outcome"] = json!("converged");
            state.meta["frozen_version"] = json!(state.version);
            return Ok(format!(
                "已收敛并冻结: {slug} · version {}\nall {} participants acked",
                state.version,
                state.participants.len()
            ));
        }
        if state.round >= state.max_rounds {
            let escalated = freeze_at_limit(state);
            if escalated {
                return Ok(escalation_report(
                    state,
                    slug,
                    store.max_items,
                    store.text_chars,
                ));
            }
            return Ok(format!(
                "已到 {} 轮上限并冻结: {slug} · version {}（无 open issue）",
                state.max_rounds, state.version
            ));
        }
        Err(format!(
            "暂不能冻结：open issue {open}，ack 当前版 {}/{}，round {}/{}",
            state.acked_current_count(),
            state.participants.len(),
            state.round,
            state.max_rounds
        ))
    })?;
    Ok(with_warning(out, warning))
}

fn freeze_at_limit(state: &mut State) -> bool {
    let escalated = state.has_open();
    if escalated {
        state.version = state.version.saturating_add(1);
        for issue in &mut state.issues {
            if issue.status == "open" {
                issue.status = "escalated".into();
                issue.updated_version = state.version;
            }
        }
    }
    state.phase = "frozen".into();
    state.meta["outcome"] = json!(if escalated {
        "escalated"
    } else {
        "frozen_at_limit"
    });
    state.meta["frozen_version"] = json!(state.version);
    if escalated {
        state.meta["decision_options"] = json!(["A", "B", "推迟"]);
    }
    escalated
}

fn next_issue_id(issues: &[Issue]) -> String {
    let max = issues
        .iter()
        .filter_map(|issue| issue.id.strip_prefix('I')?.parse::<usize>().ok())
        .max()
        .unwrap_or(0);
    format!("I{}", max.saturating_add(1))
}

fn with_warning(mut out: String, warning: Option<String>) -> String {
    if let Some(warning) = warning {
        out.push_str("\nwarning: ");
        out.push_str(&warning);
    }
    out
}
