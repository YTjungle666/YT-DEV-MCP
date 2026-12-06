use super::state::State;
use std::fmt::Write as _;

pub(super) fn markdown(state: &State) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}\n", one_line(&state.topic));
    let _ = writeln!(out, "- chair: `{}`", state.chair);
    let _ = writeln!(out, "- participants: {}", state.participants.join(", "));
    let _ = writeln!(
        out,
        "- phase: `{}` · round: {}/{} · version: {}",
        state.phase, state.round, state.max_rounds, state.version
    );
    let _ = writeln!(out, "- meta: `{}`\n", one_line(&state.meta.to_string()));

    let _ = writeln!(out, "## Issues ({})\n", state.issues.len());
    if state.issues.is_empty() {
        let _ = writeln!(out, "- none");
    }
    for issue in &state.issues {
        let _ = writeln!(
            out,
            "- `{}` `{}` [{}] owner={} v{}: {}",
            issue.id,
            issue.key,
            issue.status,
            issue.owner,
            issue.updated_version,
            one_line(&issue.text)
        );
        if !issue.answer.is_empty() {
            let _ = writeln!(out, "  - answer: {}", one_line(&issue.answer));
        }
    }

    let _ = writeln!(out, "\n## Acks\n");
    if state.acks.is_empty() {
        let _ = writeln!(out, "- none");
    }
    for (agent, ack) in &state.acks {
        let _ = writeln!(
            out,
            "- {agent}: v{} {} @ {}",
            ack.version, ack.verdict, ack.ts
        );
    }

    let _ = writeln!(out, "\n## Cursors\n");
    if state.cursors.is_empty() {
        let _ = writeln!(out, "- none");
    }
    for (agent, version) in &state.cursors {
        let _ = writeln!(out, "- {agent}: v{version}");
    }
    out.push_str("\n> 只读渲染；真源是账本的 `state.json`，请通过 `dev_deliberate` 修改。\n");
    out
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
