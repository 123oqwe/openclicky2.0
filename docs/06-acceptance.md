# 06 验收记录（G0–G4）

| 项 | 值 |
|---|---|
| 编号 | OC2-ACCEPT |
| 版本 | 2.0（2026-11-23） |
| 权威性 | 功能是否验收，以本文件绑定到具体 commit 的结论为准（`00-baseline.md` §4） |
| 代码基线 | `main` @ `620072f`（已合并，squash #24）；此提交之后只允许文档与门禁改动，代码再动必须重跑本文件的证据 |
| 范围定案 | `docs/adr/ADR-0015-delivery-decisions.md`（Q1–Q12） |
| 规则 | 结论绑定 commit；证据可复现；未测项必须列出；PASS 不得覆盖 P0 |

## 1. 状态一览

| 节点 | 对象 | 状态 | 绑定 | 备注 |
|---|---|---|---|---|
| G0 | 任务准入 | 通过 | — | 任务卡字段见 playbook §04 |
| G1 | 单 PR | **通过（有条件）** | 复核报告 + 修复 PR | 198 条复核发现：11 个 P0 均已修复并有测试；剩余 P1/P2 见 §5 |
| G2 | 工作包 | **部分通过** | `620072f` | WP1–WP5 PASS；WP6 有条件（仅 macOS 产物实测） |
| G3 | 发布准入 | **阻塞** | — | 九条中 6 条满足，缺三平台产物/安装冒烟/迁移演练 |
| G4 | 开放后观察 | 未开始 | — | 无发布 |

## 2. G2 逐工作包

### G2-WP1 文档链
- 范围与依据：`00-baseline.md` §2；`docs/reviews/standards/`
- 版本基线：main @ 本次合并 commit
- 执行结果：doc-audit 103/103、coverage 88/88、ref-check 0 断链、invariants OK
- 结论：**通过**
- 证据：CI `docs-and-invariants`；`docs/reviews/audit-output.md`

### G2-WP2 问答（说 + 指）
- 范围：TR-01/02/05/06/12；TC-E2E-ASK-001…006、TC-ANNO-001…013、TC-HK-*
- 版本基线：`620072f`
- 执行结果：`cargo test -p openclicky-core` 全绿；每个问题只采集 1 次、标签剥离、坐标按图片比例、TTS 失败回落剪贴板
- 结论：**有条件通过**。13 条 `TC-ANNO-*` 细项仍为 spec-only，按 `04-test-design.md` 的规则不得计为通过
- 未测：真实供应商在线路径（无 key）；平台真机 TCC 弹窗（本机 `doctor` 已显示 ok）

### G2-WP3 任务（办）
- 范围：TR-17/18/19；TC-AGT-001…009
- 版本基线：`620072f`
- 执行结果：状态机全边、一次性批准、拒绝后 30 分钟静默、循环停止、恢复、等待 24 小时转暂停、并发上限 3、计费（任务收一次，步数如实计）
- 结论：**通过**
- 未测：真实长任务（>20 分钟）计时；外部副作用"结果未知"的端到端演练

### G2-WP4 听写（写）
- 范围：TR-15；TC-DICT-001…010
- 版本基线：`620072f`
- 执行结果：增量后缀、终端单行、密码守卫（tick + finish）、词典学习
- 结论：**通过**
- 未测：真实麦克风与蓝牙设备切换

### G2-WP5 自动化（定时 + 建议 + 记忆）
- 范围：TR-24/25/26；TC-RTN-*、TC-SUG-*、TC-MEM-*
- 版本基线：`620072f`
- 执行结果：时间表解析/下次触发/条件等待/三连失败暂停；打扰预算；记忆压缩与遗忘
- 结论：**通过**
- 未测：真实睡眠唤醒补跑（需要合盖测试）
- 基线后补充的自动化用例 `TC-MEM-009`（`a_remembered_line_waits_for_the_person`）检查用户批准后写入 `memory/profile.md` 的偏好是否进入下一项任务的 `ChatRequest.system`。该用例使用模拟模型，不计入 `620072f` 的执行结果。

### G2-WP6 交付（三平台）
- 范围：ADR-0011、`05-deployment.md`
- 版本基线：`620072f`
- 执行结果：**有条件**
  - macOS：`tauri build --bundles app` 实测产出 `OpenClicky.app`（6.95 MiB），运行 8 秒无 panic
  - Windows / Linux：CI job 已写好（nsis / appimage+deb），**尚未运行**
  - CLI 三平台：release workflow 已存在，**尚未产出**
- 通过条件：release job 在 tag 上成功产出三平台文件 + 安装冒烟

## 3. G3 发布准入（tech-prd §18 九条）

| # | 条件 | 状态 | 证据 |
|---|---|---|---|
| 1 | L1–L3 全绿 + 覆盖率 | ⚠️ | 全绿是真的，覆盖率**不可复现**：`cargo llvm-cov` 只在本地跑过一次（行覆盖 core 83.55%、全仓 68.59%），CI 里没有任何 job 测量它，而本文件自己的规则是"证据可复现"。要么加一个覆盖率 job，要么这条只能记未实测 |
| 2 | clippy 无警告、fmt 干净 | ✅ | CI rust matrix / 本地同命令 |
| 3 | 三平台 release 构建成功 | ✅ | run [45528604668](https://github.com/123oqwe/openclicky2.0/actions/runs/45528604668)：`build` 与 `desktop` 六个 job 全过，产出 `OpenClicky_2.0.0_aarch64.dmg`（3.40 MiB）、`OpenClicky.app`（7.37 MiB）、`OpenClicky_2.0.0_x64-setup.exe`（2.95 MiB）、`OpenClicky_2.0.0_amd64.AppImage`、`OpenClicky_2.0.0_amd64.deb`，外加三平台 CLI 二进制。`publish` 现在有 tag 条件，手动派发时被跳过，run [45531794731](https://github.com/123oqwe/openclicky2.0/actions/runs/45531794731) 六个构建 job 成功、整体为绿；正式发布要等合并后打 `v*` tag |
| 4 | 三平台安装 + 首启冒烟 | ⚠️ 自动化部分已过，人的那一半未做 | run [45536469370](https://github.com/123oqwe/openclicky2.0/actions/runs/45536469370) 的 `smoke-*`：Windows 装到 `%LOCALAPPDATA%\OpenClicky\openclicky-desktop.exe`、窗口标题 `overlay`；Linux 装到 `/usr/bin/openclicky-desktop`、可见窗口 2 个；macOS 挂载 dmg 取到 `OpenClicky.app`、版本 2.0.0、进程存活。仍缺的是“配 key → 问一句 → 看它指 → 交办一件 → 批准”，那要真人加真 key |
| 5 | INV-1…8 有用例且通过 | ⚠️ | INV-3/4/5/6/7/8 是真的（越界写入有审计断言、任务费跨两步只收一次、恢复不重放、扫库验 key 未落盘）。**INV-1 的用例不会失败**：`security.rs` 那条循环十次 `yield_now()` 就声称"空闲十分钟"，而测试里的采集器根本不会自发抓屏。INV-2 只绑定了 SQLite 一处，日志与导出物没有用例 |
| 6 | G2 结论绑定同一 commit | ✅ | 本文件与 §2 各工作包全部绑定 `620072f`，即代码落到 main 的那个提交 |
| 7 | 无 P0/P1 未测项 | ⚠️ | 见 §5 |
| 8 | 迁移与恢复演练 | ✅ | `migration_drill` 三条：v1 带数据迁到 v3 后行数、FTS 回填、`.db.bak` 回滚到 v1 全部核对通过；更高版本库只读打开 |
| 9 | `05-deployment.md` 与产物一致 | ⚠️ | 运行方式已写，安装器待补 |

**结论：G3 有三条阻塞。第 4 条（三平台安装 + 首启冒烟）缺真人与真 key；第 1 条缺 CI 覆盖率 job；第 5 条里 INV-1 的用例不成立、INV-2 只覆盖一处。第 6 条待重新绑定候选 commit。**

推翻一句早先的结论：曾经写过"只剩第 4 条"，那是因为当时的审计只比对了"有没有测试"，没有比对"测试能不能失败"。`06-acceptance.md` §7 记了这次复核。

## 3.1 施工顺序（业主已定案，见 ADR-0015）

| 阶段 | 内容 | 完成判据（业主可感知） |
|---|---|---|
| F1 能用 | UI 入库、首跑向导（key+模型）、热键反馈、任务入口与批准按钮、关窗可召回 | 业主在自己的电脑上完成"装→配→问一句→看它指→交办一件→批准" |
| F2 不烧钱 | 预算下沉到出站层、单次授权、并发抢占、CSP+命令白名单、SSRF 逐跳 | 额度用尽后问答也被挡住；同任务不会被执行两次 |
| F3 数据 ✅ | `approvals`/`artifacts` 表、`retries/pause_reason/waiting_since`、两个索引、FTS、`owner` 列 | 迁移脚本可重跑；任务完成后能查到产物归属（证据见 §7） |
| F4 体验 | notch（v2.1）、建议卡、听写热键、18 语言（分批）、更新验签 | 逐项按 ADR-0015 Q3/Q8/Q11/Q12 验收 |

**顺序不可交换**：F2 之前不发布，F3 之前不接新功能。

## 4. 例外与残余风险

| 项 | 说明 | 到期 |
|---|---|---|
| 未签名产物 | macOS/Windows 首启需手动放行（文档已写） | 获得证书时 |
| 在线路径未测 | 无用户 API key；协议层由假实现覆盖 | 用户首次配置后 |
| Wayland | 不支持注入/热键 | 有 Wayland 机器时 |

## 5. 已知未测项（不得当作通过）

1. 真实模型调用（问答/任务/听写全链路）
2. Windows 与 Linux 的干净账户安装和首次使用。CI 提供构建和启动检查。
3. 长任务 >20 分钟的真实计时
4. 睡眠/唤醒补跑
5. ~~迁移与恢复演练~~ 已由 `migration_drill` 覆盖，见 §7
6. 桌面端配置横幅的像素行为（#65）：空 `base_url` 启动见横幅、改好文件点「重新读取配置」后横幅消失。判断逻辑有单测，界面本身要人看
7. 首次使用（#67）仍需在干净的 macOS、Linux X11 和 Windows 账户上，用同一候选版本验证安装后自动打开、保存自带密钥、完整退出并重启、授权、热键提问、朗读和多屏指向。分别记录安装脚本提交、客户端版本和实际模型，不记录密钥或屏幕内容。
   - 录屏权限（#414）需在同一安装包分别允许和拒绝。授权前关闭通知，清空所有显示器上的个人内容或换用隔离测试账户，每块屏只留合成测试内容。允许时用各屏不同的临时文字核对回答和位置。拒绝时确认语音提问收到授权提示，文字仍可发送且无屏幕标注。核对安装说明与设置页。只记录系统、版本、通过与否和脱敏错误码。
8. 设置窗口（#403）仍需用真实桌面命令验证保存后旧配置警告消失、无关提示保留。模拟 IPC 的窗口测试和横幅计算单测没有覆盖完整的 Tauri 调用。
9. 首启窗口（#417）仍需核对启动进程的可见主窗口。Windows 的非空标题检查能接受标注层 `overlay`，Linux 统计可见窗口总数，macOS 检查进程存活和包版本。
10. 在已安装的客户端连续触发两次确认，核对顶部确认卡、任务列表与展开的详情显示相同的操作。网络慢或刷新延迟时，上一条确认不能作用于下一条。取消后两处都应移除按钮。
11. 用两个真实进程同时更改同一份服务商配置，核对冲突提示和重启后的地址、模型与密钥。模拟存储无法验证系统钥匙串拒绝读回时的恢复结果。
12. 从终端更改设置后，在已打开的桌面端检查模型列表、打字与语音。先用模拟服务确认请求的目标，更新前不得把本次输入交给前一个服务。
13. 圈选（TR-03）只验证了发起采样的顺序和提示词中的包围盒尺寸。轨迹合图和全局坐标提交仍待实现。需在隔离测试画面上记录实际采样频率是否达到 10 Hz、模型是否答对圈选目标。只保留验收结论。

## 6. 证据索引

| 证据 | 位置 |
|---|---|
| 单元/集成测试 | `cargo test --workspace`；源码中带 `#[test]` 的用例共 613 条，由 `scripts/check-test-counts.py` 校验（这不是某一次运行的数字：平台门控的用例会在别的平台上被过滤） |
| 文档检查 | `scripts/doc-audit.py`、`criteria-coverage.py`、`ref-check.py`、`tds-evidence.py` |
| 结构不变量 | `scripts/check-invariants.sh` |
| 复核原始数据 | `docs/reviews/audit/findings-2026-11-23.json` |
| 三平台打包 job | `.github/workflows/release.yml`（desktop） |

## 7. 2026-11-24 全栈审核修复批次

依据 `docs/reviews/fullstack-audit-2026-11-24.md`。证据：`cargo test --workspace` 189 通过、`clippy -D warnings` 干净、`scripts/check-invariants.sh` 与四个文档脚本全绿。

| 修复 | 位置 | 绑定测试（文件 › 用例） |
|---|---|---|
| 迁移 v2：五个新列、步骤唯一键、两个索引、审计只追加触发器 | `store/migrations.rs` M002 | `store mod` › `migration_adds_the_columns_the_decisions_promised`、`duplicate_step_rows_are_rejected`、`audit_log_rejects_updates_but_deletion_flow_still_runs` |
| 批准一次性 | `agent/runner.rs` | `e2e_agent` › `approval_is_one_shot_for_the_same_call` |
| 拒绝静默 30 分钟 | `Checkpoint.denied_until` | `e2e_agent` › `not_now_blocks_asking_for_thirty_minutes` |
| 等待 24 小时转暂停 | `persist` + `expire_stale_waiting` | `e2e_agent` › `stale_waiting_tasks_are_paused_by_the_watchdog` |
| 并发上限 3（E_QUEUE） | `TaskRunner::create` | `e2e_agent` › `the_fourth_active_task_is_rejected` |
| 预算覆盖问答、打字、听写 | `voice.rs`、`dictation.rs` | `e2e_ask` › `exhausted_budget_blocks_a_typed_question_before_any_request`、`exhausted_budget_blocks_the_hotkey_path_too` |
| 打字提问流式且可取消 | `voice.rs` | `e2e_ask` › `typed_answers_stream_deltas_then_the_answer`、`cancelling_a_typed_answer_stops_the_stream_and_charges_nothing` |
| 祈使句判定为任务 | `router.rs` + 桌面热键 | `router` › 6 条（`imperative_*`、`a_question_mark_makes_it_not_a_task`） |
| 卡号与验证码守卫 | `dictation.rs` `looks_secret` | `dictation` › `card_numbers_are_detected_by_luhn_even_without_the_word`、`one_time_codes_are_detected_but_years_are_not` |
| SSRF：真实 IP、IPv6、禁跟随重定向 | `tools/net.rs`、`platform/http.rs` | `tools net` › `blocks_loopback_and_private`、`parses_ipv6_with_port`、`resolution_catches_names_that_point_home` |
| 出站默认需批准，白名单主机免问（旧的上传启发式删除） | `tools/policy.rs`、`tools/net.rs`、`config.rs`（`tools.allow_domains`） | `tools policy` › `external_asks_unless_the_host_is_allowlisted`、`a_url_carrying_data_is_not_a_reason_to_allow_it`；`tools net` › `an_empty_allowlist_trusts_nothing`、`the_allowlist_covers_subdomains_but_not_lookalikes`、`an_unparseable_url_is_never_allowed` |
| 数据库句柄先关再删文件（Windows os error 32） | `store/mod.rs` `close()`、`deletion.rs` 第 1 步 | `deletion` › `deletion_releases_the_database_handle_before_removing_files` |
| 删除报告不再吞掉失败的逐表结果 | `deletion.rs` | `deletion` › `a_table_that_refuses_to_empty_fails_step_one` |
| 迁移 v3：`approvals`/`artifacts` 表、`pause_reason`、FTS5 与三个触发器 | `store/migrations.rs` M003、`store/mod.rs` | `store mod` › `migration_reaches_v3_and_adds_the_pause_reason`、`migrating_twice_is_a_no_op`、`full_text_search_finds_a_message_and_the_delete_trigger_clears_it`、`pause_reason_round_trips_and_clears` |
| 拒绝任务时，暂停与拒绝记录一起提交。失去执行权或记录失败时保留原状态 | `store/mod.rs` `claim_task` | `store mod` › `a_denial_commits_the_task_and_decision_together`、`e2e_agent` › `destructive_tool_waits_for_approval_and_denial_prevents_execution` |
| 批准落账，单次可用 | `agent/runner.rs` `note_approval` | `store mod` › `an_approval_is_decided_once_and_used_once`、`a_denied_approval_cannot_be_consumed`、`asking_twice_about_the_same_step_keeps_one_row`；`e2e_agent` › `approval_lets_the_action_run_once` |
| release 流水线可运行且能变绿 | `.github/workflows/release.yml` | run 45531794731：六个构建 job 成功，`publish` 因无 tag 被跳过，整体 success（此前手动派发必然红在 tag 上，等于没有信号） |
| G3 复核：三条 ✅ 降级为 ⚠️ | 本文件 §3 | 一次只读审计（8 个并行 worker）指出三处"绿灯靠的是测试存在而不是测试能失败"：覆盖率无 CI job、INV-1 的用例不会失败、结论绑定的 commit 已过期 |
| 降级密钥的真相被说出来 | `apps/cli/src/main.rs` doctor、ADR-0009 | `openclicky doctor` 在无钥匙串时说"密钥只在内存、退出即失"，在落盘时说"文件密钥来自同文件的 salt"；ADR-0009 删掉了"由机器绑定信息派生"这句不成立的话 |
| 三平台安装 + 首启（G3 第 4 条的自动化面） | `.github/workflows/release.yml` `smoke`、`scripts/linux-deps.sh` | run 45536469370 三个 `smoke-*` 全过：Linux 数到 2 个可见窗口，Windows 拿到 `MainWindowTitle=overlay`，macOS 读出版本 2.0.0 且进程存活 |
| 三平台安装包真的产出（G3 第 3 条） | `.github/workflows/release.yml`、`scripts/linux-deps.sh` | run 45528604668 的六个构建 job；Linux 首轮因 `wayland-client.pc` 与 `libpipewire-0.3` 缺失而红，根因是三份分叉的 apt 列表 |
| 三平台 CI 首次全绿（G3 第 3 条的编译面） | `.github/workflows/ci.yml` | 运行 [45525444879](https://github.com/123oqwe/openclicky2.0/actions/runs/45525444879)：`prepare`、`docs-and-invariants`、`rust-macos-latest`、`rust-ubuntu-latest`、`rust-windows-latest` 五项全过；该 PR 此前连续十次红 |
| 覆盖率接入（G3 第 1 条） | `cargo llvm-cov --workspace --summary-only` | 行覆盖 core 83.55% / 全仓 68.59%；platform 适配层 42.83% |
| 产物内嵌 commit 与构建时间（tech-prd 631） | `apps/cli/build.rs` + `LONG_VERSION` | `openclicky-cli` › `the_version_line_names_the_build`；真机 `openclicky --version` 输出 `2.0.0 (commit 53af262aaab1, built at unix 1795569338)` |
| 迁移与恢复演练（G3 第 8 条） | `store::open` 只在真要迁移时备份；`open_read_only` | `migration_drill` › `the_drill_migrates_v1_and_the_backup_restores_it`、`the_backup_stays_the_pre_migration_copy`、`a_newer_database_opens_read_only_instead_of_bricking` |
| INV-5：策略与写入器对“越界”必须同一套判定（符号链接也算越界） | `tools/fs.rs::escapes_workspace` | `tools fs` › `the_policy_and_the_writer_agree_about_what_is_outside` |
| INV-5：越界写入必须留下审计行 | `store::audit_rows` | `e2e_agent` › `approving_an_outside_write_lets_it_through_once` |
| INV-6：任务费只收一次，步骤各收一次 | `TaskRunner::step` + `UsageMeter` | `e2e_agent` › `task_is_charged_once_at_start_and_steps_separately` |
| INV-2：工具参数里的 key 不落 SQLite | `agent/runner.rs` 审计摘要 + 步骤摘要 | `e2e_agent` › `a_key_in_tool_arguments_never_reaches_the_database` |
| INV-8：恢复不重放被中断的调用 | `recover_interrupted` | `e2e_agent` › `startup_recovery_pauses_stale_running_tasks` |
| 产物归属可查（kind / bytes / sha256） | `agent/runner.rs` `finish`、`security::sha256_file` | `e2e_agent` › `writes_a_file_then_finishes_with_evidence`；`store mod` › `artifacts_survive_a_reopen_and_stay_scoped_to_their_task` |
| 删掉没人用的截图保留期开关（口径统一为仅内存 30s） | `config.rs`、`02-sdd.md` §19 | 无自动化，配置形状由 `config` 往返用例覆盖 |
| 前端零 innerHTML | `ui/dist/index.html` | 无自动化，一次性 DOM 断言 |
| 授权清单、CSP、图标 | `capabilities/default.json`、`tauri.conf.json` | 需真机 |
| 取消令牌表、answer_question、权限命令、单实例、召回键、托盘 | `apps/desktop/src/main.rs` | 需真机 |
| 不可信文本包装 | `prompt.rs` + `runner.rs` | `prompt` › 注入与围栏用例 |
| Linux 密钥不再可复算落盘 | `platform/secrets.rs` | `secrets` › 内存默认、opt-in、0600、跨安装不同密文 |
| 十处文档矛盾、37 条无归属规则 | `01/02/03/04`、`ADR-0012`、`00-baseline` | 三个文档脚本 |

**仍未修，逐条记录，每条都写明卡在哪**：

| 项 | 卡在哪 |
|---|---|
| `ask_typed` 不支持“先画再问” | 截图与指画已经在打字通道里（`voice.rs` 走同一个 `CaptureReason::TypedQuestion` 闸门，`annotations::parse_reply` 出坐标）；缺的只是用户先圈一块再打字，那需要按住热键，属于热键通道 |
| 应用自有命令未走 Tauri ACL | `withGlobalTauri: true` 是无打包步骤（ADR-0014）的前提；关掉它要先给 UI 加模块加载，属于 UI 工程改造 |
| 多屏覆盖层（U9） | 需要每屏一个窗口，窗口管理要重写；截哪一块屏已经按光标所在屏判断（`capture::mark_cursor_display`），剩下的只是同时覆盖多块 |
| 单修饰键长按（T2）、macOS 15.1 屏幕探测（T3） | 平台级重写，需真机验证 |
| `usage_events.task_id` 无外键（D5） | SQLite 加外键要重建表；现有索引已覆盖查询，风险大于收益 |
| 读写连接分离（D10） | 单进程单写者 + 2s busy_timeout 已覆盖当前负载 |
| opt-in 落盘密钥无主密码（X4） | 需要引入 Argon2id 与解锁流程，是一个独立特性 |
| 真实模型、真机 TCC、Windows/Linux 构建、托盘渲染、CSP 运行时效果 | 本机无法制造 |
| 覆盖率目标 80% 全仓未达 | 全仓 68.59%，但业务逻辑（core）83.55% 已达标；差额几乎全在 platform 的设备适配层，那段没有真机就只有 0% |
| 六个产品分叉（账号付费、热键手感、多屏、听写注入、加密、遥测） | 未拍板；当前按可回滚的 A 选项落地 |

## 8. 2026-12-02 · 2.2.0 验收记录

这一版的证据分三类：机器每次提交都跑的、CI 上三个平台跑的、以及本机做不到而明确记为未验证的。

### 8.1 每次提交都跑的，与只在 CI 上跑的

```
cargo test --workspace          macOS 上这一轮 349 passed, 0 failed
                                349 是源码里 #[test] 的标注数；某个平台实跑的
                                数字会更小，因为平台门控的用例在别处被过滤
bash scripts/check-invariants.sh  rules: 16, invariants: OK
```

60 条守卫**只在 CI 上跑**。`check-invariants.sh` 只有在 `RUN_INVARIANT_MUTATIONS=1`
时才调用 `prove-can-fail.sh`，而那个变量只在 CI 里设。所以「每条在破态都红」这句话
是 CI 的结论，不是本地每次提交的结论。

**60 条守卫的口径**：每一条都是「把它的修复去掉，检查必须变红」。脚本能区分三种失败并在输出里说明——`still green after the break`、`the break command itself failed`、`the mutation broke the build instead of the test`。第二种与第三种在 2.2.0 期间各出现过一次，都被当成「这条守卫没有在测任何东西」处理并重写。

### 8.2 CI 上跑，本机做不到的

| 主张 | 由谁证明 | 结论 |
|---|---|---|
| 缺库时安装器拒绝，并说出缺哪个包 | `install-smoke`（`ubuntu:24.04` 容器，本地起 http 服务） | 通过；断言的是「拒绝 + 转述 loader 报错」。裸容器没有桌面库是刻意的 |
| 库都在时能一次装成功 | 发布产物 + `debian:12 --platform linux/amd64` 容器（2026-12-06 手工） | **通过**：`apt-get install ./OpenClicky_2.2.0_amd64.deb` 返回 0，`Setting up open-clicky (2.2.0)`，`/usr/bin/openclicky-desktop` 就位。CI 里那个容器仍然刻意让安装失败，所以这一支要靠这次手工记录 |
| key 在 Linux 上跨进程存活 | `keystore-restart`（两个进程，同一个数据目录） | 通过；单测做不到这件事——同进程内内存里的 map 还热着 |
| Linux 产物不要求高于 2.36 的 GLIBC | 构建在 `buildpack-deps:bookworm-scm` 里做，构建时断言最高 GLIBC 符号 ≤ 2.36 | 通过。**它断言的是符号版本上限，不是「在 Debian 12 上启动过」**；`.deb` 与 `.AppImage` 不在覆盖范围内，见 8.3 |
| 三个平台的 clippy / test | `rust-{macos,ubuntu,windows}-latest` | 通过 |

### 8.3 仍然是未验证的（不得当作通过）

1. **真实模型调用**：问答、任务、听写全链路仍用假体。`OPENAI_API_KEY` 在开发机上没有真实值。
2. **`.deb` 与 `.AppImage` 的 glibc**：2.36 的断言只作用于 CLI 二进制。
3. **Windows 与 Linux 的窗口行为**：安装、启动、托盘、Wayland 提示与朗读后端都由 CI 或纯函数覆盖，界面本身没有自动化。
4. **长任务 > 20 分钟的真实计时**，以及睡眠/唤醒补跑。
5. **首次运行的两步化**：目标句要求「粘贴 key + 点授权」，现在是三步；改法取决于一个尚未建立的验证手段（仓库没有 JS 测试框架），因此本版未动。

### 8.4 这一版修掉的三类「门禁在假的东西上报告成功」

写下这三条是因为它们的形状相同：检查通过了，而被检查的东西并没有成立。

```
记录陈旧     docs/reviews 的生成物与文档不一致时，旧检查只看得见「未提交」，
             看不见「过期」；一份过期的记录在 main 上通过了
破坏多做了   coverage 那条 case 的破坏脚本同时新增了一个公开函数，
             于是失败信息指向了错的地方
只读第一个   check-test-counts.py 取第一个匹配的行，
             一份带冲突标记的文件因此报出了「与树一致」
```

三处的修法都是把「检查问的问题」改对，而不是调阈值。
