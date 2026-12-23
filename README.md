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

阶段笔记：[docs/PHASE2_NOTES.md](docs/PHASE2_NOTES.md) · [docs/PHASE3_NOTES.md](docs/PHASE3_NOTES.md)

（状态：Phase 3 — 引擎 `/ws` 网关 + React/TS Canvas 前端 + Tauri 2 桌面壳，开发中。）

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
pnpm web:test                      # 前端单元测试（Vitest）
pnpm web:build                     # 构建 apps/web/dist
pnpm desktop:build                 # Tauri 非打包构建（bundle.active=false）
```

桌面端与 Web 端共用 loopback HTTP/WS 数据面；Tauri IPC 仅用于连接发现与原生文件夹
选择，详见 [docs/PHASE3_NOTES.md](docs/PHASE3_NOTES.md)。

## 许可证

[Apache-2.0](LICENSE)
