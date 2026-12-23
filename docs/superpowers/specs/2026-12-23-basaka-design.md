# Basaka 设计文档（初稿 v1）

日期：2026-12-23
状态：设计初稿（方向、模块、技术栈已定；少量项待实测）

## 1. 概述

Basaka 是一个开源桌面工具（Apache-2.0）：以**横向可拖动的 git 提交图为主界面**，把分支、worktree、AI agent 会话、任务与消息都钉在同一条轨道上。

核心隐喻：

```
轨道（lane）= 分支 = worktree = 会话挂载点
```

用户（人）对话的顶层会话负责理解需求、拆任务、派活；每条轨道上的分支会话负责执行；子代理由分支会话内部自行管理，不作为独立单元。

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
- 因此多运行时兼容是基础能力；模型分工以可配置 profile 呈现，不写死角色表。

竞争定位：Orca 已覆盖 worktree 隔离、多 agent 启动、基础编排；Basaka 的差异点是**以提交图为主界面、冲突/合并的可视化决策、人类在环的闸门**。

## 4. 范围

### 4.1 目标（v1）
1. 横向可拖动的提交图：分支即泳道；节点点击出侧边栏详情，可展开为卡片。
2. HEAD 以真实文件系统为准：按 worktree 读取 HEAD，显示 dirty、detached、未推送状态。
3. 合并/冲突可视化：合并前用 `git merge-tree --write-tree` 预演；冲突时两条轨道用虚线连接并高亮，列出冲突文件。
4. 轨道/工作区管理：创建/删除 worktree（对应新分支或已有分支），每条轨道可绑定一个 agent 主会话。
5. 会话显示：状态（idle / working / needs-you / done / blocked）与观测等级。
6. 会话模型：顶层会话 + 分支会话（可 resume）；子代理不单列；会话隔离默认 A 模式（见 9.1）。
7. 分支 diff 审阅 + 冲突决策，三档策略：手动 / 半自动（AI 汇报、人审 AI 操作）/ 全自动（仅限最上层单次会话或单次需求周期）。
8. 多运行时兼容架构：v1 只做 Claude Code 一个完整 adapter（hook + transcript + PTY 兜底）；Codex 先只读验证。

### 4.2 非目标（v1 不做）
- 不重造 agent，不做"智能体团队"框架（不引入 role/mailbox 运行时）。
- 不追求 GitKraken/Fork 全功能对齐（交互式 rebase、Git LFS、forge 深度集成等后置）。
- 不替 agent 维护子代理；子代理由父会话管理，Basaka 只观测。
- 不做安全沙箱（worktree 只提供工作区隔离）。
- v1 不做 VSCode 扩展（仅按可移植约束设计）。
- v1 不做 OSC 7501 应答/解析、不做 ACP/native chat。
- v1 不做完整消息总线与分层任务 UI（留接口，见 12）。

### 4.3 反目标（做了就算失败）
- 做成又一个只看不做的提交图浏览器。
- 做成又一个 worktree 管理器（与 Orca 正面同质）。
- 把消息总线做成假设 agent 会实时等待消息的"聊天室"。

## 5. 核心概念

| 概念 | 说明 |
|---|---|
| 轨道（lane） | 界面上的一行，对应一个分支；可对应一个 worktree 和一个或多个会话 |
| worktree | `git worktree add` 产生的独立检出目录，共享 `.git` 对象库；有自己的 HEAD、暂存区、分支 |
| 顶层会话 | 人机接口，默认新建（存 Basaka 会话区），可选 resume 日常对话；负责拆解与派活，轻量改动可直接下场 |
| 分支会话 | 绑定某条轨道/worktree 的主对话，可 resume；内部可再拉子代理 |
| 子代理 | 运行时内部概念，用完即弃；可选作为父会话下的可展开项展示（依赖 hook） |
| 观测等级 | 完整观测（托管 hook）> 仅日志（transcript 轮询）> 仅终端（PTY/标题解析）> 仅启动 |

## 6. 用户流程（v1）

1. 打开一个仓库 → 显示提交图（分支泳道、HEAD、dirty）。
2. 点一条轨道 → 创建 worktree（新分支或已有分支）+ 选择 profile（runtime/model）→ 在该 worktree 启动会话（进入嵌入终端）。
3. 轨道上实时显示会话状态、HEAD、未推送/dirty。
4. 对顶栏的顶层会话说话 → 拆任务/派活（v1 可以只做人类在界面上手动点派）。
5. 在轨道上查看分支 diff（相对 start-from ref）→ 审阅/批注；冲突时图上虚线高亮。
6. 选择合并目标 → 预演 → 无冲突直接合并（按策略）/ 有冲突进入冲突决策面板（按 hunk 选 ours/theirs/AI 建议）。
7. 手动小改动：点轨道选「复用上次分支会话」「顶层会话直接改」「新建会话」。

## 7. 架构

```
┌──────────────────────────────────────────────┐
│  Web 前端（React + TS + Vite）                │
│  轨道画布 / 节点卡片 / 侧栏 diff / xterm     │
│  只依赖 PlatformBridge 接口，不直接调用 Tauri  │
└───────────────▲──────────────────────────────┘
                │ 本地 HTTP / WebSocket（JSON）
┌───────────────┴──────────────────────────────┐
│  basaka-engine（Rust，独立进程）             │
│  git / worktree / PTY / hook 服务 /          │
│  适配层 / 会话 / 记忆 / 持久化 / 策略         │
└───────────────▲──────────────────────────────┘
                │ 子进程
     claude / codex CLI（PTY）+ hooks 回调
```

- **引擎独立成进程**：Tauri 桌面端只是"拉起引擎 + 嵌入前端"的壳；未来 VSCode 扩展同样是"拉起/连接引擎 + WebviewPanel 加载同一前端"。
- **前端平台桥接**：`PlatformBridge`（窗口控制、文件对话框、打开链接等）桌面端用 Tauri IPC 实现，VSCode 端用 postMessage/WebSocket 实现；UI 核心代码禁止 `@tauri-apps/api`。
- **终端**：xterm.js + engine 侧 PTY WebSocket。

Cargo workspace：`crates/basaka-core`（事件模型）、`crates/basaka-git`、`crates/basaka-agent`、`crates/basaka-hook`、`crates/basaka-engine`（本地服务，可独立运行）、`src-tauri`、前端目录。

## 8. 模块拆解与 v1 范围

| # | 模块 | 职责 | v1 |
|---|------|------|----|
| M1 | Git 引擎核心 | 读 DAG/ref/worktree/dirty；写操作；merge-tree 预演 | 是（操作支持 dry-run） |
| M2 | 轨道画布 | 横向时间轴、泳道、节点卡片、缩放平移、点选侧栏 | 是（渲染选型见 12） |
| M3 | HEAD 与工作区状态 | 按 worktree 读 HEAD、dirty、detached、未推送 | 是 |
| M4 | Git 操作与拖拽语义 | commit/amend/cherry-pick/merge/reset/worktree 增删 | 是（不做交互式 rebase；拖拽语义待定） |
| M5 | Agent 适配层 | 声明式描述 + 可选 provider；事件归一化与裁决 | 是（仅 CC 完整） |
| M6 | 轨道-会话绑定 | lane ↔ worktree ↔ 会话；状态机；session id 记录与 resume | 是 |
| M7 | 消息总线 | 1:1、1:多、全局；收件箱 + 注入点 | 留接口，UI 后置 |
| M8 | 任务编排 | 分层任务 DAG；与 CC Task 工具同步 | 留接口，UI 后置 |
| M9 | Diff 审核与合并闸门 | 分支 diff 审阅、冲突 hunk 决策、三档策略 | 是（核心） |
| M10 | 持久化 | `.basaka/`：任务、消息、策略、绑定关系、会话索引 | 是，放仓库外或 gitignore |
| M11 | 通知与其他 | 桌面通知、托盘、多仓库、遥测 | 后置 |

## 9. 适配层、会话与记忆

### 9.1 会话模型
- 两类会话实体：顶层会话、分支会话；子代理不入库。
- 小改动三种入口：复用上次分支会话（resume）/ 顶层会话直接改 / 新建。
- 会话隔离：
  - A（默认）：Basaka 自维护会话区（独立配置目录覆盖或 `--settings`），防止污染日常会话；日常配置可 `basaka import` 导入。
  - B（兜底）：共用日常配置，靠 worktree cwd 隔离。
- 顶层会话默认新建；可选 resume 日常对话。

### 9.2 记忆处理
按作用域分层：
1. 仓库内记忆（CLAUDE.md/AGENTS.md 等）：随分支走，主来源。
2. 用户全局记忆/配置（用户级 CLAUDE.md、skills、settings）：A 模式下首次 `basaka import` 选择性导入。
3. 自动记忆：A 模式下写在 Basaka 目录内，作为待审变更展示 diff，确认后写回日常；不做静默双向同步。
4. B 模式下记忆天然共享，代价是会话/记忆变更出现在日常区域。

### 9.3 适配层原则
- **统一内核事件模型**：会话生命周期（started/exited）、状态（working/needs-you/idle/done/blocked）、消息投递回执、任务事件。
- **适配器 = 声明式描述 + 可选能力插件**；必需的只有发现与启动；其余能力按 capability 声明，UI 按能力降级并如实标注观测等级。
- **多通道采集 + 归一化 + 优先级裁决**（借鉴 Orca）：hook 优先，沉默超时后由低优先级通道补位；按 session id 关联去重。

### 9.4 能力接口（core + 可选 provider）
Core：`id` / `displayName` / `detect()`（是否安装、版本）、`buildLaunch(profile, worktree)`（argv/env/cwd）、`capabilities`。

可选 provider：
- `HookProvider`：向配置写入 hook，回调本地 `basaka hook <event>` shim；需记录归属、可卸载、可回滚，处理并发写锁与跨平台差异。
- `TranscriptProvider`：定位 transcript，增量解析为事件。
- `StatusProvider`：从 PTY 输出/标题推断粗状态。
- `Injector`：消息投递（stdin 键入 / hook 附加上下文 / MCP 工具收件箱 / 文件收件箱），声明投递语义与延迟。
- `TaskProvider`：映射运行时任务工具为标准任务事件。
- `ResumeProvider`：按 session id 重启/恢复。

约定：事件用 JSON Schema 定义（独立规范包）；为无 hook 的 runtime 提供 `basaka wrap <agent>` PTY 旁路；用录制夹具（hook 事件/transcript/PTY 字节流）做回放测试。

### 9.5 采集通道与 v1 范围
1. 托管 hook（高）：v1 只做 Claude Code 安装器（`.claude/settings.json` 回调本地 shim）；Codex 只读验证。
2. transcript 轮询（次）：Claude Code 增量解析。
3. PTY/标题解析（兜底）：仅粗状态，用于手工启动或未装 hook 的会话。
4. OSC 7501：v1 只参考、不参与，后续参考多家实现自行编写。
5. ACP/native chat：v1 不做。

### 9.6 Orca 适配层要点（参考）
- 托管 hook（注册表 `managed-agent-hook-registry.ts`，各 agent 在 `src/main/<agent>/`，POST 本地 hook server）+ OSC 7501（PTY 读取并应答探测）+ 标题/PTY 兜底。
- payload 经 `normalize-hook-payload.ts` 归一化，`hook-precedence.ts` 裁决；`src/shared/agent-status/child-work/` 处理子代理投影。
- 三种集成形态：hooks/插件/扩展、ACP（`acp-dialects/*`）、纯 PTY；测试靠录制夹具与脚本化假 CLI。

## 10. 合并闸门与冲突决策

- 合并前预演：`git merge-tree --write-tree`，不改工作区。
- 冲突可视化：两条轨道虚线连接并高亮，侧栏列出冲突文件与 hunk。
- 决策策略三档：
  - 手动：全部由人决定；
  - 半自动：AI 汇报冲突分析/建议，人审后由 AI 执行；
  - 全自动：仅限最上层单次会话或单次需求周期，结束后回到手动/半自动。

## 11. 技术选型

- **引擎**：Rust。候选 crate：`gix`/`git2`（读 DAG）+ `git` CLI（写操作、merge-tree）；`notify`（监听）；`portable-pty`（终端）；`tokio`；`axum`/`hyper`（hook 服务）；`rusqlite` 或 JSON；`serde`。
- **GUI 壳**：Tauri 2 + Web 前端，前端 **React + TypeScript + Vite**（AI 语料最多、生态最全；状态用 Zustand；画布 Canvas/WebGL；终端 xterm.js）。
- **许可**：Apache-2.0。

## 12. 待定与待实测

- Claude Code：`CLAUDE_CONFIG_DIR` 与 `--settings` 的实际行为（登录态/凭据是否受影响）。
- Claude Code 自动记忆按 cwd 还是 repo 根归档（决定是否做受控映射）。
- Codex 的 hook/notify/transcript 能力实测。
- 画布渲染最终方案（Canvas 2D vs WebGL vs DOM 虚拟化）。
- 拖拽操作语义、半自动闸门的具体交互形态。
- 消息总线与任务层在 v1 的接口边界（先定数据结构，不做 UI）。

## 13. 风险

1. 与 Orca 重叠：worktree 隔离、多 agent 启动、基础编排属于 Orca 已覆盖范围，不作卖点。
2. 范围控制：M7/M8 易失控，v1 只留接口。
3. 观测保真度：跨 runtime 有级差，UI 必须如实标注。
4. 开源分发成本：安装包、跨平台、首次使用引导。
5. Rust 迭代成本：编译慢、所有权返工；crate 边界切小，先测试后实现。

## 14. 参考

- Orca Orchestration: https://orca.dev/docs/cli/orchestration
- Orca Worktrees: https://orca.dev/docs/model/worktrees
- Orca Agents & sessions: https://orca.dev/docs/model/agents-sessions
- GitButler 0.23: https://blog.gitbutler.com/gitbutler-0-23
- MCP Agent Mail: https://github.com/Dicklesworthstone/mcp_agent_mail_rust
- Gas Town: https://github.com/steveyegge/gastown
- Claude Code tools reference: https://code.claude.com/docs/zh-CN/tools-reference
- Basaka repo: https://github.com/hanasite/Basaka
