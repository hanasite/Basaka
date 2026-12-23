# GIT_ENGINE_SPEC.md

日期：2026-12-23
状态：工程规格初稿（未验证的 Git 行为标 [待实测]）
范围：`crates/basaka-git` 与 `basaka-engine` 中 Git 相关职责；v0.1

## 1. 职责与边界

`basaka-git`（纯库，无 UI、无进程管理）负责：

- 打开/校验仓库，读取 Git 状态（refs、HEAD、worktree、index、working tree）；
- 读取提交图（分页/增量）与提交/工作区 diff；
- 执行 Git 写操作（worktree 增删、commit、merge）；
- MergeGate 预检快照与安全执行；
- 向 engine 输出**原始快照**；engine 负责比较快照、写事件、更新投影。

不负责：进程/PTY（basaka-agent）、事件日志（basaka-core/engine）、UI 布局。

## 2. Git 命令调用策略

- **读**：优先 `gix` 读取 refs/对象/提交图；状态（index/worktree/dirty/unmerged）通过 `git status --porcelain=v2 -z --branch` 与 `git worktree list --porcelain` 取得，解析器需带夹具测试。若 `gix` 在某检查项与 git CLI 不一致，以 git CLI 为准 [待实测]。
- **写**：一律调用 `git` CLI（`git -C <worktree> ...`），不重造对象写入逻辑；`argv` 数组直接 spawn，不经 shell。
- 所有 git 调用统一：超时、取消、捕获 stdout/stderr/exit code、固定 `LC_ALL=C`（或等效保证输出稳定）[待实测 Windows 编码影响]、设置 `GIT_TERMINAL_PROMPT=0` 防止交互阻塞。
- 所有 git 调用清除继承的 `GIT_DIR`、`GIT_WORK_TREE`、`GIT_INDEX_FILE`、`GIT_COMMON_DIR`，只以命令的 `cwd` 定位仓库；同时设置 `GIT_OPTIONAL_LOCKS=0`，避免只读命令（如 `git status`）刷新 index stat 缓存或拿 `index.lock` [待实测 Windows 下行为]。
- 不在引擎中执行会触发网络的操作（fetch/push）——v0.1 范围外 [待确认]。
- 最小 git 版本：支持 `git worktree` 与 `git merge-tree --write-tree` 的版本（推测 ≥2.38，[待实测]），打开仓库时检测并提示不满足。

## 3. 状态扫描与一致性（核心原则）

**外部 Git 操作不受 Basaka 内部锁控制**。用户在终端里执行 `git` 时，引擎无法阻止。因此：

1. 引擎内部**不缓存 Git 状态作为权威**；缓存只做展示加速，任何写操作前必须重新扫描。
2. 所有状态变化通过三条路径进入引擎：
   - a) 引擎自己执行的写操作 → 完成后强制重新扫描；
   - b) 文件监听器（见 §5）→ 去抖后触发扫描；
   - c) 周期性对账扫描（默认 5s，可配置）→ 兜底发现漏掉的通知。
3. 每次扫描产生一个新 `ScanResult`（refs tip、各 worktree HEAD/status、index.lock 存在性等），与上一次投影比较，只有真实差异才产生事件。
4. **一致性校验**：任何写操作前执行 `verify_snapshot(expected)`：重新扫描并比对关键字段，不一致则拒绝执行并返回 `CONFLICT_STATE_CHANGED`。

## 4. 锁

| 锁 | 作用域 | 说明 |
|---|---|---|
| 引擎操作锁 | 单 engine 进程内、每仓库一把（tokio Mutex + `.basaka/locks/<repo>.lock` 文件锁） | 串行化引擎发起的写操作；不跨 engine 实例（单实例约束见架构） |
| Git index.lock | 每个 worktree 的 index | 由 git 自身创建；引擎遇到 `index.lock` 存在时视为 busy，退避重试（最多 N 次）或返回 `GIT_BUSY`，不得擅自删除别人的 index.lock |
| ref 锁 | `.git/refs/.../*.lock` | git 原生；由 git 命令处理 |
| CAS | `git update-ref <ref> <new> <old>` | 防御"校验后、更新前"被外部进程推进 ref 的竞态；old 不匹配则失败并转 Stale |

锁顺序固定：引擎操作锁 → 校验快照 → git 操作（git 自己取 index.lock/ref 锁）→ 释放。禁止在持有引擎锁时等待用户输入。

## 5. 文件监听

- 监听对象（`notify` crate）：
  - `.git` 公共目录：`refs/`、`packed-refs`、`HEAD`、`worktrees/*/HEAD`、`worktrees/*/index`；
  - 各 worktree 工作目录：文件增删改（监听 .git 之外区域）。
- 监听范围可能极大（node_modules 等），默认用 `.basaka/ignore` + 内置忽略（`.git`、`node_modules`、`target`、`dist`、`.cache` 等），可配置。
- 去抖：默认 300ms 聚合一波事件后触发一次扫描；扫描进行中再来的通知合并到下一次。
- 泄漏检测：周期性对账扫描（§3）兜底，忽略 watcher 能力差异（Windows ReadDirectoryChangesW / macOS FSEvents / Linux inotify 的语义差异见 PLATFORM_COMPAT.md）。

## 6. MergeGate

### 6.1 PreflightSnapshot（字段级）
```
PreflightSnapshot {
  captured_at: Timestamp
  source: {
    ref: RefName, oid: Sha,
    worktree: Option<{ worktree_id, head: HeadState,
                       index: { staged_count, conflict_count },
                       working: { unstaged_count, untracked_count, dirty } }>
  }
  target: {
    ref: RefName, oid: Sha,
    checked_out_in: Option<WorktreeId>,
    index: { staged_count, conflict_count },
    working: { unstaged_count, untracked_count, dirty }
  }
  merge_base: Sha
  merge_tree: {                     // git merge-tree --write-tree 的解析结果
    tree_oid: Sha,                  // 自动合并后的树（有冲突时也可能产出）
    clean: bool,
    conflicts: Vec<{ path, stages: ... }>
  }
  config: { merge_ff: String, autocrlf: String, ... }  // 影响合并结果的配置
  merge_strategy: MergeCommit | FastForward | Squash
}
```

### 6.2 预检流程
1. 取引擎操作锁（只读预检也建议短锁，避免读到操作中的中间态）。
2. 重新扫描 source/target worktree 状态，组装快照。
3. 调 `git merge-tree --write-tree <target_oid> <source_oid>` [待实测 输出格式与冲突解析、是否写对象]。注意该命令会把对象写入对象库（松散对象）——这是可接受的副作用，但需记录 [待实测]。
4. 若有冲突 → `Conflict`（附带冲突列表）；否则 → `Ready`。
5. 写入 MergeGate 记录与事件。

### 6.3 有效性校验（Stale 判定）
任何时刻（进入 Approved 前、执行 Merging 前）重新采集快照的关键字段并比较：
- target ref tip、source ref tip、merge base；
- target worktree（若有）HEAD/index/working dirty 状态；
- source worktree（若有）HEAD/index/working dirty 状态；
- 合并策略与影响合并的配置。

任一不一致 → `Stale`，发事件，要求重新预检。

### 6.4 执行合并路径（**目标分支被检出时的策略**）

**策略（v0.1 决定）**：
- **目标分支当前被某个 worktree 检出**（包括主工作树）：
  - 要求该 worktree 的 index 与 working tree **干净**（无 staged、无 unstaged、无冲突；untracked 文件若会被合并覆盖则拒绝——由 `git merge` 的检查保证 [待实测]）；不干净 → 拒绝，状态回到 `Ready` 并提示；
  - 在引擎锁内，于该 worktree 执行真正的 `git merge`（按 strategy：`--no-ff`/`--ff-only`/`--squash`），使 HEAD/index/工作区一致更新；
  - 合并前再次校验快照；合并后读取实际 target tip/HEAD，校验其 tree 与 parents 符合预检快照（MergeCommit: tree == merge_tree.tree_oid 且 parents == [old_target, source]；Squash: tree == merge_tree.tree_oid 且 parents == [old_target]；FastForward: tip == source_oid），再以实际 oid 记录结果并重新扫描 [待实测 merge 输出与结果校验方式]。
- **目标分支未被任何 worktree 检出**：
  - 使用 `git merge-tree --write-tree` 产出树 + `git commit-tree` 生成合并提交（或 fast-forward 直接取 source_oid，squash 生成单父提交）[待实测 各策略实现细节]；
  - 用 `git update-ref <target_ref> <new_oid> <old_oid>` CAS 更新；失败（old 不匹配）→ `Stale`；
  - 不触碰任何工作区。
- **失败/中断恢复**：`merge_gate.merging` 事件持久化合并意图（`old_oid`、`source_oid`、`tree_oid`、`expected_parents`、路径、策略；不持久化预测的新 oid）。引擎重启时若发现 Merging 状态：核对 target ref 当前值——等于旧 oid → 转 `Failed`（可重试）；已移动且提交结构（tree 与 parents，FastForward 时 tip == source_oid）与意图一致 → 转 `Merged`（结果取实际 oid）；其他 → `Stale`。发出 `merge_gate.recovered`。对有工作区的 `git merge` 中断（可能留下 MERGE_HEAD）：检测该状态并向用户报告，不自动 `--abort` [待实测]。

### 6.5 错误码
`GIT_NOT_FOUND`、`NOT_A_REPO`、`UNSUPPORTED_GIT_VERSION`、`GIT_BUSY`（index.lock）、`CONFLICT_STATE_CHANGED`（快照失效）、`WORKTREE_DIRTY`、`WORKTREE_PATH_EXISTS`、`BRANCH_CHECKED_OUT`、`REF_CAS_FAILED`、`MERGE_CONFLICT`、`COMMAND_FAILED{code,stderr}`、`TIMEOUT`。

## 7. 提交图读取与性能

- **初始加载**：从所有 refs tip 出发，取最近 `N`（默认 1000，可配置）个提交：`git rev-list --topo-order --parents --max-count=N <all tips>` [待实测 多 tip 语义]；同时返回 refs 和 worktree HEAD。
- **增量刷新**：
  - 先轻量读 refs 与 HEAD（`git for-each-ref` / 读 `.git` 文件 [待实测 性能]）；
  - 若 tip 变化：只请求新 tip 可达且不在已知集合内的提交（`rev-list new --not known`，带上已知边界）[待实测]；
  - 若仅 worktree HEAD/dirty 变化：不重读 DAG，只更新节点标记。
- **分页**：向前/向后翻页加载更多祖先提交（游标：`last_oid` + skip [待实测 `--skip` 在大仓库开销；备选按 parent 游标]）。
- **缓存**：解析结果按 oid 缓存在内存 LRU；可选落 SQLite（v0.1 不做跨会话缓存 persisted graph）。
- **性能预算（目标，[待实测校准]）**：
  - 1k 提交仓库首屏可交互 p95 ≤ 300ms；
  - 50k 提交仓库首屏（1k 子集）p95 ≤ 800ms；
  - 增量刷新（仅 ref 变化）p95 ≤ 100ms；
  - 布局计算在前端还是引擎：v0.1 由前端从节点+边计算泳道（见 MVP_SCOPE Phase 3）。
- **大仓库保护**：`--max-count` 硬上限、取消支持、扫描期间进度事件 `graph.loading`。

## 8. Diff

- commit diff：`git show --format= --patch --no-color <oid>` 或 `git diff <parent> <oid>` [待实测 选择标准输出格式供解析]；
- worktree diff：`git diff --no-color`（unstaged）、`git diff --cached --no-color`（staged）、untracked 文件按需读取；untracked 文件先用 `metadata().len()` 做大小门限，超过 1 MiB 的文件不读取内容，直接标记为 `binary: true`（binary/too-large）；二进制探测只看前 8000 字节。
- 输出统一解析为 `FileDiff { path, old_path?, hunks: [ { header, lines: [ { kind: add|del|ctx, old_no?, new_no?, text } ] } ] }`；v0.1 支持文本文件，二进制显示"二进制文件"。
- 分支 diff：相对 start-from/merge-base [待实测 合并基确定规则]：`git diff <merge_base>...<branch>`。

## 9. 引擎对外 API（RPC，供前端/未来 VSCode）

传输：`POST /rpc`，请求体 `{"method": "...", "params": {...}}`；成功返回
`{"ok": true, "result": ...}`；失败返回
`{"ok": false, "error": {"code": "...", "message": "..."}}`（参数/鉴权等请求错误
用 400/401/403，业务错误返回 200 且 `code` 为 `BasakaError` 错误码）。

约定：

- 除 `repo.open` 外，下表方法均接受可选 `repo_id`；若提供且与当前打开仓库不一致，
  返回 `INVALID_PARAMS`。
- 所有方法返回 `Result<T, EngineError>` 语义；以下输出列的是 `result` 字段形状。
- `MergeStrategy` 取值为 `merge_commit | fast_forward | squash`。

| 方法 | 输入 | 输出 | 说明 |
|---|---|---|---|
| `repo.open` | `{path}` | `{repo_id, repository, latest_seq}` | 校验并打开；启动文件监听 + 5s 周期对账扫描；重复打开同一仓库复用现有服务；切换到另一仓库时停止旧监听/对账任务 |
| `repo.scan` | `{repo_id}` | `{trigger, changed_count, events, latest_seq}` | 强制重扫并返回本次产生的事件 |
| `graph.page` | `{repo_id, tip?, before_oid?, limit?}` | `{commits, refs, next_cursor?}` | 分页 DAG；`tip` 省略时取所有 ref/worktree HEAD；`before_oid` 传上一页 `next_cursor`（跳过该提交及其之前页）；`limit` 默认 100；`next_cursor` 仅当本页满 `limit` 条时返回；`before_oid` 不可达返回错误 [待实测 `--skip` 大仓库开销] |
| `refs.list` | `{repo_id}` | `[Ref]` | |
| `worktree.list` | `{repo_id}` | `[Worktree]` | 含 HEAD/index/working |
| `worktree.create` | `{repo_id, path, branch:{new|existing|detach}, start_ref?}` | `Worktree` | 内部锁 + 校验 |
| `worktree.remove` | `{repo_id, worktree_id, force?}` | `{removed: true}` | 按 `worktree_id` 解析路径；未知 id 返回 `INVALID_PARAMS`；未合并分支处理见 §10 |
| `status.get` | `{repo_id, worktree_id}` | `Worktree` | 重扫并返回该 worktree；未知 id 返回 `INVALID_PARAMS` |
| `diff.commit` | `{repo_id, oid}` | `[FileDiff]` | |
| `diff.worktree` | `{repo_id, worktree_id, scope: staged|unstaged|all}` | `[FileDiff]` | 未知 `worktree_id` 返回 `INVALID_PARAMS` |
| `diff.branch` | `{repo_id, branch, base?}` | `[FileDiff]` | `base` 省略时取主 worktree 的 `HEAD`；`git diff <base>...<branch>` |
| `merge.preflight` | `{repo_id, source_ref, target_ref, strategy}` | `MergeGate` | 一次调用创建闸门并预检，返回 `ready` 或 `conflict` 状态 |
| `merge.preflight`（附加形式） | `{gate_id}` | `MergeGate` | 对已有闸门重新预检（配合 `merge.create`） |
| `merge.approve` | `{gate_id, approved_by?}` | `MergeGate` | 重新校验，通过则 Approved；`approved_by` 默认 `"human"` |
| `merge.execute` | `{gate_id}` | `MergeGate` | 重新校验后执行；支持取消 |
| `merge.cancel` | `{gate_id}` | `MergeGate` | |
| `events.subscribe` | `{since_seq?, limit?, repo_id?}` | `[EventEnvelope]` | 当前实现返回 JSON 数组（非流式）；`limit` 默认 100，上限 1000 |

附加方法（非 §9 核心契约，保留以支持细粒度闸门操作）：

| 方法 | 输入 | 输出 | 说明 |
|---|---|---|---|
| `merge.create` | `{repo_id?, source_ref, target_ref, strategy}` | `MergeGate` | 仅创建 `draft` 闸门，不预检 |
| `merge.get` | `{repo_id?, gate_id}` | `MergeGate` 或 `null` | |
| `merge.list` | `{repo_id?}` | `[MergeGate]` | |
| `merge.reject` | `{repo_id?, gate_id, reason?}` | `MergeGate` | |
| `GET /events?since_seq=N&limit=M` | — | `[EventEnvelope]` | 与 `events.subscribe` 等价，需 Bearer token 与 loopback Host/Origin 校验 |

## 10. Worktree 操作

- create：`git worktree add <path> -b <new> <start_ref>` 或 `git worktree add <path> <existing_branch>` 或 `--detach <start_ref>` [待实测 参数组合]；路径必须不存在或为空；分支已被检出 → `BRANCH_CHECKED_OUT`；创建后重扫。
- remove：`git worktree remove <path>`；若分支有未合并提交导致分支无法删除，保留分支并提示 [待实测 `worktree remove` 是否删分支、行为细节]；用户可显式删除分支。
- list：`git worktree list --porcelain` 解析 [待实测 格式版本差异]。

## 11. 待实测清单

1. `git merge-tree --write-tree` 输出格式、冲突解析、对对象库的写入副作用、最低 git 版本。
2. 目标分支被检出时 `git merge` 的脏状态边界（untracked 被覆盖、submodule）。
3. `git update-ref` CAS 失败返回码与信息。
4. `git worktree add/remove/list` 在空仓库、bare、已有目录、分支已检出时的行为与退出码。
5. `git status --porcelain=v2 -z --branch` 各类条目解析。
6. 大仓库 `rev-list` 分页性能与增量查询开销。
7. Windows 下输出编码、路径引号、CRLF 对解析的影响。
