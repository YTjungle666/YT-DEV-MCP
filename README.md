# YT-DEV-MCP

个人代码工作流的 MCP server（stdio、单二进制、无异步运行时）。分两层：**能力层**（门禁、评审、发版预检、上传、codex worker）每个都能对任意 git 仓库单独用，只要给仓库路径；**编排层**（计划、状态回写、`dev_flow`）在有 `~/Plan/<project>/PLAN.md` 时把这条「计划 → 分工执行 → 收口 → 发版」串成固定流程。

## 工具

能力层（输入是仓库路径 `path`，不读 PLAN.md，不需要登记项目）：

| 工具 | 作用 |
|---|---|
| `dev_gate` | 按仓库形态跑 fmt / clippy / test / build / make verify（仓库可用 `.yt-dev.toml` 自带步骤） |
| `dev_review` | 独立评审（强模型线），只看 diff，输出 verdict + findings |
| `dev_release` | 发布预检：目标分支、版本一致性、变更摘要、gitleaks 隐私扫描、osv-scanner 依赖漏洞、tag 命令预览 |
| `dev_publish` | 上传 GitHub：README/LICENSE 校验、密钥扫描门槛、`gh repo create`、main 分支保护 |
| `dev_worker` | codex worker 生命周期：`start` / `start_batch` / `status` / `list` / `kill` |

编排层（只有 PLAN 项目用）：

| 工具 | 作用 |
|---|---|
| `dev_projects` | 全局视图：每个项目的状态行、分支/脏文件/未推提交、活跃 worker、仓库路径 |
| `dev_plan` | 把 PLAN.md 解析成结构化状态（状态行、决策表、阶段进度、待办、下一步） |
| `dev_plan_update` | 定点写回计划：改状态行 / 勾一个步骤 / 追加 run 记录，返回 diff，匹配不唯一即拒写 |
| `dev_flow` | 规范流程入口：`init` / `status` / `step` / `advance`，阶段 plan→execute→review→gate→release→publish 顺序固定，可断点续跑 |
| `dev_deliberate` | 多 agent 增量评审：`open` / `get` / `raise` / `ack` / `converge`，按 issue key 去重，只回 cursor 之后的增量，轮次到顶时冻结并升级 YT；`open` / `converge` 只认 `[consensus] moderator`，`agent` 参数必须等于进程的 `YT_DEV_AGENT`（防冒充） |

关键约束（由 `~/.config/yt-dev/config.toml` 决定，缺键取内置默认，不是写在提示词里）：

- 一个 worker 只拿计划的一个切片（`scope`，按 `[limits] slice_max_chars` 硬截断，默认 4000 字符）；没有 PLAN.md 时切片降级为「按任务描述执行，范围自限」，不报错。并行用 `start_batch`（上限 `[limits] max_parallel`，默认 6），每个 worker 独立 `git worktree` + `<branch_prefix><id>` 分支。
- CPU/内存有硬上限：`systemd-run --user --scope` 的 `MemoryMax` / `CPUQuota`（`[limits] mem_mb` / `cpu_pct`，可按次覆盖），实测落在 cgroup 里。
- 磁盘有产物上限（不是看剩余空间）：run 日志/元数据 + worktree 的总占用受 `[limits] max_store_mb` 约束（默认 4096 MB，可按次覆盖），触顶时先按 `keep_runs` 保留最近若干 run，再删最旧的已结束 run，最后删其遗留 worktree；运行中的 worker 永不删。
- `kill` 只在显式调用时执行：先 SIGTERM 进程组，等 `[limits] kill_grace_secs`（默认 10s）再 SIGKILL。
- 扫描命中一律脱敏输出（前 4 字符 + 长度），密钥原文不进报告。
- `dev_publish` 默认 dry-run，license / README / 密钥任一不过就不推送；强推与删除永久禁用（这两项不开放配置）。
- `dev_release` 与 `dev_publish` 都要求当前分支等于 `[publish] branch`；分支不符直接拒绝，绝不自动重命名分支。
- `v*` tag 由 `.github/workflows/release.yml` 在干净 checkout 中构建、打包、生成 SHA256 与 release notes；上传 job 必须经过 GitHub `release` environment 人工批准。

## 并发与多 agent

同一份二进制可以给 1 到 N 个 agent 同时用：每个 agent 起自己的 stdio 进程、各自独立的请求，共享同一份 XDG 状态。并发安全靠下面四件事，不靠运气：

- **归属**：每个进程读 `YT_DEV_AGENT`（`pi` / `hermes` / `codex` / …）认领自己。它决定 run 的归属、`[limits] per_agent_max` 配额、`dev_deliberate` 的 actor，以及能不能当 moderator。没设时记作 `unknown`，`dev_deliberate` 直接报错拒绝。
- **准入**：`[limits] global_max_workers`（默认 6，含 pending 占位）是全局同时存活上限；`per_agent_max`（默认 0 = 关）、`global_mem_mb` / `global_cpu_pct`（默认 0 = 关）再按 agent 和总量卡一刀。超限立刻报错，不排队——调用方看到失败就该收手，而不是重试轰炸。
- **占位**：`start` / `start_batch` / `dev_flow step` 先在 L1 锁内写一条 `pending` 记录再拉进程，所以两个 agent 同一时刻发起也不会互相覆盖。`pending_timeout_secs`（默认 300）内没回填 pid 即作废，`startup_grace_secs`（默认 1800）保证 launcher 还活着时不误判。
- **活判定**：只有 `state ∈ {pending, running}` 且 pid 与 `/proc/<pid>/stat` 第 22 字段（starttime）都对得上才算活着，因此 pid 被复用后的残留记录不会被当成活 worker。dedup / prune / status / list / projects 共用这一条规则。

锁只有两把，顺序固定、绝不嵌套：**L1** 全局 `state.lock`（只做 run 记录、配额、占位，微秒级持有）→ **L2** per-repo `git.lock`（只护 `git worktree add/prune`，同仓库才争，大仓 checkout 在锁外）。`du`、cargo、codex、`gh` 一律在锁外跑。`publish.lock` 是 per-repo 的非阻塞锁，第二个发布者立即失败而不是排队。

协作约定：同一仓库**默认串行**（同一个主树不并行写），确需并行走 per-worker 分支 + 独立 worktree，合并按 PR 串行收口；要判断「这摊是不是已经有人在动」，看 `dev_projects` 的活跃 worker，而不是看残留的 worktree 目录。

## 配套提示词插件（可选）

`hermes-plugin/yt-dev-nudge/` 是一个 Hermes 插件（hooks-only，无工具）。MCP 本身没有任何 hook 能力，工具也是 deferred 的，没有这段提示时模型在长任务里基本不会想起它。注入分四层，目的是「只在该想起的时候出现，用不上时完全静默」：

| 层 | 触发 | hook |
|---|---|---|
| L0 | 首轮消息像代码活（路径、仓库、改/实现/测试/报错、工具名等） | `pre_llm_call` |
| L1 | 会话里第一次改代码或跑构建/测试/提交（`write_file`/`patch`/`bulk_replace`/`cargo test`/`git commit`…） | `pre_tool_call` 上膛 → 下一次 `pre_llm_call` 注入 |
| L2 | 上下文压缩后（提示词随历史被压掉的唯一真实场景，会话 id 轮换也认） | `post_compaction` 上膛 → 下一次 `pre_llm_call` 注入 |
| L3 | 代码会话每 N 轮（`reinject_every_n`，默认 20，0 = 关闭） | `pre_llm_call` |

闲聊/纯运维排查的会话一次都不注入；也不再要求模型回复「不适用」。提示词第一句是 `tool_search("yt-dev")`——工具是 deferred 的，不先加载 schema 就调不动。离线验证：`python3 hermes-plugin/yt-dev-nudge/tests/test_nudge.py`（假 `ctx` 跑 8 组断言，不花 turn）。

```sh
cp -r "$PWD/hermes-plugin/yt-dev-nudge" ~/.hermes/plugins/
hermes plugins enable yt-dev-nudge   # 改了插件内容后 enable 两次（disable+enable）触发网关重载
```

## 构建与安装

```sh
cargo build --release
./target/release/yt-dev-mcp --selftest     # 检查配置解析 + 必需二进制
./target/release/yt-dev-mcp --init-config  # 生成带注释的 config.toml（已存在则不覆盖）
```

多 agent 共用时，把二进制放到固定位置（本机是 `~/.hermes/bin/yt-dev-mcp`，从 `target/release` 复制），每个 agent 的 MCP 配置都指向它，并各自设自己的 `YT_DEV_AGENT`：

```sh
install -m755 target/release/yt-dev-mcp ~/.hermes/bin/yt-dev-mcp
hermes mcp add yt-dev --command "$HOME/.hermes/bin/yt-dev-mcp"
```

手写 `~/.hermes/config.yaml` 时注意：stdio 子进程只继承过滤后的环境，`PATH` 必须包含 `gitleaks`、`osv-scanner`、`cargo` 所在目录。

```yaml
mcp_servers:
  yt-dev:
    command: /home/you/.hermes/bin/yt-dev-mcp
    timeout: 900
    connect_timeout: 60
    env:
      PATH: ~/.local/bin:~/.cargo/bin:/usr/local/bin:/usr/bin:/bin  # 展开后的绝对路径
      YT_DEV_AGENT: hermes            # 每个 agent 写自己，run 归属与评审身份都靠它
```

同一个 agent 的 MCP schema 是会话启动时快照的：换过二进制或工具数变了要开新会话，光重启 server 不会让旧会话看到新工具。

## 配置

只有一个可调文件：`$YT_DEV_CONFIG_DIR/config.toml`（默认 `~/.config/yt-dev/config.toml`）。全部键可省略，省略就是内置默认；路径里的 `~/` 会展开；未知键忽略；改了下一次工具调用就生效，不用重启 MCP；解析失败会在 stderr 留一行并退回默认值。

```sh
./target/release/yt-dev-mcp --init-config   # 写出带注释的完整例子（已存在不覆盖）
```

| 段 | 管什么 |
|---|---|
| `[paths]` | 计划根目录、产物目录、projects.toml、worker/review prompt、gitleaks 规则、license 正文、CI 模板 |
| `[limits]` | 产物上限、并发准入（`global_max_workers` / `per_agent_max` / 全局 mem·cpu）、各项截断、锁超时、kill 宽限 |
| `[consensus]` | 多方评审的轮次上限、moderator（必须与 `YT_DEV_AGENT` 一致才可 `open` / `converge`）、账本子目录 |
| `[plan]` | PLAN.md 词汇表：文件名、阶段/验证/待办/下一步/约束段落标题、状态行前缀、决策编号前缀、仓库声明关键字 |
| `[worker]` | codex 可执行文件与参数、nice、分支前缀、worktree 目录、硬约束条目 `rules`、模板里的行数上限 |
| `[review]` | 评审可执行文件与参数（`{out}` 占位）、prompt 模板 |
| `[publish]` | 默认 license、主干分支名、CI 文件路径、remote 模板、required checks、admin 直推、可见性 |
| `[gate]` | 门禁 profile（`detect` 文件 + `steps`）与按项目覆盖 |
| `[selftest]` | 必需二进制与安装提示 |

加一种语言的门禁、或某个仓库的私有检查，只加配置不改代码：

```toml
[[gate.profiles]]
name = "go"
detect = ["go.mod"]
steps = [
  { cmd = ["go", "vet", "./..."] },
  { name = "test", cmd = ["go", "test", "./..."], full_only = true },
]

[gate.overrides]                       # 单项目覆盖所有 profile
demo = [{ name = "lint", cmd = ["make", "lint"] }]
```

`steps` 三个可选项：`name`（报告里的步骤名，省略用 cmd 第一个词）、`full_only`（只在 `scope=full` 跑）、`needs`（命中文件内容里必须出现的字样，比如 package.json 有没有 `"test"`）。

状态与产物（能力层只写 XDG，与 `~/Plan` 无关；有 PLAN 的项目额外用软链把 runs 挂回计划目录）：

```
~/.local/state/yt-dev/<repo-hash>/      # repo-hash = 规范化路径的 FNV-1a 16 hex
  meta.json                              # 原始仓库路径、首见/最后活动
  runs/<id>.{json,log}                   # worker run 元数据与 codex 原始输出
  actions/<kind>.json                    # dev_flow 的 review/gate/release/publish 记录（按 HEAD 对齐）
~/.cache/yt-dev/deliberations/<slug>/state.json # dev_deliberate 单一真源（默认 state_dir）
~/Plan/_deliberations/<slug>.md         # dev_deliberate 原子重写的只读人读渲染
~/.config/yt-dev/                        # 用户级配置（仓库级 .yt-dev.toml 覆盖它）
  config.toml        # 主配置
  projects.toml      # project → repo 路径显式映射（覆盖 PLAN.md 声明与同名目录启发式）
  gitleaks.toml      # 私有规则：家目录绝对路径 / 本地内网地址 / token 前缀 + allowlist
  worker-prompt.md   # 可选：覆盖 [worker] prompt，占位符 {project} {task} {scope} {slice} {plan_path} {rules} {mem_mb} {cpu_pct} {max_file_lines} {max_fn_lines}
  review-prompt.md   # 可选：覆盖 [review] prompt，占位符 {base} {task}
  LICENSE            # 可选：dev_publish 写进别的仓库的 license 正文
  ci.yml             # 可选：dev_publish 写进别的仓库的 CI 模板
<repo>/.yt-dev.toml                      # 仓库级覆盖：gate / publish / worker / limits 四段
```

仓库级 `.yt-dev.toml` 优先于用户级 config：拆件使用时不改用户配置也能让这个仓库自带门禁步骤与发布策略。强推、删分支、跳过密钥扫描、关分支保护这四类键在任何层级都不生效（写了只在 stderr 留一行）。

## 拆件用 vs 走流程

```sh
# 只跑门禁（任意仓库，不需要计划）
dev_gate        {"path": "/home/you/some-repo", "scope": "full"}
# 只评审当前 diff
dev_review      {"path": "/home/you/some-repo", "base": "HEAD~1"}
# 只做发版预检
dev_release     {"path": "/home/you/some-repo", "version": "0.4.0"}

# 计划项目走完整流程
dev_flow        {"action": "init", "project": "demo", "path": "/home/you/demo"}
dev_flow        {"action": "status", "project": "demo"}
dev_flow        {"action": "step", "project": "demo"}     # 推进一步
dev_flow        {"action": "advance", "project": "demo"}  # 连推到卡住为止
```

`dev_flow` 的阶段顺序固定：plan → execute → review → gate → release → publish。状态读 `PLAN.md` 的勾选，执行记录按当前 HEAD 记在 XDG，换 commit 即失效，所以中断后 `status` 能接着跑。`publish` 阶段默认只预览，`apply: true` 才真推。

计划文档形状（`dev_plan` / `dev_worker` 依赖它，标题词可在 `[plan]` 改）：


```
状态：vX（一句话结论）
| D1 | 已定结论 | 理由 |
## 硬约束 / ## 非目标 / ## 边界
### P0 骨架
- [ ] 一步能独立验收的活
## 下一步
```

## 语言与编译约定

这些是 worker prompt 里 `[worker] rules` 数组的条目（默认 12 条），不是代码：

- 新项目默认 Rust；已有源码的仓库沿用原语言，除非计划里明确写了重构/迁移。换语言不由 worker 决定，写进收尾说明交 YT。
- Rust 日常验证用 `cargo check` / debug `cargo build`，`--release` 收尾验一次；release 用 `opt-level = 3` + `lto = "thin"`，fat LTO 只留给 CI 发版。
- 取舍顺序：功能 > 性能 > 资源占用（CPU/内存/硬盘）；代码复杂度不作为约束，重构同此。
- 门禁零容忍：fmt 无差异、clippy 与构建零 warning、测试零失败、零 error。CI 里 `RUSTFLAGS=-D warnings` 兜住 build/test，`cargo clippy --all-targets -- -D warnings` 兜住 lint；用 `#[allow]`、`-A`、删测试或注释掉代码通过门禁不算完成。

同一份默认 rules 里还有两条通用硬约束：不许硬编码（路径/端口/上限/命令/URL 都从配置读并给默认值）、可扩展（多一种实现或多一个可调项只加配置或新模块，不改既有调用方）。改措辞、删一条、加一条只改 `[worker] rules`；改整体版式才动 `worker-prompt.md`。`dev_review` 的评审 prompt 同样会盯这两条。

`dev_gate` 的 rust profile 会读仓库的 `Cargo.toml`，发现 fat LTO 或 `opt-level = "z"/"s"` 时在报告顶部打 `hint:`（本仓实测：fat LTO 每次改行重链 7.8s，关掉 1.2s）。


本机全局加速（不是本仓必需）：`sccache` 作 `rustc-wrapper`、`mold` 作链接器，写进 `~/.cargo/config.toml`。坑：sccache 守护进程在 `$TMPDIR` 下建临时文件，而 agent 会话的 TMPDIR 每轮会变，直接用 `sccache` 会出现 `Failed to create temp dir` 让编译失败；用固定 TMPDIR 的包装脚本（`~/.local/bin/sccache-wrap`）。

## 依赖

外部二进制，缺了报错并给安装命令，不自动下载：`gitleaks`（隐私扫描）、`osv-scanner`（依赖漏洞）、`cargo`、`codex`、`git`，`dev_publish` 另需 `gh`。`dev_release` 的 `deep` 模式可选 `cargo-audit`。

## License

PolyForm Noncommercial License 1.0.0，见 `LICENSE`。派生自上游的部分沿用上游的 license。
