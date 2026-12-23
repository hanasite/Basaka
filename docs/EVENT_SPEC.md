# EVENT_SPEC.md

日期：2026-12-23
状态：工程规格初稿（未验证项标 [待实测]）
范围：v0.1 事件信封、事件类型、持久化、去重、重放、状态投影

## 1. 原则

- 引擎是唯一事件生产者；前端/未来 VSCode 只消费。
- 事件日志 append-only（SQLite 表 `events`），与投影状态更新在同一事务中。
- 投影可从日志全量重建。
- 事件类型是带类型的枚举，payload 与该类型绑定并由 JSON Schema 校验；`version` 用于演进。
- 所有状态机转换必须写一条事件。

## 2. 信封

```jsonc
{
  "id": "01JD...",                 // ULID，全局唯一，单调趋势
  "seq": 12345,                    // 引擎单调分配的日志序号（i64）
  "type": "run.state_changed",     // 枚举，见 §3
  "version": 1,                    // 该 type 的 schema 版本
  "ts": "2026-12-23T12:00:00.123Z",
  "source": "engine",              // hook | transcript | pty | engine | git | user
  "source_event_id": null,         // 来源原始事件 id（可空）
  "repo_id": "r_...",
  "worktree_id": null,
  "lane_key": null,
  "conversation_id": null,
  "run_id": "run_...",
  "session_id": "sess_...",        // provider session id（可空）
  "correlation_id": null,
  "causation_id": null,            // 引发本事件的上一事件 id
  "dedup": "exact",                // exact | heuristic | none
  "payload": { }
}
```

规则：

- `id`：ULID；日志主键。
- `seq`：单 engine 实例内全局单调递增，由存储事务分配；客户端按 seq 续传。
- `dedup`：
  - `exact`：依赖 `(source, source_event_id)` 幂等；重复上报被丢弃；
  - `heuristic`：来源无稳定 id（PTY/标题推断），经状态差异比较 + 有界时间窗口（默认 2000ms，可配）去重，并在事件中显式标记；
  - `none`：引擎自身生产事件，天然唯一。
- 可空关联字段：按事件类型与实体关系填写。
- payload 不包含大块内容（终端输出流不存全文；`session.output` 仅存摘要或片段，完整输出由 PTY 会话缓冲提供——v0.1 可仅存最近 N 字节/行 [待确认]）。

## 3. 事件类型与 payload（v0.1）

### 3.1 仓库/图
| type | payload |
|---|---|
| `repo.opened` | `{root_path, git_dir, common_dir, is_bare, is_unborn, git_version, problem?}` |
| `repo.scan_completed` | `{trigger: "watcher"|"manual"|"periodic"|"after_write", changed_count}` |
| `ref.updated` | `{ref, old_oid?, new_oid?, kind}` |
| `graph.loaded` | `{tip_count, new_commit_count, cursor?}` |

### 3.2 Worktree
| type | payload |
|---|---|
| `worktree.created` | `{worktree_id, path, branch?, head}` |
| `worktree.removed` | `{worktree_id, path}` |
| `worktree.head_changed` | `{worktree_id, head: HeadState, previous_head}` |
| `worktree.dirty_changed` | `{worktree_id, dirty, staged, unstaged, untracked, conflicted}` |
| `worktree.busy` | `{worktree_id, reason: "index_lock"|"detached"|"prunable"|"locked"}` |

### 3.3 Git 变更（来自扫描差异）
| type | payload |
|---|---|
| `commit.created` | `{oid, parents, author_ts, committer_ts, subject, refs}` |
| `file.changed` | `{worktree_id, path, change: "A"|"M"|"D"|"R"|"C"|"U"|"?"}` |
| `file.staged` | `{worktree_id, path, state}` |
| `file.unstaged` | `{worktree_id, path, state}` |

说明：`file.*` 由扫描 diff 派生；同一去抖周期内多文件变化合并为多条事件或批量事件 `files.changed {changes:[...]}`（v0.1 用批量减少事件量，限 200 条/事件 [待确认]）。

### 3.4 Conversation / Session / Run
| type | payload |
|---|---|
| `conversation.created` | `{conversation_id, kind, provider_id, worktree_id?, profile_id?}` |
| `conversation.state_changed` | `{conversation_id, state}` |
| `run.created` | `{run_id, conversation_id, worktree_id}` |
| `run.started` | `{run_id, pid}` |
| `run.state_changed` | `{run_id, state, reason?}` |
| `run.exited` | `{run_id, exit_code?, signal?, duration_ms}` |
| `agent.started` | `{run_id, provider_id, pid}` |
| `agent.exited` | `{run_id, provider_id, exit_code?}` |
| `session.bound` | `{conversation_id, provider_session_id}` |
| `session.resumed` | `{conversation_id, provider_session_id, run_id}` |
| `session.observation_degraded` | `{run_id, from: ObservationLevel, to: ObservationLevel, reason}` |
| `session.observation_recovered` | `{run_id, from, to}` |
| `session.output` | `{run_id, text_excerpt, truncated: bool}`（节流 250ms ≤ 4/s；摘要 ≤ 4000 字符；待发缓冲上限 32 KiB） |
| `memory.changed` | `{conversation_id, changes: [{path, kind: "added"|"modified"}]}`（run 结束时对比 auto-memory 基线的待审变更；不含文件内容；删除不列出） |

### 3.5 MergeGate
| type | payload |
|---|---|
| `merge_gate.created` | `{gate_id, source_ref, target_ref, strategy}` |
| `merge_gate.preflighted` | `{gate_id, clean, conflicts: [{path}], snapshot_digest}` |
| `merge_gate.conflict` | `{gate_id, files: [...]}` |
| `merge_gate.stale` | `{gate_id, reasons: [...]}` |
| `merge_gate.ready` | `{gate_id, failure_code?}` |
| `merge_gate.approved` | `{gate_id, approved_by}` |
| `merge_gate.merging` | `{gate_id, intent: {target_ref, old_oid, source_oid?, tree_oid?, expected_parents?, worktree_id?, strategy}}` |
| `merge_gate.merged` | `{gate_id, result_oid, mode: "worktree_merge"|"cas_ref_update"}` |
| `merge_gate.failed` | `{gate_id, error_code, message}` |
| `merge_gate.cancelled` | `{gate_id}` |
| `merge_gate.rejected` | `{gate_id, reason?}` |
| `merge_gate.recovered` | `{gate_id, found_state, resolved_to}` |

### 3.6 预留（v0.1 不产生）
`message.*`、`task.*`。

## 4. 去重

- 精确去重：`UNIQUE(source, source_event_id)` 部分索引（`source_event_id IS NOT NULL`）。
- 启发式去重：对同 `(run_id, type, 关键状态字段)` 在窗口内只保留首条；连续两次真实相同状态转换（如两次 WaitingForInput）必须有不同的先后事件（如先回 Running 再 Waiting），由状态机保证不会误吞。
- 通道优先级：同一状态同时来自 hook/transcript/pty 时，按 `ObservationLevel` 优先级；低优先级通道事件若被高优先级通道覆盖，记录但标记 `ignored_by_priority: true` 或不产生状态变更事件 [待确认 字段名]。
- 优先级来源字段：`source` 与观测等级映射见 §6。

## 5. 持久化与事务

SQLite 表（`.basaka/state.db`）：

```sql
CREATE TABLE events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,
  type TEXT NOT NULL,
  version INTEGER NOT NULL,
  ts TEXT NOT NULL,
  source TEXT NOT NULL,
  source_event_id TEXT,
  repo_id TEXT,
  worktree_id TEXT,
  conversation_id TEXT,
  run_id TEXT,
  session_id TEXT,
  correlation_id TEXT,
  causation_id TEXT,
  dedup TEXT NOT NULL,
  payload TEXT NOT NULL,           -- JSON
  ignored_by_priority INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX ux_events_source ON events(source, source_event_id) WHERE source_event_id IS NOT NULL;
CREATE INDEX ix_events_repo_seq ON events(repo_id, seq);
```

- 写入事件与更新投影（`worktrees`, `lanes_display`, `conversations`, `runs`, `merge_gates` 等表）在**同一事务**中完成；失败整体回滚。
- `seq` 由 `AUTOINCREMENT` 保证单调；不得重用。
- 启动：`PRAGMA integrity_check` 常规；投影版本（schema_version）不匹配时从日志重建。
- 保留策略：v0.1 不清理（事件量可控）；后续做压缩归档 [待确认]。

## 6. 通道 → 事件映射（适配层）

| 通道 | ObservationLevel | 归一化产出 |
|---|---|---|
| 托管 hook（Claude Code） | FullHook | `run.state_changed`（WaitingForInput/NeedsReview/Completed/Failed）、`session.bound`、`session.output` 摘要 |
| transcript 轮询 | Transcript | `session.output`、`run.state_changed` 补全、`session.bound` |
| PTY 标题/输出解析 | PtyTitle | 粗状态 `run.state_changed`（Working/Idle） |
| 进程状态（spawn/exit） | LaunchOnly | `run.started`、`run.exited`、`agent.started/exited` |

- 降级条件（示例）：FullHook 沉默超过阈值（默认 120s 且 run 仍活跃）或 hook 安装失败 → 发 `session.observation_degraded{from: FullHook, to: Transcript|PtyTitle}`；高优先级通道恢复后发 `session.observation_recovered` [待实测 hook 沉默与恢复判定]。
- 适配层原始 payload（如 Claude hook 事件 JSON）归一化为上述 event payload；原始事件可保存在 `raw_events` 表用于调试（v0.1 可仅 debug 开关开启）。
- `memory.changed` 由引擎在 run 退出时对比隔离配置目录下
  `projects/<cwd-slug>/memory/` 与基线产生（`source: engine`），只在存在
  added/modified 时追加；确认写回用户区域由 `memory.apply_to_user` RPC 完成（不产生事件）。
  shared 隔离模式（B）无基线，不产生该事件。

## 7. 订阅、重放与丢失

- `events.subscribe { since_seq? }`：从 `since_seq+1` 起按 seq 顺序推送；不传则从最新（或最新 N 条）开始。
- 客户端记录最后收到的 seq；重连时带 `since_seq` 续传。
- 若日志中 `since_seq+1` 不存在（被清理或索引损坏）：返回 `resync_required`，客户端拉取全量状态快照再续订。
- 丢失检测：客户端发现 seq 跳号 → 请求 `events.replay {from_seq, to_seq}`。
- 乱序：同一连接内保证按 seq 顺序推送；投影按 seq 大小应用。
- 引擎重启：客户端断线重连后按 seq 续传；引擎在启动时对 `run` 状态做进程存活探测并写修正事件。

## 8. 版本演进

- 新增字段：向后兼容，不升 version；语义变更或删除字段：升 version，旧版本事件保留可读。
- 消费者遇到未知 type 应忽略并记录；遇到更高 version 的已知 type 应降级处理 [待确认 兼容策略细节]。
