# Basaka v0.1 已知限制

日期：2026-12-24
适用版本：v0.1.0

本文件汇总 v0.1 中**未实现、未验证或有意简化**的行为，来源为
`PLATFORM_COMPAT.md`、`PHASE2_NOTES.md`、`PHASE3_NOTES.md`、`PHASE4_NOTES.md`
中的 `[pending verification]` / 开放项，以及 Phase 5 打包与发布过程中确认的限制。
已实测的行为记录在 `docs/PHASE5_NOTES.md` 与 `docs/RELEASE_CHECKLIST.md`。

## 1. 平台与安装包

- **Windows 一等**：仅在 Windows 11 x64 上开发与验证。macOS 与 Linux 的代码路径
  （FSEvents/inotify、Unix 进程组、Unix socket 相关分支）未做发布验证，也没有
  v0.1 安装包（macOS 需自行构建，见 `apps/desktop/src-tauri/tauri.conf.json`）。
- **安装包未签名**：NSIS 安装包未做 Authenticode 代码签名，首次运行会触发
  Windows SmartScreen "未知发布者"警告；杀毒软件误报未验证。没有自动更新器。
- **需要 WebView2 Runtime**：桌面壳依赖 Microsoft Edge WebView2（Windows 11
  自带，较旧的 Windows 10 可能需要手动安装）。
- **桌面壳不管理引擎生命周期**：v0.1 不会由 Tauri 壳拉起、监督或停止
  `basaka-engine`；用户需先手动启动引擎，关闭桌面应用后引擎与 agent 继续运行。
  没有托盘图标、没有 `basaka stop` 之外的统一退出编排。
- **安装包只包含桌面壳**：`basaka-engine` / `basaka` / `basaka-hook` 需从源码
  构建（`cargo build --release --bins`）并加入 `PATH`；安装包不包含 Claude Code。
- **真实 WebView2 交互链路仍待人工在干净 Windows 11 上验收**：`engine_connection`、
  `pick_repo_directory` 与 WS 连接到真实引擎的全链路在开发机上做过冒烟，但干净
  机器的完整 GUI 清单见 `RELEASE_CHECKLIST.md` 的手动清单。
- **长路径 / 符号链接 / 保留文件名**：Windows `MAX_PATH` 260 限制未做专门处理；
  worktree 位于深目录可能失败。符号链接/junction 不跟随递归监听；Windows 保留
  文件名（CON、NUL、尾随点/空格）未做端到端验证。
- **图标为程序生成的占位图**（`apps/web/public/icon-source.png`），非最终视觉设计。
- **窗口最小尺寸** 1024×680；单仓库窗口（不支持同时打开多个仓库）。

## 2. 本地服务与安全模型

- **loopback TCP，不是命名管道**：本地服务绑定 `127.0.0.1` 的 HTTP RPC + `/ws`
  WebSocket，带 bearer token；Windows 命名管道 / Unix domain socket 未实现。
- **单用户、单 token**：同一用户下所有已认证客户端权限相同；无只读/控制分级。
  token 轮换 = 重写 `~/.basaka/engine.token` 并重启引擎（无在线轮换）。
- **Windows token 文件 ACL** 依赖用户目录默认继承，未单独收紧；Unix 上的
  `0600` 未实测。
- **浏览器防护**：`Host` 必须为本机 loopback；`Origin` 仅允许任意端口 loopback
  页面与 Tauri 壳来源（`tauri://localhost`、`http(s)://tauri.localhost`），缺失
  `Origin` 时允许（原生客户端）；为 Tauri WebView 提供最小 CORS（回显允许来源 +
  OPTIONS 预检），外域仍拒绝。CSP 在 Tauri 配置中为 `null`（加载本地 dist 资源）。
- **不执行仓库内的 `.claude` 配置**：hook 只由 Basaka 安装器写入受管配置；用户
  仓库自带的 `.claude` 设置不自动执行（范围未做穷尽验证）。
- **隔离模式 B（`shared`）有风险**：复用用户真实 Claude 配置目录，会话/transcript
  与 auto-memory 出现在用户日常区域；不写用户配置目录、不会导入/回写记忆
  （`memory.*` 返回空或业务错误）；用户需自行信任 worktree 路径。与真实交互式
  Claude Code 的组合未实测。
- **`basaka import` 的 `settings.json` 始终排除 `env`**；`hooks` 默认不导入，
  需 `--include-hooks`。导入只作用于 A（isolated）模式。

## 3. Agent 与 Claude Code

- **仅支持 Claude Code**；Codex 或其他 agent、VS Code 扩展、Team Server、
  消息总线、任务 DAG、全自动/半自动合并策略（仅留数据结构）、OSC 7501、
  ACP/native chat 均未实现。
- **真实 Claude Code 交互式长会话未经自动化验收**：自动测试用
  `basaka-fixture-agent` 替代 `claude`；真实 Claude Code 2.1.357 只做过一次
  单 prompt 冒烟（`real_claude`，见 `PHASE2_NOTES.md` §3）。ESC/resize/suspend、
  cc-switch 代理离线时的失败表现、长会话、`--fork-session`、跨 cwd resume 等
  未验证。
- **Windows 进程树终止未用 Job Object**：`run.stop` 用 Ctrl-C → 宽限期 →
  `taskkill /T /F` + 直接 kill 兜底；root 先退出后子进程清理依赖 ConPTY/
  portable-pty 兜底，极端情况下可能残留。
- **Hook 命令路径**：shim 目录经 `PATH` prepend，命令行不含路径/引号；shim 文件
  名含空白时拒绝启动该 run。`CLAUDE_PROJECT_DIR` 在子目录启动时的取值、
  hook 的 JSON stdout 决策协议、`async`/`timeout`/`shell` 字段未验证。
- **Transcript 解析**按白名单 `user`/`assistant`/`system`；Claude Code 版本升级
  可能改变格式。`summary`/`compact` 产生的记录类型、非 ASCII/超长 cwd slug 未
  验证。`--fork-session`、`--session-id` 冲突未验证。
- **`memory.changed` 仅报告 added/modified**：agent 删除 memory 文件不会进入
  待审列表；shared 模式下无待审变更。

## 4. Git 引擎与边界仓库

- **bare 仓库**：v0.1 打开后按只读处理，`worktree.create` 拒绝（详见
  `PLATFORM_COMPAT.md` §8 与 `PHASE5_NOTES.md`）。
- **空仓库（unborn HEAD）**：可打开，图为空；在有首个提交前禁止创建 worktree。
- **进行中的 merge/rebase**：可打开并显示冲突计数，v0.1 不自动解决或中止。
- **非 UTF-8 文件名**：lossy 展示；Windows 上难以创建此类夹具，回归依赖单元级
  lossy 解析测试。
- **最低 git 版本**：需支持 `git worktree` 与 `git merge-tree --write-tree`
  （推测 ≥ 2.38，未在所有版本上验证）；启动时检测并返回
  `UNSUPPORTED_GIT_VERSION`。
- **无 `git fetch` / `push` / 远程操作**；无 forge 集成（GitHub PR 等）。
- **单仓库**；多仓库同时打开后置。
- **1k/50k 提交性能目标**只有引擎侧冻结的测试夹具覆盖；前端 50k 提交渲染帧率、
  低端机上 60fps 目标未做基准测试。长 diff（数千行 hunk）的虚拟化未实现。
- **Windows CRLF** 在 diff 行文本中保留 `\r` 的视觉呈现未做验收。

## 5. Merge Gate

- **冲突信息只有文件级列表**：没有逐 hunk 冲突详情或 `git merge-tree` stage
  内容；UI 无法显示行内冲突视图。
- **策略覆盖不均**：`merge_commit` 有真实引擎 E2E 覆盖（clean / conflict /
  stale / dirty target）；`squash` 与 `fast_forward` 仅引擎单测覆盖，
  `fast_forward` 在目标前进后走 `Merging -> Stale` 的 CAS 路径未在 E2E 中实测。
- **合并提交信息与作者策略固定**：`Merge branch '<source>' into <target>` /
  `Squash merge <source> into <target>`，时间取当前 UTC；不支持自定义。
- **崩溃恢复（`merge_gate.recovered`）** 只有前端折叠逻辑，无真实恢复场景 E2E。
- **多客户端并发操作同一 gate** 的 UI 冲突提示未实测（以引擎锁与 CAS 为准）。

## 6. 事件流、终端与日志

- **孤儿 run 只报告不终止**：引擎重启时对持久化中仍为 live 的 run 追加
  `run.state_changed(failed, reason)` 与 `run.exited(signal:"orphaned")`；若旧
  agent 进程仍存活，reason 为 `orphaned: process still running (pid N); not
  killed`，引擎**不会**杀它（PID 复用存在理论风险，未记录进程启动时间）。
  对账幂等：再次重启不会重复追加事件。
- **日志仅文件**：`engine.log`（2 MiB 轮转 `engine.log.1`）位于
  `BASAKA_LOG_DIR` 或 `~/.basaka/logs`；没有 UI 日志查看器、无结构化日志级别
  配置、无日志文件数量上限。
- **`basaka logs export`** 只复制日志文件并写 `diagnostics.json`（版本/OS/架构/
  git 版本/时间/文件名），不采集事件库或系统信息；不含 token 与 env 值由调用点
  纪律保证（错误日志只记 method/code，不记 params/token）。
- **PTY 输出缓冲**：每 run 256 KiB ring；`session.output` 摘要 250 ms 节流、
  4000 字符、32 KiB 缓冲上限。断线重连依赖 `run.snapshot` + offset 连续性，
  `Lagged` 时需重新 follow。
- **事件广播容量 1024**：订阅者落后会收到 `RESYNC_REQUIRED` 并需重订阅。
- **事件库为单文件 SQLite**；无归档/清理策略（v0.1 按使用自然增长）。

## 7. 前端与桌面壳

- **单仓库窗口**；无多标签/多窗口同步 UI 冲突提示。
- **无批注**：diff 只有已读标记，不支持评论/批注（v0.1 不做）。
- **桌面壳只有两个 IPC 命令**（`engine_connection`、`pick_repo_directory`）；
  数据面与 Web 版共用 loopback HTTP/WS 桥，因此桌面版也要求手动启动引擎。
- **`blocking_pick_folder`** 在 async command 中调用，Windows 上运行于非主线程；
  其他平台的主线程约束未验证。
- **CSP 为 `null`**（简化加载本地 dist）；未做严格 CSP 收紧。
- **50k 提交渲染性能**、事件到 UI p95 ≤ 200 ms 的预算在真实 WebView2 中未做
  系统性基准。

## 8. 尚未覆盖的测试 / 验证项

- **8h 浸泡**：以 1h soak harness 作为等效替代（结果见
  `docs/PHASE5_NOTES.md` 与 `docs/RELEASE_CHECKLIST.md`）。
- **干净 Windows 11 装机验收**（WebView2 存在、SmartScreen、安装/升级/卸载、
  真实 Claude Code 交互）需人工执行，清单见 `docs/RELEASE_CHECKLIST.md`。
- **macOS / Linux**：未构建、未测试。
- **真实多用户/多机**：无远程、无团队场景，不在 v0.1 范围。
