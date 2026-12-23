# DOMAIN_MODEL.md

日期：2026-12-23
状态：工程规格初稿（对应 Design v3；未验证的 Git 行为标 [待实测]）
范围：Basaka v0.1（Claude Code only）

## 1. 术语与不变量

| 术语 | 定义 |
|---|---|
| Repository | 一个 Git 仓库（工作树根 + 公共 git 目录） |
| Commit | Git 提交对象 |
| Ref | Branch / Tag / Remote-tracking ref（**不含 HEAD**） |
| Worktree | 一个本地检出目录：独立的 HEAD、Index、WorkingTree，共享 `.git` 对象库 |
| Lane | Git Canvas 上的视觉轨道；**派生数据**，指向 Ref 和/或 Worktree |
| Conversation | 人与 agent 的对话上下文（可 resume；UI 称"对话"） |
| Session | provider 侧会话身份（provider session id），挂在 Conversation 上 |
| Run | 一次具体的 agent 进程执行（PTY 启动到退出）；UI 称"运行" |
| MergeGate | 合并请求：预检快照、状态与执行结果 |
| Event | 引擎产生并追加到日志的状态事件 |

不变量：

- I1：**HEAD 属于 Worktree**，每个 worktree 有独立 HEAD（符号引用或 detached）。
- I2：**HEAD 不是 Ref**；Ref 只指 Branch / Tag / Remote ref。
- I3：同一本地分支默认同时只能被一个 worktree 检出（git 的限制）[待实测 git 版本行为]。
- I4：**Lane 不持久化**为实体；`lane_key` 由后端规则确定性生成；用户显示配置单独持久化。
- I5：Conversation / Session / Run 是三个不同生命周期的对象，不合并。
- I6：子代理（subagent）不作为 Conversation/Run 持久化；只在观测到父 Run 的子代理活动时作为可展开子项展示。
- I7：UI 不暴露 Session、Run 术语；只显示"对话""运行中/已结束"。
- I8：所有状态变更由引擎写事件产生，前端不推断。
- I9：所有 Git 写操作都在引擎内部走"重新扫描 → 快照校验 → 操作 → 校验/刷新"流程，不信任缓存快照。

## 2. 实体定义

字段为概念定义；Rust 结构体与 JSON 字段名在实现时以 `basaka-core` 为准，事件 schema 见 EVENT_SPEC.md。

### 2.1 Repository
```
Repository {
  id: RepoId              // 稳定 id（例如 common_dir 规范路径的 hash）
  root_path: Path         // 主工作树根（bare 时为空）
  git_dir: Path           // 该 worktree 的 .git 目录
  common_dir: Path        // 公共对象库目录
  is_bare: bool
  is_unborn: bool         // 尚无任何提交 [待实测 空仓库各命令行为]
  git_version: String
  opened_at: Timestamp
}
```

### 2.2 Commit
```
Commit {
  oid: Sha
  parents: Vec<Sha>
  author_ts: i64
  committer_ts: i64
  subject: String
  refs: Vec<RefName>      // 指向该提交的本地/远端分支与 tag（派生的展示信息）
}
```

### 2.3 Ref
```
Ref {
  name: RefName                    // refs/heads/main, refs/tags/v1, refs/remotes/origin/main
  kind: Branch | Tag | Remote
  target_oid: Sha
  peeled_oid: Option<Sha>          // annotated tag 指向的提交 [待实测 剥离规则]
}
```
HEAD 不出现在 Ref 列表中。

### 2.4 Worktree
```
Worktree {
  id: WorktreeId
  repo_id: RepoId
  path: Path                       // 工作目录（主工作树为 root_path）
  git_dir: Path                    // .git/worktrees/<name>
  is_main: bool
  locked: bool
  prunable: bool                   // 目录丢失但元数据残留
  head: HeadState
  index_state: IndexState
  working_state: WorkingState
  branch_checked_out: Option<RefName>
}

HeadState = Branch { ref_name, oid } | Detached { oid } | Unborn { ref_name }

IndexState {
  staged_count: u32
  conflicted_count: u32            // unmerged 阶段条目
}

WorkingState {
  unstaged_count: u32
  untracked_count: u32
  dirty: bool                      // staged || unstaged || untracked || conflicted
}
```
说明：`staged/unstaged/untracked` 计数来自 `git status --porcelain=v2 -z --branch` 解析 [待实测 各状态码映射]，用于 UI 显示与 MergeGate 快照。

### 2.5 Lane（派生 + 覆盖配置）
```
LaneKey = "wt:<worktree_id>" | "ref:<ref_name>" | "wt:<worktree_id>+ref:<ref_name>"

Lane {                             // 运行时派生，不落库
  key: LaneKey
  repo_id: RepoId
  ref_name: Option<RefName>        // 关联的分支/tag
  worktree_id: Option<WorktreeId>
  tip_oid: Option<Sha>
  display: LaneDisplay             // 由 LaneDisplayConfig 覆盖后的结果
}

LaneDisplayConfig {                // 持久化在 .basaka/project.json（仓库外或 gitignore）
  key: LaneKey
  title: Option<String>
  color: Option<String>
  order: Option<i32>
  hidden: bool
}
```
派生规则（实现时可调，但必须确定性）：
- 每个 worktree 产生一个 `wt:<id>` lane（main worktree 亦同）；
- 没有 worktree 的本地分支可产生 `ref:<name>` lane；
- worktree 检出的分支与其 worktree lane 合并为 `wt:<id>+ref:<name>`；
- 隐藏的 remote/tag 默认不产生独立 lane，仅在节点上标注。

### 2.6 Conversation / Session / Run
```
Conversation {
  id: ConversationId
  repo_id: RepoId
  kind: Top | Lane
  provider_id: String              // "claude"（v0.1 只有 claude）
  provider_session_id: Option<String>  // 最近一次绑定的 provider 会话 id
  worktree_id: Option<WorktreeId>  // Top 可为空；Lane 必有
  title: String
  state: ConversationState         // Active | Idle | Archived
  created_at, last_active_at: Timestamp
}

Session {                          // provider 侧会话身份记录
  provider_session_id: String
  conversation_id: ConversationId
  provider_id: String
  created_at: Timestamp
  resumable: bool
}

Run {
  id: RunId
  conversation_id: ConversationId
  worktree_id: WorktreeId
  pid: Option<u32>                 // 进程存活信息，重启后重新探测
  state: RunState
  observation: ObservationLevel
  started_at: Option<Timestamp>
  ended_at: Option<Timestamp>
  exit_code: Option<i32>
}
```

约定：
- 新建对话：先在引擎创建 Conversation，启动进程产生 Run；provider 返回/记录 session id 后写 `session.bound`。
- resume：同一 Conversation 新增一个 Run，`session.resumed`。
- 崩溃/重启：旧 Run 标 Failed/Archived，新 Run 或 resume 视用户选择。
- **ObservationLevel**：`FullHook` > `Transcript` > `PtyTitle` > `LaunchOnly`；降级/恢复写事件。

### 2.7 AgentProfile（v0.1 仅 Claude Code）
```
AgentProfile {
  id: String                       // e.g. "claude-default"
  provider_id: "claude"
  model: Option<String>            // 可空 = 用 CLI 默认
  extra_args: Vec<String>          // argv 追加，不经 shell
  env: BTreeMap<String, String>    // 如配置目录覆盖，值待实测
  isolation: Option<IsolationMode> // 可空 = 继承引擎默认（isolated）
}

IsolationMode = isolated | shared
```
- `isolated`（A，默认）：每 conversation 独立 Claude 配置目录
  `<BASAKA_HOME>/conversations/<conversation_id>/claude`；可写 provider env
  settings 与 trust seed。
- `shared`（B，兜底）：复用用户真实 Claude 配置目录（`CLAUDE_CONFIG_DIR` 或
  `~/.claude`）；adapter 不写入该目录，仅动态注入 env 与 `--settings` hook 配置。
  引擎默认值可由 `BASAKA_ISOLATION` / `basaka-engine --isolation` 设置。
- 导入（`basaka import` / RPC `import.plan`、`import.apply`）只作用于 A 模式
  隔离目录：可选复制用户全局 `CLAUDE.md`、`skills/`、`settings.json`（`env` 始终
  排除，`hooks` 默认排除）。

### 2.8 MergeGate
```
MergeGate {
  id: MergeGateId
  repo_id: RepoId
  source_ref: RefName              // 源分支
  source_oid: Sha                  // 预检时源 tip
  target_ref: RefName              // 目标分支
  target_oid: Sha                  // 预检时目标 tip
  merge_base: Sha
  strategy: MergeStrategy          // MergeCommit | FastForward | Squash
  snapshot: PreflightSnapshot      // 见 GIT_ENGINE_SPEC.md §6
  state: MergeGateState
  created_at, updated_at: Timestamp
  approved_by: Option<String>      // v0.1: "human"
  result_oid: Option<Sha>
  failure: Option<MergeFailure>
}
```

### 2.9 预留（v0.1 不建表）
Task、Review、Project、Member、Message。

## 3. 状态机

### 3.1 RunState
```
Created → Starting → Running
Running → WaitingForInput | NeedsReview | Completed | Failed
Completed | Failed → Archived
Starting | Running → Failed
```
- 转换来源：引擎进程状态（spawn/exit）+ 适配层归一化事件。
- UI 投影：Working / NeedsYou / Idle / Done / Blocked（附 ObservationLevel）。

### 3.2 ConversationState
`Active → Idle → Archived`；Idle 可回 Active（resume 成功）；Archived 可选恢复。

### 3.3 MergeGateState
```
Draft → Preflight
Preflight → Conflict | Stale | Ready
Ready → Approved → Merging → Merged | Failed
Ready | Approved → Stale           // 校验失败
Preflight | Ready | Approved → Cancelled
Preflight | Ready | Approved → Rejected
Merging → Recovered → (Ready | Failed | Stale)   // 中断恢复
```
终止态：Merged、Failed、Cancelled、Rejected、Stale（需新预检或取消）。

## 4. 关系图

```
Repository 1─* Commit
Repository 1─* Ref ──(target)──▶ Commit
Repository 1─* Worktree ──(HEAD)──▶ Commit | Branch Ref(unborn)
Worktree 1─* Run
Worktree 0..1─* Conversation(optional)
Conversation 1─1 Session(当前)    Conversation 1─* Run
Lane(派生) ─▶ Ref | Worktree
MergeGate ─▶ source Ref / target Ref / snapshot
```

## 5. 持久化边界

- 持久化于 `.basaka/`（默认放在仓库外用户数据目录，按 repo id 分目录；或仓库内 `.basaka/` 且加入 `.git/info/exclude`——默认选前者，待定项见 MVP_SCOPE）：
  - Event 日志（SQLite）、投影状态、Conversation/Session/Run 索引、LaneDisplayConfig、AgentProfile、MergeGate 记录。
- 引擎用户数据（`BASAKA_HOME` 或平台 app-data 目录）：
  - 隔离模式 A 的每 conversation Claude 配置目录：`conversations/<conversation_id>/claude`；
  - Auto-memory 基线：`conversations/<conversation_id>/memory-baseline.json`
    （相对路径 -> SHA-256，仅哈希不存内容）；支持
    `memory.list_changes` / `memory.apply_to_user` 审阅后写回用户区域。
- **不持久化**：Lane 本身、Commit/Ref/Worktree 的 Git 状态（每次从 Git 扫描）。
- 子代理不入库。

## 6. 待实测

- `git worktree` 在空仓库（unborn HEAD）上的行为。
- 各 git 版本的 worktree `--porcelain` 输出格式与状态码。
- provider session id 在 hook/transcript 中的出现时机与字段。
