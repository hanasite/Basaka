# Phase 5 Notes — 稳定性、发布门禁与 v0.1.0 打包

日期：2026-12-24
范围：Phase 5（引擎日志/CLI/孤儿对账、发布门禁测试、1h 浸泡、主场景 E2E、Windows
NSIS 安装包、发布文档）

本文件记录 Phase 5 的实现事实、打包步骤、安装冒烟结果，以及发布门禁结果。
门禁结果已由 controller 在合并 `main` 后（2026-12-24）回填；1h 浸泡结果见 §5。

## 1. 引擎日志、CLI 与孤儿对账

### 1.1 日志（`crates/basaka-engine/src/logging.rs`）

- 目录：`BASAKA_LOG_DIR`，缺省 `<HOME|USERPROFILE>/.basaka/logs`。
- 文件：`engine.log`，单行格式 `<UTC ISO-8601> <level> [<category>] <message>`；
  消息中的 `\r`/`\n` 替换为空格（防日志注入）；同时 `eprintln!` 到 stderr。
- 轮转：写入前若 `当前大小 + 行长度 > 2 MiB`，将 `engine.log` 重命名为
  `engine.log.1`（覆盖旧 `.1`）再写新 `engine.log`。
- 失败容忍：任何 I/O 错误都被忽略，日志不会导致引擎崩溃/panic。
- 调用点：引擎启动、`repo.open`、RPC 分发错误（只记 method 与错误码，不记
  params/token）、WS 鉴权拒绝、run 启动/停止/退出/孤儿对账、merge 执行结果。
  日志与导出不含 token、hook token、provider env 值或 hook 请求体。
- `basaka logs export --output <dir> [--json]`：复制 `logs_dir()` 下所有
  `*.log*` 到 `<dir>/logs/`，并写 `<dir>/diagnostics.json`
  （`basaka_version`、`os`、`arch`、`git_version`、`exported_at`、`log_files`）。
- CLI `--version`：`basaka --version` / `basaka-engine --version` /
  `basaka-hook --version`（`-V` 同义），均输出 `<name> 0.1.0`。

### 1.2 Agent / 脚本用 CLI（`basaka` 二进制）

- `basaka rpc <method> [--params '<json>'] [--addr host:port] [--token <t> |
  --token-file <path>]`：直接调用引擎 `POST /rpc`，成功把 `result` JSON 打到
  stdout（退出码 0），业务/HTTP 错误把错误 JSON 打到 stderr（退出码 1）。缺省
  地址取 `BASAKA_ENGINE_ADDR` 或 `127.0.0.1:19876`；缺省 token 取
  `BASAKA_ENGINE_TOKEN` 或 `~/.basaka/engine.token`。
- `basaka events [--since-seq N] [--limit M] [--follow] [--addr host:port]
  [--token <t> | --token-file <path>]`：以 NDJSON（每行一个事件信封）输出事件
  流，供 agent/脚本消费（`--follow` 每 250 ms 轮询新事件；`-f` 同义）。
- 既有子命令：`basaka import --conversation <id> [--apply] [--include-hooks]`、
  `basaka logs export --output <dir> [--json]`、`basaka --version`。
- 用途示例（agent 驱动的完整闭环）：`repo.open` → `graph.page` →
  `worktree.create` → `conversation.create` → `run.start` → `run.input` →
  `run.stop`；审阅与合并：`diff.branch` → `merge.preflight` →
  `merge.approve` → `merge.execute`；事件：`basaka events --since-seq <N>
  --follow`。示例见 `README.md` "CLI / agent 控制"。

### 1.3 启动时孤儿对账（`RunManager::new` → `reconcile_orphaned_runs`）

- 遍历持久化 run 中 `state.is_live()` 的项：
  - 判断 pid 存活：Windows `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` +
    `GetExitCodeProcess == STILL_ACTIVE`；Unix `kill(pid, 0)`（`EPERM` 视为存活）。
  - 追加 `run.state_changed { run_id, state: failed, reason }`：
    pid 已死或缺失 → `orphaned: engine restarted`；
    pid 仍存活 → `orphaned: process still running (pid N); not killed`
    （**只报告，绝不杀进程**）。
  - 追加 `run.exited { run_id, exit_code: null, signal: "orphaned", duration_ms: 0 }`。
  - 若该 run 所属 conversation 仍为 `active`，追加
    `conversation.state_changed { conversation_id, state: idle }`。
- 幂等：run 已变 `failed`，第二次调用返回 0、不追加重复事件。
- 已知限制：未记录进程启动时间，PID 复用存在理论误判（见 `KNOWN_LIMITS.md` §6）。

## 2. 打包与安装包

### 2.1 工具链与环境

- Windows 11 Home China x64（10.0.26200）；Node v26.14.0；pnpm 11.6.0（store
  `F:\.pnpm-store\v11`）；Cargo 1.96.0（`RUSTUP_HOME=/d/Rust/.rustup`，
  `CARGO_HOME=/f/.cargo`，`CARGO_NET_OFFLINE=true` 构建）；Tauri CLI
  `@tauri-apps/cli` 2.13.1；tauri crate 2.13.1；`tauri.conf.json` 版本 0.1.0。
- 版本一致性检查：workspace `Cargo.toml` 0.1.0、`apps/desktop/src-tauri/Cargo.toml`
  0.1.0、`tauri.conf.json` 0.1.0、`apps/desktop/package.json` 0.1.0、
  `apps/web/package.json` 0.1.0；根 `package.json` 无 version 字段（私有聚合包）。
  **无版本错配**。

### 2.2 构建步骤（实际执行）

```bash
cd F:/kakuns开源项目/Basaka/.worktrees/phase5
pnpm install --offline --frozen-lockfile        # 已是最新，无需下载
pnpm web:build                                  # tsc --noEmit + vite build -> apps/web/dist
export RUSTUP_HOME=/d/Rust/.rustup CARGO_HOME=/f/.cargo CARGO_NET_OFFLINE=true
export TAURI_BUNDLER_TOOLS_GITHUB_MIRROR="https://gh-proxy.com/"
pnpm --filter @basaka/desktop tauri build
```

- **首次尝试**（未设 mirror）：release 编译成功（2m 15s，`basaka-desktop.exe`
  生成），随后 bundler 打印
  `Downloading https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip`
  并一直无数据（本机直连 `github.com` 不可达，curl 超时），进程挂起，手动终止。
- **解决**：检查 `@tauri-apps/cli` 二进制发现 tauri-bundler 支持环境变量
  `TAURI_BUNDLER_TOOLS_GITHUB_MIRROR`（前缀式镜像，`https://github.com/<path>`
  被改写为 `<mirror>https://github.com/<path>`）。设置
  `TAURI_BUNDLER_TOOLS_GITHUB_MIRROR=https://gh-proxy.com/` 后重新运行，
  无需手工预置缓存：
  - `nsis-3.13.zip`（2,363,925 字节）→ 校验 CLI 内嵌 SHA-1 → 解压到
    `%LOCALAPPDATA%\tauri\NSIS-3.13\`（含 `makensis.exe`、`Plugins`、`Stubs` 等）；
  - `nsis_tauri_utils.zip`（0.6.1）→ 校验 CLI 内嵌 SHA-256 → 解压到
    `%LOCALAPPDATA%\tauri\NSIS-plugins\`（`nsis_tauri_utils.dll`）；
  - 缓存合计 8.0 MB（在默认用户缓存位置，C 盘占用可忽略）。
- 第二次构建（增量）：编译 0.8 s，`makensis` 产出安装包。
- 构建告警（如实记录）：`Patching ... with bundle type information: nsis` 时
  bundler 报告 `Warn Failed to add bundler type to the binary: __TAURI_BUNDLE_TYPE
  variable not found in binary ... Updater plugin may not be able to update this
  package.`。v0.1 未启用 Tauri updater 插件（无 `bundle.createUpdaterArtifacts`），
  该告警对安装/运行无影响；后续启用自动更新时需复核。
- `tauri build` 因配置变化重新生成了 `apps/desktop/src-tauri/gen/schemas/
  {desktop,windows}-schema.json`。
- 构建产物全部位于 F: 的 gitignored `apps/desktop/src-tauri/target/`（约 1.3 GB）。

### 2.3 产物

| 产物 | 路径 | 大小 | sha256 |
|---|---|---|---|
| NSIS 安装包 | `apps/desktop/src-tauri/target/release/bundle/nsis/Basaka_0.1.0_x64-setup.exe` | 2,576,021 字节（2.46 MiB） | `548d3107b092fdaac9e98c4401e370bb6cb952fd4379889a1c8d130c3f4a23e6` |
| 桌面可执行文件 | `apps/desktop/src-tauri/target/release/basaka-desktop.exe` | 9,731,584 字节 | — |

安装包内容：仅桌面壳（`basaka-desktop.exe` + `uninstall.exe`，含内嵌
`apps/web/dist` 静态资源）；**不包含** `basaka-engine`/`basaka`/`basaka-hook`
或 Claude Code CLI。安装为按用户安装（`%LOCALAPPDATA%\Basaka`，无需管理员权限），
注册表项 `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Basaka`
（`DisplayName=Basaka`、`Publisher=Basaka contributors`、`DisplayIcon`、
`InstallLocation`、`UninstallString`、`MainBinaryName`、`DisplayVersion`），
开始菜单快捷方式 `Basaka.lnk`。

### 2.4 本机安装 / 启动 / 卸载冒烟（2026-12-24，Windows 11 x64 开发机）

环境：真实 `basaka-engine`（debug 二进制，`--repo <临时仓库> --port 19876`，
使用默认 `~/.basaka/engine.token`）；系统已自带 WebView2。

1. **静默安装**：`Start-Process Basaka_0.1.0_x64-setup.exe -ArgumentList '/S' -Wait`
   → `exit=0`。
   - 注意：在 Git Bash 中直接写 `/S` 会被 MSYS 路径转换改写成 `S:/`，导致
     NSIS 进入交互模式并挂起（已终止该进程）；改用 PowerShell `Start-Process`
     （或 `MSYS_NO_PATHCONV=1`）后正常静默安装。
   - 校验：`%LOCALAPPDATA%\Basaka\basaka-desktop.exe`（9,731,584 字节，与构建
     产物一致）与 `uninstall.exe` 存在；注册表卸载项与开始菜单快捷方式存在。
2. **启动**：启动已安装 exe（未设置 `BASAKA_ENGINE_*` 环境变量，走默认
   `~/.basaka/engine.token` + `127.0.0.1:19876`）：
   - 进程存活 ≥ 9 s，`MainWindowTitle=Basaka`，RSS ≈ 30.5 MB；
   - 创建 3 个 `msedgewebview2.exe` 子进程（WebView2 初始化成功）；
   - `netstat` 观察到 `127.0.0.1:<ephemeral> -> 127.0.0.1:19876` 的连接
     （TIME_WAIT），说明壳已读取连接信息并实际访问引擎；
   - 随后 `Stop-Process` 结束应用，WebView2 子进程全部退出（无残留）。
3. **静默卸载**：`%LOCALAPPDATA%\Basaka\uninstall.exe /S` → `exit=0`；
   - `%LOCALAPPDATA%\Basaka` 目录已删除；卸载注册表项已删除；开始菜单快捷方式
     已删除；无残留 `basaka-desktop`/`uninstall` 进程。
   - 按设计保留 `~/.basaka`（引擎 token/日志/会话数据）；本次冒烟自建的
     `~/.basaka/engine.token` 与临时仓库已手动清除，引擎已停止。
4. **结论**：应用**未留在本机安装状态**。

### 2.5 本机未验证（需干净 Windows 11 机器人工执行）

- 真实 WebView2 窗口内的 UI 交互全链路：连接成功后打开仓库、创建 worktree、
  启动 Claude Code 会话、内嵌终端输入/resize、diff 与 merge gate、文件夹选择
  对话框；详见 `docs/RELEASE_CHECKLIST.md` §2。
- SmartScreen 首次运行提示（开发机可能已有缓存/不受管策略）、杀毒软件误报。
- 非 ASCII 用户名/安装路径、升级覆盖安装、卸载后重装。

## 3. 安全矩阵（`phase5_security.rs`，实现摘要；结果由 controller 填写）

| 端点/场景 | 期望 | 测试 | 结果 |
|---|---|---|---|
| `POST /rpc` `repo.open` 无 Authorization / 错 token | 401 | `every_endpoint_rejects_bad_auth_origin_host_and_logs_no_secrets` | 通过（已实测） |
| `POST /rpc` `Origin: https://evil.example` / `Host: evil.example` | 403 | 同上 | 通过（400/401/403/101 矩阵已实测） |
| `GET /events` 无 token / 错 token / 恶意外源或 Host | 401 / 403 | 同上 | 通过（400/401/403/101 矩阵已实测） |
| `POST /hook` 无 token / 错 per-run token / 恶意 Origin/Host | 401 / 403 | 同上 | 通过（400/401/403/101 矩阵已实测） |
| `GET /ws` 握手（升级前）无 token / 错 token / 恶意 Origin/Host | 401 / 403 | 同上 | 通过（400/401/403/101 矩阵已实测） |
| 合法 token + 合法 Host/Origin | 200 / 101 | 同上 | 通过（400/401/403/101 矩阵已实测） |
| token 轮换（重写 `engine.token` 文件 + 重启引擎）后旧 token 拒绝、新 token 接受 | 旧 401、新 200 | `token_rotation_is_file_rewrite_plus_restart` | 通过（已实测） |
| 事件流/日志文件中不出现 token 值 | 无泄露 | 同上 + `phase5_logging.rs` | 通过（已实测） |
| 日志导出 `diagnostics.json`/日志不含 token、provider env 值 | 无泄露 | `log_line_writes_sanitized_lines_rotates_and_exports_without_secrets` | 通过（已实测） |

## 4. 边界仓库 / 崩溃 / Fuzz（实现摘要；结果由 controller 填写）

- **`phase5_boundaries.rs`**（真实 git，一测一 §8 行）：unborn 空仓库（打开成功、
  `graph.page` 空、`worktree.create` 拒绝）、bare 仓库（`is_bare: true`，refs/graph 可读；
  **实测**：git 允许在 bare 仓库上 add worktree 且成功并出现在列表中，已按实际行为
  记录到 `PLATFORM_COMPAT.md` §8）、submodule（按普通路径、不递归）、嵌套仓库（普通
  条目）、非空目录/分支已检出错误码（`WORKTREE_PATH_EXISTS` /
  `BRANCH_CHECKED_OUT`）、手工删除的 worktree（`prunable` 报告、不自动删）、
  detached HEAD worktree、进行中 merge（冲突计数、不自动解决）、非 UTF-8 文件名
  （不 panic；Windows 下用 `update-index --cacheinfo` 构造）、大二进制 diff
  （`binary: true`、不返回全文）。各测试文件头部有逐项行为说明，实际状态列已回写
  `docs/PLATFORM_COMPAT.md` §8。
- **`phase5_crash.rs`**：外部 kill agent 进程 → run 终态、不卡 live；
  hard-kill 引擎后重启 → 旧 run 被对账为 failed（dead 或 alive-pid 原因）、
  `run.list` 无 live、同一 conversation 可再次启动 run；`run.stop` → 进程树
  （fixture `spawn-child` 子 sleeper）全部退出。
- **`phase5_fuzz.rs`**：固定种子 40 步随机外部 git 操作（commit/stage/branch/
  checkout/merge/worktree/tag）后 `repo.scan`，断言投影（refs/worktrees/top
  commits）与 `git for-each-ref` / `git worktree list --porcelain` /
  `git rev-list --all -n 50` 一致，无锁错误/崩溃。
- **`phase5_logging.rs`**：日志格式/清洗/轮转/导出脱敏、CLI `--version` 与
  `logs export`、孤儿对账幂等（dead pid + 当前进程 alive pid 场景）。

| 测试文件 | 结果 | 日期 | 备注 |
|---|---|---|---|
| `phase5_logging` | 4 passed | 2026-12-24 | 日志/轮转/导出脱敏、CLI、孤儿对账 |
| `phase5_security` | 2 passed | 2026-12-24 | 401/403 矩阵 + token 轮换 |
| `phase5_boundaries` | 10 passed | 2026-12-24 | PLATFORM_COMPAT §8 全表（真实 git） |
| `phase5_crash` | 3 passed | 2026-12-24 | kill agent / kill engine 重启对账 / 进程树清理 |
| `phase5_fuzz` | 1 passed | 2026-12-24 | `FUZZ_OK ops=40 branches=8 worktrees=2 commits=18` |

## 5. 发布门禁汇总（controller 回填）

| 门禁 | 命令 | 结果 | 日期 |
|---|---|---|---|
| Rust workspace 测试 | `cargo test --workspace -j 4` | 通过：343 passed，0 failed，2 ignored（real_claude、phase5_soak） | 2026-12-24 |
| Rust clippy | `cargo clippy --workspace --all-targets -j 4` | 通过：0 warnings / 0 errors | 2026-12-24 |
| Web 单元测试 | `pnpm web:test` | 通过：12 files / 140 tests passed | 2026-12-24 |
| Web 集成测试（含主场景） | `pnpm web:test:integration` | 通过：3 files / 16 tests passed（engine 4 + merge 4 + main-scenario 8；约 69 s） | 2026-12-24 |
| 主场景 E2E | `apps/web/tests/integration/main-scenario.e2e.test.ts`（MVP_SCOPE 步骤 1–8） | 通过：8 tests（步骤 1–8 全部断言通过） | 2026-12-24 |
| 1h 浸泡 | `BASAKA_SOAK_SECONDS=3600 cargo test -p basaka-engine --test phase5_soak -- --ignored --nocapture` | 通过（3606 s，1 passed）：`SOAK_OK seconds=3600 events=5068 commits=714 pongs=1904 rss_start_mb=18.0 rss_end_mb=20.7 max_gap=0 health_checks=61 last_seq=5068` | 2026-12-24 |
| 安装包构建 | `pnpm web:build && pnpm --filter @basaka/desktop tauri build`（见 §2.2） | 通过，产物见 §2.3 | 2026-12-24 |
| 安装/启动/卸载冒烟 | 见 §2.4 | 通过（本机冒烟） | 2026-12-24 |
| 干净 Windows 11 GUI 验收 | `RELEASE_CHECKLIST.md` §2 | 待人工执行 | |

### 浸泡实测结果（1h，2026-12-24）

```
BASAKA_SOAK_SECONDS=3600 cargo test -p basaka-engine --test phase5_soak -- --ignored --nocapture
SOAK_OK seconds=3600 events=5068 commits=714 pongs=1904 rss_start_mb=18.0 rss_end_mb=20.7 max_gap=0 health_checks=61 last_seq=5068
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3606.38s
```

## 6. 文档与提交范围

本任务（S5）修改/新增：
- 修改：`apps/desktop/src-tauri/tauri.conf.json`（bundle 启用 + NSIS + 元数据 +
  窗口最小尺寸 1024×680）、`README.md`；`tauri build` 自动更新
  `apps/desktop/src-tauri/gen/schemas/{desktop,windows}-schema.json`。
- 新增：`CHANGELOG.md`、`docs/KNOWN_LIMITS.md`、`docs/RELEASE_CHECKLIST.md`、
  `docs/RELEASE_NOTES_v0.1.0.md`、`docs/PHASE5_NOTES.md`。
- 安装包与 `target/` 产物不入库（gitignored，位于 F:）。

## 7. 待人工 / 后续项

- 干净 Windows 11 机器按 `RELEASE_CHECKLIST.md` §2 走查（WebView2 内 IPC/WS
  全链路、真实 Claude Code 交互、SmartScreen、杀软）。
- 代码签名（无证书，v0.1 不签）。
- 安装包是否应捆绑引擎二进制并自动拉起引擎（v0.1 明确不做，见 `KNOWN_LIMITS.md` §1）。
- 修复 `__TAURI_BUNDLE_TYPE` 告警（启用 updater 前）。
- 1h 浸泡已跑完并回填 §5（2026-12-24 13:28:38–14:29，RSS 18.0→20.7 MB，max_gap=0）；全部门禁结果见 §3–§5。
