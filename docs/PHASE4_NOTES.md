# Phase 4 Notes — Diff Review 与人工确认 Merge Gate 的已验证事实与开放项

日期：2026-12-24
范围：Phase 4（`apps/web` 的 DiffView / MergeGatePanel / mergeStore、Canvas 冲突高亮、真实引擎 merge E2E）

本文件汇总 Phase 4 前端与引擎 merge gate 实际依赖的行为（由 Phase 1 引擎测试 +
本阶段 `merge.e2e.test.ts` 真实引擎验证）、代码已决定的开放项，以及仍标
`[pending verification]` 的假设。

## 1. UI 流程

1. 侧栏新增 `merge` 标签页（`Sidebar` → `MergeGatePanel` + `DiffView`）。
2. `MergeGatePanel` 表单选择：
   - source：本地分支（`refs.list` 中 `kind === 'branch'`，显示去掉 `refs/heads/` 的短名）；
   - target：默认 `refs/heads/main`（不存在时取第一个分支）；
   - strategy：`merge_commit` / `fast_forward` / `squash`。
3. `Preflight` → `merge.preflight`（单次调用创建 gate 并预检）→ 自动
   `openBranchDiff(source_ref, target_ref)` 展示分支 diff。
4. Gate 卡片按状态给出可用操作（引擎状态机决定，前端不自行推进）：
   - `ready` → `Approve`（`merge.approve {approved_by:'human'}`）
   - `approved` → `Execute merge`（`merge.execute`）
   - `conflict` / `stale` / `failed` → `Re-preflight`（`merge.preflight {gate_id}`）
   - `draft` / `preflight` / `conflict` / `stale` / `ready` / `approved` → `Cancel`
   - `conflict` / `stale` / `failed` → `Reject`（可带原因）
   - `merged` → 显示 `Merged: <short result_oid>`，`Show in graph` 选中提交
   - `merging` → 只读提示（按钮禁用/不渲染）
   - `conflict` / `stale` / `merging` / `cancelled` / `rejected` / `failed` 状态下
     Approve / Execute 不会出现或保持禁用。
5. `DiffView`（左侧文件列表 + 右侧 hunk 视图）读取 `mergeStore.diff`：
   文件名/重命名箭头、`+N -M`/`Binary file`、hunk 行按 `ctx/add/del` 着色、
   `Mark read`（✓）。（提交详情页的 `Show diff` 走 `openCommitDiff(oid)`。）
6. Canvas：冲突 gate 存在时，对 `source_ref`/`target_ref` 对应 lane 画红色虚线高亮。
7. 事件与 RPC 竞态：`merge_gate.*` 事件由 `engineController` 同步转发到
   `mergeStore.applyEvents`，按 gate id 幂等折叠（未知 gate 先建占位项），随后
   150 ms 防抖 `merge.get` 对账完整记录；最终状态与 `merge.get` 一致。

## 2. RPC 与事件映射

| 动作 | RPC | 返回 / 错误 |
| --- | --- | --- |
| 列出 gates | `merge.list {}` | `MergeGate[]` |
| 读取单个 gate | `merge.get {gate_id}` | `MergeGate \| null` |
| 新建并预检 | `merge.preflight {source_ref,target_ref,strategy}` | `MergeGate`（`state` 为 `ready` / `conflict` / `stale`） |
| 重新预检 | `merge.preflight {gate_id}` | `MergeGate` |
| 批准 | `merge.approve {gate_id,approved_by}` | `MergeGate`（可能直接返回 `stale`，见 §3） |
| 执行 | `merge.execute {gate_id}` | `MergeGate`（`merged` 或带 `failure` 的 `ready`） |
| 取消 | `merge.cancel {gate_id}` | `MergeGate`（`cancelled`） |
| 拒绝 | `merge.reject {gate_id,reason?}` | `MergeGate`（`rejected`） |
| 分支 diff | `diff.branch {branch,base}` | `FileDiff[]`（`base...branch` 三点 diff） |
| 提交 diff | `diff.commit {oid}` | `FileDiff[]` |
| 工作区 diff | `diff.worktree {worktree_id,scope}` | `FileDiff[]` |

引擎 RPC 错误统一为 HTTP 200/400 包体
`{"ok":false,"error":{"code":"...","message":"..."}}`；前端 `HttpBridge` 解析
嵌套 `error` 对象（同时兼容扁平 `{ok:false,code,message}`）后抛出
`RpcError(code, message)`。merge 相关错误码：`MERGE_CONFLICT`、
`CONFLICT_STATE_CHANGED`、`INVALID_PARAMS`、`WORKTREE_DIRTY`（通常体现在
gate.failure，见下）。

事件（与 `merge_gate.*` payload 的 gate 状态折叠）：
`created`→`draft`；`preflighted` 不单独改状态（引擎紧随其后发
`ready`/`conflict`/`stale`）；`conflict`→`conflict`；`stale`→`stale`；
`ready`→`ready`（`failure_code` 非空时同时把失败写入 `gate.failure`）；
`approved`→`approved`；`merging`→`merging`；`merged`→`merged` + `result_oid`；
`failed`→`failed` + `failure`；`cancelled`→`cancelled`；`rejected`→`rejected`；
`recovered`→`resolved_to`。

## 3. 真实引擎验证事实（`merge.e2e.test.ts`，真实 `basaka-engine` + WS）

基线仓库：`main` 含 `shared.txt`（5 行）等；`feat/clean` 自基线改第 5 行并新增
`new.txt`；`feat/conflict` 与 `main` 各自修改 `shared.txt` 第 1 行；`feat/stale`
自 main 旧 tip 新增文件；`feat/dirty` 自基线新增文件。

1. **Clean merge（`merge_commit`）**
   - 预检返回 `state:'ready'`、`snapshot.merge_tree.clean === true`、
     `conflicts: []`、`source_oid`/`target_oid` 与快照一致。
   - WS 依次收到 `merge_gate.preflighted`（`clean:true`）、`merge_gate.ready`、
     `merge_gate.approved`、`merge_gate.merged`（payload `result_oid` 与返回一致）。
   - `diff.branch {branch:'refs/heads/feat/clean', base:'refs/heads/main'}` 为
     **merge-base 三点 diff**：只包含 feat/clean 侧改动（`new.txt` +1/-0、
     `shared.txt` +1/-1），不包含 main 自己在 `shared.txt` 第 1 行的改动。
   - `merge.execute` 返回 `state:'merged'` 与 `result_oid`；
     `refs/heads/main == result_oid`；提交有两个父提交且顺序为
     `[旧 target_oid, source_oid]`；合并后的树含源分支新增/修改内容，主工作区
     干净。
2. **Conflict**
   - 预检返回 `state:'conflict'`、`clean:false`，`merge_tree.conflicts` 含
     `shared.txt`；WS 收到 `merge_gate.conflict`（`files` 含 `shared.txt`），
     不发 `merge_gate.ready`；`approved_by:null`。
   - `merge.approve` 与 `merge.execute` 均返回 RPC 错误 `MERGE_CONFLICT`；
     `refs/heads/main` 不变，`merge.get` 仍为 `conflict`。
   - `merge.cancel` → `cancelled`。
   - 注意：引擎冲突信息只有**文件级列表**（路径 + 可选 kind），没有逐 hunk 冲突
     详情或 `git merge-tree` 的 stage 内容。
3. **Stale（外部 main 前进）**
   - 预检 `ready` 后，在 main 工作区用 git CLI 提交一个不冲突的新文件，使
     `refs/heads/main` 前进。
   - `merge.approve` **不报错**，而是内部重校验后发现快照摘要变化，直接返回
     `state:'stale'`、`approved_by:null`，并发 `merge_gate.stale`（`reasons`
     含 "target ref ..." 类说明）；此时 main 已指向外部提交。
   - 对 `stale` gate 调用 `merge.execute` 返回 RPC 错误 `CONFLICT_STATE_CHANGED`
     （不是 `MERGE_CONFLICT`）；`merge.get` 保持 `stale`，`result_oid:null`，
     main 仍指向外部提交。
   - 前端 `MergeGatePanel` 在 `stale` 下只显示 `Re-preflight` / `Cancel` /
     `Reject`，重新预检后可继续。
4. **Dirty target worktree**
   - 目标分支已在主工作区检出，且主工作区存在未提交修改（本测试为修改
     `shared.txt`）。预检仍为 `ready`（merge-tree 基于已提交对象）；快照记录了
     脏的工作区计数。
   - `merge.approve` 在快照未变化时返回 `approved`。
   - `merge.execute` **不是 RPC 错误**：引擎返回 `state:'ready'`、`approved_by:null`、
     `failure:{ error_code:'WORKTREE_DIRTY', message:'target worktree ... has
     uncommitted changes' }`，并追加 `merge_gate.ready`（payload
     `failure_code:'WORKTREE_DIRTY'`）；未发 `merging`/`merged` 事件；
     `refs/heads/main` 不变；`merge.get` 同样带该 `failure`。
   - 若脏改动发生在预检/批准之后（而非之前），重校验会先判为 `stale`（快照摘要
     变化）而不是 `WORKTREE_DIRTY`。

### E2E 中顺带修复的两个真实缺陷

- **引擎事件广播乱序**：`EventStore::append_inner` 原先在释放 SQLite 连接锁之后
  才 `broadcast::send`，并发 append（如 watcher 扫描与 RPC 同时追加）可能让较大
  seq 先于较小 seq 到达订阅者，WS 网关的连续性检查随即发出 `RESYNC_REQUIRED`
  并停止事件流（E2E 中表现为后续事件丢失）。修复：发送广播时仍持有连接锁
  （`tx.send` 非阻塞），保证广播顺序与 seq 严格一致；新增并发 append 保序单测。
- **HttpBridge 错误包体不匹配**：引擎返回 `{ok:false,error:{code,message}}`，
  旧解析只认扁平 `{ok:false,code,message}`，导致所有引擎业务错误变成
  `RpcError("HTTP_200"/"HTTP_400", ...)`。现同时支持嵌套与扁平结构，并新增单测。

## 4. 测试与耗时

- `merge.e2e.test.ts`（4 个场景）与 `engine.e2e.test.ts`（4 个场景）合计约
  16–19 s（引擎二进制已构建时；首次 `cargo build` 另计）。
- 代表性耗时：Scenario 2（冲突）约 0.5 s；Scenario 3（stale）约 1 s。
- 共享 spawn/等待/事件收集辅助函数抽取在 `tests/integration/helpers.ts`
  （默认 `RUSTUP_HOME=D:/Rust/.rustup`、`CARGO_HOME=F:/.cargo`，可由
  `process.env` 覆盖）。

## 5. 仍为 [pending verification]

- `squash` / `fast_forward` 策略在真实分支组合与 UI 中的完整走查（引擎侧已有
  单测，但真实引擎 E2E 只覆盖 `merge_commit`）；`fast_forward` 在目标前进后
  走 `Merging -> Stale` 的 CAS 路径未在 E2E 中实测。
- 冲突只有文件级列表：UI 不能显示逐 hunk 冲突或冲突行内容；需要引擎/规格后续
  提供 hunk 级冲突信息才能做行内冲突视图。
- 合并提交信息与作者/时间策略：当前为引擎固定格式（`Merge branch '<source>'
  into <target>`，squash 为 `Squash merge <source> into <target>`，提交时间取
  当前 UTC 时间）；自定义 commit message / author 策略未定。
- 崩溃恢复（`merge_gate.recovered`）路径在 UI 中只有折叠逻辑，没有真实恢复场景
  的 E2E；`Merging -> Recovered -> Merged/Failed/Stale` 的界面反馈未验证。
- 并发多窗口 / 多客户端同时对同一 gate 操作时的 UI 冲突提示未实测（以引擎锁和
  CAS 为准）。
- 大型仓库下 `diff.branch` 的响应体量与 DiffView 渲染性能（数千行 hunk）未实测；
  长 diff 的虚拟化未实现。
- Windows CRLF 文件在 diff 行文本中保留 `\r` 的呈现效果未做视觉验收。
