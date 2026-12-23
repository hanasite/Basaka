# Phase 2 Notes — verified facts, decisions, pending items

日期：2026-12-24
范围：Phase 2（Claude Code adapter + PTY + session + isolation/import/memory）

本文件汇总 Phase 2 实现实际依赖的探针事实（详见
`docs/spikes/2026-12-23-claude-code-probe.md`）、代码已决定的开放项，以及仍标
`[pending verification]` 的假设。

## 1. 已验证并直接使用的探针事实（Claude Code 2.1.357）

- `CLAUDE_CONFIG_DIR=<dir>` 完全隔离 transcript / settings / memory，且不读取
  `~/.claude/settings.json`；认证来自 provider `env` 块（cc-switch 本地代理
  `ANTHROPIC_BASE_URL` + `ANTHROPIC_AUTH_TOKEN` 等）。
- `--settings <file>` 是增量合并：项目 `.claude/settings.json` 与 `--settings`
  的 hooks 都执行；仅含 hooks 的 `--settings` 不会覆盖 provider env。
- `--session-id <uuid>` 固定 session id；`--resume <id>` 保持同一 id 并追加同一
  transcript；`-p` 模式也写 transcript。
- 可靠 hook 事件（10 个）：SessionStart、UserPromptSubmit、PreToolUse、
  PostToolUse、PostToolUseFailure、PermissionRequest、SubagentStart、SubagentStop、
  Stop、SessionEnd。`Notification` 不可靠，未使用。
- Hook 子进程继承 `CLAUDE_CODE_SESSION_ID` 与 claude 进程 env；每次 hook 额外耗时
  ~300–400 ms。
- Transcript 路径：`<CLAUDE_CONFIG_DIR>/projects/<cwd-slug>/<session-id>.jsonl`；
  slug 规则为 cwd 绝对路径中每个非 ASCII 字母数字字符替换为 `-`（保留大小写）；
  记录类型按白名单 `user`/`assistant`/`system` 解析。
- Auto-memory 路径：`<CLAUDE_CONFIG_DIR>/projects/<cwd-slug>/memory/`（按 cwd
  slug，不是 git 根）；条目为 `MEMORY.md` 索引 + 带 frontmatter 的 `.md` 文件。
- 交互 PTY（Windows ConPTY）需要在 `<CLAUDE_CONFIG_DIR>/.claude.json` 预置
  `hasCompletedOnboarding: true` 与 `projects["<正斜杠路径>"].hasTrustDialogAccepted: true`，
  否则 trust 对话框阻塞启动。ConPTY 启动时发出 `ESC[6n`，需回 `ESC[1;1R`。
- Windows 交互模式默认 `auto` 权限模式；Ctrl-C 语义：空闲双击退出、运行中单击仅
  中断当前 turn；`/exit` 干净退出（`SessionEnd.reason="prompt_input_exit"`）。

## 2. 本阶段代码决定的开放项

- **隔离模式**
  - A（默认，`isolated`）：每 conversation 独立目录
    `<BASAKA_HOME>/conversations/<conversation_id>/claude`；adapter 可写入
    `settings.json`（provider env）与 `.claude.json`（trust seed），hooks 写入同目录。
  - B（兜底，`shared`）：复用用户真实 Claude 配置目录（`CLAUDE_CONFIG_DIR` 或
    `~/.claude`）。**不写入**用户配置目录：跳过 `write_provider_settings` 与
    `ensure_trust_seed`，hook settings 写到 Basaka 侧的 scratch 目录并以
    `--settings` 传入；provider env 仅动态注入子进程环境。profile 级
    `AgentProfile.isolation` 覆盖 `RunManagerConfig.isolation`；引擎默认值可由
    `BASAKA_ISOLATION` 或 `basaka-engine --isolation isolated|shared` 设置。
  - B 模式风险：会话、transcript 与 auto-memory 出现在用户日常区域（按 worktree
    cwd slug 隔离）；不会导入/回写记忆（`memory.*` 返回空/报错）；用户需自行信任
    worktree 路径（不写 trust seed）。
- **`basaka import`**
  - 选择性复制用户全局 `CLAUDE.md`、`skills/`、`settings.json` 到 conversation 的
    隔离配置目录。默认 dry-run 列出 create/overwrite/unchanged，`--apply` 显式写入。
  - `settings.json` 排除 `env`（启动时动态读取，绝不持久化到导入结果）与 `hooks`
    （默认排除，`--include-hooks` / `include_hooks=true` 可复制）。计划/报告只列
    key 名与路径/字节数，不含值。
  - 同时提供 RPC `import.plan` / `import.apply`（shared 模式返回业务错误）。
- **Auto-memory 待审变更**
  - conversation 创建（及每次 run 启动前）在
    `<BASAKA_HOME>/conversations/<conversation_id>/memory-baseline.json` 保存
    `projects/<slug>/memory/` 的基线（相对路径 -> SHA-256，仅哈希，不存内容）。
  - `memory.list_changes(conversation_id)` 返回相对基线的 added/modified 列表；
    run 结束时若存在待审变更则追加 `memory.changed` 事件。删除不计入待审列表。
  - `memory.apply_to_user(conversation_id, paths)` 默认 dry-run，`apply=true` 才把
    确认的变更文件复制回用户 `<config-dir>/projects/<slug>/memory/`，并把对应
    基线条目更新为当前哈希。仅接受当前待审列表中的相对路径（拒绝绝对路径、`..`、
    反斜杠等）。shared 模式无待审变更，apply 返回业务错误。
- **Hook 命令路径**
  - hook 设置里只写 shim 的裸文件名（`basaka-hook hook-forward`；Windows
    `basaka-hook.exe hook-forward`），shim 所在目录通过 `HookWiring.shim_dir`
    由 adapter 在 `LaunchPlan.env` 中 prepend 到子进程 `PATH`。命令行不含路径、
    无需任何 shell 引号，PowerShell 与 POSIX shell 行为一致，含空格/单引号路径
    天然安全。
  - `BASAKA_HOOK_BIN` 为相对路径时按引擎 cwd 解析为绝对目录再 prepend；裸名
    （无父目录）或显式 `RunManagerConfig.hook_command` 覆盖不注入 PATH，调用方
    自备 PATH/写法。
  - shim 文件名含空白时拒绝启动该 run（无法无引号表达）；目录含 `PATH` 分隔符
    时返回 INTERNAL 错误。
- **Service / CLI**
  - v0.1 本地服务保持 loopback TCP HTTP（`127.0.0.1`，bearer token，Host/Origin 校验）；
    命名管道/Unix socket 未实现。
  - `run.stop`：发送一次 Ctrl-C，等待 `stop_grace`（默认 1.5 s）后杀进程树
    （Windows `taskkill /T /F` + 直接 kill 兜底；Unix `kill(-pid, SIGKILL)`）。
- **观测与事件**
  - `session.output` 节流：250 ms（≤4/s），4000 字符摘要，待发缓冲上限 32 KiB。
  - `memory.changed` 作为 `Engine` 来源事件加入 EVENT_SPEC §3.4。

## 3. 真实 Claude Code 端到端验收（2026-12-24）

命令：`cargo test -p basaka-engine --test real_claude -j 2 -- --ignored --nocapture`
（Claude Code 2.1.357，cc-switch 本地代理，短 prompt `Reply with exactly: PONG`）。

结果：`real_claude_smoke ... ok`（约 12 s）。

- 隔离 A：临时 `BASAKA_HOME` + 临时 repo/worktree；`CLAUDE_CONFIG_DIR` 指向
  `<BASAKA_HOME>/conversations/<conv>/claude`；未写真实 `~/.claude`。
- 首次失败项与修复：hook 命令使用 Windows 反斜杠路径，在 Claude Code 调用的
  bash 下被吞掉（`/usr/bin/bash: command not found`）→ 已改为正斜杠。
- 通过项：
  - Hook 驱动状态：`hook:session_started` → `waiting_for_input`，提交 prompt 后
    `hook:turn_started` → `running`，`hook:turn_completed` → `needs_review`。
  - session id 预分配并绑定（`session.bound`），transcript 写入
    `projects/<slug>/<session-id>.jsonl`，用 `parse_transcript_jsonl` 解析到
    assistant 文本 `PONG`。
  - `memory.list_changes` 初次为空；写入合成 memory 文件后列出 added；dry-run
    不写用户目录；`apply=true` 复制到临时用户配置目录并清空待审列表。
  - `run.stop` 后进程死亡；再次 `run.start` 发出 `session.resumed` 且保持同一
    session id，resume 的 `SessionStart` hook 使 run 回到 `waiting_for_input`。
- 真实环境说明：测试把 `BASAKA_USER_CLAUDE_SETTINGS` 指向真实
  `~/.claude/settings.json`（只读 provider env），把 `CLAUDE_CONFIG_DIR` 覆盖为
  临时目录，避免触碰真实用户目录；临时目录与进程均在测试结束清理。

## 4. 仍为 [pending verification]

- Windows 进程树终止未使用 Job Object（`taskkill /T /F` + 直接 kill 兜底）；
  root 已退出后 `taskkill` 无法遍历其子进程的窗口是否由 ConPTY/portable-pty
  清理兜底，需要 Job Object 加强保证。
- 裸命令名经 `PATH` 解析：2026-12-24 最终修复波后两种宿主环境均复测通过——
  默认 Git Bash（`SHELL=/usr/bin/bash`）与 `SHELL` 未设置（Windows 默认
  PowerShell hook 路径）；hook 不再出现在命令行里，也不依赖 shell 引号。
- `CLAUDE_PROJECT_DIR` 在子目录启动时的取值；hook 的 JSON stdout 决策协议；
  `async`/`timeout`/`shell` 字段。
- `--settings` 与用户级 `CLAUDE_CONFIG_DIR/settings.json` 的精确冲突优先级、
  数组型设置合并规则。
- 共享隔离模式（B）与真实交互式 Claude Code 的组合未实测：用户真实
  `~/.claude.json` 对新 worktree 的 trust 对话框可能阻塞启动；session/记忆会写入
  用户日常区域。测试仅使用临时 `CLAUDE_CONFIG_DIR` 验证不写入、动态 env/hook
  生效与运行闭环。shared 模式显式设置 `CLAUDE_CONFIG_DIR=<shared dir>`；当它等于
  用户 `~/.claude` 时是否仍触发 "CLAUDE.md/rules no longer load" 提示 [pending verification]。
- slug 规则对中文/非 ASCII 路径与超长路径的行为；`.tree-cache.json` 生成时机。
- `--fork-session`、跨 cwd resume、`--session-id` 与已存在 id 冲突；`summary`/
  `compact` 产生的 transcript 记录类型。
- 交互模式 ESC/resize/suspend、cc-switch 代理离线时的失败表现。
- `memory.changed` 仅报告 added/modified：agent 删除 memory 文件不会进入待审列表。
- 共享模式若 worktree 路径 slug 与现有基线不同（如迁移工作树），基线会按新 slug
  重采。
