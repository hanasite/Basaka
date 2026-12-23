# PLATFORM_COMPAT.md

日期：2026-12-23
状态：工程规格初稿（未验证项标 [待实测]）
范围：Windows / macOS / Linux 兼容性、进程管理、边界仓库、本地服务与安全

## 1. 目标平台矩阵（v0.1）

| 平台 | 支持级别 | 说明 |
|---|---|---|
| Windows 10/11 x64 | 一等 | 开发机环境（WebView2 随系统） |
| macOS 13+ (arm64/x64) | 一等（差异项 [待实测]） | |
| Linux x64 (glibc) | 二等/后续 | CI 或社区验证 [待确认 v0.1 是否发 Linux 包] |

## 2. 路径与文件系统

- 统一使用 UTF-8 存储路径；Windows 上路径大小写不敏感。
- **长路径**：Windows 默认 MAX_PATH 260，worktree 位于深目录时可能失败；启用长路径或提示用户缩短路径 [待实测]。
- 符号链接/junction：worktree 目录可能含符号链接；递归监听与清理时不要跟随符号链接（防止循环/越界）。
- 保留文件名（Windows：CON、NUL、尾随点/空格）：diff/文件事件中按原始名称展示，不做截断。
- 路径分隔符：引擎内部用平台原生语义，事件/API 传 `/` 或平台原生（选定：API 传原生路径字符串，比较时规范化 [待确认]）。

## 3. 换行与编码

- `core.autocrlf` 影响 `git status`/diff 的判定；引擎**不修改**用户 git 配置，但纳入 MergeGate 快照的 config 字段（影响合并结果时需提示）。
- 读取 diff 输出时二进制/非 UTF-8 文件按 `--no-color` + 原始字节处理，非 UTF-8 用 lossy 转换展示并标 `binary=true` [待实测]。
- Windows 控制台代码页：调用 git 时设 `LC_ALL=C` / `LANG=C`？Windows 下 git 输出编码受 `core.quotepath` 与 path 编码影响，建议 `-c core.quotepath=false` 并解析 `-z` 输出 [待实测]。

## 4. 进程、PTY 与信号

- PTY：`portable-pty` 跨平台拉起 agent CLI；cwd 设为 worktree 路径；argv 数组直接 spawn，不经 shell。
- 终止进程树（v0.1 实现）：
  - Windows：`CreateProcess` 后收到的是进程句柄；当前用 `taskkill /PID <pid> /T /F` + `portable-pty` 直接 kill 兜底（Job Object 仍未做 [待实测]）；
  - Unix：子进程放入独立进程组（`setsid`/`setpgid`），kill 用 `-pgid`；处理 SIGTERM→等待→SIGKILL [待实测]；
  - `run.stop` 先向 PTY 写 `\x03`，等待 `stop_grace`（默认 1.5 s）后杀进程树。真实 Claude Code 2.1.357 交互空闲时单次 Ctrl-C 不退出，因此超时后 kill 路径是主退出手段。
- Ctrl-C/关闭终端：向 PTY master 写 `\x03` 或发送信号，按 agent 行为处理 [已实测 Claude Code 2.1.357：空闲双击退出、运行中单击仅中断 turn]。
- Hook 命令：hook 设置只写 shim 裸文件名（Unix `basaka-hook hook-forward`，Windows `basaka-hook.exe hook-forward`），引擎启动子进程时把 shim 所在目录 prepend 到子进程 `PATH`（`HookWiring.shim_dir`）；命令行不含路径与引号，PowerShell 与 POSIX shell 行为一致。显式 `hook_command` 覆盖按原样使用，不注入 PATH。
- 孤儿清理：引擎重启时检测旧 run 的 pid 是否存活（同名进程 PID 复用防护：记录启动时间/进程创建时间 [待实测]）；不自动杀未知进程，只标 run 为 orphan 并提示。
- 引擎生命周期独立于 UI：Desktop 关闭后 engine 与 agent 继续；提供 `basaka stop` / 托盘退出才会停 [v0.1 可用简易方式：engine 进程常驻直到用户显式退出或没有客户端且无活跃 run 时退出 [待确认]]。

## 5. 本地服务与 IPC

| 项 | 方案 |
|---|---|
| 传输 | 优先本地 IPC：Windows 命名管道 `\\.\pipe\basaka-<user>`；Unix domain socket `$XDG_RUNTIME_DIR/basaka.sock` 或 `~/.basaka/engine.sock`。WebSocket over TCP `127.0.0.1` 作为备选（Tauri/浏览器调试时）[待确认 v0.1 是否两种都实现] |
| 认证 | 随机 token（32 字节 hex），写入仅当前用户可读的文件（Unix chmod 0600；Windows 用户目录 ACL 默认继承 [待实测]）；每次请求/握手带 token；支持轮换（文件重写，旧 token 失效） |
| 浏览器防护 | 若开 TCP：只绑 `127.0.0.1`、校验 `Origin`（拒绝网页来源）与 `Host`（防 DNS rebinding）、不设宽松 CORS |
| Hook 回调 | 本地 HTTP handler 同样校验 token，token 经环境变量传给 hook 脚本，不写进命令行（防进程列表泄露）|
| 权限边界 | 同一用户下已认证客户端同等权限；多客户端同时连接允许；只读/控制分级后续 |

v0.1 实现决定：本地服务使用 loopback TCP HTTP（`127.0.0.1`），命名管道 / Unix domain socket 未实现；`POST /hook` 以每 run 随机 token（`Authorization: Bearer`，常量时间比较）认证，token 仅经子进程环境变量 `BASAKA_HOOK_URL` / `BASAKA_HOOK_TOKEN` 传递，不写入命令行或事件日志。`basaka-hook` shim 以 ~2 s 超时转发 hook stdin，不阻塞 agent。

隔离配置目录：A 模式（默认）为 `<BASAKA_HOME 或平台 app-data>/conversations/<conversation_id>/claude`；B 模式（`isolation: shared`）直接使用 `CLAUDE_CONFIG_DIR` 或 `~/.claude`，adapter 不在其中写入 settings/trust/hook 文件（仅动态注入 env 与 `--settings` 指向的 Basaka 侧 hook 文件）。

## 6. 文件监听差异

| 平台 | 后端 | 已知差异 |
|---|---|---|
| Windows | ReadDirectoryChangesW | 缓冲区溢出会丢事件；需周期对账兜底 |
| macOS | FSEvents | 事件合并、延迟；重命名语义不同 |
| Linux | inotify | 递归监听需逐目录注册；watch 数量上限 |

统一策略：去抖 300ms + 周期对账 5s + 写操作后强制扫描（见 GIT_ENGINE_SPEC §5）。

## 7. Git 版本与行为差异

- 最低版本：需支持 `git worktree` 与 `git merge-tree --write-tree`（推测 ≥ 2.38）[待实测]；启动时 `git --version` 检测，不满足给出错误 `UNSUPPORTED_GIT_VERSION`。
- 输出格式稳定性：所有被解析的 git 命令都用最稳定的机器可读格式（`-z`、`--porcelain`、`--format=` 自定义）并在解析器层写夹具测试 [待实测 Windows 输出差异]。
- git 可执行文件位置：`git` 在 PATH；macOS 未装 Xcode CLT 时可能没有 git → 明确错误提示。

## 8. 边界仓库与边界情况

| 情况 | 期望行为 | 状态 |
|---|---|---|
| 空仓库（unborn HEAD，无提交） | 打开成功，图显示空状态；禁止创建 worktree/合并直到有首个提交 | [待实测 worktree add 行为] |
| bare 仓库 | 只读或直接拒绝打开（明确错误 `BARE_REPO_UNSUPPORTED`）[待确认 v0.1 策略] | [待实测] |
| submodule | 作为普通路径显示；`git status` 需带 `--ignore-submodules=none` 或默认行为确认 [待实测]；不进入 submodule 内部递归管理 | |
| 嵌套仓库 | 不递归打开子仓库；主仓库视其为普通目录/文件 [待实测 status 表示] | |
| 已有目录非空 | `worktree.create` 拒绝 `WORKTREE_PATH_EXISTS`；空目录允许 | |
| 分支已检出 | `worktree.create` 拒绝 `BRANCH_CHECKED_OUT` | |
| worktree 目录被手动删 | `worktree list` 可能显示 prunable；提示用户 prune，不自动删除 [待实测] | |
| detached HEAD worktree | 正常显示；提交落 detached | |
| 合并/变基中（MERGE_HEAD 存在） | 检测并在 UI 提示"进行中的操作"，v0.1 不自动处理 | [待实测 检测方式] |
| 文件名含非 UTF-8 字节 | lossy 展示并标 `invalid_utf8` | |
| 大型二进制/大文件 | diff 显示二进制提示，不加载全文 | |

## 9. 安全相关（摘要）

- 见第 5 节；另：日志与持久化目录权限仅当前用户；不对网络暴露端口；不执行来自仓库内容（hook 配置等）的任意命令——hook 由 Basaka 安装器管理，用户仓库内的 `.claude` 配置不自动执行 [待确认 范围]。

## 10. 测试矩阵（v0.1）

- 平台：Windows 11 + macOS（如可）+ Linux CI（仅跑非 GUI 单元/集成）。
- 每个边界情况（§8）至少一条集成测试；文件监听/进程树终止需在真实 OS 上跑，不能只 mock。
- 测试用临时目录 + 真实 `git`，测试结束清理 worktree [待实测 Windows 删除锁文件问题]。
