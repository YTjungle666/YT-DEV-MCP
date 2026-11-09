"""Nudge the model to use yt-dev tools, at the moment code work actually starts.

The yt-dev MCP publishes tool schemas and nothing else — it cannot inject prompt
text — and its tools are deferred, so nothing makes the model reach for them.
This plugin supplies the missing presence in layers:

L0  first turn whose message looks like code work  -> inject
L1  first edit/build tool call of the session      -> arm, inject on the next
    pre_llm_call (the turn where dev_gate/dev_review actually matter)
L2  after a context compaction            -> re-arm (the block was in the
    compacted history), injected on the next pre_llm_call
L3  every N turns on a coding session     -> blind fallback, if compaction is
    not the thing that lost the block

Silent otherwise: no "not applicable" line, no nudge on chat/ops sessions.
"""

from __future__ import annotations

import re
from collections import OrderedDict

NUDGE = """<yt_dev_routing>
yt-dev MCP 可承担代码工作流（工具 deferred，先 tool_search("yt-dev") 再调）：
- 有计划 ~/Plan/<项目>：dev_plan 读状态；新项目 dev_flow init 走 plan→execute→review→gate→release→publish。
- 没计划：dev_gate / dev_review / dev_release / dev_publish / dev_worker 直接传 path=<仓库绝对路径>。
</yt_dev_routing>"""

DEFAULT_EVERY_N = 20
_CAP = 1000

# Coding intent in the user's own words (L0): broad on paths/verbs, narrow enough
# to miss 闲聊 and pure ops questions.
_CODE_HINTS = re.compile(
    r"(~/|/home/|Cargo\.toml|package\.json|pyproject|tsconfig|仓库|代码|源码|重构|实现|改|新增|"
    r"修复|报错|编译|单测|测试|门禁|发版|patch|commit|git |worker|"
    r"dev_(flow|gate|review|release|publish)|\.(rs|py|ts|tsx|js|sh|go|toml)\b)",
    re.IGNORECASE,
)

# Tools that write code (L1), matched after any ``mcp__<server>__`` prefix.
_EDIT_TOOLS = frozenset(
    {"write_file", "patch", "bulk_replace", "apply_patch", "edit_file", "str_replace", "multi_edit"}
)
_BUILD_CMD = re.compile(
    r"\b(git (commit|push|merge|rebase)|cargo (build|test|clippy|fmt)|(npm|pnpm|yarn) (run|test)|"
    r"pytest|go (build|test)|make|just|cmake --build)\b"
)


def _touches_code(tool_name: str, args: dict) -> bool:
    if tool_name.split("__")[-1] in _EDIT_TOOLS:
        return True
    cmd = args.get("command")
    return isinstance(cmd, str) and bool(_BUILD_CMD.search(cmd))


def register(ctx) -> None:
    sessions: "OrderedDict[str, dict]" = OrderedDict()

    def state(session_id: str) -> dict:
        key = session_id or "unknown"
        st = sessions.get(key)
        if st is None:
            st = sessions[key] = {"turn": 0, "coding": False, "first": False, "mid": False, "armed": False}
        sessions.move_to_end(key)
        while len(sessions) > _CAP:
            sessions.popitem(last=False)
        return st

    def every_n() -> int:
        try:
            return max(0, int(ctx.get_config("reinject_every_n", DEFAULT_EVERY_N)))
        except Exception:
            return DEFAULT_EVERY_N

    def pre_tool_call(tool_name: str = "", args=None, session_id: str = "", **_kw):
        st = state(session_id)
        if not (st["armed"] or st["mid"]) and _touches_code(tool_name, args or {}):
            st["armed"] = st["coding"] = True
        return None

    def post_compaction(session_id: str = "", old_session_id: str = "", **_kw):
        st = state(session_id)
        if old_session_id:
            st["coding"] = st["coding"] or bool(sessions.get(old_session_id, {}).get("coding"))
        if st["coding"]:
            st["armed"] = True
        return None

    def pre_llm_call(session_id: str = "", is_first_turn: bool = False, user_message=None, **_kw):
        st = state(session_id)
        st["turn"] += 1
        if isinstance(user_message, str) and _CODE_HINTS.search(user_message):
            st["coding"] = True
        inject = False
        if st["armed"]:
            st["armed"] = False
            if not st["mid"]:
                inject = st["mid"] = True
        if not inject and is_first_turn and st["coding"] and not st["first"]:
            st["first"] = inject = True
        n = every_n()
        if not inject and n and st["coding"] and st["turn"] % n == 0:
            inject = True
        return {"context": NUDGE} if inject else None

    ctx.register_hook("pre_tool_call", pre_tool_call)
    ctx.register_hook("post_compaction", post_compaction)
    ctx.register_hook("pre_llm_call", pre_llm_call)
