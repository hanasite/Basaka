# MVP_SCOPE.md — Basaka v0.1

日期：2026-12-23
状态：工程规格初稿
路线：C — 最小闭环优先

> Two Agents. Two Worktrees. One Git Canvas.

## 1. v0.1 定义

用户打开一个 Git 仓库，创建两个独立 Worktree，分别在各自 Worktree 运行一个 Claude Code 对话，在同一个 Git Canvas 中观察 Commit、文件变化和 Agent 状态，审阅代码，并由人类确认安全合并。

v0.1 验收主场景（端到端）：

1. 打开一个已有提交的本地 Git 仓库，Canvas 显示提交图；
2. 创建 worktree A（新分支 feat/a）与 worktree B（新分支 feat/b），图上出现两条轨道；
3. 在 A 启动 Claude Code（新对话，Run 运行中），在 B 启动 Claude Code；
4. 两个 agent 各自改文件、提交；Canvas 实时出现新提交、HEAD 移动、dirty 变化与 Run 状态变化；
5. 审阅 A 的 diff；发起 A → main 的合并预检（无冲突）→ 人工确认 → 合并成功，main 更新；
6. 若 B 与 main 有冲突：预检显示冲突、轨道虚线高亮，合并被阻止，状态为 Conflict；
7. 关闭并重开 Desktop：engine 与运行中的 agent 不受影响，重连后状态一致；
8. 在外部终端手动执行 git 操作后，Basaka 在一次对账周期内发现并更新状态。

## 2. 范围控制（硬边界）

**只做**：Claude Code（完整支持）；Git DAG 可视化；worktree 增删；PR/Run 生命周期；diff 审阅；MergeGate（手动策略）；人类确认合并；事件日志与投影；Windows 一等支持。

**暂不实现**：Codex 或其他 agent、VS Code 扩展、Team Server、消息总线、任务 DAG、全自动/半自动合并策略（半自动仅留数据结构）、OSC 7501、ACP/native chat、SSH/远程、多仓库同时打开（单仓库窗口，多仓库后置）、forge 集成（GitHub PR 等）、交互式 rebase、git fetch/push。

## 3. 阶段划分

### Phase 1 — Git Engine + Worktree 基础
**依赖契约**：DOMAIN_MODEL.md、GIT_ENGINE_SPEC.md、PLATFORM_COMPAT.md §4–§8、EVENT_SPEC.md §1–§3.1–3.3。

**功能**
- 打开仓库（校验、git 版本检测、边界仓库处理）；
- 状态扫描：refs、各 worktree HEAD/index/working、index.lock；
- 提交图读取：初始 N 条、分页、增量刷新；
- worktree 创建（新分支/已有分支/detached）、删除、列表；
- diff：commit diff、worktree diff（staged/unstaged）、分支 diff；
- 文件监听 + 去抖 + 周期对账；
- MergeGate 预检与快照（只读）；
- 事件日志、投影、订阅（engine 内部/CLI 可消费）；
- 引擎本地服务骨架（IPC + token 认证）。

**模块边界**
- `basaka-core`：实体类型、事件枚举、状态机；
- `basaka-git`：所有 git 调用与解析，纯库；
- `basaka-engine`：服务、锁、扫描调度、事件存储、RPC；不含 PTY/agent。

**API / 数据结构**
- 见 GIT_ENGINE_SPEC §9 中 `repo.*`、`graph.page`、`refs.list`、`worktree.*`、`status.get`、`diff.*`、`merge.preflight`、`events.subscribe`；
- 数据结构见 DOMAIN_MODEL §2.1–2.4、2.8；事件见 EVENT_SPEC §2–3。

**测试用例**
- 临时仓库夹具：多分支/合并提交/标签（轻量与附注）/detached HEAD/空提交/dirty 各态/untracked/冲突；
- `worktree.create`：新分支、已有分支、分支已检出、目录已存在、非法 ref；
- `worktree.remove`：干净、未提交改动、分支未合并（保留分支提示）；
- 扫描一致性：外部进程执行 `git commit`、`git checkout`、`git add` 后对账能发现；
- merge-tree 预检：无冲突、文本冲突、删除/修改冲突；
- 解析器夹具：`status --porcelain=v2 -z`、`worktree list --porcelain`、`merge-tree` 输出（从真实 git 录制）；
- 大仓库性能基准（生成 5k/50k 提交脚本仓库）。

**验收标准**
- 上述测试全绿（真实 git，非 mock）；
- 1k 提交仓库首屏数据返回 p95 ≤ 300ms（引擎侧）；50k 仓库 ≤ 800ms，分页可用；
- 外部 git 操作后 ≤ 6s 内状态投影更新；
- 引擎无崩溃（fuzz/异常输入返回结构化错误）。

**已知风险**
- `merge-tree --write-tree` 行为/解析 [待实测]；
- 文件监听过载与丢失（依赖对账兜底）；
- Windows 锁/删除/编码问题；
- gix 与 git CLI 读取结果不一致。

---

### Phase 2 — Claude Code Adapter + PTY + Session
**依赖契约**：DOMAIN_MODEL §2.6/2.7、§3.1–3.2；EVENT_SPEC §3.4/§6；PLATFORM_COMPAT §4/§5。

**功能**
- 适配层核心：能力声明、provider 接口、事件归一化、优先级裁决；
- Claude Code adapter：检测/版本、启动（argv）、hook 安装器（写入并管理归属、可卸载）、transcript 解析器、PTY 状态兜底；
- PTY 会话管理：spawn、输入输出、resize、终止（进程树）；
- Conversation / Session / Run 生命周期：新建、resume、结束、崩溃检测；
- 会话隔离 A 模式（独立配置目录/`--settings`）+ `basaka import`；B 模式兜底（profile/引擎 `isolation: shared`，不写用户真实配置目录）；
- 内存/记忆变更检测（最小版：列出被 agent 修改的 memory/记忆文件作为待审变更；run 结束发 `memory.changed`，`memory.list_changes` / `memory.apply_to_user` dry-run + 显式写回；UI Phase 3）[v0.1 仅 JSON/RPC]；
- 观测等级标注与 `session.observation_degraded/recovered`；
- PTY 输出通道（xterm 用）与 `session.output` 节流。

**模块边界**
- `basaka-agent`：适配层与 Claude adapter；`basaka-hook`：本地 hook 回调服务；`basaka-engine`：Run 调度与 PTY；`basaka-core`：事件与状态机。

**API / 数据结构**
- engine RPC：`conversation.create/list/archive`、`run.start/stop/resume/attach`、`run.input`、`run.resize`、`session.list`、`memory.list_changes`、`memory.apply_to_user`、`import.plan/apply`；PTY 字节流走独立二进制/文本 WS 通道（与事件流分离，避免阻塞）；
- CLI：`basaka import --conversation <id>`（默认 dry-run 列表，`--apply` 写入；`--include-hooks` 可选；`env` 始终排除）；`basaka-engine --isolation isolated|shared`；
- 事件：EVENT_SPEC §3.4 全集（含 `memory.changed`）；
- 数据：DOMAIN_MODEL §2.6、2.7；ObservationLevel 枚举；`AgentProfile.isolation`。

**测试用例**
- adapter 单元：hook payload 夹具归一化（录制真实 Claude Code hook 事件）、transcript 夹具增量解析、PTY 标题模式解析；
- hook 安装器：安装→验证配置写入→卸载恢复原配置→再次安装幂等；损坏/并发配置写；
- Run 生命周期：启动、输出、状态转换（Working→NeedsYou→Done）、退出、崩溃（kill 进程）；
- resume：同一 Conversation 第二次 Run 恢复 provider session [待实测 CLI 参数]；
- 隔离 A：会话写入 Basaka 目录且不污染 `~/.claude`（对比目录快照）[待实测]；
- 进程树终止：agent 起子进程后全部清理（Windows Job Object / Unix pgroup）；
- 降级：hook 静默超时后降级并恢复。

**验收标准**
- 真实 `claude` CLI 能在指定 worktree 启动、接收输入、结束，状态与钩子一致；
- 关闭 Desktop 后 Run 继续运行；重开 Desktop 能重新连接并接管输入输出 [待实测 engine 常驻策略]；
- 两个 Run 并行互不干扰，状态事件 seq 顺序正确；
- resume 能回到同一 provider 会话（以 CLI 实际支持为准 [待实测]）；
- 隔离 A 模式下日常配置目录无新增会话文件。

**已知风险**
- Claude Code CLI 标志/配置目录/hook 字段随版本变化 → 需版本检测与夹具回归；
- `CLAUDE_CONFIG_DIR` 影响登录态 [待实测]；
- Windows 下 hook 脚本形态（.cmd/PowerShell）复杂度高；
- transcript 格式未公开、会变；
- 子代理事件展示复杂度（v0.1 可最小化：仅显示父 run 下"有子代理活动中"的布尔标记 [待确认]）。

---

### Phase 3 — Git Canvas + 实时状态整合
**依赖契约**：DOMAIN_MODEL §2.5、GIT_ENGINE_SPEC §7、EVENT_SPEC §7、设计文档前端约束（PlatformBridge）。

**功能**
- Web 前端壳（Tauri 2 + React + TS + Vite），PlatformBridge 抽象；
- 引擎连接：初始状态拉取 + 事件订阅 + 断线重连（seq 续传）；
- Git Canvas：横向时间轴、分支泳道（前端由 commits/refs/worktree 计算布局）、提交节点、HEAD 标记、dirty/未推送角标；
- 缩放/平移/虚拟化渲染（仅渲染可视区）；
- 节点点击 → 侧栏详情（提交信息、diff 入口、关联对话/运行）；
- 节点展开为卡片（可选，v0.1 基础版）；
- 轨道显示会话状态（Working/NeedsYou/Idle/Done/Blocked + 观测等级）与多 Run 堆叠；
- Lane 显示配置覆盖（颜色/顺序/隐藏）；
- 内嵌终端（xterm.js）与对话/Run 启动入口（选 worktree、选 profile、新建/恢复对话）；
- 增量刷新：新提交插入、HEAD 移动动画/即时更新、外部操作更新。

**模块边界**
- `apps/desktop`（Tauri 壳）与 `apps/web`（React 前端）；不含 Git 逻辑，全部走 engine RPC/事件；
- Engine 只提供数据；布局算法放前端 `canvas/layout` 模块（纯函数可单测）。

**API / 数据结构**
- 消费 GIT_ENGINE_SPEC §9 与事件流；PTY 通道；
- 前端状态：`GraphStore`（commits/refs/worktrees/lanes）、`RunsStore`、`EventsStore`（按 seq 应用）。

**测试用例**
- 布局函数单测：线性、分叉、合并、多 pane、1000 节点性能；
- 事件应用单测：乱序（按 seq）、重复、缺口触发 resync；
- 集成：启动 engine + 打开测试仓库，Canvas 显示与 git 一致；
- 重连：断开 WS 后引擎产生事件，重连按 seq 补齐无丢失；
- 大仓库渲染：50k 仓库只加载 1k，帧率/内存预算 [待实测]。

**验收标准**
- 端到端主场景步骤 1–2、4、7–8 可用；
- 1k 提交拖动/缩放 60fps（目标，[待实测]）；50k 仓可打开；
- 事件到 UI 更新延迟 p95 ≤ 200ms；
- 外部 git 提交在 Canvas 自动出现。

**已知风险**
- 画布渲染选型与性能；
- 布局在大量并行分支时的可读性；
- Tauri WebView2 在旧 Windows 的兼容性；
- 高频扫描/事件导致前端抖动（需批量与节流）。

---

### Phase 4 — Diff Review + 人工确认的安全合并
**依赖契约**：GIT_ENGINE_SPEC §6/§8、DOMAIN_MODEL §2.8/§3.3、EVENT_SPEC §3.5、设计文档 §12。

**功能**
- 分支 diff 审阅视图（文件列表 + hunk 展示，按文件已读/批注可留 v0.1 不做批注）；
- MergeGate UI：选择源/目标分支与策略（merge commit 默认；ff/squash 可用性取决于状态）；
- 预检：显示文件数、增删行、冲突预检结果；
- 冲突展示：轨道虚线高亮 + 冲突文件列表；阻止合并；
- 人工确认 → 批准（再次校验快照）→ 执行 → 结果反馈；
- Stale 处理：目标/源变化后提示重新预检；
- 目标分支被检出时的合并策略（干净才允许；否则拒绝并提示）；
- 中断恢复（引擎重启后 Merging 状态核对）。

**模块边界**
- Engine：MergeGate 状态机、锁、CAS、恢复；
- 前端：审阅与闸门面板；不做任何 git 判断。

**API / 数据结构**
- GIT_ENGINE_SPEC §9 `merge.preflight/approve/execute/cancel`；`diff.branch`；
- MergeGate 数据见 DOMAIN_MODEL §2.8；事件见 EVENT_SPEC §3.5。

**测试用例**
- 无冲突合并：目标未检出（CAS 路径）与目标已检出（worktree merge 路径）各一；
- 冲突合并：预检 Conflict、禁止执行；
- Stale：预检后目标分支被外部推进 → approve/execute 拒绝并转 Stale；
- 源 worktree 脏：按策略拒绝；
- 目标 worktree 脏：拒绝并提示；
- CAS 竞态：模拟 old oid 不匹配 → Stale；
- 恢复：模拟 Merging 中断，三种 ref 状态分别落到 Merged/Failed/Stale；
- `--no-ff` / `--ff-only` / squash 行为夹具 [待实测]。

**验收标准**
- 主场景步骤 5–6 可用；
- 任何合并都先经预检快照校验，外部变化不会导致"悄悄合并错误";
- 合并不丢失、不覆盖外部并发提交；
- 失败都给出可理解的原因与下一步指引。

**已知风险**
- worktree merge 路径的脏边界与失败恢复；
- 对象库副作用（merge-tree 写对象）；
- merge commit 作者/提交者信息与 message 的生成策略 [待确认]；
- 多 worktree 同一分支的 git 约束细节 [待实测]。

---

### Phase 5 — 稳定性测试与 v0.1 发布
**功能**
- 端到端测试套件（主场景自动化 + 手动清单）；
- 压力/长稳：2 个 agent 并行 30 分钟、频繁文件变更、事件洪峰；
- 崩溃恢复测试：kill engine / kill agent / 断网无关；
- 安全测试：无 token 拒绝、错误 Origin 拒绝、token 轮换；
- 打包：Windows 安装包（Tauri），macOS 可选手动构建；版本信息；日志导出；
- 文档：README、安装/快速上手、已知限制、待实测更新；
- 发布清单与 v0.1.0 tag。

**测试用例（发布门禁）**
- 主场景端到端脚本化跑通；
- 8h 浸泡（或 1h 等效）无崩溃、无事件丢失、无状态漂移；
- 外部并发 git 操作 fuzz（随机 commit/checkout/branch）后状态投影与 git 实际一致；
- 边界仓库回归（§PLATFORM_COMPAT §8 全表）；
- 进程清理无孤儿。

**验收标准**
- 门禁测试全绿；
- 已知限制文档化（不支持项列表）；
- 安装包在干净 Windows 11 安装可运行（WebView2 存在）。

**已知风险**
- 平台专属 bug 在发布前集中暴露；
- 打包签名/杀软误报（Windows）；
- 文档与实际行为不一致（把待实测更新为已实测）。

## 4. 跨阶段依赖与顺序

```
Phase 1 (git+worktree) ──▶ Phase 2 (adapter+pty+session) ──▶ Phase 3 (canvas+realtime)
                                  │                                   │
                                  └──────────▶ Phase 4 (review+merge) ◀┘
                                                        │
                                                        ▼
                                                 Phase 5 (release)
```
- Phase 3 与 Phase 2 可部分并行（Canvas 布局可先用假数据开发）；
- Phase 4 需要 Phase 1 的 preflight 与 Phase 3 的 UI 骨架。

## 5. 待实测清单（汇总）

- git 版本与 `merge-tree --write-tree` 行为（GIT_ENGINE_SPEC §11）；
- Claude Code CLI：Phase 2 探针已实测配置目录、`--settings`、resume 参数、hook 字段与安装形态、transcript 位置与格式（见 docs/spikes/2026-12-23-claude-code-probe.md）；剩余 `[pending verification]` 见 docs/PHASE2_NOTES.md；
- engine 常驻策略与关闭 Desktop 后行为；
- 前端渲染与性能预算；
- 平台进程树终止（Job Object）、文件监听、长路径、编码；
- 边界仓库行为。
