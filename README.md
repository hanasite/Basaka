# Basaka

以一个横向可拖动的 git 提交图为主界面，把分支、工作区、AI agent 会话、任务与消息都钉在同一条轨道上的开源桌面工具。

- 目标用户：同时推进多条分支、用多个 agent 并行开发的单人开发者与小团队
- 定位：面向社区的开源产品（v1 先跑通核心闭环）
- 当前状态：**v0.1.0 已发布**（2026-12-24，Windows x64 安装包；见
  [RELEASE_NOTES_v0.1.0.md](docs/RELEASE_NOTES_v0.1.0.md)）

> Two Agents. Two Worktrees. One Git Canvas.

## 下载与安装（Windows x64）

从 [GitHub Releases](https://github.com/hanasite/Basaka/releases/tag/v0.1.0) 下载
`Basaka_0.1.0_x64-setup.exe`（NSIS 安装包，按用户安装到 `%LOCALAPPDATA%\Basaka`）。

- 安装包未签名：首次运行 SmartScreen 可能提示"未知发布者" → "更多信息 → 仍要运行"。
- 前置：Windows 10/11 x64 + WebView2 Runtime（Windows 11 自带）+ Git（`git` 在
  `PATH`，建议 ≥ 2.38）+ Claude Code CLI（用于真实 agent 会话）。
- 安装包只含桌面壳；`basaka-engine` / `basaka` / `basaka-hook` 需从源码构建
  （`cargo build --release --bins`）并加入 `PATH`。
- 桌面壳不会自动拉起引擎，使用前先手动启动引擎（见"快速开始"）。
- 卸载：设置 → 应用 → Basaka，或 `uninstall.exe /S`。

## 功能概览

**Git 引擎与 Worktree**（`crates/basaka-git`、`basaka-core`、`basaka-engine`）
- 打开本地仓库：git 版本检测、边界仓库处理（空仓库、bare、submodule、嵌套仓库、
  进行中 merge、detached HEAD、大二进制）。
- 状态扫描 + 文件监听（300 ms 去抖）+ 5 s 周期对账：外部终端里的 git 操作
  ≤ 6 s 内被投影到界面。
- Worktree 创建（新分支/已有分支/detached）、删除（脏/未合并守卫）、列表
  （`prunable` 报告）；提交图分页；commit/worktree/branch diff（分支为三点
  merge-base diff）。
- 单仓库窗口；事件存储为追加式 SQLite，全局单调 `seq`。

**Diff Review + Merge Gate**（`apps/web` Merge 标签页）
- 选择源/目标分支与策略（`merge_commit` / `fast_forward` / `squash`）→ Preflight
  → 分支 diff → 人工 Approve → Execute merge。
- 冲突：文件列表 + Canvas 红色虚线高亮，禁止批准/执行；目标分支被外部推进转
  `stale`；脏目标工作区返回 `WORKTREE_DIRTY`。
- DiffView：文件列表（+/- 行数、二进制提示、重命名、已读标记）+ hunk/行着色。

**Claude Code 会话与终端**（`crates/basaka-agent`、`crates/basaka-engine`）
- Claude Code adapter：hook 驱动状态（10 个可靠事件）、transcript 解析、PTY
  兜底；`basaka-hook` shim 由 `PATH` 注入。
- PTY 会话：xterm 内嵌终端、原始字节流、输入/resize/resume、停止时进程树终止。
- 会话隔离：默认每对话独立 `CLAUDE_CONFIG_DIR`（A 模式）；`shared` 兜底模式
  不写用户配置目录；`basaka import` 选择性导入全局 `CLAUDE.md`/skills/settings。
- Auto-memory 变更审阅：`memory.list_changes` / `memory.apply_to_user`
  （默认 dry-run）。

**实时网关与桌面壳**（`/ws`、Tauri 2）
- `/ws`：JSON 帧，握手鉴权（bearer token + `Host`/`Origin` 校验）、`subscribe`
  按 `seq` 连续回放、`RESYNC_REQUIRED`、`run.follow/input/resize` 与按偏移的
  `run.output`。
- 桌面壳只有两个 IPC 命令（`engine_connection`、`pick_repo_directory`）；数据面
  与 Web 版共用同一 loopback HTTP RPC + `/ws` 桥。

**稳定性与可诊断性（Phase 5）**
- 引擎文件日志 `engine.log`（2 MiB 轮转 `engine.log.1`）+ `basaka logs export`
  （复制日志并写不含密钥的 `diagnostics.json`）。
- 引擎重启孤儿对账：遗留 live run 标 `failed`（`orphaned: ...`）、发
  `run.exited(signal:"orphaned")`、对话回到 `idle`；存活进程只报告不终止；幂等。
- `--version`：`basaka` / `basaka-engine` / `basaka-hook`。

## 快速开始（从源码）

前置：Rust（edition 2021，rust-version 1.96）、Node 26 + pnpm 11、Git。

```bash
# 1. 安装前端工作区依赖（apps/web + apps/desktop）
pnpm install

# 2. 启动本地引擎（loopback HTTP RPC + /ws）
cargo run -p basaka-engine -- --repo <仓库路径> --port 19876
# 可选参数：--token-file <路径>（默认 ~/.basaka/engine.token，不存在则生成）、
#           --isolation isolated|shared

# 3a. Web 开发模式（Vite，http://localhost:5173）
pnpm web:dev
#   引擎地址/token 通过 VITE_BASAKA_ENGINE_URL / VITE_BASAKA_ENGINE_TOKEN 提供，
#   或打开 http://localhost:5173/#token=<engine-token>；地址缺省 http://127.0.0.1:19876。

# 3b. 桌面开发模式（Tauri 2 壳，需要 WebView2）
#   先另开终端运行 `pnpm web:dev` 提供 devUrl http://localhost:5173，再：
pnpm desktop:dev
#   桌面壳经 IPC 读取连接信息：BASAKA_ENGINE_ADDR（如 127.0.0.1:19876，缺省同左，
#   BASAKA_ENGINE_TOKEN，缺省读取 ~/.basaka/engine.token）。
```

CLI 常用子命令：

```bash
basaka-engine --version
basaka-engine --repo <路径> --port 19876 [--isolation isolated|shared]
basaka logs export --output <目录> [--json]
basaka import --conversation <id> [--apply] [--include-hooks]
basaka rpc <method> [--params '<json>'] [--addr host:port] [--token <t> | --token-file <路径>]
basaka events [--since-seq N] [--limit M] [--follow] [--addr host:port] [--token <t> | --token-file <路径>]
```

### CLI / agent 控制

`basaka rpc` 与 `basaka events` 让脚本或 AI agent 无需界面即可驱动引擎：

- `basaka rpc <method> [--params '<json>']` 直接调用引擎 `POST /rpc`，成功把
  `result` JSON 打到 stdout（退出码 0），错误 JSON 打到 stderr（退出码 1）。
  `--addr` 缺省取 `BASAKA_ENGINE_ADDR` 或 `127.0.0.1:19876`；`--token` 缺省取
  `BASAKA_ENGINE_TOKEN` 或 `~/.basaka/engine.token`（`--token-file` 可显式指定）。
- `basaka events [--since-seq N] [--limit M] [--follow] [--addr host:port] [--token <t> | --token-file <路径>]` 以 NDJSON 输出事件流
  （每行一个事件信封，全局单调 `seq`）；`--follow` 持续轮询新事件。

```bash
# 打开仓库并读取提交图
basaka rpc repo.open --params '{"path":"C:/repo/basaka"}'
basaka rpc graph.page --params '{"limit":50}'

# 创建 worktree、对话并启动 Claude Code run
basaka rpc worktree.create --params '{"branch":"feat/a","path":"C:/repo/basaka-wt-a"}'
basaka rpc conversation.create --params '{"worktree_id":"<wt-id>"}'
basaka rpc run.start --params '{"conversation_id":"<conv-id>"}'
basaka rpc run.input --params '{"run_id":"<run-id>","text":"fix the failing test","submit":true}'
basaka rpc run.stop --params '{"run_id":"<run-id>"}'

# 审阅与人工合并（diff → 预检 → 批准 → 执行）
basaka rpc diff.branch --params '{"branch":"refs/heads/feat/a","base":"refs/heads/main"}'
basaka rpc merge.preflight --params '{"source_ref":"refs/heads/feat/a","target_ref":"refs/heads/main","strategy":"merge_commit"}'
basaka rpc merge.approve --params '{"gate_id":"<gate-id>","approved_by":"human"}'
basaka rpc merge.execute --params '{"gate_id":"<gate-id>"}'

# 订阅事件（agent 循环消费）
basaka events --since-seq 0 --follow
```

（参数名以引擎 RPC 为准：`repo.open` 用 `path`，其余见 `docs/GIT_ENGINE_SPEC.md`
与 `docs/PHASE4_NOTES.md`；`events --follow` 与 `rpc` 均只访问 loopback 引擎。）

## 从源码构建

```bash
pnpm web:build                                   # 构建 apps/web/dist
cargo build --release --bins                     # basaka / basaka-engine / basaka-hook

# Windows 安装包（NSIS → apps/desktop/src-tauri/target/release/bundle/nsis/）
pnpm --filter @basaka/desktop tauri build
```

离线/受限网络下 Tauri 首次打包需要 NSIS 工具缓存，步骤与校验见
[docs/PHASE5_NOTES.md](docs/PHASE5_NOTES.md) §2。

## 测试

```bash
cargo test --workspace -j 4        # 引擎/核心/CLI 测试（含 Phase 5 发布门禁测试）
pnpm web:typecheck                 # 前端类型检查
pnpm web:test                      # 前端单元测试（Vitest，jsdom）
pnpm web:test:integration          # 真实引擎集成测试（engine / merge / main-scenario）
pnpm web:build                     # 构建 apps/web/dist
pnpm desktop:build                 # Tauri 构建（含打包）
```

`web:test:integration` 会在 `beforeAll` 中执行
`cargo build -p basaka-engine --bins`（默认 `RUSTUP_HOME=D:/Rust/.rustup`、
`CARGO_HOME=D:/Rust/.cargo`，可用环境变量覆盖），并在临时目录启动真实
`basaka-engine`；首次运行需先编译引擎。

1h 浸泡（可选，夜间/发布前）：

```bash
BASAKA_SOAK_SECONDS=3600 cargo test -p basaka-engine --test phase5_soak -- --ignored --nocapture
```

可选的真实 Claude Code 冒烟（需本机已安装并登录 `claude`）：

```bash
cargo test -p basaka-engine --test real_claude -j 2 -- --ignored --nocapture
```

## 文档

设计文档：[docs/superpowers/specs/2026-12-23-basaka-design.md](docs/superpowers/specs/2026-12-23-basaka-design.md)

工程规格（v0.1）：
- [DOMAIN_MODEL.md](docs/DOMAIN_MODEL.md)
- [GIT_ENGINE_SPEC.md](docs/GIT_ENGINE_SPEC.md)
- [EVENT_SPEC.md](docs/EVENT_SPEC.md)
- [PLATFORM_COMPAT.md](docs/PLATFORM_COMPAT.md)
- [MVP_SCOPE.md](docs/MVP_SCOPE.md)

发布与阶段笔记：
- [RELEASE_NOTES_v0.1.0.md](docs/RELEASE_NOTES_v0.1.0.md) · [CHANGELOG.md](CHANGELOG.md)
- [RELEASE_CHECKLIST.md](docs/RELEASE_CHECKLIST.md) · [KNOWN_LIMITS.md](docs/KNOWN_LIMITS.md)
- [PHASE5_NOTES.md](docs/PHASE5_NOTES.md) · [PHASE4_NOTES.md](docs/PHASE4_NOTES.md) · [PHASE3_NOTES.md](docs/PHASE3_NOTES.md) · [PHASE2_NOTES.md](docs/PHASE2_NOTES.md)

## 已知限制

见 [docs/KNOWN_LIMITS.md](docs/KNOWN_LIMITS.md)。要点：Windows 一等（macOS/Linux
未验证）、安装包未签名（SmartScreen 警告）、需要 WebView2、loopback TCP 而非命名
管道、仅 Claude Code（无 Codex/forge/fetch/push）、合并冲突仅文件级列表、孤儿进程
只报告不终止、日志仅文件、50k 提交渲染性能未基准测试、桌面壳不管理引擎生命周期。

## 许可证

[Apache-2.0](LICENSE)
