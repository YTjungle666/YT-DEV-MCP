use super::state::{slugify, State, Store};
use super::*;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn test_store(name: &str) -> (Store, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "yt-dev-deliberate-{name}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    let store = Store {
        state_root: root.join("state/deliberations"),
        render_root: root.join("plan/_deliberations"),
        moderator: "pi".into(),
        default_max_rounds: 2,
        max_items: 20,
        text_chars: 4_000,
        lock_timeout_ms: 5_000,
    };
    (store, root)
}

fn open(store: &Store, max_rounds: Option<u32>) -> String {
    let mut args = json!({
        "action": "open",
        "topic": "Lock Model",
        "participants": ["pi", "codex", "hermes"]
    });
    if let Some(max_rounds) = max_rounds {
        args["max_rounds"] = json!(max_rounds);
    }
    dispatch(store, &args, "pi").unwrap();
    slugify("Lock Model")
}

fn read_state(store: &Store, slug: &str) -> State {
    let path = store.state_root.join(slug).join("state.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn concurrent_same_key_raise_is_deduplicated() {
    let (store, root) = test_store("concurrent");
    let slug = open(&store, None);
    let barrier = Arc::new(Barrier::new(3));
    let mut handles = Vec::new();
    for agent in ["pi", "codex", "hermes"] {
        let store = store.clone();
        let slug = slug.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            dispatch(
                &store,
                &json!({
                    "action": "raise",
                    "slug": slug,
                    "agent": agent,
                    "key": "design:lock-model",
                    "text": "同一个问题"
                }),
                agent,
            )
            .unwrap()
        }));
    }
    let outputs: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();

    let state = read_state(&store, &slug);
    assert_eq!(state.issues.len(), 1);
    assert_eq!(state.version, 2);
    assert_eq!(
        outputs
            .iter()
            .filter(|output| output.contains("dedup: 否"))
            .count(),
        1
    );
    assert!(store.render_root.join(format!("{slug}.md")).is_file());
    let _ = std::fs::remove_dir_all(root);
}
#[test]
fn accept_requires_no_open_issue_under_agent() {
    let (store, root) = test_store("ack-gate");
    let slug = open(&store, None);
    dispatch(
        &store,
        &json!({
            "action": "raise",
            "slug": slug,
            "agent": "codex",
            "key": "code:src/x.rs:120",
            "text": "需要修改"
        }),
        "codex",
    )
    .unwrap();

    let blocked = dispatch(
        &store,
        &json!({
            "action": "ack",
            "slug": slug,
            "agent": "codex",
            "version": 2,
            "verdict": "accept"
        }),
        "codex",
    )
    .unwrap_err();
    assert!(blocked.contains("仍有 1 个 open issue"));

    dispatch(
        &store,
        &json!({
            "action": "raise",
            "slug": slug,
            "agent": "codex",
            "key": "code:src/x.rs:120",
            "text": "已修",
            "resolve": "accept"
        }),
        "codex",
    )
    .unwrap();
    let stale_object = dispatch(
        &store,
        &json!({
            "action": "ack",
            "slug": slug,
            "agent": "pi",
            "version": 3,
            "verdict": "object",
            "issue_ids": ["I1"]
        }),
        "pi",
    )
    .unwrap_err();
    assert!(stale_object.contains("不是 open"));
    dispatch(
        &store,
        &json!({
            "action": "ack",
            "slug": slug,
            "agent": "codex",
            "version": 3,
            "verdict": "accept"
        }),
        "codex",
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn resolution_after_first_round_clears_issue_and_converges() {
    let (store, root) = test_store("converge");
    let slug = open(&store, Some(2));
    dispatch(
        &store,
        &json!({
            "action": "raise",
            "slug": slug,
            "agent": "codex",
            "key": "design:lock-model",
            "text": "A/B 两解"
        }),
        "codex",
    )
    .unwrap();

    let early = dispatch(&store, &json!({"action": "converge", "slug": slug}), "pi").unwrap_err();
    assert!(early.contains("暂不能冻结"));

    dispatch(
        &store,
        &json!({
            "action": "ack",
            "slug": slug,
            "agent": "codex",
            "version": 2,
            "verdict": "object",
            "issue_ids": ["I1"]
        }),
        "codex",
    )
    .unwrap();
    for agent in ["hermes", "pi"] {
        dispatch(
            &store,
            &json!({
                "action": "ack",
                "slug": slug,
                "agent": agent,
                "version": 2,
                "verdict": "accept"
            }),
            agent,
        )
        .unwrap();
    }
    // Acking the previous version does not consume a round by itself.
    assert_eq!(read_state(&store, &slug).round, 1);
    let resolved = dispatch(
        &store,
        &json!({
            "action": "raise",
            "slug": slug,
            "agent": "codex",
            "key": "design:lock-model",
            "text": "答复：采用 B",
            "resolve": "accept"
        }),
        "codex",
    )
    .unwrap();
    assert!(resolved.contains("status: accepted"), "{resolved}");
    let state = read_state(&store, &slug);
    assert_eq!(state.round, 2);
    assert_eq!(state.issues[0].status, "accepted");
    assert_eq!(state.issues[0].answer, "答复：采用 B");

    for agent in ["codex", "hermes", "pi"] {
        dispatch(
            &store,
            &json!({
                "action": "ack",
                "slug": slug,
                "agent": agent,
                "version": 3,
                "verdict": "accept"
            }),
            agent,
        )
        .unwrap();
    }
    let out = dispatch(&store, &json!({"action": "converge", "slug": slug}), "pi").unwrap();
    assert!(out.contains("已收敛并冻结"), "{out}");
    let state = read_state(&store, &slug);
    assert_eq!(state.phase, "frozen");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn round_limit_escalates_when_open_remains_after_final_round() {
    let (store, root) = test_store("escalate");
    let slug = open(&store, Some(1));
    dispatch(
        &store,
        &json!({
            "action": "raise",
            "slug": slug,
            "agent": "codex",
            "key": "design:lock-model",
            "text": "A/B 两解"
        }),
        "codex",
    )
    .unwrap();
    dispatch(
        &store,
        &json!({
            "action": "ack",
            "slug": slug,
            "agent": "codex",
            "version": 2,
            "verdict": "object",
            "issue_ids": ["I1"]
        }),
        "codex",
    )
    .unwrap();
    for agent in ["hermes", "pi"] {
        dispatch(
            &store,
            &json!({
                "action": "ack",
                "slug": slug,
                "agent": agent,
                "version": 2,
                "verdict": "accept"
            }),
            agent,
        )
        .unwrap();
    }
    let blocked = dispatch(
        &store,
        &json!({
            "action": "raise",
            "slug": slug,
            "agent": "codex",
            "key": "design:next",
            "text": "第三轮新增"
        }),
        "codex",
    )
    .unwrap_err();
    assert!(blocked.contains("max_rounds=1"), "{blocked}");
    let out = dispatch(&store, &json!({"action": "converge", "slug": slug}), "pi").unwrap();
    assert!(out.contains("升级 YT"), "{out}");
    let state = read_state(&store, &slug);
    assert_eq!(state.phase, "frozen");
    assert_eq!(state.issues[0].status, "escalated");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn converge_freezes_when_no_open_and_all_agents_acked() {
    let (store, root) = test_store("converge-clean");
    let slug = open(&store, None);
    for agent in ["pi", "codex", "hermes"] {
        dispatch(
            &store,
            &json!({
                "action": "ack",
                "slug": slug,
                "agent": agent,
                "version": 1,
                "verdict": "accept"
            }),
            agent,
        )
        .unwrap();
    }
    let out = dispatch(&store, &json!({"action": "converge", "slug": slug}), "pi").unwrap();
    assert!(out.contains("已收敛并冻结"));
    let state = read_state(&store, &slug);
    assert_eq!(state.phase, "frozen");
    assert_eq!(state.meta["outcome"], "converged");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn get_returns_only_changes_after_cursor() {
    let (store, root) = test_store("get-cursor");
    let slug = open(&store, None);
    let first = dispatch(
        &store,
        &json!({"action": "get", "slug": slug, "agent": "codex"}),
        "codex",
    )
    .unwrap();
    assert!(first.contains("增量 issue: 0"));
    let spoofed = dispatch(
        &store,
        &json!({"action": "get", "slug": slug, "agent": "codex"}),
        "hermes",
    )
    .unwrap_err();
    assert!(spoofed.contains("YT_DEV_AGENT"));

    dispatch(
        &store,
        &json!({
            "action": "raise",
            "slug": slug,
            "agent": "hermes",
            "key": "term:consensus",
            "text": "术语要统一"
        }),
        "hermes",
    )
    .unwrap();
    let second = dispatch(
        &store,
        &json!({"action": "get", "slug": slug, "agent": "codex"}),
        "codex",
    )
    .unwrap();
    assert!(second.contains("增量 issue: 1"));
    assert!(second.contains("term:consensus"));

    let third = dispatch(
        &store,
        &json!({"action": "get", "slug": slug, "agent": "codex"}),
        "codex",
    )
    .unwrap();
    assert!(third.contains("增量 issue: 0"));
    assert_eq!(read_state(&store, &slug).cursors["codex"], 2);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn get_does_not_skip_changes_hidden_by_output_limit() {
    let (mut store, root) = test_store("get-truncated");
    store.max_items = 3;
    let slug = open(&store, None);
    for (key, text) in [
        ("code:a:1", "one"),
        ("code:a:2", "two"),
        ("code:a:3", "three"),
        ("code:a:4", "four"),
    ] {
        dispatch(
            &store,
            &json!({
                "action": "raise",
                "slug": slug,
                "agent": "hermes",
                "key": key,
                "text": text
            }),
            "hermes",
        )
        .unwrap();
    }
    let first = dispatch(
        &store,
        &json!({"action": "get", "slug": slug, "agent": "codex"}),
        "codex",
    )
    .unwrap();
    assert!(first.contains("增量 issue: 4"));
    assert!(first.contains("另有 1 条未展开"));
    assert_eq!(read_state(&store, &slug).cursors["codex"], 4);
    let second = dispatch(
        &store,
        &json!({"action": "get", "slug": slug, "agent": "codex"}),
        "codex",
    )
    .unwrap();
    assert!(second.contains("code:a:4"));
    assert_eq!(read_state(&store, &slug).cursors["codex"], 5);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn render_failure_is_reported_as_warning_after_state_commit() {
    let (mut store, root) = test_store("render-warning");
    std::fs::create_dir_all(&root).unwrap();
    let blocked = root.join("blocked");
    std::fs::write(&blocked, "not a directory").unwrap();
    store.render_root = blocked;
    let out = dispatch(
        &store,
        &json!({
            "action": "open",
            "topic": "Render Warning",
            "participants": ["pi", "codex"]
        }),
        "pi",
    )
    .unwrap();
    assert!(out.contains("账本已提交"));
    assert!(out.contains("只读渲染"));
    assert!(store
        .state_root
        .join(slugify("Render Warning"))
        .join("state.json")
        .is_file());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn repeated_ack_for_same_version_is_idempotent() {
    let (store, root) = test_store("ack-idempotent");
    let slug = open(&store, None);
    let args = json!({
        "action": "ack",
        "slug": slug,
        "agent": "codex",
        "version": 1,
        "verdict": "accept"
    });
    dispatch(&store, &args, "codex").unwrap();
    let second = dispatch(&store, &args, "codex").unwrap();
    assert!(second.contains("幂等"));
    let state = read_state(&store, &slug);
    assert_eq!(state.version, 1);
    assert_eq!(state.acks.len(), 1);
    let _ = std::fs::remove_dir_all(root);
}
