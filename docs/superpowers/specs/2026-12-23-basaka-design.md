# Basaka 设计文档（v2 初稿）

日期：2026-12-23
状态：设计初稿（v2 在 v1 基础上拆分领域实体、补充事件系统与合并闸门校验）
许可：Apache-2.0

## 1. 概述

Basaka 是一个开源桌面工具：以**横向可拖动的 git 提交图为主界面**，同时管理 worktree、AI agent 会话、任务与消息。

愿景定位：**Git-native AI Development Environment**——Git 是主世界，Agent 是在 Git 世界里工作的参与者。

- 长期愿景：Git DAG 与 Agent 会话**双核心**；
- v1 构建顺序：**Git 优先**——先把图、worktree、合并冲突跑通，再把 agent 会话挂上去。

## 2. 意图与痛点

用 AI 写代码后，一个人同时推进多条分支（例如大创项目的单片机、前端、后端、服务器）成为常态。当前工具链的缺口：

- TUI 里的 Claude Code 看不到整个仓库的分支/工作区/会话全貌；
- git GUI（GitKraken、Fork、SourceTree、GitButler）有提交图，但没有 agent 会话；
- 并行 agent 工作台（Orca、Conductor、Vibe Kanban 等）有 worktree 隔离，但不以提交图为主界面，冲突与合并过程不可视；
- agent 编排框架（Gas Town、MCP Agent Mail）有消息和任务，但面向机器，缺少给人看的界面。

## 3. 定位

面向社区的开源产品。原因：

- 多智能体大势所趋；不同 LLM 能力差异明显，注定多模型终端并存：
  - DeepSeek：便宜、快、性价比高，覆盖约 80% 的编码场合；
  - Claude：编程强但贵，常规并发额度不够；
  - ChatGPT：防御性编程思维，适合审核；文生图与图理解第一梯队；
  - Gemini：自然语义与和人交流友好，适合需求对话与发散想法。
- 同一工作区里不同职能天然需要不同模型/agent（如论文与新闻报告由不同 agent 承担）。
- 多运行时兼容是基础能力，Agent-Agnostic：不绑定某个 CLI、模型或服务商；模型分工以可配置 profile 呈现，不写死角色表。

竞争定位：Orca 已覆盖 worktree 隔离、多 agent 启动、基础编排；Basaka 的差异点是**以提交图为主界面、冲突/合并的可视化决策、人类在环的闸门**。

用户分层：个人开发者（Solo，v1 聚焦）与小团队（Team，仅设计预留，不在 v1 实现；本地执行层与团队协调层分离）。

## 4. 范围

### 4.1 目标（v1）
1. 横向可拖动的提交图：分支即泳道；提交节点、父子关系、分支指针与时间顺序；节点点击出侧边栏详情，可展开为卡片。
2. HEAD 以真实文件系统为准：按 worktree 读取 HEAD，显示 dirty、detached、未推送状态。
3. 合并/冲突可视化：合并前预检（`git merge-tree --write-tree`）；冲突时两条轨道用虚线连接并高亮，列出冲突文件与会话/提交信息。
4. Worktree 管理：创建/删除 worktree，支持新分支与已有分支；轨道与 worktree/ref 建立关联。
5. Agent 会话：每条轨道可绑定一个 agent 主会话；支持启动、终止、状态监控、会话恢复（resume）。
6. 会话模型：顶层会话 + 分支会话；子代理不单列；会话隔离默认 A 模式（见 11）。
7. Diff 审阅与合并闸门（基础版）：分支 diff 审阅、冲突决策；三档策略：手动 / 半自动（AI 汇报、人审 AI 操作）/ 全自动（仅限最上层单次会话或单次需求周期）。
8. 多运行时架构：v1 只做 Claude Code 一个完整 adapter（hook + transcript + PTY 兜底）；Codex 只读验证。

**v1 验收目标**：一个开发者打开一个 Git 项目，创建两个 worktree，启动两个 agent，在同一个提交图中观察它们的提交与文件变化，审阅两边的修改，并安全地把其中一个分支合并回主分支。

### 4.2 非目标（v1 不做）
- 不重造 agent，不做"智能体团队"框架。
- 不做消息总线 UI、不做任务 DAG 实现（仅预留接口/数据结构）。
- 不做 VSCode 扩展实现（只按可移植约束设计架构）。
- 不做 Team Server、多人协作、权限审计。
- 不追求 GitKraken/Fork 全功能对齐（交互式 rebase、Git LFS、forge 深度集成等后置）。
- 不替 agent 维护子代理；子代理由父会话管理，Basaka 只观测。
- 不做安全沙箱（worktree 只提供工作区隔离）。
- 不做 OSC 7501 应答/解析、不做 ACP/native chat。

### 4.3 反目标（做了就算失败）
- 做成又一个只看不做的提交图浏览器。
- 做成又一个 worktree 管理器（与 Orca 正面同质）。
- 把消息总线做成假设 agent 会实时等待消息的"聊天室"。
- 把 Agent 聊天窗口做成产品主体，让 Git 图退化成背景。

## 5. 领域模型

| 实体 | 含义 | v1 |
|---|---|---|
| Repository | Git 仓库 | 是 |
| Commit | Git 提交对象 | 是 |
| Ref | Branch / Tag / HEAD | 是 |
| Worktree | 本地检出的工作目录，共享 .git 对象库，有自己的 HEAD、index、分支 | 是 |
| Lane | Git Canvas 中的视觉轨道，指向一个 Ref 和/或 Worktree | 是 |
| Session | Agent 会话（运行时进程的生命周期） | 是 |
| Agent | 执行程序及适配器（runtime + profile） | 是 |
| Event | 系统事件 | 是 |
| MergeGate | 合并请求、预检结果与执行状态 | 是 |
| Task | 开发任务 | 仅预留 |
| Review | 代码审核记录 | 仅预留（v1 以 MergeGate 内的审阅承载） |
| Project / Member | 团队组织单元 | 仅预留 |

关系约定（**不要把它们合并成一个对象**）：

```
Lane    → Ref / Worktree（视觉关联，可只指向其一）
Session → Worktree（会话挂在工作区上，不永久绑定 Branch）
Worktree → 检出某个 Branch 或 detached HEAD（有自己的 HEAD/dirty 状态）
Branch  → ref；同一分支默认同时只能被一个 worktree 检出
```

因此允许：一个 worktree 有多个会话；会话结束但 worktree 仍在；detached HEAD 的 worktree；同一分支在不同时间由不同 worktree 检出。

## 6. 状态机

所有状态变更必须有来源与时间戳，由引擎产生，前端不自行推断。

### 6.1 Session 状态
```
Created → Starting → Running
Running → WaitingForInput | NeedsReview | Completed | Failed
Completed / Failed → Archived
```
其中 UI 展示的观测状态（working / needs-you / idle / done / blocked）是 Running 及终态在界面上的投影，并附带观测等级。

### 6.2 MergeGate 状态
```
Draft → Preflight
Preflight → Conflict | Stale | Ready
Ready → Approved → Merging → Merged | Failed
（目标分支或源工作区变化时 Ready/Approved → Stale，需重新预检）
```

## 7. 事件系统

Basaka 是实时状态系统，所有模块围绕统一 Event Model 运转。事件是引擎的 append-only 日志，也是 UI 重连、引擎恢复、跨通道去重的依据。

### 7.1 事件信封
建议结构（正式实现以 JSON Schema 为准，带 schema 版本号）：
- `id`：事件唯一 id
- `type`：**带类型的枚举**（不是自由字符串）
- `version`：事件 schema 版本
- `ts`：时间戳
- `source`：产出通道（hook / transcript / pty / engine / git / user）
- `source_event_id`：来源事件原始 id（用于去重）
- `seq`：引擎日志自增序号（重放与断线重连）
- `repo_id` / `worktree_id` / `lane_id` / `session_id`：关联实体（可空）
- `correlation_id` / `causation_id`：关联链
- `payload`：按 type 类型化的内容

### 7.2 事件类型（v1 最小集合，示例）
- 会话：`session.created` / `session.started` / `session.state_changed` / `session.exited`
- 工作区：`worktree.created` / `worktree.removed`
- Git：`ref.updated` / `worktree.dirty_changed` / `worktree.head_changed`
- 合并闸门：`merge_gate.preflighted` / `merge_gate.conflict` / `merge_gate.stale` / `merge_gate.approved` / `merge_gate.merged` / `merge_gate.failed`
- 预留：`message.*` / `task.*`

### 7.3 处理规则
- 幂等与去重：去重 key 为 `(source, source_event_id)` 或 `(source, session_id, 类型, 时间窗口)`；同一状态变更被 hooks / transcript / PTY 多通道重复上报时只保留高优先级来源。
- 重放与恢复：客户端断线重连按 `seq` 续传；引擎重启后从日志恢复状态，并对 agent 进程做存活探测修正。
- 优先级：hook > transcript > PTY/标题解析；高优先级通道沉默超时后由低优先级补位（沿用 10.3）。
- 所有状态机转换写事件，不直接改状态表。

## 8. 用户流程（v1）

1. 打开一个仓库 → 显示提交图（分支泳道、HEAD、dirty）。
2. 点一条轨道 → 创建 worktree（新分支或已有分支）+ 选择 profile（runtime/model）→ 在该 worktree 启动会话（进入嵌入终端）。
3. 轨道上实时显示会话状态、HEAD、未推送/dirty。
4. 对顶栏的顶层会话说话 → 拆任务/派活（v1 可只做人类在界面上手动派）。
5. 在轨道上查看分支 diff（相对 start-from ref）→ 审阅/批注；冲突时图上虚线高亮。
6. 选择合并目标 → 预检 → 无冲突按策略合并 / 有冲突进入冲突决策面板（按 hunk 选 ours/theirs/AI 建议）。
7. 手动小改动：点轨道选「复用上次分支会话」「顶层会话直接改」「新建会话」。

## 9. 架构

```
┌──────────────────────────────────────────────┐
│  Web 前端（React + TS + Vite）                │
│  提交图 / 节点卡片 / 侧栏 diff / xterm       │
│  只依赖 PlatformBridge 接口，不直接调用 Tauri  │
└───────────────▲──────────────────────────────┘
                │ 本地 IPC（Unix socket / Named Pipe）或 127.0.0.1 + token
┌───────────────┴──────────────────────────────┐
│  basaka-engine（Rust，独立进程，唯一状态权威）│
│  git / worktree / PTY / hook 服务 /          │
│  适配层 / 会话 / 记忆 / 事件日志 / 合并闸门  │
└───────────────▲──────────────────────────────┘
                │ 子进程
     claude / codex CLI（PTY）+ hooks 回调
```

- **引擎唯一状态权威**：前端与未来的 VSCode 扩展只消费引擎状态与事件，不自行判断 Git 操作结果或维护另一套 Agent 状态。
- **引擎生命周期独立于 UI**：关闭 Desktop 后 agent 继续运行；VS Code 单独打开时可拉起或连接引擎；同一用户单实例，允许多个客户端连接。
- **前端平台桥接**：`PlatformBridge`（窗口控制、文件对话框、打开链接等）桌面端用 Tauri IPC 实现，VSCode 端用 postMessage/WebSocket 实现；UI 核心代码禁止 `@tauri-apps/api`。
- **VSCode 扩展（v1.1+）**：Companion Client，展示当前分支状态、Agent 状态、快速切换 worktree、当前文件 diff、审核提醒，不重复实现完整桌面端。
- **终端**：xterm.js + engine 侧 PTY 通道。

### 9.1 本地服务安全
- 只监听 loopback：优先命名管道 / Unix socket，HTTP/WebSocket 只绑 `127.0.0.1`；
- 握手需随机 token 鉴权（令牌文件仅当前用户可读），校验 Origin，不开放跨源 CORS；
- 不暴露到局域网，不做远程监听（SSH/远程后置）。

Cargo workspace：`crates/basaka-core`（领域模型与事件）、`crates/basaka-git`、`crates/basaka-agent`、`crates/basaka-hook`、`crates/basaka-engine`（本地服务，可独立运行）、`src-tauri`、前端目录。

## 10. 模块拆解与 v1 范围

| # | 模块 | 职责 | v1 |
|---|------|------|----|
| M1 | Git 引擎核心 | 读 DAG/ref/worktree/dirty；写操作；merge-tree 预检 | 是（操作支持 dry-run） |
| M2 | 轨道画布 | 横向时间轴、泳道、节点卡片、缩放平移、点选侧栏 | 是（渲染选型见 16） |
| M3 | HEAD 与工作区状态 | 按 worktree 读 HEAD、dirty、detached、未推送 | 是 |
| M4 | Git 操作与拖拽语义 | commit/amend/cherry-pick/merge/reset/worktree 增删 | 是（不做交互式 rebase） |
| M5 | Agent 适配层 | 声明式描述 + 可选 provider；事件归一化与裁决 | 是（仅 CC 完整） |
| M6 | 轨道-会话绑定 | Lane/Session/Worktree 关联；会话启动、状态、恢复 | 是 |
| M7 | 消息总线 | 1:1、1:多、全局；收件箱 + 注入点 | 仅预留 |
| M8 | 任务编排 | 分层任务 DAG；与 CC Task 工具同步 | 仅预留 |
| M9 | Diff 审核与合并闸门 | 分支 diff 审阅、冲突 hunk 决策、预检与过期校验、三档策略 | 是（核心） |
| M10 | 持久化与事件日志 | `.basaka/`：事件日志、会话索引、绑定关系、策略、预留任务/消息 | 是，放仓库外或 gitignore |
| M11 | 通知与其他 | 桌面通知、托盘、多仓库、遥测 | 后置 |

## 11. 适配层、会话与记忆

### 11.1 会话模型
- 两类会话实体：顶层会话（人机接口）、分支会话（绑定 worktree）；子代理不入库，作为运行时内部概念。
- 小改动三种入口：复用上次分支会话（resume）/ 顶层会话直接改 / 新建。
- 顶层会话默认新建（存 Basaka 会话区）；可选 resume 沿用日常对话。
- 会话隔离：
  - A（默认）：Basaka 自维护会话区（独立配置目录覆盖或 `--settings`），防止污染日常会话；日常配置可 `basaka import` 导入。
  - B（兜底）：共用日常配置，靠 worktree cwd 隔离。

### 11.2 记忆处理
按作用域分层：
1. 仓库内记忆（CLAUDE.md/AGENTS.md 等）：随分支走，主来源。
2. 用户全局记忆/配置（用户级 CLAUDE.md、skills、settings）：A 模式下首次 `basaka import` 选择性导入。
3. 自动记忆：A 模式下写在 Basaka 目录内，作为待审变更展示 diff，确认后写回日常；不做静默双向同步。
4. B 模式下记忆天然共享，代价是会话/记忆变更出现在日常区域。

### 11.3 适配层原则
- **统一内核事件模型**（对应第 7 节）：会话生命周期、状态、消息投递回执、任务事件。
- **适配器 = 声明式描述 + 可选能力插件**；必需的只有发现与启动；其余能力按 capability 声明，UI 按能力降级并如实标注观测等级。
- **多通道采集 + 归一化 + 优先级裁决**（借鉴 Orca）：hook 优先，沉默超时后由低优先级通道补位；按 session id 关联去重（去重 key 见 7.3）。

### 11.4 能力接口（core + 可选 provider）
Core：`id` / `displayName` / `detect()`（是否安装、版本）、`buildLaunch(profile, worktree)`（argv/env/cwd）、`capabilities`。

可选 provider：
- `HookProvider`：向配置写入 hook，回调本地 `basaka hook <event>` shim；需记录归属、可卸载、可回滚，处理并发写锁与跨平台差异。
- `TranscriptProvider`：定位 transcript，增量解析为事件。
- `StatusProvider`：从 PTY 输出/标题推断粗状态。
- `Injector`：消息投递（stdin 键入 / hook 附加上下文 / MCP 工具收件箱 / 文件收件箱），声明投递语义与延迟。
- `TaskProvider`：映射运行时任务工具为标准任务事件。
- `ResumeProvider`：按 session id 重启/恢复。

约定：事件用 JSON Schema 定义（独立规范包）；为无 hook 的 runtime 提供 `basaka wrap <agent>` PTY 旁路；用录制夹具（hook 事件/transcript/PTY 字节流）做回放测试。核心引擎不得依赖某个 agent 的具体实现。

### 11.5 采集通道与 v1 范围
1. 托管 hook（高）：v1 只做 Claude Code 安装器（`.claude/settings.json` 回调本地 shim）；Codex 只读验证。
2. transcript 轮询（次）：Claude Code 增量解析。
3. PTY/标题解析（兜底）：仅粗状态，用于手工启动或未装 hook 的会话。
4. OSC 7501：v1 只参考、不参与，后续参考多家实现自行编写。
5. ACP/native chat：v1 不做。

### 11.6 Orca 适配层要点（参考）
- 托管 hook（注册表 `managed-agent-hook-registry.ts`，各 agent 在 `src/main/<agent>/`，POST 本地 hook server）+ OSC 7501（PTY 读取并应答探测）+ 标题/PTY 兜底。
- payload 经 `normalize-hook-payload.ts` 归一化，`hook-precedence.ts` 裁决；`src/shared/agent-status/child-work/` 处理子代理投影。
- 三种集成形态：hooks/插件/扩展、ACP（`acp-dialects/*`）、纯 PTY；测试靠录制夹具与脚本化假 CLI。

## 12. 合并闸门与冲突决策

- **预检**：`git merge-tree --write-tree` 不改工作区，得到冲突文件与 hunk 列表。预检结果带快照：目标分支 tip、源分支 tip、源 worktree dirty 状态、合并基。
- **有效性校验**：进入 Ready/Approved 前及执行合并前重新核对快照；目标分支推进、源分支变化或工作区变脏 → 状态转 `Stale`，必须重新预检。执行合并时只允许在快照一致时应用。
- **冲突可视化**：两条轨道虚线连接并高亮，侧栏列出冲突文件与 hunk。
- **决策策略三档**：
  - 手动：全部由人决定；
  - 半自动：AI 汇报冲突分析与建议，人审后由 AI 执行；
  - 全自动：仅限最上层单次会话或单次需求周期，结束后回到手动/半自动。
- **AI 审查不等于安全保证**：AI review 结果只作为人决策的输入，不替代预检快照校验与执行前确认。

## 13. 技术选型

- **引擎**：Rust。候选 crate：`gix`/`git2`（读 DAG）+ `git` CLI（写操作、merge-tree）；`notify`（监听）；`portable-pty`（终端）；`tokio`；`axum`/`hyper`（hook 服务）；`rusqlite`（事件日志/持久化）；`serde`。不为了纯 Rust 重造全部 git 功能。
- **GUI 壳**：Tauri 2 + Web 前端；前端 **React + TypeScript + Vite**（状态用 Zustand；画布 Canvas/WebGL；终端 xterm.js）。
- **未来 VSCode 扩展**：TypeScript Extension Host，作为 Companion Client 通过 IPC/WebSocket 消费引擎。

## 14. 文档规划

后续拆分（内容可从本文档拆出）：
- `PRODUCT.md`：定位、用户画像、场景
- `ARCHITECTURE.md`：Desktop / Engine / VSCode / Team Server（预留）
- `DOMAIN_MODEL.md`：实体、关系、状态机
- `EVENT_SPEC.md`：事件类型、信封、去重与重放规则
- `MVP_SCOPE.md`：v1 范围、里程碑、验收标准

## 15. 里程碑（建议）

- Phase 1 Git Visualization：打开仓库、读 DAG、分支泳道、HEAD/dirty、缩放拖动
- Phase 2 Worktree Management：worktree 增删、轨道关联、diff、状态同步
- Phase 3 Agent Integration：Claude Code adapter、PTY、hook 采集、会话恢复、状态显示
- Phase 4 Merge Intelligence：预检、冲突可视化、diff 审阅、人工审核闸门、合并策略

## 16. 待定与待实测

- Claude Code：`CLAUDE_CONFIG_DIR` 与 `--settings` 的实际行为（登录态/凭据是否受影响）。
- Claude Code 自动记忆按 cwd 还是 repo 根归档（决定是否做受控映射）。
- Codex 的 hook/notify/transcript 能力实测。
- 画布渲染最终方案（Canvas 2D vs WebGL vs DOM 虚拟化）。
- 拖拽操作语义、半自动闸门的具体交互形态。
- 消息总线与任务层在 v1 的接口边界（先定数据结构，不做 UI）。

## 17. 风险

1. 与 Orca 重叠：worktree 隔离、多 agent 启动、基础编排属于 Orca 已覆盖范围，不作卖点。
2. 范围控制：v1 仍偏大，任何新功能先问是否属于验收目标。
3. 观测保真度：跨 runtime 有级差，UI 必须如实标注。
4. Git 状态与 Agent 状态一致性：统一事件日志 + 单一状态权威 + 优先级裁决。
5. 本地服务安全：loopback + token + Origin 校验。
6. 开源分发成本：安装包、跨平台、首次使用引导。
7. Rust 迭代成本：编译慢、所有权返工；crate 边界切小，先测试后实现。

## 18. 参考

- Orca Orchestration: https://orca.dev/docs/cli/orchestration
- Orca Worktrees: https://orca.dev/docs/model/worktrees
- Orca Agents & sessions: https://orca.dev/docs/model/agents-sessions
- GitButler 0.23: https://blog.gitbutler.com/gitbutler-0-23
- MCP Agent Mail: https://github.com/Dicklesworthstone/mcp_agent_mail_rust
- Gas Town: https://github.com/steveyegge/gastown
- Claude Code tools reference: https://code.claude.com/docs/zh-CN/tools-reference
- Basaka repo: https://github.com/hanasite/Basaka
