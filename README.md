# Basaka

以一个横向可拖动的 git 提交图为主界面，把分支、工作区、AI agent 会话、任务与消息都钉在同一条轨道上的开源桌面工具。

- 目标用户：同时推进多条分支、用多个 agent 并行开发的单人开发者与小团队
- 定位：面向社区的开源产品（v1 先跑通核心闭环）

设计文档：[docs/superpowers/specs/2026-12-23-basaka-design.md](docs/superpowers/specs/2026-12-23-basaka-design.md)

工程规格（v0.1）：
- [DOMAIN_MODEL.md](docs/DOMAIN_MODEL.md)
- [GIT_ENGINE_SPEC.md](docs/GIT_ENGINE_SPEC.md)
- [EVENT_SPEC.md](docs/EVENT_SPEC.md)
- [PLATFORM_COMPAT.md](docs/PLATFORM_COMPAT.md)
- [MVP_SCOPE.md](docs/MVP_SCOPE.md)

阶段笔记：[docs/PHASE2_NOTES.md](docs/PHASE2_NOTES.md) · [docs/PHASE3_NOTES.md](docs/PHASE3_NOTES.md) · [docs/PHASE4_NOTES.md](docs/PHASE4_NOTES.md)

（状态：Phase 4 — 在 Phase 3（`/ws` 网关 + Canvas 前端 + Tauri 2 壳）之上加入
Diff Review 与人工确认的 Merge Gate 界面。）

## Phase 4 功能（Diff Review + Merge Gate）

- **Merge 标签页**：选择源分支/目标分支/策略（`merge_commit` / `fast_forward` /
  `squash`）→ Preflight 查看 `clean` 或冲突文件列表 → 查看分支 diff（三点
  merge-base diff）→ 人工 `Approve` → `Execute merge`；冲突/过期/失败态只允许
  重新预检、取消或拒绝，不能绕过批准直接执行。
- **DiffView**：文件列表（新增/删除行统计、二进制提示、重命名箭头、已读标记）+
  hunk/行级着色视图；提交详情页 `Show diff` 可看单个提交的 diff。
- **Canvas 冲突高亮**：存在冲突 gate 时，源/目标分支对应的 lane 以红色虚线标出。
- **事件与 RPC 对账**：`merge_gate.*` 事件实时折叠到 `mergeStore`，并以
  `merge.get` 防抖对账；真实引擎行为（stale 由 approve 直接返回、脏工作区由
  execute 返回 `WORKTREE_DIRTY` failure 等）见
  [docs/PHASE4_NOTES.md](docs/PHASE4_NOTES.md)。

## 快速开始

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

测试与构建：

```bash
cargo test --workspace -j 4        # 引擎/核心/CLI 测试
pnpm web:typecheck                 # 前端类型检查
pnpm web:test                      # 前端单元测试（Vitest，jsdom）
pnpm web:test:integration          # 真实引擎集成测试（engine.e2e + merge.e2e）
pnpm web:build                     # 构建 apps/web/dist
pnpm desktop:build                 # Tauri 非打包构建（bundle.active=false）
```

`web:test:integration` 会在 `beforeAll` 中执行
`cargo build -p basaka-engine --bins`（默认 `RUSTUP_HOME=D:/Rust/.rustup`、
`CARGO_HOME=F:/.cargo`，可用环境变量覆盖），并在临时目录启动真实
`basaka-engine`；首次运行需先编译引擎。

桌面端与 Web 端共用 loopback HTTP/WS 数据面；Tauri IPC 仅用于连接发现与原生文件夹
选择，详见 [docs/PHASE3_NOTES.md](docs/PHASE3_NOTES.md)。

## 许可证

[Apache-2.0](LICENSE)
