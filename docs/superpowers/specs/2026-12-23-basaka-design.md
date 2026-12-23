# Basaka 设计文档（v3 初稿）

日期：2026-12-23
状态：设计初稿（v3：在 v2 基础上修正 HEAD 归属、拆分 Conversation/Session/Run、补全 MergeGate 原子性、事件协议、安全与分阶段 MVP）
v0.1 路线：最小闭环优先（Two Agents. Two Worktrees. One Git Canvas），分阶段工程规格与验收见 `docs/MVP_SCOPE.md` 及同目录 DOMAIN_MODEL / GIT_ENGINE_SPEC / EVENT_SPEC / PLATFORM_COMPAT；本文档第 4、15 节的分期以 MVP_SCOPE.md 为准。
许可：Apache-2.0

## 1. 概述

Basaka 是一个开源桌面工具：以**横向可拖动的 git 提交图为主界面**，同时管理 worktree、AI agent 会话、任务与消息。

愿景定位：**Git-native AI Development Environment**——Git 是主世界，Agent 是在 Git 世界里工作的参与者。核心判断：当十个 Agent 同时修改代码时，人仍然能通过 Git 的真实状态理解项目发生了什么，并始终掌握最终决策权。

- 长期愿景：Git DAG 与 Agent 对话**双核心**；
- 构建顺序：**Git 优先**——先把图、worktree、合并冲突跑通，再把 agent 挂上去。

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
- 同一工作区里不同职能天然需要不同模型/agent。
- 多运行时兼容是基础能力，**Agent-Agnostic**：不绑定某个 CLI、模型或服务商；模型分工以可配置 profile 呈现，不写死角色表。

竞争定位：Orca 已覆盖 worktree 隔离、多 agent 启动、基础编排；Basaka 的差异点是**以提交图为主界面、冲突/合并的可视化决策、人类在环的闸门**。

用户分层：个人开发者（Solo，v1 聚焦）与小团队（Team，仅设计预留；本地执行层与团队协调层分离，不混为一谈）。

## 4. 范围（分阶段）

### 4.1 v0.1 — Git + Worktree Foundation（首个可交付版本）
- 打开本地 Git 仓库；正确读取 Commit DAG、Branch、Tag、HEAD；
- 横向可拖动提交图：分支泳道、提交节点/父子关系/时间顺序、缩放平移、节点侧栏详情；
- 显示多 worktree 及其 HEAD（按 worktree 读取）、dirty、detached HEAD、未推送；
- 创建/删除 worktree（新分支、已有分支、指定起点 ref）；
- 查看 commit diff 与工作区 diff；
- 基础 Merge Preflight（`git merge-tree --write-tree`）与**人工确认**的安全合并。

### 4.2 v0.2 — Agent Integration
- Claude Code adapter（hook + transcript + PTY 兜底，观测等级标注）；
- PTY 与嵌入式终端；
- Conversation / Run 模型；会话启动、终止、状态监控、resume；
- 会话隔离 A 模式（默认）与 B 模式兜底、`basaka import`。

### 4.3 v0.3 — Agent-aware Git Workflow
- 多 Agent 状态关联（轨道 ↔ worktree ↔ 对话 ↔ run）；
- 分支 diff 审阅与批注；
- MergeGate 完整工作流：冲突可视化（虚线高亮）、冲突 hunk 决策、半自动策略（AI 汇报、人审 AI 操作）；
- 人工审核工作流。

### 4.4 后续（v0.3 之后）
- 全自动合并（仅限最上层单次会话/单次需求周期；需预检、一致性、恢复机制经实测后再上）；
- 消息总线 UI（1:1 / 1:多 / 全局）、分层任务 DAG UI；
- Codex adapter（只读验证后接入）；
- VSCode 扩展 Companion Client；
- Team Server 与多人协作；SSH/远程；OSC 7501 自研实现；ACP/native chat。

### 4.5 非目标（v0.1–v0.3）
- 不重造 agent，不做"智能体团队"框架。
- 不追求 GitKraken/Fork 全功能对齐（交互式 rebase、Git LFS、forge 深度集成后置）。
- 不替 agent 维护子代理；子代理由父会话管理，Basaka 只观测。
- 不做安全沙箱（worktree 只提供工作区隔离）。
- 不做 Team Server、多人协作、权限审计；不做安全沙箱/远程执行。

### 4.6 反目标（做了就算失败）
- 做成又一个只看不做的提交图浏览器。
- 做成又一个 worktree 管理器（与 Orca 正面同质）。
- 把消息总线做成假设 agent 会实时等待消息的"聊天室"。
- 把 Agent 聊天窗口做成产品主体，让 Git 图退化成背景。

## 5. 领域模型

### 5.1 实体

| 实体 | 含义 | v1 阶段 |
|---|---|---|
| Repository | Git 仓库 | v0.1 |
| Commit | Git 提交对象 | v0.1 |
| Ref | 引用：Branch、Tag（不含 HEAD） | v0.1 |
| Worktree | 本地检出目录：拥有自己的 HEAD、Index、WorkingTree，共享 .git 对象库 | v0.1 |
| Lane | Git Canvas 中的视觉轨道，指向一个 Ref 和/或 Worktree | v0.1 |
| MergeGate | 合并请求、预检快照与执行状态 | v0.1（基础）/ v0.3（完整） |
| Conversation | 人与 agent 的对话上下文，可 resume | v0.2 |
| Run | 一次具体的 agent 进程执行（PTY 启动到退出） | v0.2 |
| Session | provider 侧运行时会话身份（provider session id），挂在 Conversation 上 | v0.2 |
| Event | 系统事件 | v0.1 |
| Agent | 执行程序及适配器（runtime + profile） | v0.2 |
| Task / Review / Project / Member | 团队与任务概念 | 仅预留 |

### 5.2 结构
```
Repository
 ├── Commit
 ├── Ref
 │    ├── Branch
 │    └── Tag
 └── Worktree
      ├── HEAD（符号引用或 detached）
      ├── Index
      └── WorkingTree

Lane    → Ref / Worktree（视觉关联，可只指向其一）
Conversation → Worktree（可选）；kind = top | lane
Conversation → Session（provider session id）
Conversation → Run（1..N，每次进程执行一个 Run）
Run     → Worktree（cwd）
```

### 5.3 关键区分
- **HEAD 属于 Worktree，不是普通 Ref**；每个 worktree 有独立 HEAD，可符号引用也可 detached。
- **Conversation / Session / Run 不混为一谈**：
  - Conversation 承载对话上下文与 resume 身份；
  - Session 是 provider 侧会话 id，重新开新会话时会变；
  - Run 是一次进程尝试，承载运行状态机（崩溃/重启会新增 Run，不丢 Conversation）。
- 子代理不作为 Conversation/Run 入库，运行时内部概念（可选在父 run 下可展开显示）。
- 同一分支默认同时只能被一个 worktree 检出；detached HEAD 的 worktree 合法。
- **Lane 是派生数据**：由 worktree / ref 计算得出，不是独立持久化实体；用户可覆盖显示配置（颜色、顺序、隐藏等），覆盖项可持久化。
- **UI 术语**：界面上只出现"对话"与"运行中/已结束"；Session 与 Run 是内部概念，不直接暴露给用户。

## 6. 状态机

所有状态变更必须有来源与时间戳，由引擎产生并写事件，前端不自行推断。

### 6.1 Run 状态（运行中进程）
```
Created → Starting → Running
Running → WaitingForInput | NeedsReview | Completed | Failed
Completed / Failed → Archived
```
UI 的观测状态（working / needs-you / idle / done / blocked）是投影，附带观测等级；`session.observation_degraded` 表示观测等级下降。

### 6.2 Conversation 状态（轻量）
`Active / Idle / Archived`；Run 结束后 Conversation 仍可 resume。

### 6.3 MergeGate 状态
```
Draft → Preflight
Preflight → Conflict | Stale | Ready
Ready → Approved → Merging → Merged | Failed
（目标分支、目标/源工作区变化时 Ready/Approved → Stale）
任意非终态 → Cancelled / Rejected
Merging 中断 → Recovered（按快照核对后回到指定状态）
```

## 7. 事件系统

事件是引擎的 append-only 日志，是 UI 重连、引擎恢复、跨通道去重的依据。日志与状态投影在同一事务中更新，投影可由日志重建。

### 7.1 事件信封
- `id`：事件唯一 id
- `type`：带类型的枚举（非自由字符串）
- `version`：事件 schema 版本
- `ts`：时间戳
- `source`：产出通道（hook / transcript / pty / engine / git / user）
- `source_event_id`：来源事件原始 id（可空）
- `seq`：引擎单调分配的日志序号
- `repo_id` / `worktree_id` / `lane_id` / `conversation_id` / `run_id` / `session_id`：关联实体（可空）
- `correlation_id` / `causation_id`：关联链
- `payload`：按 type 类型化的内容

### 7.2 事件类型（v0.1 最小集合 + 后续）
- 运行/会话：`run.created`、`run.started`、`run.state_changed`、`run.exited`、`agent.started`、`agent.exited`、`session.bound`、`session.resumed`、`session.observation_degraded`、`session.observation_recovered`、`session.output`
- 工作区：`worktree.created`、`worktree.removed`、`worktree.head_changed`、`worktree.dirty_changed`
- Git：`commit.created`、`ref.updated`、`file.changed`、`file.staged`、`file.unstaged`
- 合并闸门：`merge_gate.preflighted`、`merge_gate.conflict`、`merge_gate.stale`、`merge_gate.approved`、`merge_gate.merging`、`merge_gate.merged`、`merge_gate.failed`、`merge_gate.cancelled`、`merge_gate.rejected`、`merge_gate.recovered`
- 预留：`message.*`、`task.*`

### 7.3 顺序、幂等、去重、丢失
- `seq` 由引擎单调分配；客户端按 `seq` 续传，缺口即丢失，可请求重放。
- 幂等：优先使用来源提供的稳定事件 ID（`source_event_id`）；同一 `(source, source_event_id)` 只处理一次。
- 无来源 ID 时（如 PTY 推断）使用明确策略：状态差异比较（仅状态真正变化才产生事件）+ 有界时间窗口去重，窗口参数可配置并在事件中标记 `dedup: heuristic`。
- 乱序：事件按 `seq` 排序消费；同一实体的状态投影以 `seq` 大者为准。
- 通道优先级：hook > transcript > PTY/标题解析；高优先级通道沉默超时后由低优先级补位，并发出 `session.observation_degraded`。

## 8. 用户流程（v0.1 基础，v0.2+ 扩展）

1. 打开一个仓库 → 显示提交图（分支泳道、HEAD、dirty）。
2. 查看/创建 worktree（对应轨道）→ 选择起点 ref。
3. （v0.2）点一条轨道 → 选择 profile → 启动对话/Run（嵌入终端）。
4. （v0.2）轨道上实时显示运行状态、HEAD、未推送/dirty。
5. 对顶栏的顶层对话说话 → 拆任务/派活（初期只做人类手动派）。
6. 在轨道上查看分支 diff 与 commit diff → 审阅/批注。
7. 选择合并目标 → 预检 → 无冲突按策略合并 / 有冲突进入冲突决策面板。
8. 小改动：复用上次分支对话（resume）/ 顶层对话直接改 / 新建对话。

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
                │ 子进程（argv 直接 spawn，不经 shell）
     claude / codex CLI（PTY）+ hooks 回调
```

- **引擎唯一状态权威**：前端与未来的 VSCode 扩展只消费引擎状态与事件，不自行判断 Git 操作结果或维护另一套 Agent 状态。
- **引擎生命周期独立于 UI**：关闭 Desktop 后 agent 继续运行；VS Code 单独打开时可拉起或连接引擎；同一用户单实例，允许多个客户端连接。
- **前端平台桥接**：`PlatformBridge` 桌面端用 Tauri IPC 实现，VSCode 端用 postMessage/WebSocket 实现；UI 核心代码禁止 `@tauri-apps/api`。
- **终端**：xterm.js + engine 侧 PTY 通道。

### 9.1 本地服务安全
- 只监听 loopback：优先命名管道 / Unix socket；HTTP/WebSocket 只绑 `127.0.0.1`；
- 握手认证：随机 token（令牌文件仅当前用户可读，支持轮换）；WebSocket 握手阶段校验 token；
- 校验 Origin 与 Host 头，防 CSRF 与 DNS rebinding；不开放跨源 CORS；
- Hook 回调接口同样要求 token（经环境变量传入 hook 脚本）；
- Agent 进程启动使用 argv 数组直接 spawn，不拼接 shell 命令行；
- 多客户端连接：同一用户下已认证客户端视为同等权限（只读/控制分级的权限边界留待后续）；
- 不做局域网/远程监听（SSH/远程后置）。

Cargo workspace：`crates/basaka-core`（领域模型与事件）、`crates/basaka-git`、`crates/basaka-agent`、`crates/basaka-hook`、`crates/basaka-engine`（本地服务，可独立运行）、`src-tauri`、前端目录。

## 10. 模块拆解与范围

| # | 模块 | 职责 | 阶段 |
|---|------|------|----|
| M1 | Git 引擎核心 | 读 DAG/ref/worktree/index/dirty；写操作；merge-tree 预检；CAS 更新引用 | v0.1 |
| M2 | 轨道画布 | 横向时间轴、泳道、节点卡片、缩放平移、点选侧栏 | v0.1 |
| M3 | HEAD 与工作区状态 | 按 worktree 读 HEAD、dirty、detached、未推送 | v0.1 |
| M4 | Git 操作 | worktree 增删、commit/amend/cherry-pick/reset/merge | v0.1 子集，后续扩展 |
| M5 | Agent 适配层 | 声明式描述 + 可选 provider；事件归一化与裁决 | v0.2 |
| M6 | 会话/运行绑定 | Conversation/Session/Run 与 Worktree/Lane 关联；启动、状态、resume | v0.2 |
| M7 | 消息总线 | 1:1、1:多、全局；收件箱 + 注入点 | 预留 |
| M8 | 任务编排 | 分层任务 DAG；与 CC Task 工具同步 | 预留 |
| M9 | Diff 审核与合并闸门 | commit/分支 diff、冲突 hunk 决策、预检快照校验 | v0.1 基础 / v0.3 完整 |
| M10 | 持久化与事件日志 | `.basaka/`：事件日志、投影、会话索引、绑定关系、策略 | v0.1 |
| M11 | 通知与其他 | 桌面通知、托盘、多仓库、遥测 | 后置 |

## 11. 适配层、会话与记忆

### 11.1 会话模型
- Conversation 两类：顶层（人机接口，默认新建、可选 resume 日常对话）、分支（绑定 worktree 的对话，可 resume）；Run 是进程尝试；子代理不入库。
- 小改动三种入口：复用上次分支对话（resume）/ 顶层对话直接改 / 新建对话。
- 会话隔离：
  - A（默认）：Basaka 自维护会话区（独立配置目录覆盖或 `--settings`），防污染日常会话；日常配置可 `basaka import` 导入。
  - B（兜底）：共用日常配置，靠 worktree cwd 隔离。

### 11.2 记忆处理
1. 仓库内记忆（CLAUDE.md/AGENTS.md 等）：随分支走，主来源。
2. 用户全局记忆/配置（用户级 CLAUDE.md、skills、settings）：A 模式下首次 `basaka import` 选择性导入。
3. 自动记忆：A 模式下写在 Basaka 目录内，作为待审变更展示 diff，确认后写回日常；不做静默双向同步。
4. B 模式下记忆天然共享，代价是会话/记忆变更出现在日常区域。

### 11.3 适配层原则
- 统一内核事件模型（对应第 7 节）。
- 适配器 = 声明式描述 + 可选能力插件；必需能力只有发现与启动；其余按 capability 声明，UI 按能力降级并标注观测等级。
- 多通道采集 + 归一化 + 优先级裁决；核心引擎不得依赖某个 agent 的具体实现。

### 11.4 能力接口（core + 可选 provider）
Core：`id` / `displayName` / `detect()`（是否安装、版本）、`buildLaunch(profile, worktree)`（argv/env/cwd）、`capabilities`。

可选 provider：
- `HookProvider`：向配置写入 hook，回调本地 `basaka hook <event>` shim；记录归属、可卸载、可回滚，处理并发写锁与跨平台差异。
- `TranscriptProvider`：定位 transcript，增量解析为事件。
- `StatusProvider`：从 PTY 输出/标题推断粗状态。
- `Injector`：消息投递（stdin / hook 附加上下文 / MCP 工具收件箱 / 文件收件箱），声明投递语义与延迟。
- `TaskProvider`：映射运行时任务工具为标准任务事件。
- `ResumeProvider`：按 session id 重启/恢复。

约定：事件用 JSON Schema 定义（独立规范包）；`basaka wrap <agent>` PTY 旁路；录制夹具（hook 事件/transcript/PTY 字节流）做回放测试。

### 11.5 采集通道与范围
1. 托管 hook（高）：v0.2 只做 Claude Code 安装器（`.claude/settings.json` 回调本地 shim）；Codex 只读验证。
2. transcript 轮询（次）：Claude Code 增量解析。
3. PTY/标题解析（兜底）：仅粗状态。
4. OSC 7501：只参考、不参与，后续参考多家实现自行编写。
5. ACP/native chat：不做。

### 11.6 Orca 适配层要点（参考）
- 托管 hook（`managed-agent-hook-registry.ts`，各 agent 在 `src/main/<agent>/`，POST 本地 hook server）+ OSC 7501 + 标题/PTY 兜底。
- `normalize-hook-payload.ts` 归一化，`hook-precedence.ts` 裁决；`src/shared/agent-status/child-work/` 处理子代理投影。
- 三种集成形态：hooks/插件/扩展、ACP（`acp-dialects/*`）、纯 PTY；测试靠录制夹具与脚本化假 CLI。

## 12. 合并闸门与冲突决策

### 12.1 预检快照
- 目标分支 ref tip、源分支 ref tip、merge base；
- 源 worktree：HEAD、index（staged）、worktree（unstaged/untracked）、dirty 状态；
- 目标 worktree（若目标分支被检出）：HEAD、index、dirty 状态；
- 合并策略与相关配置（如 merge.ff、冲突风格）；
- `git merge-tree --write-tree` 的结果：冲突文件与 hunk 列表。

### 12.2 有效性校验与原子性
- 进入 Ready/Approved 前及执行合并前，重新采集快照并与预检快照比对；任何不一致 → `Stale`，必须重新预检。
- 合并执行：在引擎持有的仓库级操作锁内进行（与 git index.lock 协调）；生成合并提交后用 `git update-ref <ref> <new> <old>` 做 CAS 保护，ref 已被别人推进则失败并转 `Stale`；目标 worktree 检出该分支时须先确保其干净并按 git 规则同步其工作区（具体行为待实测）。
- 失败/中断恢复：`merge_gate.merging` 事件记录快照与预期结果；引擎启动时若发现处于 Merging 的闸门，按快照核对仓库状态，发出 `merge_gate.recovered` 并落到确定状态。

### 12.3 冲突可视化与策略
- 冲突时两条轨道虚线连接并高亮，侧栏列出冲突文件与 hunk。
- 合并方式（MergeGate 用户选项）：merge commit（默认）/ fast-forward（允许时）/ squash；具体可用项由 git 状态决定并在 UI 说明。
- 策略：
  - 手动：全部由人决定；
  - 半自动：AI 汇报冲突分析与建议，人审后由 AI 执行（v0.3）；
  - 全自动：**v0.3 暂不实现**；待预检、一致性、恢复机制经实测后再上，且仅限最上层单次会话/单次需求周期。
- AI 审查不等于安全保证：只作为决策输入，不替代快照校验与执行前确认。

## 13. 技术选型

- **引擎**：Rust。候选 crate：`gix`/`git2`（读 DAG）+ `git` CLI（写操作、merge-tree、update-ref）；`notify`（监听）；`portable-pty`（终端）；`tokio`；`axum`/`hyper`（本地服务与 hook）；`rusqlite`（事件日志/投影）；`serde`。不为纯 Rust 重造全部 git 功能。
- **GUI 壳**：Tauri 2 + Web 前端；前端 **React + TypeScript + Vite**（Zustand；画布 Canvas/WebGL；终端 xterm.js）。
- **未来 VSCode 扩展**：TypeScript Extension Host，Companion Client，通过 IPC/WebSocket 消费引擎。

## 14. 文档规划

后续拆分：`PRODUCT.md` / `ARCHITECTURE.md` / `DOMAIN_MODEL.md` / `EVENT_SPEC.md` / `MVP_SCOPE.md`。

## 15. 里程碑（与第 4 节对应）

- v0.1 Git + Worktree Foundation
- v0.2 Agent Integration
- v0.3 Agent-aware Git Workflow

## 16. 待定与待实测

- Claude Code：`CLAUDE_CONFIG_DIR` 与 `--settings` 的实际行为（登录态/凭据是否受影响）。
- Claude Code 自动记忆按 cwd 还是 repo 根归档。
- Codex 的 hook/notify/transcript 能力实测。
- `git merge-tree --write-tree` 与 `git update-ref` CAS 在各 git 版本的行为；目标分支被检出时合并如何同步其工作区。
- 画布渲染最终方案（Canvas 2D vs WebGL vs DOM 虚拟化）。
- 拖拽操作语义、半自动闸门交互形态。
- 消息总线与任务层的接口边界（先定数据结构）。
- Token 轮换与多客户端权限分级的必要性。
- 目标分支被某 worktree 检出时，合并走 `git merge`（同步其工作区/index）还是要求目标未检出；引擎锁管不到用户在终端里手动执行的 git 命令，需靠 CAS + 文件监听刷新兜底（待实测）。
- Windows 特有：长路径、CRLF、`index.lock` 行为、PTY 进程组/信号与子进程终止。
- 边界仓库：空仓库（unborn HEAD）、submodule、bare repo、目标目录已存在。
- 大仓库性能预算：5 万提交级 DAG 渲染、文件监听去抖与风暴抑制。

## 17. 风险

1. 与 Orca 重叠：worktree 隔离、多 agent 启动、基础编排属 Orca 覆盖范围，不作卖点。
2. 范围控制：任何新功能先问是否属于当前阶段验收目标。
3. 观测保真度：跨 runtime 有级差，UI 如实标注。
4. Git 与 Agent 状态一致性：事件日志 + 单一状态权威 + 优先级裁决。
5. 合并原子性：快照校验 + 操作锁 + CAS + 恢复。
6. 本地服务安全：loopback + token + Origin/Host 校验 + argv spawn。
7. 开源分发成本、Rust 迭代成本（crate 边界切小，先测试后实现）。
8. 并发来源不止引擎：用户终端里的 git 操作与引擎并行，锁只能覆盖引擎内部，需 CAS + 监听刷新。
9. 跨平台差异（Windows 路径/换行/进程组）可能在后期才暴露，v0.1 就应在 Windows 上验证。
10. 大仓库与边界仓库（unborn HEAD/submodule/bare）会先在真实用户仓库遇到，需早做容错。

## 18. 参考

- Orca Orchestration: https://orca.dev/docs/cli/orchestration
- Orca Worktrees: https://orca.dev/docs/model/worktrees
- Orca Agents & sessions: https://orca.dev/docs/model/agents-sessions
- GitButler 0.23: https://blog.gitbutler.com/gitbutler-0-23
- MCP Agent Mail: https://github.com/Dicklesworthstone/mcp_agent_mail_rust
- Gas Town: https://github.com/steveyegge/gastown
- Claude Code tools reference: https://code.claude.com/docs/zh-CN/tools-reference
- Basaka repo: https://github.com/hanasite/Basaka
