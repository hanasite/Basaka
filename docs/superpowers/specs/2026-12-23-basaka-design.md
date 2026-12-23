# Basaka 设计文档（草案 v0）

日期：2026-12-23
状态：头脑风暴中，未定稿；待定项见文末

## 1. 意图与原因

开发者用 AI 写代码后，一个人同时推进多条分支（例如大创项目的单片机、前端、后端、服务器）成为常态。当前工具链的缺口：

- TUI 里的 Claude Code 看不到整个仓库的分支/工作区/会话全貌；
- git GUI（GitKraken、Fork、SourceTree、GitButler）有提交图，但没有 agent 会话；
- 并行 agent 工作台（Orca、Conductor、Vibe Kanban 等）有 worktree 隔离，但不以提交图为主界面，冲突与合并过程不可视；
- agent 编排框架（Gas Town、MCP Agent Mail）有消息和任务，但面向机器，缺少给人看的界面。

Basaka 的切入点：把 git DAG 当作 agent 工作的共享时间线。轨道 = 分支 = worktree = agent 会话。

## 2. 第一版定位

面向社区的开源产品。理由（用户判断）：

- 多智能体大势所趋；不同 LLM 能力差异明显，注定多模型终端并存：
  - DeepSeek：便宜、快、性价比高，覆盖约 80% 的编码场合；
  - Claude：编程强但贵，常规并发额度不够；
  - ChatGPT：防御性编程思维，适合审核；文生图与图理解第一梯队；
  - Gemini：自然语义与和人交流友好，适合需求对话与发散想法。
- 同一工作区里不同职能天然需要不同的模型/agent，例如论文写作与新闻报告文档可由不同 agent 承担。
- 因此「兼容多运行时/多平台」是大势所趋，必须作为第一版的基础能力。

## 3. 目标 / 非目标 / 反目标

### 目标（v1 必须）
1. 横向可拖动的提交图：分支即泳道；节点点击出侧边栏详情，可展开为卡片。
2. HEAD 以真实文件系统为准：按 worktree 读取 HEAD，显示 dirty、detached、未推送状态。
3. 合并/冲突可视化：冲突时两条轨道用虚线连接并高亮；支持冲突预演（不改工作区）。
4. 每条轨道绑定一个 agent 主会话，显示实时状态（idle / working / needs-you / blocked / done）。
5. Agent 通信三种拓扑：1:1（含 1 对多特例）、1:多、全局；通知可由 hook 触发。
6. 分层任务：人类对接 agent 拆解 → 分派到各分支 agent → 分支 agent 给自己挂子任务。
7. 分支 diff 审阅 + 冲突决策，三档策略：手动 / 半自动（AI 汇报、人审 AI 操作）/ 全自动（仅限最上层单次会话或单次需求周期）。
8. 多运行时兼容：至少 Claude Code 与 Codex 两个 adapter，统一内部事件模型。

### 非目标（v1 不做）
- 不重造 agent，不做「智能体团队」框架（不引入 role/mailbox 运行时那套重设计）。
- 不追求 GitKraken/Fork 全功能对齐（交互式 rebase、Git LFS、forge 深度集成等后置）。
- 不替 agent 维护它们自己的子代理；子代理由父会话管理，Basaka 只观测。

### 反目标（做了就算失败）
- 做成又一个只看不做的提交图浏览器。
- 做成又一个 worktree 管理器（与 Orca 正面同质）。
- 把消息总线做成假设 agent 会实时等待消息的「聊天室」。

## 4. 约束与事实依据

- Claude Code 原生能力（2026-12）：
  - 子代理 `isolation: worktree` 可独立 worktree；`EnterWorktree`/`ExitWorktree`；后台 agent 自带 worktree。
  - Agent Teams（实验性）：lead/teammate、共享任务列表、`SendMessage` 邮箱；社区报告 teammates 的 worktree 隔离有失效问题，常以分文件规避；子代理嵌套深度默认 3。
  - hooks 事件：`SubagentStart`/`SubagentStop`、`PreToolUse`/`PostToolUse`、`Stop`、`Notification`、`TaskCreated`/`TaskCompleted`、`TeammateIdle` 等。
  - 子代理不能主动收消息，只能在父会话回合中通过 `SendMessage` 或 hook 注入 `additionalContext` 送达。
- Orca（Stably，MIT，开源 ADE）：每个 agent 一个 git worktree；支持 Claude Code / Codex / Cursor CLI / OpenCode / Antigravity 等；`orca orchestration` CLI 已有 coordinator 收件箱、task、dispatch、worker、消息、decision gate、嵌套 worker（默认深度 4）。
- GitButler：lanes / virtual branches 的轨道模型可直接借鉴 UI 思路；Tauri 2 + Rust 引擎 + Svelte 5；Fair Source 许可，不可用于造竞品。
- git 能力：`git merge-tree --write-tree` 可在不改工作区的前提下检测冲突及冲突文件。

## 5. 模块拆解

| # | 模块 | 职责 | 要点 |
|---|------|------|------|
| M1 | Git 引擎核心 | 读 DAG、ref、worktree、dirty 状态；所有写操作 | git CLI 或 gitoxide；写操作支持 dry-run；冲突预演 |
| M2 | 轨道画布（前端） | 横向时间轴、泳道、节点卡片、缩放平移、点选侧栏 | 渲染选型（canvas/WebGL vs DOM 虚拟化）待定 |
| M3 | HEAD 与工作区状态 | 每条轨道展示 worktree 真实 HEAD、dirty、detached、未推送 | 按 worktree 读取，不按仓库 |
| M4 | Git 操作与拖拽语义 | commit/amend/rebase/cherry-pick/merge/reset/worktree 增删 | 拖拽语义先定死；不做交互式 rebase |
| M5 | Agent 适配层 | 每 runtime 一个 adapter：启动/附着、事件流、hook 注入、PTY | CC 走 hooks + transcript；Codex 走 notify/日志；统一事件模型 |
| M6 | 轨道-会话绑定 | 一条轨道 ↔ 一个 worktree ↔ 一个主会话；状态机 | 子代理默认不单列轨道，可展开到父节点下 |
| M7 | 消息总线 | 1:1、1:多、全局；收件箱 + 注入点 | 接受投递延迟；hook 在 SubagentStart / UserPromptSubmit 注入未读 |
| M8 | 任务编排 | 分层任务 DAG；与 CC Task 工具同步 | 任务挂 branch/worktree/commit |
| M9 | Diff 审核与合并闸门 | 分支 diff 审阅、冲突 hunk 决策、三档策略 | 全自动仅限顶层单次会话/需求周期 |
| M10 | 持久化 | `.basaka/` 存任务、消息、策略、绑定关系 | 放仓库外或 gitignore，避免污染被管仓库 |
| M11 | 通知与其他 | 桌面通知、托盘、多仓库、遥测 | 后置 |

## 6. 差异化与风险

- 差异化：冲突与合并作为轨道事件可视化；DAG 是唯一主界面；「看得见 + 管得住」而非编排运行时。
- 最大风险 1：M7 消息总线。agent 不主动等消息，协议必须是收件箱 + 注入点。
- 最大风险 2：多 runtime 兼容。不同 runtime 的 hooks/事件保真度不同，需要能力分级（完整观测 / 仅启动与日志）。
- 风险 3：与 Orca 重叠。worktree 隔离、多 agent 启动、基础编排属于 Orca 已覆盖范围，不宜作为卖点。
- 风险 4：M2 画布性能与 M4 操作语义的复杂度控制。

## 7. 待定项

- 技术栈（Tauri + Rust + 前端 vs Electron + TS）
- v1 是「自主启动 agent」还是「附着到已有会话」，或两者都支持
- 第一批 adapter 的优先级与 Codex 事件能力实测
- 画布渲染方案
- 合并闸门中「半自动」的具体交互形态

## 8. 参考

- Orca: https://orca.dev/docs/cli/orchestration
- GitButler: https://blog.gitbutler.com/gitbutler-0-23
- MCP Agent Mail: https://github.com/Dicklesworthstone/mcp_agent_mail_rust
- Gas Town: https://github.com/steveyegge/gastown
- Claude Code tools reference: https://code.claude.com/docs/zh-CN/tools-reference
