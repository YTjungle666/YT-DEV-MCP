"""Offline proof of the nudge's layering — no LLM turn, no gateway needed.

Run: python3 tests/test_nudge.py
"""

import importlib.util
import pathlib
import sys

_HERE = pathlib.Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("nudge", _HERE.parent / "__init__.py")
nudge = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(nudge)


class FakeCtx:
    def __init__(self, every_n=10):
        self.hooks = {}
        self.every_n = every_n

    def get_config(self, key, default=None):
        return self.every_n

    def register_hook(self, name, fn):
        self.hooks[name] = fn


class Hooks:
    """Unpacks to (pre_llm_call, pre_tool_call); .compact is post_compaction."""

    def __init__(self, hooks):
        self.hooks = hooks

    def __iter__(self):
        return iter((self.hooks["pre_llm_call"], self.hooks["pre_tool_call"]))

    @property
    def compact(self):
        return self.hooks["post_compaction"]


def build(every_n=20):
    ctx = FakeCtx(every_n)
    nudge.register(ctx)
    return Hooks(ctx.hooks)


def injected(fn, **kw):
    return bool(fn(**kw))


def turns(llm, tool, sid, msgs, tool_between=None):
    """Feed user messages; optionally a tool call before each turn. Returns inject flags."""
    out = []
    for i, msg in enumerate(msgs):
        if tool_between and i < len(tool_between) and tool_between[i]:
            tool(session_id=sid, tool_name=tool_between[i][0], args=tool_between[i][1])
        out.append(injected(llm, session_id=sid, is_first_turn=(i == 0), user_message=msg))
    return out


# 1. chat/ops session never gets the block, even past the every-N mark
llm, tool = build()
flags = turns(llm, tool, "chat", ["绍兴今天天气", "把 NAS 的日志发我", "记得提醒我交电费"] + ["继续"] * 9)
assert not any(flags), flags

# 2. coding first turn -> injects exactly once before the every-N mark
llm, tool = build()
flags = turns(llm, tool, "code", ["修一下 ~/YT-DEV-MCP 的 dev_gate bug"] + ["继续"] * 4)
assert flags[0] and flags.count(True) == 1, flags

# 3. lazy start: first turn is chat, first edit arms the next LLM call
llm, tool = build()
assert not injected(llm, session_id="s3", is_first_turn=True, user_message="看看今天几号")
assert tool(session_id="s3", tool_name="write_file", args={"path": "/tmp/a"}) is None
assert injected(llm, session_id="s3", user_message="继续")
assert not injected(llm, session_id="s3", user_message="继续")  # once per session

# 4. every-N fallback for a coding session; n=10 -> turns 1, 10
llm, tool = build(10)
flags = turns(llm, tool, "long", ["帮我重构 ~/x 这个仓库"] + ["继续"] * 9)
assert flags[0] and flags[9] and flags.count(True) == 2, flags

# 5. n=0 -> coding first turn only
llm, tool = build(0)
flags = turns(llm, tool, "zero", ["帮我改 Cargo.toml 里的版本"] + ["继续"] * 9)
assert flags[0] and flags.count(True) == 1, flags

# 6. sessions keep separate state
llm, tool = build()
assert injected(llm, session_id="a", is_first_turn=True, user_message="改一下 patch 工具")
assert injected(llm, session_id="b", is_first_turn=True, user_message="实现一个新命令")
assert not injected(llm, session_id="a", is_first_turn=True, user_message="继续")

# 7. which tool calls count as touching code
llm, tool = build()
assert tool(session_id="t", tool_name="mcp__yt_dev__dev_gate", args={}) is None
assert not injected(llm, session_id="t", is_first_turn=True, user_message="继续")
tool(session_id="t2", tool_name="terminal", args={"command": "git status"})
assert not injected(llm, session_id="t2", user_message="继续")
tool(session_id="t3", tool_name="terminal", args={"command": "cargo test --quiet"})
assert injected(llm, session_id="t3", user_message="继续")
tool(session_id="t4", tool_name="mcp__bulk_edit__bulk_replace", args={})
assert injected(llm, session_id="t4", user_message="继续")

# 8. compaction re-arms a coding session (and only a coding one)
h = build(0)
llm, tool = h
assert injected(llm, session_id="c", is_first_turn=True, user_message="改 dev_gate 的输出格式")
assert not injected(llm, session_id="c", user_message="继续")
assert h.compact(session_id="c", old_session_id="", kind="auto", reason="tokens") is None
assert injected(llm, session_id="c", user_message="继续")
assert not injected(llm, session_id="c", user_message="继续")  # armed once, consumed once
assert not injected(llm, session_id="chat2", user_message="今天几号")
h.compact(session_id="chat2")
assert not injected(llm, session_id="chat2", user_message="继续")
h.compact(session_id="c2", old_session_id="c")  # id rotation keeps the coding flag
assert injected(llm, session_id="c2", user_message="继续")

print("ok: 8 groups")

