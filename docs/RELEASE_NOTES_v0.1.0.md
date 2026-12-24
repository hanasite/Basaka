# Basaka v0.1.0 发布说明

发布日期：2026-12-24
仓库：<https://github.com/hanasite/Basaka>
许可证：Apache-2.0

**Two Agents. Two Worktrees. One Git Canvas.**

Basaka 是一个开源桌面工具：主界面是一条可横向拖动的 git 提交图，分支、worktree、
Claude Code 会话、diff 审阅与人工确认的合并闸门都钉在同一条轨道上。面向同时推进
多条分支、用多个 agent 并行开发的单人开发者与小团队。

## 本版亮点

- **Git Canvas**：横向时间轴 + 泳道（worktree 与未检出本地分支各占一条 lane），
  缩放/平移、只渲染可见行；提交节点、HEAD 标记、dirty 徽标；外部终端里的 git
  操作会在一次对账周期内（≤ 6 s）自动出现。
- **Worktree 与并行 Agent**：从 Canvas 创建 worktree（新分支 / 已有分支 /
  detached），在各自 worktree 里启动 Claude Code 对话；两个 run 可同时 live，
  终端内嵌 xterm，支持输入、resize、resume 与停止（进程树终止）。
- **Diff 审阅 + Merge Gate**：选择源/目标分支与策略（`merge_commit` /
  `fast_forward` / `squash`）→ Preflight（干净或冲突文件列表）→ 查看三点
  merge-base diff → 人工 Approve → Execute。目标分支在预检后被外部推进会转
  `stale`，冲突或脏工作区会阻止执行；冲突 gate 在 Canvas 上以红色虚线高亮。
- **会话隔离与记忆待审**：默认每个对话独立 `CLAUDE_CONFIG_DIR`，不污染日常
  `~/.claude`；可用 `basaka import` 选择性导入全局 `CLAUDE.md`、skills 与
  settings（`env` 永不复制）。agent 改动 memory 文件会列为待审变更，显式确认后
  才写回用户目录。
- **稳定性与可诊断性（Phase 5）**：引擎文件日志（`engine.log`，2 MiB 轮转）、
  `basaka logs export` 打包日志与脱敏诊断信息、引擎重启时的孤儿 run 对账
  （只标失败、不杀存活进程）、`--version` 子命令、Windows NSIS 安装包。
- **Agent / 脚本 CLI**：`basaka rpc <method>` 直接调用引擎 RPC（成功输出
  result JSON，失败输出错误 JSON 到 stderr），`basaka events --since-seq N
  --follow` 以 NDJSON 消费事件流，可无界面驱动打开仓库、建 worktree、起 run、
  发输入、diff 审阅与人工合并的完整闭环。

## 下载与安装（Windows x64）

从 GitHub Release 页面下载：

- `Basaka_0.1.0_x64-setup.exe`（NSIS 安装包，按用户安装到
  `%LOCALAPPDATA%\Basaka`，无需管理员权限；大小与 sha256 见
  `docs/PHASE5_NOTES.md` 与 Release 页）

安装包**未做代码签名**：首次运行 Windows SmartScreen 可能提示"未知发布者"，
需选择"更多信息 → 仍要运行"。

前置条件：

- Windows 10/11 x64，已安装 Microsoft Edge WebView2 Runtime（Windows 11 自带）。
- 已安装 Git（`git` 在 `PATH`，需要支持 `git worktree` 与
  `git merge-tree --write-tree`，建议 ≥ 2.38）。
- Claude Code CLI（`claude` 在 `PATH`）用于真实 agent 会话；安装包不捆绑
  Claude Code，也不捆绑引擎。

桌面壳是数据面客户端：数据通过本机 loopback HTTP RPC + `/ws` 与
`basaka-engine` 通信。v0.1 **不会**由桌面壳自动拉起引擎，需先手动启动引擎：

```bash
basaka-engine --repo <仓库路径> --port 19876
# 可选：--token-file <路径>（默认 ~/.basaka/engine.token，不存在则生成）、
#       --isolation isolated|shared
```

然后启动 **Basaka**（开始菜单或桌面快捷方式）。桌面壳按 `BASAKA_ENGINE_ADDR`
（缺省 `127.0.0.1:19876`）与 `BASAKA_ENGINE_TOKEN`（缺省读
`~/.basaka/engine.token`）连接引擎。

卸载：设置 → 应用 → Basaka → 卸载，或运行安装目录下的 `uninstall.exe`
（静默卸载 `uninstall.exe /S`）。

## 快速上手（主场景）

1. 启动引擎并设置 `BASAKA_ENGINE_ADDR` / `~/.basaka/engine.token`，打开 Basaka。
2. 在顶部栏选择本地仓库路径（桌面版使用原生文件夹选择框），Canvas 显示提交图。
3. 创建 worktree A（新分支 `feat/a`）与 worktree B（新分支 `feat/b`），图上出现
   两条泳道。
4. 在 A、B 各新建对话并启动 run（选择 profile，默认 `claude-default`），两个
   agent 并行工作；终端显示 PTY 输出。
5. agent（或外部终端）提交后，Canvas 实时出现新提交、HEAD 移动与 dirty 变化。
6. 切到 `merge` 标签页：源 `feat/a` → 目标 `refs/heads/main` → Preflight →
   查看分支 diff → Approve → Execute merge。
7. 若 `feat/b` 与 main 冲突，预检显示冲突文件列表、轨道红色虚线高亮，合并被阻止。
8. 关闭并重开桌面应用：引擎与运行中的 agent 不受影响，重连后状态一致（按
   `seq` 重放/对账）。

## 已知限制与未实测项

完整列表见 [docs/KNOWN_LIMITS.md](KNOWN_LIMITS.md)。要点：

- **Windows 一等**：macOS / Linux 未做发布验证（代码有跨平台分支，但未实测）。
- **安装包未签名**：SmartScreen 警告；未验证杀软误报。
- **WebView2 必需**：桌面壳依赖 WebView2 Runtime（交互式 IPC + WS 链路仍需在
  干净 Windows 11 上按 `docs/RELEASE_CHECKLIST.md` 手动走查）。
- **无命名管道**：本地服务为 loopback TCP HTTP/WS + bearer token，非命名管道。
- **仅 Claude Code**：无 Codex、无 forge/PR 集成、无 `git fetch/push`、无远程。
- **合并冲突只有文件级列表**：无逐 hunk 冲突内容视图；`squash` /
  `fast_forward` 仅引擎侧单测覆盖，真实引擎 E2E 只覆盖 `merge_commit`。
- **孤儿进程只报告不终止**：引擎重启后发现仍存活的旧 agent 进程会标记为
  orphaned 并保留，需用户自行处理。
- **日志仅文件**：无 UI 日志查看器；用 `basaka logs export` 导出。
- **单仓库窗口**；50k 提交规模的前端渲染性能未基准测试；真实 Claude Code
  交互式（非 fixture）长会话仅做过一次冒烟。

## 校验与发布门禁摘要

- 安装包：`Basaka_0.1.0_x64-setup.exe`，2,576,021 字节（2.46 MiB），sha256 `548d3107b092fdaac9e98c4401e370bb6cb952fd4379889a1c8d130c3f4a23e6`。
- 自动化门禁全部通过：Rust 343 测试、clippy 0 warning、Web 140 单测、真实引擎集成 16 场景（含 v0.1 主场景步骤 1–8）、安全矩阵/边界仓库/崩溃恢复/fuzz 测试、1 小时浸泡（5068 事件零缺口、714 次外部提交、RSS 18.0→20.7 MB）。
- 本机已完成静默安装 → 启动（WebView2 + 连引擎）→ 静默卸载冒烟；干净 Windows 11 的完整 GUI 人工清单见 `docs/RELEASE_CHECKLIST.md`。

## 致谢与许可

Basaka 基于 Tauri 2、React、Vite、xterm.js、axum、rusqlite、portable-pty 等
开源项目构建。本项目以 [Apache-2.0](../LICENSE) 许可发布。
