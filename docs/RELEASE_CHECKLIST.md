# Basaka v0.1.0 发布清单

日期：2026-12-24
版本：v0.1.0
安装包：`apps/desktop/src-tauri/target/release/bundle/nsis/Basaka_0.1.0_x64-setup.exe`
（sha256 / 大小见 `docs/PHASE5_NOTES.md` 与 GitHub Release）

图例：`[x]` 本机已执行并记录；`[ ]` 需在干净 Windows 11 机器上人工执行或由
controller 填写结果（`见 PHASE5_NOTES`）。

## 1. 自动化发布门禁

| # | 门禁 | 命令 | 结果 | 日期 | 证据 |
|---|---|---|---|---|---|
| G1 | Rust 测试全绿（≥ 322：既有 322 + Phase 5 新增） | `cargo test --workspace -j 4` | `[x]` 343 passed / 0 failed / 2 ignored | 2026-12-24 | `PHASE5_NOTES.md` §5 |
| G2 | Rust clippy 无新增 warning | `cargo clippy --workspace --all-targets -j 4` | `[x]` 0 warnings | 2026-12-24 | `PHASE5_NOTES.md` §5 |
| G3 | Web 单元测试全绿（≥ 140） | `pnpm web:test` | `[x]` 12 files / 140 passed | 2026-12-24 | `PHASE5_NOTES.md` §5 |
| G4 | Web 集成测试全绿（engine.e2e + merge.e2e + main-scenario.e2e，≥ 8 场景 + 主场景） | `pnpm web:test:integration` | `[x]` 3 files / 16 tests passed（~69 s） | 2026-12-24 | `PHASE5_NOTES.md` §5 |
| G5 | 前端类型检查 + 构建 | `pnpm web:typecheck && pnpm web:build` | `[x]` 构建通过（`apps/web/dist` 生成） | 2026-12-24 | 本文件 / `PHASE5_NOTES.md` |
| G6 | 安全测试（401/403 覆盖 `/rpc` `/events` `/hook` `/ws`、token 轮换、无 token 泄露） | `cargo test -p basaka-engine --test phase5_security` | `[x]` 2 passed | 2026-12-24 | `PHASE5_NOTES.md` §3 |
| G7 | 边界仓库回归（PLATFORM_COMPAT §8 全表） | `cargo test -p basaka-engine --test phase5_boundaries` | `[x]` 10 passed | 2026-12-24 | `PHASE5_NOTES.md` §4 |
| G8 | 崩溃 / 孤儿 / 进程树清理 | `cargo test -p basaka-engine --test phase5_crash` | `[x]` 3 passed | 2026-12-24 | `PHASE5_NOTES.md` §4 |
| G9 | 外部并发 git 操作 fuzz | `cargo test -p basaka-engine --test phase5_fuzz` | `[x]` 1 passed（`FUZZ_OK ops=40`） | 2026-12-24 | `PHASE5_NOTES.md` §4 |
| G10 | 1h 浸泡（8h 等效）：零崩溃、零事件丢失、零状态漂移 | `BASAKA_SOAK_SECONDS=3600 cargo test -p basaka-engine --test phase5_soak -- --ignored --nocapture` | `[x]` 通过：events=5068 / commits=714 / pongs=1904 / max_gap=0 / RSS 18.0→20.7 MB（3606 s） | 2026-12-24 | `PHASE5_NOTES.md` §5 |
| G11 | 主场景 E2E（MVP_SCOPE 验收步骤 1–8） | `pnpm web:test:integration`（`main-scenario.e2e.test.ts`） | `[x]` 8 tests passed | 2026-12-24 | `PHASE5_NOTES.md` §5 |
| G12 | 安装包构建（NSIS） | `pnpm web:build && pnpm --filter @basaka/desktop tauri build` | `[x]` 见 §3 | 2026-12-24 | `PHASE5_NOTES.md` §2 |
| G13 | 安装包静默安装 / 启动 / 卸载冒烟 | 见 §3 | `[x]` 本机结果见 §3 | 2026-12-24 | `PHASE5_NOTES.md` §2 |
| G14 | 已知限制文档化 | `docs/KNOWN_LIMITS.md` | `[x]` | 2026-12-24 | 本仓库 |

## 2. 干净 Windows 11 机器人工 GUI 清单

在一台**未装过 Basaka、有 WebView2 Runtime、已安装 Git 与 Claude Code** 的干净
Windows 11 x64 上执行（本机无法替代）：

- [ ] 双击 `Basaka_0.1.0_x64-setup.exe`：出现 SmartScreen "未知发布者"提示 →
      "更多信息 → 仍要运行"（未签名预期行为）；安装向导完成且无需管理员权限。
- [ ] 安装目录存在（`%LOCALAPPDATA%\Basaka\basaka-desktop.exe`），开始菜单/桌面
      快捷方式可启动；窗口最小尺寸 1024×680 可拖拽。
- [ ] 未启动引擎时打开应用：显示连接错误而非崩溃；错误信息可读。
- [ ] 启动 `basaka-engine --repo <仓库> --port 19876`（引擎默认读取/生成
      `~/.basaka/engine.token`），重启应用后连接成功（桌面壳 `engine_connection`
      读取地址与 token）。
- [ ] 文件夹选择按钮弹出原生目录框并返回路径（`pick_repo_directory`）；选择
      仓库后 Canvas 显示提交图。
- [ ] 创建 worktree A/B → 泳道出现；新建对话与 run，内嵌终端（xterm）输出正常、
      输入与 resize 正常。
- [ ] 真实 Claude Code 交互式冒烟：启动 run → 提交 prompt → hook 状态变化
      （waiting_for_input → running → needs_review）→ 停止 run 后进程树退出。
- [ ] 两个 agent 并行改文件并提交：Canvas 实时更新；外部终端 `git commit` 在
      ≤ 6 s 内出现。
- [ ] Merge 标签页：preflight → diff → approve → execute（clean）成功；冲突时
      文件列表 + 红色虚线高亮、执行被阻止；`stale` 后重新预检可继续。
- [ ] 关闭并重开应用：运行中的 run 不受影响，重连后状态一致（无丢失事件）。
- [ ] Windows 11 上 `basaka logs export --output <dir>` 产出 `logs/` 与
      `diagnostics.json`，其中不含 token / env 值。
- [ ] 卸载（设置 → 应用或 `uninstall.exe /S`）：`%LOCALAPPDATA%\Basaka` 清理；
      `~/.basaka`（引擎 token、日志、会话数据）按设计保留，用户可手动删除。
- [ ] 杀软扫描安装包与运行时不报毒（未验证）。

## 3. 本机已完成验证（Windows 11 x64，开发机）

- [x] `pnpm web:build` 生成 `apps/web/dist`（tsc --noEmit + vite build）。
- [x] `pnpm --filter @basaka/desktop tauri build` 生成 NSIS 安装包（工具缓存与
      下载步骤见 `docs/PHASE5_NOTES.md` §2）。
- [x] 静默安装 `/S` → 校验 `%LOCALAPPDATA%\Basaka\basaka-desktop.exe` 存在。
- [x] 在引擎运行（临时仓库）时启动已安装 exe，进程保持存活 ≥ 3 s（含
      WebView2 进程创建），随后结束进程。
- [x] 静默卸载 `/S` → 确认安装目录与卸载注册项清理，未残留已安装状态。
- 详细命令、路径、大小、sha256 与逐项结果见 `docs/PHASE5_NOTES.md` §2。

**未在本机验证（需干净机器）**：真实 WebView2 窗口内的 IPC/WS 全链路与 GUI
交互（§2 清单）、SmartScreen 首次提示、杀毒软件、非 ASCII 用户名/安装路径、
升级覆盖安装。

## 4. 代码签名说明

v0.1.0 **不签代码签名证书**（无可用证书/HSM）。影响：

- 安装包与可执行文件无 Authenticode 签名，SmartScreen 会显示"未知发布者"；
- 对安装包计算 sha256 并在 Release 页与 `docs/PHASE5_NOTES.md` 公布，用户可
  自行校验完整性；
- 后续版本如有证书，在 `tauri.conf.json` 的 `bundle.windows.certificateThumbprint`
  等字段配置并在此处更新说明。

## 5. 发布产物与校验

| 产物 | 路径 | 大小 | sha256 |
|---|---|---|---|
| NSIS 安装包 | `apps/desktop/src-tauri/target/release/bundle/nsis/Basaka_0.1.0_x64-setup.exe` | 见 `PHASE5_NOTES.md` §2 | 见 `PHASE5_NOTES.md` §2 |
| 桌面可执行文件（未打包） | `apps/desktop/src-tauri/target/release/basaka-desktop.exe` | 见 `PHASE5_NOTES.md` §2 | — |

产物在 F: 盘的 gitignored `target/` 中，不随提交入库；发布时作为 GitHub Release
资产上传。

## 6. 发布步骤（controller）

1. 确认 §1 全部门禁绿色、`docs/PHASE5_NOTES.md` 中的 `SOAK_OK` 已填入（G1–G14 已完成）。
2. `git tag -a v0.1.0 -m "Basaka v0.1.0"` 并 `git push origin main v0.1.0`。
3. `gh release create v0.1.0 <安装包> --title "Basaka v0.1.0" --notes-file docs/RELEASE_NOTES_v0.1.0.md`
   （附上 sha256 与大小）。
4. 更新 `.superpowers/PROGRESS.md` 与记忆，如实报告"本机已验证 vs 需人工"。
