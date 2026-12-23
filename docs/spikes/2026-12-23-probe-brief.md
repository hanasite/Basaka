# Phase 2 Task 0 — Claude Code 行为探针

目标：用真实 claude CLI (2.1.357) 在临时目录/临时配置目录中实测以下问题，产出结论笔记 + 录制夹具。禁止修改用户 ~/.claude 下的任何文件；所有实验用临时 CLAUDE_CONFIG_DIR 与临时 --settings 文件；尽量用 -p 非交互模式与短提示控制额度。

必须回答：
1. CLAUDE_CONFIG_DIR 指向临时目录时：能否正常启动；登录态是否可用（若不可用如何共享凭据）；会话 jsonl 写到哪；~/.claude 是否被写入；settings 是否读取。
2. --settings <file> 是否可只加载指定 hook 配置而不改 ~/.claude/settings.json；与项目 .claude/settings.json 的优先级/合并行为。
3. 会话参数：--session-id / --resume / --continue 的可用性；-p 模式下是否生成 transcript；session id 如何得到；resume 后 session id 是否不变。
4. hook 事件：在临时配置中安装 hook（PreToolUse/PostToolUse/Stop/SubagentStart/SubagentStop/Notification/SessionStart/SessionEnd/UserPromptSubmit 等），真实触发并记录每个事件的 stdin JSON 完整样本；Windows 下 hook command 的执行形态（是否需要 shell 包装）；退出码语义。
5. transcript：~/.claude/projects/<slug>/*.jsonl 路径规律、每行 record 的 type 与关键字段、子代理标记位置、session id 字段；自动记忆（memory）写入路径是按 cwd 还是 repo 根。
6. 进程：claude 在 PTY 下的 OSC 标题序列样本（若可采集）；Ctrl-C 退出行为；退出码。

交付：
- docs/spikes/2026-12-23-claude-code-probe.md（逐题结论：命令、证据、尚不确定项）
- docs/spikes/fixtures/ 下录制的 hook stdin JSON、transcript 片段（脱敏）
- 确认 ~/.claude 前后无新增/修改（列对比）

注意：不要把未验证推断写成事实；每条结论附命令或原始输出；实验结束清理临时进程。
