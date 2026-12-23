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
8. 多运行时兼容：v1 只做 Claude Code 一个完整 adapter（hook + transcript + PTY 兜底）；Codex 先只读验证，实测可用后接入；架构允许后续加 adapter。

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

- 技术栈（已定 Rust 引擎 + Tauri 2 + Web 前端；前端框架待定）
- VSCode 扩展形态的终端方案（webview xterm vs VSCode 终端 API）
- v1 是「自主启动 agent」还是「附着到已有会话」，或两者都支持
- 第一批 adapter 的优先级与 Codex 事件能力实测（v1 已定：CC 完整，Codex 只读验证）
- 画布渲染方案
- 合并闸门中「半自动」的具体交互形态

## 8. Orca 并发模型拆解（Basaka 借鉴）

### 8.1 隔离层：worktree-per-task
- 每个仓库有 base ref（通常 `origin/main`）；每个 worktree 有 start-from ref（base、其他本地分支、某个 SHA、远端分支）。
- 每个 worktree 拥有独立分支、独立磁盘文件、独立 agent 终端（以及编辑器/浏览器标签）。
- 创建在后台进行（`git fetch` + `git worktree add`），侧栏显示进度行，可取消/重试。
- gitignored 依赖的补齐：`orca.yaml` 的 `worktree.sharedDirectories`（符号链接共享）与 `.worktreeinclude`（复制到每个 worktree）。
- 删除 worktree 同时删除目录与分支；若分支有未合并提交，git 拒绝删除时保留分支并提示 Review N Branches。

### 8.2 会话层：agent session 状态
- agent session = 一个 worktree 里一个终端里的一个 CLI agent 进程。
- 状态：working（spinner）、needs-you（等待权限/输入）、done、blocked/failed、idle；来源是终端 OSC 标题序列 + agent hooks + 各 CLI 的 transcript 解析器。
- 子代理（Claude/Codex 的嵌套 subagent）可作为父行下的可展开子项显示。
- 默认以完全自主参数启动各 CLI；退出后显示 Restart 芯片；working→idle 触发通知。

### 8.3 编排层（experimental）
- **Run**：持久命名空间 + coordinator 收件箱，不负责调度。
- **Task**：spec、依赖、状态 `pending/ready/dispatched/completed/failed/blocked`。
- **Dispatch**：任务在一个终端上的一次尝试，是 `worker_done` 与心跳的生命周期权威。
- **Message**：收件箱邮件，类型含 `status`、`dispatch`、`worker_done`、`escalation`、`question`、`heartbeat` 等。
- **Decision gate**：coordinator 持有的问题，未解决前阻塞任务；`gate-create` / `gate-resolve`，先到先得。
- 监督循环：coordinator `check --wait` 长轮询收件箱（FIFO 投递，需 `ack` 才消费），worker 完成后发 `worker_done`（带 taskId + dispatchId + outcome + files-modified），长任务发 `heartbeat`，阻塞用 `ask` 向 coordinator 提问。
- 嵌套 worker 默认深度 4；停止 worker 会连同其 helpers 一起停止。
- 群组寻址：`@all`、`@idle`、`@claude`、`@codex`、`@worktree:<id>` 等，作用域限于发送者所在 Run 的活跃 dispatch；另有 `run:<id>`、`dispatch:<id>`。
- 联邦 worker：`--on <host>` 跨机器放置，后续命令按 Dispatch ID 路由。
- Worker 合约：派发时注入 preamble，告知 worker 如何回报；重试放置必须显式指定，不继承原放置。

### 8.4 合并与审核
- Orca 不做自动合并：diff 相对 start-from ref 审阅，可在 diff 上做行级批注并批量发回 agent 修改；commit、push、开 PR、stack PR 内联在流程里；最终由人审后合并/清理 worktree。

### 8.5 Basaka 借鉴与改进
- 直接借鉴：worktree-per-lane、session 状态检测（hooks + OSC + transcript）、收件箱 + ack + 长轮询、dispatch 生命周期与 worker 合约、decision gate。
- 改进 1：DAG 为主界面，轨道 = worktree = 会话，协调者的收件箱与消息直接画在轨道上。
- 改进 2：冲突与合并闸门可视化（merge-tree 预演 + 虚线冲突边 + 三档策略），补齐 Orca 不自动合并的空白。
- 改进 3：通信拓扑从 coordinator 中心扩展为 1:1、1:多、全局，跨 Run/跨分支可达。
- 改进 4：任务分层：人类对接 agent → 分支 agent → 子任务。

## 9. 决策：Git 优先与适配层架构

### 9.1 方向选择（已定）
第一版采用 **Git 优先**：图、合并、冲突是主角，agent 是挂在轨道上的会话。理由：Agent 优先的驾驶舱形态已有 Orca 覆盖；图为中心的合并/冲突决策是空白。Agent 优先的能力可在后续版本借鉴 Orca 补齐。

### 9.2 适配层原则
各 agent 的事件能力不同：Claude Code 有完整 hooks + transcript；Codex 只有部分通知/日志；其他 CLI 可能只有终端 OSC 标题。因此不定义"每个 agent 必须全部实现"的刚性接口，而是：

- **统一内核事件模型**（最小词汇）：会话生命周期（started / exited）、状态（working / needs-you / idle / done / blocked）、消息投递回执、任务事件。所有 runtime 的输出都归一化成这套事件。
- **适配器 = 声明式描述 + 可选能力插件**。必须实现的能力只有发现与启动；其余能力按 provider 实现并可缺省，产品 UI 按能力降级展示。
- **能力分级**：完整观测（托管 hook）> 仅日志（transcript 轮询）> 仅终端（PTY 输出/标题解析）> 仅启动。UI 必须如实标注当前会话的观测等级。
- **多通道采集 + 归一化 + 优先级裁决**（借鉴 Orca）：同一会话的状态可能来自多个通道，先归一化为统一事件，再按优先级裁决；高优先级通道沉默超时后由低优先级补位。

### 9.3 适配层接口草案（core + 可选 provider）
Core（必需）：
- `id` / `displayName` / `detect()`：是否安装、版本。
- `buildLaunch(profile, worktree)`：返回 argv、env、cwd。
- `capabilities`：声明的能力集合。

可选 provider：
- `HookProvider`：向 worktree/用户配置写入 hook，统一回调到 `basaka hook <event>` shim（如 Claude Code 写 `.claude/settings.json`）。安装需记录归属、可卸载、可回滚，处理并发写锁与跨平台差异。
- `TranscriptProvider`：定位 transcript 文件，增量解析为标准事件（按 session id 关联去重）。
- `StatusProvider`：从 PTY 输出/终端标题模式推断状态（粗粒度：working / idle / 退出）。
- `Injector`：消息投递方式（stdin 键入 / hook 附加上下文 / MCP 工具收件箱 / 文件收件箱），声明投递语义与延迟。
- `TaskProvider`：把运行时自带任务工具映射为标准任务事件。
- `ResumeProvider`：按 session id 重启/恢复。

约定：
- 标准用 JSON Schema 定义事件与接口（独立规范包），实现自由；不做跨进程 RPC 强制要求。
- 为无 hook 的 runtime 提供"包装器/旁路"方案：`basaka wrap <agent>` 在 PTY 层拦截输出并推断事件，或监视 transcript 文件。
- 提供一致性测试夹具：录制真实的 hook 事件 / transcript / PTY 字节流作回放测试，runtime 升级时快速发现解析失效。

### 9.4 采集通道与 v1 范围（已定）
采集通道分层（借鉴 Orca 的 `agent-hooks/README.md` 模型）：
1. **托管 hook**（高优先级）：v1 只做 Claude Code 的 hook 安装器（写 `.claude/settings.json` 并回调本地 `basaka hook` shim）；Codex 的 hook/notify 先只读验证，实测可用后再接。
2. **transcript 轮询**（次优先级）：Claude Code transcript 增量解析。
3. **PTY/标题解析**（兜底）：仅 working/idle/退出等粗状态，用于手工启动或未装 hook 的会话。
4. **OSC 7501（Program Status Protocol）**：v1 **只参考、不参与**。不实现对 OSC 7501 的应答或解析；后续需要时参考 Orca 及多家实现自行编写。
5. **ACP / native chat**：v1 不做。

裁决规则：hook 优先，沉默超时后由低优先级通道补位；不同通道的事件按会话 id 关联去重。v1 只铺 Claude Code 一个完整 adapter，不追求几十个 agent 的覆盖。

### 9.5 Orca 适配层实现要点（供参考）
- 两条主通道：托管 hook（安装器注册表 `managed-agent-hook-registry.ts`，各 agent 代码在 `src/main/<agent>/`，POST 到本地 hook server）与 OSC 7501（从 PTY 读出，Orca 应答 `?` 探测）；另有终端标题/PTY 解析兜底。
- 所有 hook payload 经 `normalize-hook-payload.ts` 归一化，再由 `hook-precedence.ts` 裁决；`src/shared/agent-status/` 管理状态与子代理投影（`child-work/`）。
- 按 agent 有三种集成形态：hooks/插件/扩展、ACP（`src/main/acp/acp-dialects/*`，JSON-RPC over stdio）、纯 PTY。
- 测试靠录制夹具：hook 事件 jsonl、ACP 协议流 jsonl、脚本化假 CLI。

### 9.6 技术栈（已定：Rust）
选择 Rust 的理由：
- 内存安全 + 高性能，适合 git DAG 解析、大量 commit 的轨道绘制数据、本地常驻服务；
- 社区已有大量 Rust 重写项目（如 rust-minecraft 性能提升案例），生态成熟度足够；
- AI 辅助编码可显著降低 Rust 上手门槛。

拟定分层：
- **引擎全部用 Rust**，不绑定 GUI，便于将来出 CLI / headless 模式：git 操作、worktree 管理、adapter 事件归一化与裁决、hook 本地服务、会话管理、持久化。
- **候选 crate**：`gix`（gitoxide）或 `git2` 读 DAG + 调用 `git` CLI 做写操作与 `merge-tree` 预演；`notify` 监听文件与 ref 变化；`portable-pty` 管理 agent 终端；`tokio` 异步运行时；`axum`/`hyper` 做本地 hook HTTP 服务；`rusqlite` 或 JSON 持久化；`serde` 序列化事件标准。
- **GUI 壳（已定）**：Tauri 2 + Web 前端（前端框架待定，倾向 Svelte 5 + TS；终端用 xterm.js，画布用 Canvas/WebGL）。放弃 GPUI 原生方案。

Cargo workspace 建议：`crates/basaka-core`（事件模型）、`crates/basaka-git`、`crates/basaka-agent`、`crates/basaka-hook`、`crates/basaka-engine`（本地服务，可独立运行）、`src-tauri`、前端目录。

### 9.7 分发形态：桌面应用 + 未来 VSCode 扩展（已定方向）
- 目标是将来发行 VSCode 扩展版本，因此架构必须让前端与引擎可复用，不能把逻辑绑在 Tauri 上。
- **引擎做成独立本地服务**：`basaka-engine` 作为独立进程运行，通过本地 HTTP/WebSocket 对外提供 git 操作、会话、事件流与 hook 回调。Tauri 桌面端只是"启动引擎 + 嵌入 Web 前端"的外壳。
- **前端不直接依赖 Tauri API**：核心 UI 只依赖一个平台桥接接口（`PlatformBridge`：窗口控制、文件对话框、打开外部链接等），桌面端实现用 Tauri IPC，VSCode 端实现用 `postMessage` / WebSocket。
- **VSCode 扩展形态**：扩展启动/连接本地 engine，用 `WebviewPanel` 加载同一套 Web 前端；git worktree 操作与终端会话由扩展侧或 engine 侧统一处理。v1 不实现扩展，但目录结构与接口按此约束设计（禁止 `@tauri-apps/api` 出现在 UI 核心代码中）。
- 终端渲染：桌面端用 xterm.js + engine 侧 PTY WebSocket；VSCode 端终端可复用 webview 内 xterm.js，或调用 VSCode 终端 API（待定）。

### 9.8 会话模型（草案）
日常有两种开发方式：
1. 单线程开发：手动切换 HEAD 和分支；
2. 主对话 + 子代理（不显式加子代理也可归此类）。

用户对子代理的态度：子代理会话通常不可见、用完即弃（如 Claude Code），不需要作为独立单元管理。分支上常驻的是"该分支的主对话"，子代理由它内部自行拉起。

会话分两类实体：
- **顶层会话（人机接口）**：用户直接对话的对象（平时用的主对话）。职责是理解需求、拆任务、派给分支会话；轻量改动可直接在顶层会话改（监工亲自下场）。大改动/多分支：由顶层会话拉起分支会话，或像 CC ultracode 模式那样自行扩展子代理。
- **分支会话（lane session）**：绑定到一条轨道/worktree 的主对话，可被复用（resume）。分支会话内部可再拉起子代理，子代理不作为轨道，仅在需要时作为父节点下可展开项展示（依赖 hook）。
- **子代理**：运行时内部概念，用完即弃，不持久化为 Basaka 单元。

手动改动入口：人主动在某个分支做小改动时，可选「复用该分支上一次的分支会话」或「让顶层会话直接改」或「新建会话」。

会话隔离（防止污染日常对话）：
- 原则：Basaka 管理的会话不能和用户日常会话混在一起（例如手动拉起的 agent 在日常会话区留下一堆会话）。
- 方案候选：
  - A. Basaka 自维护会话目录：通过 provider 配置目录覆盖（如 Claude Code 的 `CLAUDE_CONFIG_DIR`）或注入 `--settings` 把 hooks/配置与会话存到仓库外或 `.basaka/` 下；风险是要确认登录态/凭据是否受影响，需实测。
  - B. 共用日常配置，靠 worktree cwd 隔离（Claude Code 按 cwd 归档会话，worktree 路径不同天然分开）；代价是 Basaka 管理的会话仍会出现在该 worktree 的 resume 列表里。
- 倾向：默认 A（Basaka 自己的会话区），B 做兜底；日常配置可选择导入到 A。
- session id 由 Basaka 记录（provider session id、lane、类型），支持 `resume <id>` 复用。

### 9.9 记忆（memory）处理
问题：agent 会写持久化记忆（Claude Code：仓库内 CLAUDE.md、用户级 ~/.claude/CLAUDE.md、按项目自动 memory；其他 agent 类似如 AGENTS.md/GEMINI.md）。A 模式下配置目录分离，记忆会分叉、看不到日常记忆。

按作用域分层处理：
1. **仓库内记忆（CLAUDE.md / AGENTS.md 等，随仓库提交）**：随分支/worktree 天然存在，A/B 模式都不受影响，作为主来源。
2. **用户全局记忆与配置（用户级 CLAUDE.md、skills、settings 等）**：首次启用 A 模式时提供 `basaka import`，从日常配置目录复制/选择性导入到 Basaka 配置目录，由用户审阅。
3. **自动记忆（按项目路径归档）**：A 模式下 agent 写入的自动记忆落在 Basaka 目录内；Basaka 提供"记忆变更审阅"，用户确认后再写回日常记忆（不做静默双向同步，避免污染与并发写坏）。是否可对自动记忆目录做受控映射（指向日常项目记忆目录）待实测。
4. **写回策略**：Basaka 管理的 agent 对用户全局记忆的修改视为待审变更，在 UI 里展示 diff 供确认。

B 模式（共用配置目录）下记忆天然共享，但会话/记忆变更会出现在日常区域，作为兜底选项。

默认顶层会话：新建一个（存在 Basaka 会话区）；可选用 resume 沿用日常对话。

## 10. 参考

- Orca: https://orca.dev/docs/cli/orchestration
- GitButler: https://blog.gitbutler.com/gitbutler-0-23
- MCP Agent Mail: https://github.com/Dicklesworthstone/mcp_agent_mail_rust
- Gas Town: https://github.com/steveyegge/gastown
- Claude Code tools reference: https://code.claude.com/docs/zh-CN/tools-reference
