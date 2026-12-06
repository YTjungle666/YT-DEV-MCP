use super::state::State;

pub(super) fn get_report(
    state: &State,
    slug: &str,
    agent: &str,
    cursor: u64,
    max_items: usize,
    text_chars: usize,
) -> (String, u64) {
    let mut incremental: Vec<_> = state
        .issues
        .iter()
        .filter(|issue| issue.updated_version > cursor)
        .collect();
    incremental.sort_by_key(|issue| (issue.updated_version, issue.id.as_str()));
    let own_open: Vec<_> = state
        .issues
        .iter()
        .filter(|issue| issue.owner == agent && issue.status == "open")
        .collect();
    let turn = state.turn_agent();
    let next_cursor = next_cursor(state.version, &incremental, max_items);
    let mut out = format!(
        "slug: {slug}\nphase: {} · round: {}/{} · version: {}\ncursor: {cursor} → {next_cursor}\n增量 issue: {}\n名下 open: {}\n轮到你: {}\n",
        state.phase,
        state.round,
        state.max_rounds,
        state.version,
        incremental.len(),
        own_open.len(),
        if turn == Some(agent) { "是" } else { "否" }
    );
    if let Some(agent) = turn {
        out.push_str(&format!("当前持棒: {agent}\n"));
    }
    append_issues(&mut out, "增量", &incremental, max_items, text_chars);
    append_issues(&mut out, "名下 open", &own_open, max_items, text_chars);
    (out, next_cursor)
}

pub(super) fn escalation_report(
    state: &State,
    slug: &str,
    max_items: usize,
    text_chars: usize,
) -> String {
    let escalated: Vec<_> = state
        .issues
        .iter()
        .filter(|issue| issue.status == "escalated")
        .collect();
    let mut out = format!(
        "已到 {} 轮上限，冻结并升级 YT: {slug}\nescalated: {}\nA/B/推迟清单交 YT（A=采纳当前合并稿，B=按 issue 调整，推迟=保留分歧）:\n",
        state.max_rounds,
        escalated.len()
    );
    append_issues(&mut out, "B 待决", &escalated, max_items, text_chars);
    out
}

fn append_issues(
    out: &mut String,
    label: &str,
    issues: &[&super::state::Issue],
    max_items: usize,
    text_chars: usize,
) {
    for issue in issues.iter().take(max_items) {
        out.push_str(&format!(
            "  [{label}] {} {} [{}] owner={}: {}\n",
            issue.id,
            issue.key,
            issue.status,
            issue.owner,
            crate::util::cap1(&one_line(&issue.text), text_chars)
        ));
        if !issue.answer.is_empty() {
            out.push_str(&format!(
                "      answer: {}\n",
                crate::util::cap1(&one_line(&issue.answer), text_chars)
            ));
        }
    }
    if issues.len() > max_items {
        out.push_str(&format!("  … 另有 {} 条未展开\n", issues.len() - max_items));
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn next_cursor(current: u64, issues: &[&super::state::Issue], max_items: usize) -> u64 {
    if issues.len() <= max_items {
        return current;
    }
    let last = issues[max_items - 1].updated_version;
    if issues[max_items..]
        .iter()
        .any(|issue| issue.updated_version == last)
    {
        last.saturating_sub(1)
    } else {
        last
    }
}
