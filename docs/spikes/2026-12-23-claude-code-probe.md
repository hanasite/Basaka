# Claude Code 2.1.357 行为探针（Phase 2 Task 0）

日期：2026-12-23
环境：Windows 11 Home China (10.0.26200)，Git Bash，git 2.55，Claude Code `2.1.357`（`C:/Users/kakun/AppData/Roaming/npm/claude` → `@anthropic-ai/claude-code/bin/claude.exe`），Python 3.11.6。
认证/provider：本机 Claude Code 由 **cc-switch** 管理，见问题 1。所有实验均在 `C:/Users/kakun/AppData/Local/Temp/basaka-probe-work/` 下的临时目录与临时 `CLAUDE_CONFIG_DIR` 中完成，未改动 `~/.claude`、`~/.claude.json`、`~/.cc-switch` 任何文件。

记号：**[实测]** = 本次直接跑出的原始输出可证；**[未验证]** = 未实测，不作为事实使用。

---

## 0. 实验约定与复现命令骨架

子进程需要剥离外层 Claude Code 会话注入的环境变量（`CLAUDECODE`、`CLAUDE_CODE_*`、`CLAUDE_PID`、`CLAUDE_EFFORT`），否则嵌套行为不可控：

```bash
export RUSTUP_HOME=/d/Rust/.rustup CARGO_HOME=/d/Rust/.cargo   # 仅 cargo 需要
W="C:/Users/kakun/AppData/Local/Temp/basaka-probe-work"
CLAUDE="C:/Users/kakun/AppData/Roaming/npm/node_modules/@anthropic-ai/claude-code/bin/claude.exe"
CLEAN="env -u CLAUDECODE -u CLAUDE_CODE_SESSION_ID -u CLAUDE_CODE_CHILD_SESSION \
  -u CLAUDE_CODE_CHILD_NOTES_DIR -u CLAUDE_CODE_ENTRYPOINT -u CLAUDE_CODE_EXECPATH \
  -u CLAUDE_CODE_MESSAGING_SOCKET -u CLAUDE_CODE_MESSAGING_TOKEN \
  -u CLAUDE_CODE_SESSION_ATTENDED -u CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS \
  -u CLAUDE_EFFORT -u CLAUDE_PID"
```

临时目录布局（均在仓库外）：
- `repo1/`、`repo2/`：真实 git 仓库（`git init -b main` + 初始 commit）
- `cfg1/`：空配置目录；`cfg2/`：只含用户 provider `env` 块的 `settings.json`；`cfg-hooks/`：`env` + 全量 hook 录制器；`cfg-pty*/`：交互 PTY 用；`cfg-exit2/`、`cfg-shell/`
- `hooks/hook_recorder.py`：读 stdin 原始 JSON，连同事件标签/环境追加写入 `jsonl`；可选 exit code
- `scripts/conpty_run.py`：纯 Python ctypes ConPTY 驱动（见问题 6）

---

## 1. CLAUDE_CONFIG_DIR 隔离 + 认证（含 cc-switch）

### 1.1 cc-switch 现状 **[实测，只读检查]**

- `~/.cc-switch/` 存在：`settings.json`、`live-state.json`、`cc-switch.db`。
- `~/.cc-switch/live-state.json`：`apps.claude = { "mode": "proxy", "attached": true, "proxy_route": "9c7fda12-…" }`；`apps.claude.contract.exclusive = { "ENABLE_TOOL_SEARCH": "true" }`。
- `~/.claude/settings.json` 的 `env` 块（cc-switch 写入，本次只读未改）：
  - `ANTHROPIC_BASE_URL=http://127.0.0.1:15721`（cc-switch 本地代理；`curl` 探测端口有响应，HTTP 404）
  - `ANTHROPIC_AUTH_TOKEN=<密钥，未在本文/夹具中记录>`（cc-switch 代理 key）
  - `ANTHROPIC_DEFAULT_{FABLE,HAIKU,OPUS,SONNET}_MODEL` 与 `*_MODEL_NAME=deepseek-flash` 等映射、`ENABLE_TOOL_SEARCH=true`
- `~/.claude.json` 无 `oauthAccount`、无 `primaryApiKey`；`~/.claude/` 下也没有 `.credentials.json`。即本机**没有**共享的官方 OAuth 登录态，认证完全依赖 cc-switch provider profile 的 env。

### 1.2 实验

**1a 空临时配置目录 + 继承 Shell 的 `ANTHROPIC_*` 环境变量（`cfg1/`）**

```bash
cd "$W/repo1"
CLAUDE_CONFIG_DIR="$W/cfg1" $CLEAN claude -p "Reply with exactly: PONG" --output-format json --model haiku
```

结果：`exit=0`，stdout（节选）：
```json
{"session_id":"0df64bc4-5711-439c-aac0-3a59f03a7e3c","result":"PONG","is_error":false,"type":"result","total_cost_usd":0.001557}
```
`cfg1/` 生成：`.claude.json`、`settings.json` 不存在（未自建）、`backups/.claude.json.backup.*`、`plugins/store/*.json`、`projects/C--Users-kakun-AppData-Local-Temp-basaka-probe-work-repo1/0df64bc4-….jsonl`（184 KB）、`projects/.../memory/`（空）。**没有**在 `cfg1` 生成 `history.jsonl`。

**1b 临时配置目录 + 剥离全部 `ANTHROPIC_*`/`ANTHROPIC_API_KEY` 环境变量（`cfg-strip/`）**

结果：`exit=1`，stdout JSON：
```json
{"session_id":"22292b02-ed7d-436b-bc64-e5506edabbaa","is_error":true,"api_error":"no_credential","result":"Not logged in · Please run /login","terminal_reason":"api_error","subtype":"success"}
```
→ 隔离配置目录不会自动读取 `~/.claude/settings.json` 的 provider 配置；也没有可回退的 OAuth 凭据。

**1c 临时配置目录 `cfg2/` 仅放 `{"env": <从 ~/.claude/settings.json 复制的 env 块>}`，Shell 剥离 `ANTHROPIC_*`**

结果：`exit=0`，`{"session_id":"3ef627a5-3ddb-4d7c-966b-2ebbd784be81","result":"PONG","is_error":false}`；`cfg2/settings.json` 保持在原地，未触碰 `~/.claude/settings.json`。
→ 证明 **`CLAUDE_CONFIG_DIR/settings.json` 的 `env` 块被读取并生效**，认证/模型映射与用户默认 profile 等价（走 cc-switch 本地代理 `127.0.0.1:15721` + 该 token）。

**1d 交互模式下 CLAUDE_CONFIG_DIR 的额外提示 [实测，TUI 文本]**
```
⚠ ~/.claude/CLAUDE.md and ~/.claude/rules no longer load here because CLAUDE_CONFIG_DIR is set
  · to keep using CLAUDE.md, add @~/.claude/CLAUDE.md to <cfg-pty>/CLAUDE.md
```
→ 设置 `CLAUDE_CONFIG_DIR` 后，用户 `~/.claude/CLAUDE.md` 与 `~/.claude/rules` **不会**自动加载。

### 1.3 结论（cc-switch 下如何隔离）

- **[实测]** `CLAUDE_CONFIG_DIR=<temp>` 可正常启动并写入全部会话数据于临时目录；不会读取 `~/.claude/settings.json`、也不写 `~/.claude`。
- **[实测]** 隔离目录要认证成功，必须把 cc-switch 当前 profile 的 provider 环境带入子进程，任选其一：
  1. **复制 settings（推荐最简单）**：启动时读取 `~/.claude/settings.json`（只读），取其 `env` 块写入 `<CLAUDE_CONFIG_DIR>/settings.json`（可再合并 Basaka 需要的 hooks/设置）。**不要**整文件复制用户 hooks（会执行用户个人 hooks）。
  2. **进程环境注入**：不写 `settings.json` 的 `env`，而是在 spawn 子进程时把 `~/.claude/settings.json` 的 `env`（或父进程当前 `ANTHROPIC_*`）合并进 env。
- 注意：token 是 cc-switch 代理 key，**切换 provider 时可能变化**；Basaka 应在每次启动时动态读取，不要持久化到仓库/日志。cc-switch 本地代理（127.0.0.1:15721）必须在运行，否则即使 token 正确也无法通信（未单独测试代理关闭场景）。
- **[实测]** 隔离配置不会使用 cc-switch 的 OAuth（本机没有共享 OAuth 凭据），因此不能指望"只设 `CLAUDE_CONFIG_DIR` 零拷贝"直接复用登录态。

---

## 2. `--settings <file>` 的加载与合并

实验 `repo2/`：`repo2/.claude/settings.json` 含 `env: {TEST_PRECEDENCE: project, PROJECT_ONLY: p}` + `SessionStart`/`UserPromptSubmit` hook（tag=`project`）；`--settings settings-override.json` 含 `env: {TEST_PRECEDENCE: cli, CLI_ONLY: c}` + 同名事件 hook（tag=`cli`）。`CLAUDE_CONFIG_DIR=cfg2`（仅 provider env，无 hooks）。

```bash
cd "$W/repo2"
CLAUDE_CONFIG_DIR="$W/cfg2" $CLEAN claude -p "Reply with exactly: PONG" --output-format json --model haiku \
  --settings "$W/settings-override.json"
```
hook 日志（按实际执行顺序）：
```
SessionStart tag=project probe_env={'CLI_ONLY':'c','PROJECT_ONLY':'p','TEST_PRECEDENCE':'cli'}
SessionStart tag=cli     probe_env={'CLI_ONLY':'c','PROJECT_ONLY':'p','TEST_PRECEDENCE':'cli'}
UserPromptSubmit tag=project probe_env={... 'TEST_PRECEDENCE':'cli'}
UserPromptSubmit tag=cli     probe_env={... 'TEST_PRECEDENCE':'cli'}
```

第二个实验（`--settings` 只含 hooks，不含 `env`；`cfg2/settings.json` 仍含 provider env）：
```bash
CLAUDE_CONFIG_DIR="$W/cfg2" $CLEAN claude -p "Reply with exactly: PONG" --output-format json --model haiku \
  --settings "$W/settings-hookonly.json"
```
结果：`exit=0`，`result=PONG`（认证正常），`SessionStart` hook 正常触发（tag=`cli-hook-only`）。

**[实测] 结论**
- `--settings <file>` 是纯增量加载：文件内 hooks 生效，不写也不改 `~/.claude/settings.json`。
- **合并**：项目 `.claude/settings.json` 与 `--settings` 的 hooks 都执行（不是替换）；同名事件先执行 project 的 hook，再执行 `--settings` 的。
- **env 合并**：两边 env 都注入；冲突键 `--settings` 覆盖 project（`TEST_PRECEDENCE=cli`）。
- `--settings` 只带 hooks 时**不会**清掉用户/临时配置 `settings.json` 里的 provider `env`（可用它给用户配置追加 hooks 而不覆盖 cc-switch provider 设置）。
- **[未验证]** 与用户级 `CLAUDE_CONFIG_DIR/settings.json` 冲突时的精确优先级（只测了 project vs `--settings`）；数组型设置（permissions.allow 等）的合并策略未测；`--settings` 指向 JSON 字符串形式未测。

---

## 3. 会话参数（`--session-id` / `--resume` / `--continue`）

| 实验 | 命令要点 | 结果 |
|---|---|---|
| 3a 指定 session id | `-p "…ONE" --output-format json --session-id <uuid>` | `exit=0`；result JSON `session_id` 即指定 uuid；生成 `projects/<slug>/<uuid>.jsonl` |
| 3b resume | `-p "…TWO" --output-format json --resume <uuid>` | `exit=0`；返回**同一** `session_id`；同一 jsonl 追加（184506 → 191467 字节） |
| 3c continue | `-p "…THREE" --output-format json --continue`（同 cwd） | `exit=0`；session_id 仍为同一 uuid |
| 3d `-p --resume` 不带值 | `-p "…" --resume`（stdin `/dev/null`） | `exit=1`，stderr：`Error: --resume requires a valid session ID or session title when used with --print. Usage: claude -p --resume <session-id\|title>` |
| 3e 非法 uuid | `-p "…" --session-id not-a-uuid` | `exit=1`（本地校验，不发 API），`Error: Invalid session ID. Must be a valid UUID.` |
| 3f resume + hooks | `-p "Reply with exactly: OK" --resume cb7fc384-…`（cfg-hooks） | `exit=0`；`SessionStart` hook 的 `source="resume"`，`session_id` 不变 |

**[实测] 结论**
- `-p` 模式**会**生成 transcript（`<CLAUDE_CONFIG_DIR>/projects/<slug>/<session-id>.jsonl`），即使未指定 `--session-id` 也会自动生成 uuid。
- session id 获取渠道：`--output-format json` 结果的 `session_id` 字段；hook stdin 的 `session_id`；transcript 文件名；交互模式退出时打印 `Resume this session with: claude --model … --resume <uuid>`；环境变量 `CLAUDE_CODE_SESSION_ID`（hook 进程 env 中可见）。
- `--resume <id>` 与 `--continue` 默认保持同一 session id，不新建文件。`--fork-session`（help 中存在）未测 **[未验证]**。
- `--continue` 选"当前目录最近会话"（[v2 help 描述]；实测在仅有一个候选的 repo1 中命中同一 id；候选选择策略/跨 cwd 行为未穷尽测试）。

---

## 4. Hooks：事件、stdin JSON、Windows shell、退出码

### 4.1 安装方式 [实测]

Hook 配置写在临时 `CLAUDE_CONFIG_DIR/settings.json` 的 `hooks` 字段（或项目 `.claude/settings.json`、`--settings` 文件），格式：
```json
{"hooks": {
  "PreToolUse": [{"matcher": "Write", "hooks": [{"type": "command", "command": "<cmd>"}]}],
  "Stop": [{"hooks": [{"type": "command", "command": "<cmd>"}]}]
}}
```
样例见 `fixtures/hooks/hook-config.example.json`。事件列表（从用户 settings 与实测共同确认存在）：`SessionStart`、`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`PostToolUseFailure`、`PermissionRequest`、`Notification`、`SubagentStart`、`SubagentStop`、`Stop`、`StopFailure`、`PreCompact`、`PostCompact`、`SessionEnd`、`Elicitation`（后五类本次未触发全测，见 4.4）。

事件触发顺序（实测日志）：
- 纯对话 `-p`：`SessionStart(startup)` → `UserPromptSubmit` → `Stop` → `SessionEnd(reason="other")`
- Write 工具：`SessionStart` → `UserPromptSubmit` → `PreToolUse(Write)` → `PostToolUse(Write)` → `Stop` → `SessionEnd`
- 权限拒绝（-p）：`… PreToolUse(PowerShell)` → `PermissionRequest` → `Stop` → `SessionEnd`（无 PostToolUse）
- 工具执行失败：`PreToolUse(PowerShell)` → `PostToolUseFailure(PowerShell)` → `Stop` → `SessionEnd`
- 子代理：`PreToolUse(Agent)` → `SubagentStart` → `SubagentStop` → `PostToolUse(Agent)` → `Stop` → `SessionEnd`
- `--resume`：`SessionStart(source="resume")` → … → `SessionEnd`

### 4.2 Windows 下 hook command 的执行形态 [实测]

- **默认 shell 是 PowerShell**（不是 cmd，也不是 Git Bash）。
  - 证据 1：带双引号的命令报 PowerShell 风格错误：`ParserError: ... 表达式或语句中包含意外的标记 "C:/…/hook_recorder.py"`（整段 stderr 留档在 evidence，未入库）。
  - 证据 2：探针命令 `echo T=%OS% E=$env:OS B=$BASH_VERSION > hook_shell2.txt` 写出：
    ```
    T=%OS%
    E=Windows_NT
    B=
    ```
    → `$env:OS` 被 PowerShell 展开、`%OS%` 原样、`$BASH_VERSION` 为空。
- **引号陷阱**：`\"C:/path/python.exe\" \"C:/path/script.py\" args` 该形式被 PowerShell 解析失败；去掉双引号（路径无空格时）或使用 PowerShell 语法（`& 'C:/path/python.exe' 'C:/path/script.py' args`，未逐一测）才可。**Basaka 必须在 Windows 上以 PowerShell 兼容方式生成 hook command，路径含空格时必须用 PowerShell 引号规则并实测**（含空格路径未测）。
- Hook 子进程环境（实测 `_env`）：`CLAUDE_PROJECT_DIR=<cwd 仓库根>`、`CLAUDE_CODE_SESSION_ID=<uuid>`、继承 `SHELL`/`COMSPEC`/`PWD`/`MSYSTEM` 等。`_cwd` 为项目目录。**[未验证]** 在仓库子目录启动时 `CLAUDE_PROJECT_DIR` 是 git 根还是 cwd。
- 运行耗时：每条 hook 约 300–420 ms（Python 进程 + shell 包装，实测 debug 日志 `finished with status 0 (367ms)`）。
- 多次运行 stderr 出现过间歇性提示 `Warning: no stdin data received in 3s, proceeding without it...`（hook 仍完整收到 stdin JSON；带 `--debug=hooks` 的一次未出现）。来源与触发条件 **[未验证]**，不影响 stdin 完整性。
- 用户 `~/.claude/settings.json` 中还存在 `"shell": "powershell"`、`"async": true`、`"timeout"` 字段（2.1.357 接受该 schema）；本次未独立测试 `shell`/`async` 行为 **[未验证]**。

### 4.3 Hook stdin JSON（完整脱敏样本在 `fixtures/hooks/*.json`）

所有事件公共字段：`session_id`、`transcript_path`（绝对路径，位于当前 `CLAUDE_CONFIG_DIR/projects/<slug>/<sid>.jsonl`）、`cwd`、`hook_event_name`。各事件差异（实测样本）：

| 事件 | 额外字段（实测） | 触发样本 |
|---|---|---|
| `SessionStart` | `source`: `"startup"` / `"resume"` | `SessionStart-startup.json`、`SessionStart-resume.json` |
| `UserPromptSubmit` | `prompt_id`(uuid)、`permission_mode`、`prompt` | `UserPromptSubmit.json` |
| `PreToolUse` | `prompt_id`、`permission_mode`、`effort{level}`、`model`、`context_window{context_window_size}`、`tool_name`、`tool_input`、`tool_use_id` | `PreToolUse-Write.json`、`PreToolUse-PowerShell.json`、`PreToolUse-Agent.json` |
| `PostToolUse` | 同上 + `tool_response`（工具相关结构）、`duration_ms` | `PostToolUse-Write.json`、`PostToolUse-Agent.json` |
| `PostToolUseFailure` | `prompt_id`、`permission_mode`、`effort`、`model`、`context_window`、`tool_name`、`tool_input`、`tool_use_id`、`error`(字符串，含换行)、`is_interrupt`(bool)、`duration_ms` | `PostToolUseFailure-PowerShell.json` |
| `PermissionRequest` | `prompt_id`、`permission_mode`、`effort`、`model`、`context_window`、`tool_name`、`tool_input`、`permission_suggestions`(数组：`{type:"addRules",rules:[{toolName,ruleContent}],behavior:"allow",destination:"localSettings"}`)；**无** `tool_use_id` | `PermissionRequest.json` |
| `SubagentStart` | `prompt_id`、`agent_id`(16 hex)、`agent_type` | `SubagentStart.json` |
| `SubagentStop` | `prompt_id`、`permission_mode`、`agent_id`、`agent_type`、`effort`、`model`、`context_window`、`stop_hook_active`、`agent_transcript_path`、`last_assistant_message`、`background_tasks`、`session_crons` | `SubagentStop.json` |
| `Stop` | `prompt_id`、`permission_mode`、`effort`、`model`、`context_window`、`stop_hook_active`(bool)、`last_assistant_message`、`background_tasks`、`session_crons` | `Stop.json` |
| `SessionEnd` | `prompt_id`、`reason`: `"other"`（-p 正常退出）/ `"prompt_input_exit"`（交互 `/exit`、Ctrl-C 退出） | `SessionEnd-other.json`、`SessionEnd-prompt_input_exit.json` |

补充观测：
- `permission_mode` 值随运行模式变化：`-p` 默认 `"default"`；`--permission-mode acceptEdits` 为 `"acceptEdits"`；交互模式默认（状态栏显示 `auto mode on`）为 `"auto"`；`--permission-mode manual` 为 `"default"`。
- 工具名：Windows 上执行 shell 命令默认工具是 **`PowerShell`**（不是 `Bash`）；子代理工具名是 **`Agent`**（不是 `Task`，2.1.357）；`--allowedTools "Task,Bash"` 不匹配它们（实测 PowerShell 被拒、Agent 用 `--allowedTools Task,Agent,Read` 才放行；`Task` 是否被当别名未单独验证）。
- 子代理 transcript 写到 `projects/<slug>/<session_id>/subagents/agent-<agent_id>.jsonl` + `.meta.json`（见问题 5），`SubagentStop` 的 `agent_transcript_path` 指向该文件。

### 4.4 退出码语义 [实测]

| 场景 | 结论 |
|---|---|
| PreToolUse hook 返回 **exit 2** | 工具被**阻止**（文件未创建）；模型收到 stderr 文本作为工具结果（stderr 以 `RECORDER_STDERR exit=2 …` 形式进入模型上下文，模型回复"被 PreToolUse 钩子拦截"）；CLI 本身 `exit=0`、`is_error=false`、`num_turns=3`；结果 JSON `permission_denials` 记录了被拦截的 `{tool_name, tool_use_id, tool_input}`。PreToolUse 之后的 PostToolUse 不触发。 |
| PostToolUse hook 返回 exit 1（非 2） | 工具已执行；非阻塞。 |
| Stop hook 返回 exit 1 | 不阻止结束；非 verbose 的 `-p` stderr 未见该 hook 的 stderr（原始 outcome `exit=0`）。 |
| hook 通过 JSON stdout 控制决策（`hookSpecificOutput`/`decision`） | **[未验证]** 本次只测退出码与 stderr。 |
| 其他事件 exit 2（UserPromptSubmit/Stop 等）语义 | **[未验证]**。 |

### 4.5 未能触发的事件 [未验证 / unresolved]

- **`Notification`**：在三种场景均未触发（`-p` 默认权限被拒；交互 `--permission-mode manual` 出现 `Do you want to create pty2.txt?` 权限对话框；交互空闲时 Ctrl-C 提示）。测试过 matcher `"*"` 与无 matcher 两种配置。可能需 idle 超时/终端失焦等条件，**未验证**，Basaka 不应依赖它。
- `PreCompact` / `PostCompact` / `StopFailure` / `Elicitation`：未触发，**[未验证]**。
- `SessionStart` 的 `clear`/`compact` source：未测。

---

## 5. Transcript 与 auto-memory

### 5.1 路径与 slug 规则 [实测]

- transcript：`<CLAUDE_CONFIG_DIR>/projects/<slug>/<session_id>.jsonl`（未设 `CLAUDE_CONFIG_DIR` 时即 `~/.claude/projects/<slug>/…`）。
- 子代理：`<...>/projects/<slug>/<session_id>/subagents/agent-<agent_id>.jsonl` + `agent-<agent_id>.meta.json`。
- **slug 规则**：对 **cwd 绝对路径**的每个非字母数字字符替换为 `-`，保留大小写；基于 cwd 而非 git 根：
  - `C:\Users\kakun\AppData\Local\Temp\basaka-probe-work\repo1` → `C--Users-kakun-AppData-Local-Temp-basaka-probe-work-repo1`（`:` 和 `\` 各变一个 `-`）
  - 在 `repo1/sub/dir` 启动 → 新 slug `…-repo1-sub-dir`（不与 repo1 共用）**[实测]**
  - `…\repo_3 x`（下划线+空格）→ `…-repo-3-x`（`_`、`.`、空格均 → `-`）**[实测]**
  - **[未验证]** 中文/非 ASCII 路径、长路径截断/hash 规则。

### 5.2 jsonl 记录类型与关键字段 [实测，统计自 2.1.357 样本]

一次简单 `-p` 会话即写入约 180 KB（含系统提示/attachments/API 请求记录）。观测到的 `type`：
`user`、`assistant`、`attachment`、`system`(subtype `stop_hook_summary`)、`queue-operation`、`last-prompt`、`api-request`、`api-request-shape`、`api-request-blob`、`api-request-route`、`atis-latch`、`cost-state`、`mode`、`permission-mode`、`tools-used`、`call-started`、`file-history-snapshot`、`file-history-delta`、`ai-title`。
样本（字段裁剪见 `fixtures/transcript/`）：
- `user`（用户输入）：`type`、`uuid`、`parentUuid`、`sessionId`、`isSidechain:false`、`timestamp`、`cwd`、`gitBranch`、`version`、`entrypoint`、`permissionMode`、`promptId`、`promptSource`、`turnOrigin`、`turnPosition{turnIndex,promptIndex}`、`message{role:"user",content:"..."}`、`userType`、`rowSource`。
- `assistant`：`type`、`uuid`、`parentUuid`、`sessionId`、`isSidechain`、`timestamp`、`cwd`、`gitBranch`、`version`、`message{id,model,role,stop_reason,usage,content:[{type:"thinking"|"text"|"tool_use",…}]}`、`requestedModel`、`requestRef`、`effort`、`madeBy` 等。注意一个 assistant 轮次的 thinking/text/tool_use 可能拆成多条记录（`apiBlockIndex`）。
- 工具结果：`type:"user"`，`message.content` 为 block 数组 `[{"type":"tool_result","tool_use_id":"…","content":…}]`，顶层带 `sourceToolAssistantUUID`、`permissionDecision`、`toolUseResult`。
- `system`/`stop_hook_summary`：记录 Stop hook 执行摘要（`hookCount`、`hookInfos[{command,durationMs}]`、`hookErrors:[]`、`preventedContinuation:false` 等）。
- 子代理 transcript 每条记录：`isSidechain:true`、`agentId:"<16hex>"`、`sessionId:<父 session id>`、`parentUuid` 链；首条为 `type:"user"` 且带 `promptId`、`rowSource:"recorded"`、`brief:"asked"`。
- 子代理 `.meta.json`：`{"agentType":"general-purpose","isBuiltIn":true,"description":"Reply SUB","toolUseId":"call_…","spawnDepth":1,"requestShape":"foreground","requestNonInteractive":true,"model":"claude-haiku-5-5","modelNotNamed":true,"pickedEffortModel":"claude-haiku-5-5","finished":true}`。
- session id 字段名统一为 `sessionId`（camelCase，出现在几乎所有记录）；hook stdin 中为 `session_id`（snake_case）。
- `~/.claude/projects/` 还存在 `<slug>/.tree-cache.json`（只读观测到，生成时机未测）；`compile`/`summary` 等记录类型本次未触发 **[未验证]**。

### 5.3 auto-memory 路径 [实测]

在 `repo1` 触发记忆保存（prompt 要求写入，`--allowedTools Write,Read,Glob,Grep --permission-mode acceptEdits`）：
- 写入位置：`<CLAUDE_CONFIG_DIR>/projects/<cwd-slug>/memory/basaka-probe-token.md` 与 `memory/MEMORY.md`（**按 cwd slug，不是 git 仓库根**；子目录启动会对应子目录 slug 的 memory，和 transcript 同目录规则）。仓库工作区无新增文件（`git status` 只有上一次测试的 hello.txt）。
- 文件格式（样本见 `fixtures/transcript/memory-*.md`）：`MEMORY.md` 为 `- [标题](file.md) — 摘要` 索引行；记忆文件带 frontmatter `name/description/metadata{node_type:memory,type:project,originSessionId,modified}`。
- 观察：`cfg2/projects/C--Users-kakun/`（空 `memory/`）在某次运行中被创建（推测与 HOME 相关的默认 memory 初始化，未验证来源）；均为临时配置目录内，无用户目录写入。

---

## 6. 进程：PTY / OSC 标题 / Ctrl-C / 退出码

### 6.1 Windows ConPTY 可行性 [实测]

- 本机 Git Bash 自带 `winpty.exe`，但在无 tty 的管道环境下不可用（`Assertion failed: wp != nullptr && cols > 0 && rows > 0`）；无 `node-pty`、无 Python `pty`/`winpty` 模块。
- 自写 `scripts/conpty_run.py`（Python ctypes 调用 `CreatePseudoConsole` + `CreateProcessW(EXTENDED_STARTUPINFO_PRESENT)`）可驱动真实交互式 claude：
  - **关键**：必须设置 `STARTUPINFO.dwFlags = STARTF_USESTDHANDLES` 且 `hStdInput/Output/Error = NULL`，否则子进程继承父进程的管道句柄，`isatty()` 为 False，claude 会退化/报 `--print` 错误。设为 NULL 后子进程 `isatty True`，ConPTY 正常注入控制台标准句柄（`python -c` 探针验证）。
  - `CreatePseudoConsole` 的窗口尺寸需非零；输入通过写入 input pipe，输出从 output pipe 读（原始字节含 ANSI）。
  - 初始配置目录还需在 `.claude.json` 预置 `{"hasCompletedOnboarding":true,"projects":{"C:/<forward-slash-path>":{"hasTrustDialogAccepted":true}}}`，否则交互模式弹 workspace trust 对话框（默认选项 `No, exit`，直接回车会退出，exit code 1）。注意 project key 使用**正斜杠**路径（如 `C:/Users/.../repo1`）。

### 6.2 OSC 标题序列 [实测，ConPTY 原始字节]

交互 2.1.357 运行时输出 OSC 0（BEL 结尾）：
```
\x1b]0;claude\x07
\x1b]0;Claude Code\x07
\x1b]0;✳ Claude Code\x07
\x1b]0;◐ Claude Code\x07
\x1b]0;◑ Claude Code\x07
\x1b]0;◑ pty.txt file\x07
\x1b]0;✳ pty.txt file\x07
```
- 形态：`ESC ] 0 ; <title> BEL (0x07)`；标题内容 = 状态 glyph（`✳`/`◐`/`◑` 等 spinner 帧）+ 名称；名称来自会话名（交互 prompt 自动生成的标题如 `pty.txt file`）或默认 `Claude Code`。
- 另观测到 OSC 8 超链接（`\x1b]8;;<url>\x1b\\`）与 `\x1b]7501;?\x07`。**[未验证]** 这些序列对终端标题解析是否稳定（spinner glyph 会高频变化，Basaka 不应依赖标题做状态判断，应依赖 hooks/transcript）。

### 6.3 Ctrl-C 与退出行为 [实测]

| 操作 | 行为 | 退出码 / SessionEnd reason |
|---|---|---|
| 交互空闲时按一次 Ctrl-C (`\x03`) | 提示 `ctrl+c again to exit`，**不退出** | — |
| 空闲时短时间内再按一次（0.4s 间隔） | 退出 | `exit=0`，`SessionEnd.reason="prompt_input_exit"` |
| 间隔较长（4s）再按 | 视为第一次，重新提示，不退出（本测试超时被 TerminateProcess 杀掉，未自然退出） | — |
| 模型运行中按一次 Ctrl-C | 中断当前 turn：输出 `∷ Interrupted · What should Claude do instead?`，回到输入框，**不退出**；本次中断未触发 `Stop` hook | 后续双 Ctrl-C → `exit=0`，`prompt_input_exit` |
| `/exit` 命令 | 干净退出 | `exit=0`，`prompt_input_exit` |
| workspace trust 对话框选默认 `No, exit` | 退出 | `exit=1` |
| `-p` 模式正常结束 | — | `exit=0`，`SessionEnd.reason="other"` |
| `-p` 认证失败 | `is_error=true`、`api_error=no_credential`、result 显示 Not logged in | `exit=1` |
| `-p` 非法 `--session-id` | 本地报错 | `exit=1` |
| 外部 `TerminateProcess`（超时清理） | 强制终止 | 退出码 137（由我们的测试驱动赋予；不是 claude 自身语义） |
| `-p` 中 hook exit 2 拦截工具 | 不导致 CLI 失败 | `exit=0`、`is_error=false` |

补充：交互模式默认权限状态栏显示 `⏵⏵ auto mode on (shift+tab to cycle)`（hook 中 `permission_mode="auto"`）；`--permission-mode manual` 时为 `⏸ manual mode on`，工具调用会弹 `Do you want to create …? 1. Yes / 2. Yes, and switch to acceptEdits / 3. No` 对话框并触发 `PermissionRequest` hook。`-p` 中需要权限而未获批准时同样触发 `PermissionRequest`，随后自动拒绝并记录到 `permission_denials`。
- **[未验证]** ESC 键中断、suspend、终端 resize (`ResizePseudoConsole`) 行为；Windows 上作业对象/进程树清理未测（仅确认 normal exit 后无残留：本次全部子进程均已退出）。

---

## 7. `~/.claude` 污染检查

方法：实验开始前（23:10:44 左右）与全部实验结束后，分别对 `~/.claude` 顶层与 `~/.claude/projects` 做 `find -maxdepth 1|2 -printf '%y %p %s %T@'` 快照并 diff。

**diff 结果（before → after）：**
```
~/.claude 顶层：
  d .                       1798035044.89 → 1798035072.28   （目录 mtime）
  f ./history.jsonl         1991878        → 1992040        （+162 字节，mtime 23:11:12）
~/.claude/projects：
  f ./C--Users-kakun/3dd0e5ec-bc7f-4d02-bee1-c8fab51237a9.jsonl  4095962 → 4118205（活跃的父会话 transcript）
```
- 上述两处变化发生在 23:11:12，对应 **父会话（session `3dd0e5ec-…`，即调度本次探针的协调会话）**记录用户消息 `我走的是cc switch`：`history.jsonl` grep 探针提示词（`Reply with exactly` / `PONG` / 探针 token 等）计数为 **0**；diff 中出现的仍是 `3dd0e5ec` 而非任何探针 session id。
- 全部探针 session id（`0df64bc4…`、`3ef627a5…`、`1b42bc34…`、`cb7fc384…`、`de65472e…` 等）在 `~/.claude/projects` 下搜索均为 0 命中。
- `~/.claude` 顶层其余文件/目录（`settings.json`、`CLAUDE.md`、`settings.local.json`、`plugins/`、`sessions/`、`cache/`、`backups/` 等）大小与 mtime **无任何变化**；无新增顶层条目。
- `~/.claude.json`：mtime 仍为 2026-12-23 21:17:16、大小 32674（未变）。
- `~/.cc-switch/settings.json`（12-14 14:04）、`live-state.json`（12-23 13:44）mtime 未变。
- 结论：**探针没有向 `~/.claude` 写入任何内容**；唯一的 diff 来自并发运行的父会话本身。

---

## 8. 对 Basaka 工程规格的直接输入（仅基于已实测事实）

1. **隔离**：`CLAUDE_CONFIG_DIR=<app-data>/sessions/<run或session>` 可完全隔离 transcript/settings/memory；启动时动态从 `~/.claude/settings.json` 读取 `env`（cc-switch provider）写入临时配置或注入子进程 env；不可持久化/提交 token。Windows 上 cc-switch 代理需在线。
2. **Session/Resume**：每个 Basaka Session 可预生成 UUID 并通过 `--session-id` 固定；恢复用 `--resume <id>`（保持 id，追加同一 jsonl）；`--continue` 仅适合"当前项目最近会话"，不能作为定位某 lane 的手段。
3. **Hooks 是首选事件源**：在临时配置/项目设置注入 hooks（注意 Windows 默认 PowerShell 执行命令、引号规则、300–400ms/次的额外延迟）。可靠事件：`SessionStart(startup/resume)`、`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`PostToolUseFailure`、`PermissionRequest`、`SubagentStart/Stop`、`Stop`、`SessionEnd`。`Notification` 未验证不可依赖。PreToolUse exit 2 可作为工具级阻断手段，但不会让 CLI 非零退出（需自行从 hook 事件/denials 判断）。
4. **Transcript 解析**：路径规则、slug 规则按 cwd；记录类型多且含大量内部 `api-request*`/`attachment` 记录，解析时必须按 `type` 白名单（`user`/`assistant`/`system`）并忽略未知类型；subagent 通过 `projects/<slug>/<sid>/subagents/agent-<id>.jsonl` 与 `SubagentStart/Stop` 的 `agent_id`/`agent_transcript_path` 关联。
5. **PTY（Windows）**：ConPTY + `STARTF_USESTDHANDLES` 且 std 句柄 NULL 是可用路径；需要预置 trust/onboarding（`.claude.json` 正斜杠路径 key）避免交互启动被 trust 对话框阻断。Ctrl-C 语义：空闲双击退出（exit 0），运行中单次仅中断 turn；明确"停止"需求宜结合进程/会话控制，不只看 Ctrl-C。
6. **边界未测**：中文路径 slug、`--fork-session`、JSON 输出的 hook 决策、`--setting-sources`、空仓库/bare/submodule 下的 claude 行为（本任务属探针范围外，交由 Git Engine 实测）、`Notification`/`PreCompact`/`StopFailure`/`Elicitation`。

---

## 9. 未验证 / unresolved 清单（汇总）

- `Notification` hook 触发条件（多场景未触发）；`PreCompact`/`PostCompact`/`StopFailure`/`Elicitation` 事件。
- Hook 的 JSON stdout 决策协议、`async`/`timeout`/`shell` 字段行为、含空格路径的 PowerShell hook command 引用方式、`CLAUDE_PROJECT_DIR` 在子目录启动时的取值。
- `--settings` 与用户级 `CLAUDE_CONFIG_DIR/settings.json` 冲突时的优先级、数组设置的合并规则、`--settings` JSON 字符串形式。
- `--fork-session`、`--continue` 多候选选择策略、跨 cwd resume、`--session-id` 与已存在 id 冲突行为。
- `stream-json` 输出中的 session_id/事件字段；`summary`/`compact` 产生的 transcript 记录类型。
- slug 规则的非 ASCII/超长路径行为；`.tree-cache.json` 生成时机；`cfg2/projects/C--Users-kakun` 空 memory 目录的来源。
- 交互模式下 ESC/终端 resize/suspend、进程树清理（Windows Job Object）、cc-switch 代理离线时的失败表现。
- 间歇性 stderr `Warning: no stdin data received in 3s` 的来源。

---

## 10. 夹具清单

- `fixtures/hooks/*.json`：各事件完整 stdin JSON（路径/用户名脱敏为 `<user>`，字段名与结构保持原样）。
- `fixtures/hooks/hook-config.example.json`：临时配置使用的 `env`+`hooks` 结构示例（密钥占位符）。
- `fixtures/transcript/record-*.json`：各类 transcript 记录脱敏样本（长文本截断为 `<truncated>`，字段结构保留）。
- `fixtures/transcript/subagent-meta.json`、`subagent-first-records.json`：子代理 meta 与首条记录。
- `fixtures/transcript/memory-*.md`：auto-memory 落盘格式样本。
- `fixtures/scripts/hook_recorder.py`、`fixtures/scripts/conpty_run.py`：本次探针使用的 hook 录制脚本与纯 ctypes ConPTY 驱动脚本（路径已脱敏）。
- 原始证据（各次 JSON 输出、hook 原始日志、ConPTY 原始字节）位于临时目录 `C:/Users/kakun/AppData/Local/Temp/basaka-probe-work/evidence/`，实验后已清理；脱敏结论与样本全部固化在上文与 `fixtures/` 中。
