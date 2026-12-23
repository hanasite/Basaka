# Phase 3 Notes — Git Canvas、事件流与桌面壳的已验证事实与开放项

日期：2026-12-24
范围：Phase 3（Tauri 2 + React/TS/Vite 桌面前端、`/ws` 事件与 PTY 输出网关、Canvas 布局、lane 显示覆盖）

本文件汇总 Phase 3 实现实际依赖的协议与语义、代码已决定的开放项，以及仍标
`[pending verification]` 的假设。

## 1. `/ws` 网关协议

端点：`GET /ws`（与 `/rpc`、`/hook` 同端口，仅 loopback）。
帧格式：JSON 文本帧（axum 0.7 `Message::Text`），所有消息由 `type` 字段区分。

### 1.1 握手与鉴权

- 升级前依次校验：`Host` 必须为 `127.0.0.1[:port]` / `localhost[:port]`（失败 403）；
  `Origin` 若存在必须为本服务 loopback origin（缺失允许，其他 403）；
  bearer token 常量时间比较（`Authorization: Bearer <token>` 或
  `?token=<token>`，任一匹配即可；失败 401）。
- token 从不出现在事件日志、错误消息或帧内容中。
- 升级成功后服务端立即发送 `hello`：
  `{"type":"hello","latest_seq":<i64>}`（当前无打开仓库时为 0）。

### 1.2 帧一览

| 方向 | `type` | 字段 | 说明 |
| --- | --- | --- | --- |
| C→S | `subscribe` | `since_seq: i64` | 订阅事件流；替换本连接上的旧订阅 |
| C→S | `run.follow` | `run_id: string` | 关注某 run 的原始 PTY 输出，回发 snapshot |
| C→S | `run.unfollow` | `run_id: string` | 停止转发该 run 的输出块 |
| C→S | `run.input` | `run_id`, `text: string`, `submit: bool` | 写入 PTY；`submit=true` 追加 `\r` |
| C→S | `run.resize` | `run_id`, `cols: u16`, `rows: u16` | 调整 PTY 尺寸（0 尺寸为 `INVALID_PARAMS`） |
| C→S | `ping` | — | 心跳，回 `pong` |
| S→C | `hello` | `latest_seq: i64` | 连接建立即发 |
| S→C | `event` | `event: EventEnvelope` | 与 `events.subscribe` 相同的事件信封（含全局单调 `seq`） |
| S→C | `error` | `code`, `message`, 可选 `latest_seq` / `run_id` | 见 1.3 |
| S→C | `run.snapshot` | `run: AttachResult` | 含 `output_total_bytes` |
| S→C | `run.output` | `run_id`, `end_offset: u64`, `data: base64` | 原始 PTY 字节，标准 base64（带 padding） |
| S→C | `pong` | — | 心跳应答 |

### 1.3 错误码

`INVALID_MESSAGE`（非法 JSON / 未知 type / 二进制帧）、`INVALID_PARAMS`
（缺参数、空 `key`、无打开仓库、尺寸为 0）、`UNAUTHORIZED`（仅 HTTP 握手阶段）、
`RESYNC_REQUIRED`（必带 `latest_seq`）、`RUN_RESYNC_REQUIRED`（必带 `run_id`）、
`UNKNOWN_RUN`（未知或已不在运行的 run）、`INTERNAL`。

已知 type 但字段非法、未知 type、坏 JSON 都只回 `error` 帧，连接保持可用。

### 1.4 `subscribe` 语义

1. 先订阅当前仓库 `EventStore` 的广播通道（容量 1024），再分页读取
   `events_since(since_seq, 1000)` 直到取空；因此回放期间新提交的事件不会丢。
2. `replay_decision(since_seq, first_available, latest_seq)`：

   | 条件 | 决策 |
   | --- | --- |
   | `since_seq < 0` 或 `since_seq > latest_seq` | `RESYNC_REQUIRED` |
   | `since_seq == latest_seq` | 仅实时（LiveOnly） |
   | `since_seq == 0` | 从日志开头回放后转实时 |
   | 首条回放事件 `seq == since_seq + 1` | 回放后转实时 |
   | 其他（缺号） | `RESYNC_REQUIRED` |

3. 回放帧与后续实时帧严格按 `seq` 递增；`seq <= last_sent_seq` 的实时事件被丢弃。
4. 实时阶段若出现 `seq != last_sent_seq + 1` 或广播 `Lagged`：发送带 `latest_seq`
   的 `RESYNC_REQUIRED` 并停止事件流（客户端需重新 `subscribe`）。
5. 客户端重连时带 `since_seq = 已应用的最大 seq`，服务端只回放之后的连续事件，
   不重不漏。

## 2. 偏移与重同步语义（PTY 原始输出）

- PTY reader 线程按块把字节写入 256 KiB `OutputRing` 并转发到 run 的输出通道；
  `RunManager::on_output` 在状态锁内累加 `output_total` 并生成
  `RunOutputChunk { run_id, end_offset, bytes }`，锁外广播（容量 1024，不阻塞 PTY 排空）。
- `run.output.end_offset` = `on_output` 观察到的累计字节数；块内字节原始传输，
  非 UTF-8 / 跨块多字节字符不经字符串转换，由前端 base64 解码为 `Uint8Array`。
- `AttachResult.output_total_bytes`：
  - live run 取 PTY ring 当前 `total_bytes`（即 snapshot 字节对应的累计偏移）；
  - finished run 取保留 ring 的 `total_bytes`（无 ring 时为 0）。
  - ring 的推送先于输出通道发送，`on_output` 计数最多滞后一个块；两者统计的是
    同一字节流。snapshot 使用 ring 总数可让
    `end_offset > snapshot.output_total_bytes` 过滤精确无重复：快照字节与后续块
    首尾相接。
- `run.follow`：先订阅输出广播，再 `attach`，发 `run.snapshot`，之后仅转发该
  run 且 `end_offset` 大于快照偏移的块；同一连接可同时 follow 多个 run。
- 输出广播 `Lagged`：清空所有 follow 并丢弃输出订阅，对每个被 follow 的 run 发送
  `RUN_RESYNC_REQUIRED { run_id }`；客户端重新 `run.follow`（重新快照）即可恢复。
- `TerminalController`（前端）：`end_offset <= lastOffset` 的块丢弃；快照偏移
  回退或 `live=false` 时先复位终端再写快照；`needsResync` 由上层重新 `attach` +
  `follow`。
- `run.input` / `run.resize` 直接委托 `RunManager::input/resize`，失败以 `error`
  帧返回（未知/不在运行 → `UNKNOWN_RUN`，0 尺寸 → `INVALID_PARAMS`）。

## 3. Lane 派生一致性

- 引擎 `lanes.list` 返回 `derive_lanes(repo_id, worktrees, refs, configs)`
  （`crates/basaka-core/src/lane.rs`），前端 `canvas/layout.ts::deriveLanes` 镜像
  同一规则：
  - 每个 worktree 一条 lane：有分支（含 unborn）→ `wt:<id>+ref:<ref_name>`，
    detached → `wt:<id>`；`tip_oid` 取自 HEAD（unborn 为 null）。
  - 未被任何 worktree 检出的本地分支（`refs/heads/*`）→ `ref:<ref_name>`，按名称
    排序；tag / remote ref 不产生 lane。
  - `LaneDisplayConfig` 按 key 覆盖 title/color/order/hidden；hidden lane 仍保留在
    结果中由渲染端跳过。
  - 结果排序：有显式 `order` 的按升序在前，其余按派生顺序（worktrees 顺序，然后
    分支名）。
- `lane.display_set`：缺省（或 null）的 `title`/`color`/`order` 表示清除该项覆盖
  （持久化为 NULL）；`hidden` 缺省为 false；`key` 不可为空。
- `lane.display_clear`：删除该 key 的覆盖并返回 `{"cleared": true}`（幂等）。
- Canvas 列分配（`computeLayout`）只在前端计算：新→旧提交按活跃 tip 收敛到最左
  列，分叉/合并分配最低空闲列；lane 按 `tip_oid` 匹配节点列，不命中或 hidden 的
  lane 列号为 -1 且不占列。
- `profiles.list`：始终包含内建 `claude-default`（`is_default: true`，无 env /
  extra_args 字段）；配置的 profile 按 id 排序，默认项在前。

## 4. Tauri 2 桌面壳与 IPC 范围

- 壳：`apps/desktop`（npm 包 `@basaka/desktop`，Tauri CLI 2.13 / API 2.13 /
  plugin-dialog 2.9）与 `apps/desktop/src-tauri`（独立 Cargo 工作区，crate
  `basaka_desktop_lib`）。`tauri.conf.json`：productName `Basaka`、identifier
  `top.yosak.basaka`、窗口 1440×900、`devUrl http://localhost:5173`、
  `frontendDist ../../web/dist`、`bundle.active: false`（安装包留到 Phase 5）。
- Tauri 命令（仅两个）：
  - `engine_connection() -> { baseUrl, token }`：地址取 `BASAKA_ENGINE_ADDR`
    （如 `127.0.0.1:3000`）否则默认 `127.0.0.1:19876`；token 取
    `BASAKA_ENGINE_TOKEN` 否则读取 `~/.basaka/engine.token`（trim，空文件报错）。
  - `pick_repo_directory() -> Option<String>`：经 `tauri-plugin-dialog`
    `blocking_pick_folder` 打开原生目录选择框。
- **偏差说明**：数据面在 Web 与桌面两端都保持 loopback HTTP JSON-RPC + `/ws`
  WebSocket；Tauri IPC 只负责连接发现与文件夹选择（没有用 Tauri command 代理
  RPC 或事件流）。这样 Web 版与桌面版共享同一 `HttpBridge` / `PlatformBridge`，
  WS 的鉴权、重连、重放语义只有一份实现；也意味着桌面壳仍要求本机引擎进程
  运行并监听 loopback。
- 前端桥选择：`selectBridge()` 检测 `'__TAURI_INTERNALS__' in window` →
  `DesktopBridge`，否则 `HttpBridge(resolveDevConnection())`（`VITE_BASAKA_ENGINE_URL`
  / `VITE_BASAKA_ENGINE_TOKEN`，缺省 `http://127.0.0.1:19876` 且支持
  `#token=` hash）。`DesktopBridge` 首次 `rpc`/`connect` 时懒调用
  `engine_connection`，在解析完成前把同步调用排队，之后全部委托 `HttpBridge`；
  `pickRepoDirectory` 直接调用原生命令。
- UI 核心（`apps/web/src/**`，除 `bridge/DesktopBridge.ts`）不导入
  `@tauri-apps/*`；`@tauri-apps/api` 仅被 `DesktopBridge.ts` 静态引用。
- `capabilities/default.json` 仅授予 `core:default`、`dialog:default`；
  `csp: null`（Phase 3 简化，加载本地 dist 资源）。
- 图标由 `apps/web/public/icon-source.png`（1024×1024 占位图）经
  `pnpm --filter @basaka/desktop tauri icon` 生成，正式品牌图标待后续替换。

## 5. 前端核心要点

- 事件应用严格按 `seq`：`store/events.ts::applyEvents` 只接受 `lastSeq+1` 起的
  连续前缀，重复丢弃，缺口置 `gap: true` 并交给 `engineController` 走
  `RESYNC_REQUIRED` 路径（刷新快照 + 以新 `latest_seq` 重新订阅）。
- Zustand store：`graphStore`（repo/commits/refs/worktrees/lanes/lastSeq/connection）、
  `runsStore`（conversations/runs/sessions/profiles/memoryChanges）、`uiStore`
  （connection/sidebarTab/lastError/resyncCount/terminalEvent）。
- Canvas 用纯 TS 视口数学（`canvas/viewport.ts`，zoom 限 0.25–3，`zoomAt` 保持光标
  下世界点不动）与 `visibleRows` 行级虚拟化；`GraphCanvas` 只画可见行。
- 终端使用 `@xterm/xterm` + `@xterm/addon-fit` 动态导入，`TerminalController` 负责
  快照/块偏移连续性。

## 6. 仍为 [pending verification]

- WebView2 下 50k commit 规模的渲染性能与滚动帧率未实测；60fps 动画目标未验证。
  Canvas 目前按 `visibleRows` 虚拟化绘制，缺少大型仓库基准。
- 桌面壳只验证了 `cargo check` 与非打包构建（`tauri build --debug --no-bundle`）；
  交互式 `tauri dev` / 真实 WebView2 窗口里 `engine_connection`、
  `pick_repo_directory` 与 WS 连接的全链路冒烟仍待人工执行。
- `bundle.active: false`：安装包、升级器与代码签名属 Phase 5。
- `blocking_pick_folder` 在 async command 中调用（Windows 上运行于非主线程）；
  其他平台的主线程约束未验证。
- `Tauri` 桌面壳与引擎进程的生命周期编排（由壳拉起/监督 `basaka-engine`）未实现：
  Phase 3 假定用户先手动启动引擎。
- Phase 2 的 PowerShell / Git Bash hook 宿主结论未受影响，但桌面版若改变引擎的
  父进程环境（如未继承 `SHELL`）需复测 hook 命令解析。
- 图标为程序生成的占位图，非最终视觉设计。
