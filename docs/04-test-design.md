# 04 测试设计与验收规格（TDD 文档）

| 项 | 值 |
|---|---|
| 编号 | OC2-TDS |
| 版本 | 1.4（2026-11-23，补首跑/交办/召回用例，标明尚未自动化） |
| 状态 | 生效 |
| 术语 | 本文自称 **TDS**，避免与"测试驱动开发（TDD）"混淆。TDD 是本项目的**开发方法**，TDS 是**这份规格** |
| 依据 | `01-tech-prd.md` §18、`02-sdd.md`、`adr/ADR-0012` |

一句话判据：**把"我们认为产品做对了"变成"在明确条件下，用指定方法检查了指定要求，取得了指定证据，并知道哪些风险没有排除"。**

---

## A. 测试依据、范围与策略

### 01 文档基线、测试对象与目标

| 项 | 内容 |
|---|---|
| 被测基线 | 每个 PR 的 head commit；G2/G3 绑定具体 commit |
| 被测对象 | `openclicky-core`（业务规则）、`openclicky-platform`（OS 适配，编译 + 手工冒烟）、`apps/desktop`（窗口与命令桥，手工冒烟）、前端纯函数 |
| 目标 | 关键逻辑自动化可证；接口协议可证；隐私与权限不可越界；三平台可构建 |
| 非目标 | 真实模型输出质量（无法离线判定）、OS 权限弹窗自动化、商店审核 |

### 02 测试依据与双向追踪矩阵

正向（要求 → 用例）与反向（用例 → 要求）都在此表维护。**本表由 `scripts/tds-evidence.py` 生成**：它读取实现分支上真实存在的 `#[test]` 函数，只有能在代码里找到的测试才允许标 `已实现`；否则写 `部分` 或 `spec-only`。

状态含义：

| 状态 | 含义 | 执行报告中的计算 |
|---|---|---|
| 已实现 | 代码里存在该测试函数 | 可计入通过/失败 |
| 部分 | 有测试但只覆盖该条要求的一部分 | 计未覆盖，不得报通过 |
| spec-only | 还没有对应测试 | 计未执行 |

<!-- TDS-MATRIX:BEGIN -->
共 198 条：已实现 185、部分 11、spec-only 2。**只有 `已实现` 才能在执行报告中计入通过；`部分` 与 `spec-only` 一律计入未执行/未覆盖。**

| 用例 | 要求 | TC | 状态 | 证据（真实测试） | 备注 |
|---|---|---|---|---|---|
| TC-UI-003 | 切换窗口后草稿与附件仍在，向上翻阅时回答不会抢走滚动位置 | TC-UI-003 | **spec-only** | — | 须在桌面窗口核对。轮询期间保留任务回答的用例不覆盖聊天草稿、附件或滚动位置 |
| TC-UI-101 | 界面标签两种语言都有，且英文不是中文的副本 | TC-UI-101 | **已实现** | `crates/core/src/ui.rs::every_key_has_both_languages_and_they_differ` | — |
| TC-UI-102 | 表里每一条 key 都在，长度与 KEYS 一致 | TC-UI-102 | **已实现** | `crates/core/src/ui.rs::the_table_is_the_keys_the_window_asks_for` | — |
| TC-AUDIO-001 | 上限是一个按帧计的单一数字，回调与 clip 都用它 | TC-AUDIO-001 | **已实现** | `crates/core/src/ports.rs::the_ceiling_is_two_minutes_of_frames_not_samples` | — |
| TC-AUDIO-005 | 占用中的录音源拒绝第二次启动 | TC-AUDIO-005 | **已实现** | `crates/platform/src/audio.rs::a_busy_microphone_keeps_its_original_clip` | 用内存中的 250ms 样本模拟已在录音的设备，第二次启动报错，原始时长保留。未打开真实麦克风 |
| TC-AUDIO-006 | 取消提问时保留听写录音 | TC-AUDIO-006 | **已实现** | `crates/core/tests/e2e_ask.rs::a_refused_talk_press_cannot_discard_a_timed_dictation` | 听写占用麦克风时按提问键，再取消提问。听写仍能返回原文 |
| TC-AUDIO-007 | 听写启动失败后不能停止提问的录音 | TC-AUDIO-007 | **已实现** | `crates/core/tests/e2e_ask.rs::a_refused_dictation_cannot_read_or_stop_a_talk_recording` | 听写的结束和取消操作都不能关掉提问占用的麦克风 |
| TC-AUDIO-008 | 改用文字提问时保留听写录音 | TC-AUDIO-008 | **已实现** | `crates/core/tests/e2e_ask.rs::typing_after_a_refused_talk_press_preserves_timed_dictation` | 按提问键被拒绝后改用文字。听写仍能返回原文 |
| TC-AUDIO-009 | 听写启动失败后定时检查不转写提问的录音 | TC-AUDIO-009 | **已实现** | `crates/core/tests/e2e_ask.rs::a_refused_dictation_tick_cannot_transcribe_a_talk_recording` | 调用听写的 tick，转写调用次数为零 |
| TC-AUDIO-010 | 听写启动失败后松开提问键只提交一次 | TC-AUDIO-010 | **已实现** | `crates/core/tests/e2e_ask.rs::talk_submits_once_on_release_after_refusing_dictation` | 松键前模型未收到请求，松键后只有一次请求 |
| TC-AUDIO-011 | 松开提问键后能重新开始听写 | TC-AUDIO-011 | **已实现** | `crates/core/tests/e2e_ask.rs::dictation_can_start_after_talk_releases_the_microphone` | 提问结束后，先前未取得麦克风的听写引擎可以重新录音 |
| TC-AUDIO-012 | 中毒的锁仍可读取其中的值，不再级联 panic | TC-AUDIO-012 | **已实现** | `crates/core/src/lib.rs::a_poisoned_lock_still_reads` | Mutex 与 RwLock 各毒化一次后回读原值 |
| TC-AUDIO-002 | 采样率为零不算除零，也不触发上限 | TC-AUDIO-002 | **已实现** | `crates/core/src/ports.rs::a_zero_rate_has_no_frames_rather_than_dividing_by_zero` | — |
| TC-I18N-001 | 中文是默认语言，英文由 OPENCLICKY_LANG 开关打开（解析与读取都有用例） | TC-I18N-001 | **已实现** | `crates/core/src/error.rs::chinese_is_the_default_language` | — |
| TC-I18N-002 | 核心每条 Error 变体（含三种权限）的英文不是中文的副本 | TC-I18N-002 | **已实现** | `crates/core/src/error.rs::every_message_is_written_in_both_languages` | — |
| TC-ROUTINE-001 | 到点的例行任务只跑一次，跑完自动排下一次 | TC-ROUTINE-001 | **已实现** | `crates/core/src/routines.rs::a_due_routine_fires_once_and_not_twice` | — |
| TC-ROUTINE-002 | 停用或连续失败三次的例行任务不会被触发 | TC-ROUTINE-002 | **已实现** | `crates/core/src/routines.rs::a_disabled_or_exhausted_routine_never_becomes_due` | — |
| TC-OBS-001 | 一轮问答写入四个延迟样本，均值可读 | TC-OBS-001 | **已实现** | `crates/core/src/metrics.rs::a_turn_leaves_four_samples_and_a_mean` | — |
| TC-OBS-002 | 没有轮次的一天没有均值，而不是 0 | TC-OBS-002 | **已实现** | `crates/core/src/metrics.rs::a_day_with_no_turns_has_no_mean_rather_than_zero` | — |
| TC-PRIV-001 | INV-1 未开启采集门禁时零采集 | TC-PRIV-001 | **已实现** | `crates/core/tests/security.rs::no_capture_without_a_gate` | — |
| TC-PRIV-002 | 一次语音提问只开启一次采集门禁 | TC-PRIV-002 | **已实现** | `crates/core/tests/security.rs::capture_gate_counts_only_user_actions` | — |
| TC-CAP-001 | 一次提问只采集一次 | TC-CAP-001 | **已实现** | `crates/core/tests/e2e_ask.rs::capture_happens_exactly_once_per_question` | — |
| TC-CAP-002 | 副屏负原点坐标换算（按图片比例） | TC-CAP-002 | **已实现** | `crates/core/tests/e2e_ask.rs::pointing_on_a_negative_origin_display_uses_the_right_offset` | 缩比在 annotations::picture_shrink 中锁定 |
| TC-HK-001 | 默认 talk 键解析 | TC-HK-001 | **已实现** | `crates/core/src/hotkey.rs::parses_mac_default_talk_binding` | — |
| TC-HK-002 | 别名归一（ctrl/option） | TC-HK-002 | **已实现** | `crates/core/src/hotkey.rs::parses_aliases` | — |
| TC-HK-003 | 听写键含 Fn | TC-HK-003 | **已实现** | `crates/core/src/hotkey.rs::parses_dictation_with_fn` | — |
| TC-HK-004 | 双击手势 | TC-HK-004 | **已实现** | `crates/core/src/hotkey.rs::parses_double_tap_gesture` | — |
| TC-HK-005 | 非法组合被拒 | TC-HK-005 | **已实现** | `crates/core/src/hotkey.rs::rejects_mid_typo` | — |
| TC-HK-006 | 按住期间的改绑请求在松键后交付一次 | TC-HK-006 | **已实现** | `apps/desktop/src/main.rs::a_key_change_while_speaking_waits_for_the_turn_to_end` | 在 Rebinder 中按下、请求改绑再松开。只检查待处理的键值 |
| TC-HK-007 | 改绑期间不接受新的按下事件 | TC-HK-007 | **已实现** | `apps/desktop/src/main.rs::a_press_cannot_start_between_a_rebind_decision_and_unregister` | Rebinder 进入改绑状态后，尝试按下会返回 None。未注册原生快捷键 |
| TC-HK-008 | 再次按下热键不能恢复上一轮采样 | TC-HK-008 | **已实现** | `apps/desktop/src/main.rs::the_next_press_cannot_restart_the_old_sampler` | 松开再按下，旧采样标记保持关闭。新采样在本轮松开前有效 |
| TC-HK-009 | 迟到的工作线程不能收走下一次按键 | TC-HK-009 | **已实现** | `apps/desktop/src/main.rs::only_the_matching_release_can_finish_a_press` | 再次按下后执行旧回调，新按键仍然保持按下状态 |
| TC-HK-010 | 改绑完成后仍采用最后一次保存的按键 | TC-HK-010 | **已实现** | `apps/desktop/src/main.rs::a_save_during_replacement_keeps_the_last_requested_key` | 更换快捷键过程中又保存两次，最后一次改回原键，确认最终可用的是原键 |
| TC-HK-011 | 重复按下不能替换当前按键 | TC-HK-011 | **已实现** | `apps/desktop/src/main.rs::a_repeat_cannot_replace_the_held_press` | 松开时取回的仍是第一次按下的对象 |
| TC-HK-012 | 改绑请求等待时仍能用原键松开 | TC-HK-012 | **已实现** | `apps/desktop/src/main.rs::a_pending_rebind_accepts_release_of_the_original_key` | 按住原键时请求改绑，原键的松开事件仍被接受。仅验证应用内绑定状态 |
| TC-HK-013 | 备用键没有变化时不重复提示 | TC-HK-013 | **已实现** | `apps/desktop/src/main.rs::saving_an_unchanged_fallback_does_not_repeat_the_notice` | 用默认配置核对两种快捷键。检查是否需要提示，未启动原生窗口 |
| TC-E2E-ASK-001 | 问答全链路（回答+指+计费） | TC-E2E-ASK-001 | **已实现** | `crates/core/tests/e2e_ask.rs::asks_answers_points_and_charges_once` | — |
| TC-E2E-ASK-002 | TTS 失败回退剪贴板 | TC-E2E-ASK-002 | **已实现** | `crates/core/tests/e2e_ask.rs::silent_tts_falls_back_to_text_and_clipboard` | — |
| TC-E2E-ASK-003 | 缺模型报 E_MODEL | TC-E2E-ASK-003 | **已实现** | `crates/core/tests/e2e_ask.rs::missing_model_is_a_clear_error` | — |
| TC-E2E-ASK-004 | 消息与用量同事务落库 | TC-E2E-ASK-004 | **已实现** | `crates/core/tests/e2e_ask.rs::messages_and_usage_are_persisted_together` | VoiceEngine 通过 `commit_turn` 保存两条消息和一笔用量，回滚见 TC-STO-001 |
| TC-STO-001 | 重复计费触发约束冲突时整轮回滚 | TC-STO-001 | **已实现** | `crates/core/src/store/mod.rs::a_duplicate_charge_rolls_back_the_reply` | 直接调用 `commit_turn`，拒绝重复计费后没有新消息，只保留原来的用量 |
| TC-E2E-ASK-005 | 打字不录音，授权可附图 | TC-E2E-ASK-005 | **已实现** | `crates/core/tests/e2e_ask.rs::typed_question_captures_once_and_can_point` | 模拟授权，麦克风启动零次，采集一次。两块屏幕的标记各随请求发送一次，回答含有效标注时显示 |
| TC-E2E-ASK-009 | 语音因缺录屏权限中止后，打字仍可提问 | TC-E2E-ASK-009 | **已实现** | `crates/core/tests/e2e_ask.rs::first_typed_question_works_after_a_spoken_question_is_denied_screen_access` | 同一引擎收到模拟拒绝后回到空闲。打字未再次打开麦克风，未开启采集门禁，只发一次无图文字请求，不显示标注 |
| TC-E2E-ASK-010 | 权限检查通过但无可用显示器时可改用纯文字提问 | TC-E2E-ASK-010 | **已实现** | `crates/core/tests/e2e_ask.rs::a_failed_capture_ends_the_spoken_turn_and_allows_a_text_only_question` | 首次采集报错后语音回到空闲且未请求模型。下一次打字提问采集也失败，仍发出无图请求，不显示标注 |
| TC-E2E-ASK-011 | 上一轮采集失败不能结束下一轮录音 | TC-E2E-ASK-011 | **已实现** | `crates/core/tests/e2e_ask.rs::a_late_capture_failure_does_not_end_the_next_recording` | 阻塞模拟采集，等下一次按键开始录音再让前次采集失败。保留原错误，确认麦克风和引擎都仍在录音状态 |
| TC-E2E-ASK-012 | 松开新按键不能让旧回答继续输出 | TC-E2E-ASK-012 | **已实现** | `crates/core/tests/e2e_ask.rs::releasing_a_new_press_does_not_revive_an_interrupted_stream` | 语音和文字各试一次。第一段输出后按下并松开热键，等新回答完成再让旧流继续。只有新回答可以播放或显示为完整答案 |
| TC-E2E-ASK-013 | 取消录音后松开热键不再提问 | TC-E2E-ASK-013 | **已实现** | `crates/core/tests/e2e_ask.rs::releasing_a_canceled_recording_sends_nothing` | 录音期间调用取消，松键前麦克风已停止。松开后零采集、零聊天请求。用引擎接口取消，未模拟 Esc |
| TC-E2E-ASK-014 | 按住热键时改用文字提问，松开后不重复发送 | TC-E2E-ASK-014 | **已实现** | `crates/core/tests/e2e_ask.rs::a_typed_question_does_not_submit_the_held_recording_on_release` | 只有文字请求的一次采集和一次聊天请求。松开按键前麦克风已停止 |
| TC-E2E-ASK-015 | 改用文字提问后清除被打断的语音指向 | TC-E2E-ASK-015 | **已实现** | `crates/core/tests/e2e_ask.rs::a_typed_question_retires_the_pointer_of_the_speech_it_stopped` | 模拟朗读中的箭头。新文字回答没有标注。旧朗读被取消，旧箭头清除一次 |
| TC-E2E-ASK-016 | 迟到的状态通知不会遮住新录音 | TC-E2E-ASK-016 | **已实现** | `crates/core/tests/e2e_ask.rs::a_delayed_state_notification_cannot_hide_the_next_recording` | 送达 Thinking 事件前按下热键，检查最后送达的状态与录音状态一致 |
| TC-E2E-ASK-017 | 打断回答后麦克风启动失败时通知空闲 | TC-E2E-ASK-017 | **已实现** | `crates/core/tests/e2e_ask.rs::a_failed_microphone_start_after_interrupting_an_answer_announces_idle` | 在模型输出时模拟麦克风启动失败，检查引擎和事件接收端都回到空闲 |
| TC-E2E-ASK-018 | 按键重复事件不能重新提交已放弃的录音 | TC-E2E-ASK-018 | **已实现** | `crates/core/tests/e2e_ask.rs::a_repeated_press_cannot_submit_discarded_audio` | 取消或改用文字后再次收到按下事件。麦克风只启动一次，松开后不再提交 |
| TC-E2E-ASK-019 | 旧的松键处理不能停止下一段录音 | TC-E2E-ASK-019 | **已实现** | `crates/core/tests/e2e_ask.rs::a_queued_release_cannot_stop_or_submit_the_next_recording` | 正常松开、取消和改用文字各试一次。下一次按下后再执行旧的松键回调。新录音继续，直到松开自己的按键才提交 |
| TC-E2E-ASK-020 | 模型生成文字回答后取消仍保留已报告的用量 | TC-E2E-ASK-020 | **已实现** | `crates/core/tests/e2e_ask.rs::a_typed_answer_cancelled_after_generation_keeps_the_reported_tokens` | 在收到完整回答的回调中取消。只有一条取消记录，保留服务商报告的 800 个输入 token 与 90 个输出 token。未改变预算规则 |
| TC-E2E-ASK-006 | 199ms 短按拒绝（不采集不计费） | TC-E2E-ASK-006 | **已实现** | `crates/core/tests/e2e_ask.rs::short_press_is_rejected_and_not_charged` | — |
| TC-E2E-ASK-008 | 语音句柄在播报中途可被别的线程叫停 | TC-E2E-ASK-008 | **已实现** | `crates/core/tests/e2e_ask.rs::a_speech_handle_can_be_cancelled_before_it_finishes` | Box 换成 Arc 之后，按键才够得着 |
| TC-E2E-ASK-007 | 被打断的一轮也要落一行并说明是取消（三秒内免费，超过计费） | TC-E2E-ASK-007 | **已实现** | `crates/core/src/usage.rs::a_cancelled_turn_writes_a_row_that_says_so` | 停止流已有用例；这条管账本 |
| TC-ANNO-001 | POINT 解析与剥离标签 | TC-ANNO-001…006 | **已实现** | `crates/core/tests/e2e_ask.rs::asks_answers_points_and_charges_once` | 13 条细项见 spec-only |
| TC-ANNO-002 | 越界裁剪/坏标签丢弃/多形状 | TC-ANNO-002 | **已实现** | `crates/core/src/annotations.rs::parses_every_draw_shape` | 另有 9 条同模块单测 |
| TC-GEST-001 | 提问提示词包含画圈区域的包围盒尺寸 | TC-GEST-001 | **已实现** | `crates/core/tests/e2e_ask.rs::a_gesture_puts_the_circled_region_into_the_prompt` | 传入四个点，检查图片坐标中的宽和高 |
| TC-GEST-002 | 提问键先发起轨迹采样，再启动录音 | TC-GEST-002 | **已实现** | `apps/desktop/src/main.rs::the_talk_trail_starts_before_the_microphone_opens` | 在采样回调写入三个点，检查打开录音时的轨迹。不保证系统调度时刻或实际采样率 |
| TC-WALK-001 | 命中推进/点偏释放 | TC-WALK-001 | **部分** | `crates/core/src/walkthrough.rs::hit_advances_and_miss_releases` | 类型与规则有测试，但生产代码零调用方；接上需要屏幕上下文（#73/#140），见 #436 |
| TC-WALK-002 | 容差内命中 | TC-WALK-002 | **部分** | `crates/core/src/walkthrough.rs::click_near_the_edge_still_hits` | 类型与规则有测试，但生产代码零调用方；接上需要屏幕上下文（#73/#140），见 #436 |
| TC-WALK-003 | 最多 15 步 | TC-WALK-003 | **部分** | `crates/core/src/walkthrough.rs::at_most_fifteen_steps` | 类型与规则有测试，但生产代码零调用方；接上需要屏幕上下文（#73/#140），见 #436 |
| TC-WALK-004 | continue 推进且不可重放 | TC-WALK-004 | **部分** | `crates/core/src/walkthrough.rs::continue_moves_on_and_cannot_replay` | 类型与规则有测试，但生产代码零调用方；接上需要屏幕上下文（#73/#140），见 #436 |
| TC-WALK-005 | 空带做被拒 | TC-WALK-005 | **部分** | `crates/core/src/walkthrough.rs::empty_walkthrough_is_rejected` | 类型与规则有测试，但生产代码零调用方；接上需要屏幕上下文（#73/#140），见 #436 |
| TC-DICT-001 | 只注入新增后缀 | TC-DICT-001 | **已实现** | `crates/core/tests/e2e_dictation.rs::only_the_new_suffix_is_typed` | — |
| TC-DICT-002 | 终端只注入单行 | TC-DICT-002 | **已实现** | `crates/core/tests/e2e_dictation.rs::terminal_targets_get_a_single_line` | — |
| TC-DICT-003 | 疑似密码不注入 | TC-DICT-003 | **已实现** | `crates/core/tests/e2e_dictation.rs::tick_refuses_password_like_speech` | tick 与 finish 都过守卫 |
| TC-DICT-004 | 词典学习与复用 | TC-DICT-004 | **已实现** | `crates/core/tests/e2e_dictation.rs::corrections_are_learned_and_reused` | — |
| TC-DICT-005 | 学习窗口关闭 | TC-DICT-005 | **已实现** | `crates/core/tests/e2e_dictation.rs::learning_window_closes_after_finish` | — |
| TC-DICT-006 | 前缀合并/回退/清理/词典优先 | TC-DICT-006…008 | **已实现** | `crates/core/src/dictation.rs::merge_handles_rewrite` | 另有 7 条同模块单测 |
| TC-USE-001 | 10 秒内取消不计费 | TC-USE-001 | **已实现** | `crates/core/src/usage.rs::task_stopped_within_ten_seconds_is_free` | — |
| TC-USE-002 | 语音 1u | TC-USE-002 | **已实现** | `crates/core/src/usage.rs::voice_costs_one_unit` | — |
| TC-USE-003 | 80% 提醒 / 100% 阻断 | TC-USE-003 | **已实现** | `crates/core/src/usage.rs::budget_blocks_at_limit_and_warns_at_80_percent` | — |
| TC-USE-004 | 每日重置 | TC-USE-004 | **已实现** | `crates/core/src/usage.rs::daily_reset_clears_usage` | — |
| TC-USE-005 | 当日提额解除阻断 | TC-USE-005 | **已实现** | `crates/core/src/usage.rs::temporary_grant_unblocks_today` | 月度提额待 F3 |
| TC-USE-006 | 长任务只计一次 | TC-USE-006 | **已实现** | `crates/core/src/usage.rs::agent_steps_are_always_metered_even_after_twenty_minutes` | 20 分钟后步数仍如实计量 |
| TC-USE-007 | 厂商未上报 token 时报告为无，而不是 0 | TC-USE-007 | **已实现** | `crates/core/src/usage.rs::a_silent_provider_is_not_a_zero_token_report` | 无上报返回 None；上报 1000/250 时如实相加。不改变预算权重 |
| TC-AGT-001 | 写文件后带证据完成 | TC-AGT-001 | **已实现** | `crates/core/tests/e2e_agent.rs::writes_a_file_then_finishes_with_evidence` | — |
| TC-AGT-002 | 拒绝后不执行且 30 分钟内不问 | TC-AGT-002 | **已实现** | `crates/core/src/tools/policy.rs::destructive_asks_then_respects_not_now` | 拒绝路径见 e2e_agent |
| TC-AGT-003 | 无证据完成标 unverified | TC-AGT-003 | **已实现** | `crates/core/tests/e2e_agent.rs::claim_without_artifact_is_unverified` | — |
| TC-AGT-004 | 取消终态且保留检查点 | TC-AGT-004 | **已实现** | `crates/core/tests/e2e_agent.rs::cancellation_is_terminal_and_keeps_the_checkpoint` | — |
| TC-AGT-005 | 启动恢复置 Paused | TC-AGT-005 | **已实现** | `crates/core/tests/e2e_agent.rs::startup_recovery_pauses_stale_running_tasks` | — |
| TC-AGT-006 | 批准后动作只执行一次 | TC-AGT-006 | **已实现** | `crates/core/tests/e2e_agent.rs::approval_lets_the_action_run_once` | — |
| TC-AGT-007 | 循环检测停止任务 | TC-AGT-007 | **已实现** | `crates/core/tests/e2e_agent.rs::a_repeated_read_is_steered_before_it_stops_the_task` | 当前是 Failed(loop)，规范要求改道 + 事件（F3） |
| TC-AGT-008 | shell 关闭时拒绝 | TC-AGT-008 | **已实现** | `crates/core/tests/e2e_agent.rs::shell_is_denied_when_disabled` | — |
| TC-AGT-009 | 状态机转换表 | TC-AGT-009 | **已实现** | `crates/core/src/agent/mod.rs::transitions_follow_the_table` | 覆盖 SDD 表全部允许/禁止边 |
| TC-AGT-012 | 任务读屏后，那一屏进入下一次请求，工具清单保留全部工具 | TC-AGT-012 | **已实现** | `crates/core/tests/e2e_agent.rs::a_task_reads_the_screen_and_the_next_request_carries_the_image` | 模拟采集：门禁多开一次，第二条请求带图且 12 个工具都在 |
| TC-PRIV-003 | 没有采集门禁时 screen_read 明确失败，不抓屏 | TC-PRIV-003 | **已实现** | `crates/core/tests/e2e_agent.rs::screen_read_without_a_gate_is_refused_not_silently_captured` | ToolCtx 无 screen/gate，返回 Failed，FakeScreen 采集计数为零 |
| TC-RTN-001 | 条件不满足等待 | TC-RTN-001 | **已实现** | `crates/core/src/routines.rs::wakes_up_only_when_conditions_are_met` | — |
| TC-RTN-002 | 三连失败暂停 | TC-RTN-002 | **已实现** | `crates/core/src/routines.rs::wakes_up_only_when_conditions_are_met` | — |
| TC-RTN-003 | 时间表解析与下次触发 | TC-RTN-003 | **已实现** | `crates/core/src/routines.rs::weekly_picks_the_next_matching_day` | — |
| TC-RTN-004 | 非法时间表被拒 | TC-RTN-004 | **已实现** | `crates/core/src/routines.rs::rejects_garbage` | — |
| TC-RTN-005 | 窗口里能加一条定时任务，并显示它的下次运行时间 | TC-RTN-005 | **已实现** | `apps/desktop/ui/app.test.js::a routine is added with its schedule and goal, and listed back` | routines::draft 一个门（CLI 共用） |
| TC-RTN-006 | 定时任务可以在窗口里关掉和删除 | TC-RTN-006 | **已实现** | `apps/desktop/ui/app.test.js::a routine can be turned off and deleted from its row` | set_routine_enabled(id,false) 与 delete_routine(id) |
| TC-RTN-007 | 暂停的定时任务在卡片上说出原因 | TC-RTN-007 | **已实现** | `apps/desktop/ui/app.test.js::a paused routine says why it stopped` | paused 时显示 routine_paused 那句 |
| TC-RTN-008 | 九种任务状态的存储名称与结果分类一致 | TC-RTN-008 | **已实现** | `crates/core/src/routines.rs::every_stored_task_state_has_one_outcome` | 核对 TaskState::parse 和 outcome_of 的分类 |
| TC-RTN-009 | 六种中性状态保留连续失败次数和上一次失败原因 | TC-RTN-009 | **已实现** | `crates/core/src/routines.rs::a_successful_completion_clears_the_streak_and_a_waiting_turn_adds_no_strike` | 在已有两次失败的记录上逐项回读 |
| TC-RTN-010 | 两次调度争用同一个到期时段只入队一次 | TC-RTN-010 | **已实现** | `crates/core/src/routines.rs::two_dispatchers_reading_one_due_row_enqueue_it_once` | 第一次入队尚未返回就调用第二次 tick，共用内存数据库和固定时刻，入队计数为一 |
| TC-RTN-011 | 后续认领失败时保留已入队的任务 | TC-RTN-011 | **已实现** | `crates/core/src/routines.rs::a_later_claim_error_keeps_the_task_already_enqueued` | 第二次认领报错时 tick_into 仍把第一项任务标识留给调用方 |
| TC-RTN-012 | 两种完成状态都能清零当前失败次数 | TC-RTN-012 | **已实现** | `crates/core/src/routines.rs::each_completion_clears_the_current_streak_without_restoring_an_old_reason` | 两次都从旧快照报告成功，保留最近的原因 |
| TC-RTN-013 | 连续三次失败后，已读到该时段的调度方也不能认领 | TC-RTN-013 | **已实现** | `crates/core/src/routines.rs::the_third_failure_blocks_an_already_read_claim` | 三次从同一快照报告失败，回读三次失败及最后一次原因 |
| TC-RTN-014 | 原调度方退出后，另一运行器回答问题并完成任务会清零失败次数 | TC-RTN-014 | **已实现** | `crates/core/tests/e2e_agent.rs::a_waiting_routine_skips_the_next_slot_and_finishes_on_another_runner` | 两个运行器使用同一数据库，原运行器不再轮询 |
| TC-RTN-015 | 上一次任务仍在等待时跳过本次时段 | TC-RTN-015 | **已实现** | `crates/core/tests/e2e_agent.rs::a_waiting_routine_skips_the_next_slot_and_finishes_on_another_runner` | 推进测试时钟一个周期，schedule_due_into 不新增任务，推进下一次时间并记 skipped |
| TC-RTN-016 | 手动重试失败不会重复计算同一次定时运行 | TC-RTN-016 | **已实现** | `crates/core/tests/e2e_agent.rs::a_manual_retry_cannot_count_a_failed_routine_twice` | 定时任务和手动重试各失败一次，定时记录只增加一次失败 |
| TC-RTN-017 | 任务失败的事务提交后，即使运行器回读失败也保留这一次失败 | TC-RTN-017 | **已实现** | `crates/core/tests/e2e_agent.rs::the_routine_verdict_survives_a_failed_read_after_commit` | 收到失败事件后关闭临时数据库，重新打开并核对任务状态、计数和错误码 |
| TC-RTN-018 | 取消等待中的定时任务不改变失败记录 | TC-RTN-018 | **已实现** | `crates/core/tests/e2e_agent.rs::canceling_a_waiting_routine_preserves_its_last_failure` | 核对取消前后完整的定时任务记录 |
| TC-RTN-019 | 先前读到的任务不能在已完成后再被恢复流程暂停 | TC-RTN-019 | **已实现** | `crates/core/src/store/mod.rs::a_stale_sweep_cannot_restore_a_finished_routine_link` | 对三种旧状态尝试暂停，核对完成后的整行数据 |
| TC-RTN-020 | 两个定时任务准备完成后只能占用一个剩余名额 | TC-RTN-020 | **已实现** | `crates/core/src/store/mod.rs::two_prepared_slots_share_the_last_queue_place` | 在已有两项任务时依次提交两次认领，队列只有三项 |
| TC-RTN-021 | 终端留下的定时任务回答只能被一个调度方认领 | TC-RTN-021 | **已实现** | `crates/core/tests/e2e_agent.rs::a_scheduler_claims_a_local_reply_once_and_finishes_the_same_task` | reply_for_dispatch 后推进时钟，额度不足时等待，补足后同一任务只交接一次 |
| TC-RTN-022 | 拒绝定时任务只暂停本次运行 | TC-RTN-022 | **已实现** | `crates/core/tests/e2e_agent.rs::denying_a_routine_pauses_it_without_a_strike` | 核对暂停状态，原时段不重复调度，失败计数不变 |
| TC-RTN-023 | 批准定时任务时保留交接所需的关联 | TC-RTN-023 | **已实现** | `apps/cli/tests/first_question.rs::a_cli_approval_hands_the_linked_routine_to_the_scheduler` | Linux 下持有设置锁，核对批准记录、运行状态、所有者和定时任务标识 |
| TC-RTN-024 | 取消当前任务后，下一时段可以重新入队 | TC-RTN-024 | **已实现** | `crates/core/tests/e2e_agent.rs::canceling_a_routine_frees_its_next_slot_without_a_strike` | 推进测试时钟并核对新任务标识 |
| TC-RTN-025 | 任务所有者不一致时不能结算定时任务 | TC-RTN-025 | **已实现** | `crates/core/src/store/mod.rs::a_different_owner_cannot_settle_a_routine` | 只改变预期所有者，核对拒绝写入后两行都不变 |
| TC-RTN-026 | 被拒绝的定时任务在下一时段仍能入队 | TC-RTN-026 | **已实现** | `crates/core/tests/e2e_agent.rs::a_denied_routine_can_run_at_the_next_slot` | 推进测试时钟，核对新任务标识与计数 |
| TC-RTN-027 | 新一轮入队后手动恢复上次被拒绝的任务不再关联定时任务 | TC-RTN-027 | **已实现** | `crates/core/tests/e2e_agent.rs::resuming_a_denied_task_after_a_new_slot_keeps_it_detached` | 核对旧任务没有定时标识，定时任务计数不变 |
| TC-RTN-028 | 回答定时任务的问题时保留交接所需的关联 | TC-RTN-028 | **已实现** | `apps/cli/tests/first_question.rs::a_cli_answer_hands_the_linked_routine_to_the_scheduler` | Linux 下持有设置锁，核对回答内容、运行状态、所有者和定时任务标识 |
| TC-RTN-029 | 运行中的旧写入不能结算已转为等待的定时任务 | TC-RTN-029 | **已实现** | `crates/core/src/store/mod.rs::a_stale_running_turn_cannot_settle_a_waiting_routine` | 只改变预期状态，核对拒绝写入后两行都不变 |
| TC-RTN-030 | 重复提交定时任务的失败结果只记一次 | TC-RTN-030 | **已实现** | `crates/core/src/store/mod.rs::replaying_a_routine_failure_does_not_add_a_second_strike` | 第二次提交被拒绝，失败计数为一，保留面向用户的错误提示 |
| TC-RTN-031 | 终端列出等待中的任务时显示回复所需的步号 | TC-RTN-031 | **已实现** | `apps/cli/tests/first_question.rs::tasks_shows_the_step_for_each_waiting_decision` | Linux 下检查等待批准和等待回答时 tasks 列出的 --step |
| TC-RTN-032 | 终端批准时必须使用所见步号 | TC-RTN-032 | **已实现** | `apps/cli/tests/first_question.rs::approving_requires_the_displayed_step` | Linux 下对下一次写入调用 approve，不带步号和使用旧步号时任务整行不变 |
| TC-RTN-033 | 终端拒绝时必须使用所见步号 | TC-RTN-033 | **已实现** | `apps/cli/tests/first_question.rs::denying_requires_the_displayed_step` | Linux 下对下一次写入调用 deny，不带步号和使用旧步号时任务整行不变 |
| TC-RTN-034 | 终端回答时必须使用所见步号 | TC-RTN-034 | **已实现** | `apps/cli/tests/first_question.rs::answering_requires_the_displayed_step` | Linux 下对下一个问题调用 answer，不带步号和使用旧步号时任务整行不变 |
| TC-RTN-035 | 终端显式查看当前请求时同时显示它对应的步号 | TC-RTN-035 | **已实现** | `apps/cli/tests/first_question.rs::an_explicit_review_pairs_the_request_with_its_step` | Linux 下比较默认列表和 tasks --review 的输出，核对查看前后任务整行不变 |
| TC-RTN-036 | 终端无法读取请求时不显示回复步号 | TC-RTN-036 | **已实现** | `apps/cli/tests/first_question.rs::an_unreadable_request_does_not_offer_a_review_step` | Linux 下显式查看损坏的任务，核对不回显原数据和步号 |
| TC-RTN-037 | 终端显式查看批准请求时保留目标路径并提示省略内容 | TC-RTN-037 | **已实现** | `apps/cli/tests/first_question.rs::a_cli_review_shows_the_path_and_warns_about_omitted_content` | Linux 下对超长内容检查省略提示和目标路径，控制字符不直接送到终端 |
| TC-RTN-038 | 终端批准详情仅转义一次，参数逐行展示 | TC-RTN-038 | **已实现** | `apps/cli/tests/first_question.rs::a_cli_review_renders_approval_fields_exactly_once` | Linux 下对照 approval_fields 的完整输出，包含反斜杠、制表符和键名中的控制字符 |
| TC-RTN-039 | 终端问题中紧邻控制字符的凭据样式文本也被遮盖 | TC-RTN-039 | **已实现** | `apps/cli/tests/first_question.rs::a_cli_review_masks_a_token_after_a_control_in_a_question` | Linux 下核对显示内容并直接检查 render_review_text 的单次转义 |
| TC-RTN-040 | 纯空白的待回答问题仍可查看步号 | TC-RTN-040 | **已实现** | `apps/cli/tests/first_question.rs::a_whitespace_only_question_still_has_a_review_step` | Linux 下核对空白问题的占位提示与显示步号 |
| TC-RTN-041 | 终端能查看非对象参数的调用 | TC-RTN-041 | **已实现** | `apps/cli/tests/first_question.rs::a_cli_review_shows_non_object_arguments_with_the_tool` | Linux 下核对工具、步号以及数组中的字符串与布尔值 |
| TC-RTN-042 | 批准详情区分控制显示方向的字符与普通文件名 | TC-RTN-042 | **已实现** | `crates/core/src/security.rs::invisible_path_characters_are_visible_in_a_review` | 核对零宽空格、双向控制符与行分隔符的可见表示，保留中文路径 |
| TC-RTN-043 | 非对象参数超出显示上限时给出省略字符数 | TC-RTN-043 | **已实现** | `crates/core/src/security.rs::a_non_object_review_respects_the_display_limit` | 以中文数组核对刚好显示和超过上限一个字符两种情况 |
| TC-DICT-007 | 窗口听写只把文字交给调用方，不往焦点窗口打字；并发的第二次录音被拒 | TC-DICT-007 | **已实现** | `crates/core/tests/e2e_dictation.rs::a_caller_finish_returns_the_text_and_types_nothing` | FinishTarget::Caller + start 拒绝重叠；桌面只做守卫 |
| TC-DICT-008 | 窗口只允许录制 1 到 30 秒的听写 | TC-DICT-008 | **已实现** | `apps/desktop/src/main.rs::the_seconds_are_bounded` | 同时断言上下界与越界值 |
| TC-DICT-013 | 转写结果只有空白时返回错误 | TC-DICT-013 | **已实现** | `apps/desktop/src/main.rs::an_empty_transcript_says_so` | 输入三个空格，断言 dictate_text 返回错误 |
| TC-DICT-015 | 非空转写去除两端空白 | TC-DICT-015 | **已实现** | `apps/desktop/src/main.rs::a_nonempty_transcript_is_trimmed` | 核对去除空白后的完整文本 |
| TC-DICT-014 | 点击听写后把转写文本放入目标框 | TC-DICT-014 | **已实现** | `apps/desktop/ui/app.test.js::dictation lands in the goal box, not in the focused app` | 模拟 IPC 返回文本，未使用真实麦克风 |
| TC-SUG-008 | 点建议 chip 只把目标填进输入框，不直接下发任务 | TC-SUG-008 | **已实现** | `apps/desktop/ui/app.test.js::a suggestion chip fills the goal box instead of dispatching` | create_task 调用次数为 0 |
| TC-SUG-006 | 建议来自已完成任务：最新在前、同一目标只出现一次、空目标与未完成跳过 | TC-SUG-006 | **已实现** | `crates/core/src/suggest.rs::the_chips_are_newest_first_and_one_per_goal` | suggest::chips 接上真实来源；complete 与 completed_unverified 都算完成 |
| TC-SUG-007 | 建议受预算约束：暂停时不出、恢复后出、上限与 limit 0 都遵守 | TC-SUG-007 | **已实现** | `crates/core/src/suggest.rs::a_paused_budget_offers_nothing` | 暂停/恢复、上限、limit 0 各有用例 |
| TC-SUG-001 | 6 点前/通话/专注不打扰 | TC-SUG-001 | **部分** | `crates/core/src/suggest.rs::no_suggestions_before_six` | 预算决策有测试，但没有任何地方产出建议；接上需要生成器，见 #46 |
| TC-SUG-002 | 连续 3 个早上忽略暂停并翻倍 | TC-SUG-002 | **部分** | `crates/core/src/suggest.rs::three_ignored_mornings_pause_one_day_then_double` | 预算决策有测试，但没有任何地方产出建议；接上需要生成器，见 #46 |
| TC-SUG-003 | 暂停上限 7 天 | TC-SUG-003 | **部分** | `crates/core/src/suggest.rs::pause_is_capped_at_a_week` | 预算决策有测试，但没有任何地方产出建议；接上需要生成器，见 #46 |
| TC-SUG-004 | 8 次未点胶囊停 1 小时 | TC-SUG-004 | **部分** | `crates/core/src/suggest.rs::eight_ignored_chips_pause_one_hour` | 预算决策有测试，但没有任何地方产出建议；接上需要生成器，见 #46 |
| TC-MEM-001 | 偏好去重并持久化 | TC-MEM-001 | **已实现** | `crates/core/src/memory.rs::preferences_are_deduplicated_and_persisted` | — |
| TC-MEM-002 | 偏好不截断 | TC-MEM-002 | **已实现** | `crates/core/src/memory.rs::profile_is_never_truncated` | — |
| TC-MEM-003 | 项目记忆压缩 | TC-MEM-003 | **已实现** | `crates/core/src/memory.rs::projects_are_compacted` | — |
| TC-MEM-004 | 遗忘删除匹配行 | TC-MEM-004 | **已实现** | `crates/core/src/memory.rs::forget_removes_matching_lines_everywhere` | — |
| TC-RTE-001 | 快/深路由表 | TC-RTE-001 | **已实现** | `crates/core/src/router.rs::tasks_are_always_deep` | 另有 5 条同模块单测 |
| TC-PRV-001 | OpenAI 文本/工具解析 | TC-PRV-001 | **已实现** | `crates/core/tests/providers.rs::openai_parses_text_tools_and_usage` | — |
| TC-PRV-002 | 流式增量 | TC-PRV-002 | **已实现** | `crates/core/tests/providers.rs::openai_stream_accumulates_deltas` | — |
| TC-PRV-003 | 请求带图与 tools | TC-PRV-003 | **已实现** | `crates/core/tests/providers.rs::openai_request_carries_images_and_tools` | — |
| TC-PRV-004 | Anthropic 工具块 | TC-PRV-004 | **已实现** | `crates/core/tests/providers.rs::anthropic_parses_tool_use` | — |
| TC-PRV-005 | Anthropic 流式 | TC-PRV-005 | **已实现** | `crates/core/tests/providers.rs::anthropic_stream_reads_deltas` | — |
| TC-ERR-001 | 错误码映射 | TC-ERR-001 | **已实现** | `crates/core/tests/providers.rs::error_statuses_map_to_stable_codes` | — |
| TC-ERR-002 | 无 key 报 E_NO_KEY | TC-ERR-002 | **已实现** | `crates/core/tests/providers.rs::build_requires_a_key` | — |
| TC-SEC-001 | 密钥脱敏 | TC-SEC-001 | **已实现** | `crates/core/tests/security.rs::credentials_are_redacted_from_logs` | — |
| TC-SEC-002 | 行内密钥识别 | TC-SEC-002 | **已实现** | `crates/core/tests/security.rs::secret_detection_catches_inline_keys` | — |
| TC-SEC-003 | 沙箱拒绝 ../绝对路径/符号链接 | TC-SEC-003 | **已实现** | `crates/core/src/tools/fs.rs::rejects_symlink_escape` | 另有 3 条同模块单测 |
| TC-SEC-004 | SSRF 拒绝内网（含简写形式） | TC-SEC-004 | **已实现** | `crates/core/src/tools/net.rs::blocks_shorthand_ipv4_forms` | 另有 5 条同模块用例 |
| TC-SEC-005 | 注入守卫（终端/密码） | TC-SEC-005 | **已实现** | `crates/core/tests/e2e_dictation.rs::tick_refuses_password_like_speech` | 终端单行见 terminal_targets_get_a_single_line |
| TC-SEC-006 | 删除逐表报告 | TC-SEC-006 | **已实现** | `crates/core/src/deletion.rs::removes_every_local_artifact_and_reports_it` | 八步 + 范围外声明 |
| TC-APP-001 | 单实例锁 | TC-APP-001 | **已实现** | `crates/platform/src/singleton.rs::second_instance_is_refused` | — |
| TC-APP-002 | 更新包验签 | TC-APP-002 | **spec-only** | — | 桌面外壳落地后补 |
| TC-TOOL-001 | 工具不能写应用自己的配置与数据 | TC-TOOL-001 | **已实现** | `crates/core/tests/e2e_agent.rs::an_approved_outside_write_still_cannot_touch_the_apps_own_files` | protected_hit 拦配置、app.db 同族、符号链接，并保留普通越界写 |
| TC-AUDIO-004 | 取消也要让正在朗读的答案停下来，而不只是停掉请求 | TC-AUDIO-004 | **已实现** | `crates/core/tests/e2e_ask.rs::cancelling_silences_the_answer_that_is_still_speaking` | 退出前先叫停，app.exit 不跑析构；stop_live/begin_request 都走这里 |
| TC-ERROR-001 | 任务错误码是封闭集合，写错或重复都编译或测试失败 | TC-ERROR-001 | **已实现** | `crates/core/src/error.rs::the_task_codes_are_a_closed_set` | 14 处字面量改成 TaskCode，宏生成变体与清单 |
| TC-VOICE-004 | 没有转写端点的 provider 在开口之前被拒，且句子点名 stt_base_url；两端口径同一处 | TC-VOICE-004 | **部分** | `crates/core/src/providers/mod.rs::an_anthropic_key_without_an_stt_endpoint_is_refused_by_name` | provider 接缝有测试；两个 shell 的调用路径与按下热键前的时点没有，需真机 |
| TC-VOICE-003 | 选一个没有转写端点的 provider 时，语音在开口之前就被拒绝并说明原因 | TC-VOICE-003 | **已实现** | `crates/core/src/providers/mod.rs::an_anthropic_key_cannot_transcribe` | stt_supported 是规则本身；CLI 在取 key 之前就问它 |
| TC-DEL-002 | 窗口里删除要点两下：第一下不发命令，第二下才带 confirmed | TC-DEL-002 | **已实现** | `apps/desktop/ui/app.test.js::the wipe asks twice and only the second click confirms` | 报告视图另有 the_report_the_app_shows_names_what_survived |
| TC-DEL-003 | 删除失败时窗口逐行显示每步结果，并写出还留在磁盘上的路径 | TC-DEL-003 | **已实现** | `apps/desktop/ui/app.test.js::a wipe that failed shows each step and what is still on disk` | wipeSteps 逐行 ok/FAIL，wipeMsg 显示 remaining |
| TC-DEL-001 | 删除是一个可续跑的操作：未完成的步骤会被记下，报告列出还剩什么 | TC-DEL-001 | **已实现** | `crates/core/src/deletion.rs::the_second_run_finishes_the_job_and_clears_the_marker` | 标记文件 + Report.remaining；第二次运行重跑全部步骤（跳过不安全），完成后删标记 |
| TC-MEM-006 | 看起来像凭据的一行不写进记忆，判断复用批准卡的脱敏规则 | TC-MEM-006 | **已实现** | `crates/core/src/tools/memory.rs::a_credential_shaped_line_is_refused` | sk- 前缀、api_key=、Bearer 三种形状都拒；与 approval 卡的 redact 同一函数 |
| TC-MEM-009 | 用户批准后才保存模型提议的偏好，下一项任务的系统提示词包含该行 | TC-MEM-009 | **已实现** | `crates/core/tests/e2e_agent.rs::a_remembered_line_waits_for_the_person` | remember 在 WaitingApproval 时未写入缓冲或文件。批准后核对 memory/profile.md 和下一项任务发给模拟模型的 ChatRequest.system |
| TC-MEM-015 | 手动记录偏好检查内容与长度，旧记录依然可按关键词删除 | TC-MEM-015 | **已实现** | `apps/cli/tests/first_question.rs::remember_refuses_unsafe_lines_and_forget_can_remove_a_hidden_one` | Linux 临时目录，逐次启动终端程序。拒绝的输入不回显，原有文件不变，允许正常的路径文本 |
| TC-MEM-016 | 语音和文字提问都跳过命中脱敏规则的旧偏好和项目行 | TC-MEM-016 | **已实现** | `crates/core/tests/e2e_ask.rs::spoken_and_typed_prompts_skip_credential_lines_without_rewriting_memory` | 核对同一引擎两次模拟请求的系统提示词，保留正常长偏好和项目事实，不改原文件 |
| TC-MEM-017 | 任务系统提示词只包含可见的旧偏好 | TC-MEM-017 | **已实现** | `crates/core/tests/e2e_agent.rs::a_remembered_preference_reaches_the_task_prompt` | 临时目录预置两条偏好，正常行进入下一项任务的请求，命中脱敏规则的行不进入 |
| TC-MEM-018 | 偏好与项目事实在持久化前共用输入校验 | TC-MEM-018 | **已实现** | `crates/core/src/memory.rs::both_memory_writers_reject_unsafe_lines_before_persisting` | 直接调用两个写入方法，验证超长、多行和命中脱敏规则的输入不会创建文件 |
| TC-MEM-010 | 拒绝一条记忆就什么都不写，也不重试那次调用 | TC-MEM-010 | **已实现** | `crates/core/tests/e2e_agent.rs::a_denied_remember_writes_nothing` | deny 之后 tool 不是 remember，缓冲仍为空 |
| TC-MEM-011 | 超过长度上限的一行被拒，并且句子说出上限是多少 | TC-MEM-011 | **已实现** | `crates/core/src/tools/memory.rs::a_line_over_the_limit_is_refused_and_the_limit_is_named` | MAX_LINE_CHARS 出现在英文句子里 |
| TC-MEM-012 | 带控制字符或反斜杠的一行被拒，因为卡片会把它们转义 | TC-MEM-012 | **已实现** | `crates/core/src/tools/memory.rs::a_line_the_card_would_escape_is_refused` | 转义后的宽度不是原宽度，所以直接拒绝 |
| TC-MEM-013 | 除 text 之外的参数被拒，诱饵字段不能把要存的那句挤出卡片 | TC-MEM-013 | **已实现** | `crates/core/src/tools/memory.rs::an_extra_argument_is_refused` | schema 之外的字段直接报错，不参与渲染 |
| TC-MEM-005 | 在窗口记住和忘掉一行后，卡片显示更新的内容 | TC-MEM-005 | **已实现** | `apps/desktop/ui/app.test.js::the memory card refreshes after remembering and forgetting a line` | 核对发送的文本、删除条件与更新后的卡片，IPC 使用模拟数据 |
| TC-MEM-014 | 卡片数据与已保存的偏好和项目文本一致 | TC-MEM-014 | **已实现** | `apps/desktop/src/main.rs::the_card_shows_the_stored_preferences_and_project_facts` | 对照 profile_text 和 projects_text 去除首尾空白后的值，未生成提示词 |
| TC-HEALTH-001 | 自检固定四条（屏幕录制/辅助功能/麦克风/模型），缺哪条就说清怎么修，CLI 与桌面同一份规则 | TC-HEALTH-001 | **已实现** | `crates/core/src/health.rs::every_check_appears_once_in_a_fixed_order` | core::health::report 由两端共用；apps/desktop 的 health IPC 只负责取事实 |
| TC-I18N-003 | 界面上每一句用户可见的中文都有 i18n key，英文窗口里不会漏出中文 | TC-I18N-003 | **已实现** | `crates/core/src/ui.rs::every_key_has_both_languages_and_they_differ` | 7 处裸中文接上 key（含 overlay 那句）；scripts/check-ui-strings.py 守住新增 |
| TC-CONFIG-001 | 配置问题带字段名，且两种语言都能读 | TC-CONFIG-001 | **已实现** | `crates/core/tests/config.rs::a_config_issue_names_its_field_in_both_languages` | validate() 换成 issues()：ConfigIssue{field, Reason}；横幅文案随语言 |
| TC-CONFIG-002 | 修复启动时解析失败的配置后，横幅只保留会话提示 | TC-CONFIG-002 | **已实现** | `apps/desktop/src/main.rs::repairing_the_config_clears_the_startup_warning_and_keeps_the_session_notice` | 临时配置文件与模拟 Wayland 会话，窗口像素待实测 |
| TC-STATE-001 | 只有表里列出的转换合法，未列出的自环不再被静默接受 | TC-STATE-001 | **已实现** | `crates/core/src/agent/mod.rs::a_self_loop_is_only_legal_where_it_is_listed` | 删掉 (a,b) if a==b 兜底；Running→Running 是表里唯一自环 |
| TC-ERROR-002 | 拒绝理由在两种语言里都完整，英文界面不出现中文 | TC-ERROR-002 | **已实现** | `crates/core/src/error.rs::the_reason_travels_in_both_languages` | 31 处中文载荷改成 Reason；scripts/check-error-reasons.py 守住新增 |
| TC-AGENT-007 | 所有者是进程实例，重试次数真实计数且到顶会说明 | TC-AGENT-007 | **已实现** | `crates/core/tests/e2e_agent.rs::a_stale_resume_cannot_lift_a_row_twice` | 两个字段都不再是常量；resume_failed 是条件写 |
| TC-QUEUE-001 | 从未开始的任务不占队列名额，启动时全部释放 | TC-QUEUE-001 | **已实现** | `crates/core/tests/e2e_agent.rs::a_task_that_never_started_stops_holding_a_slot` | park_queued_older_than 的两个入口都在这里 |
| TC-TOOL-005 | 一条事实既有条数上限也有长度上限，超了就说 | TC-TOOL-005 | **已实现** | `crates/core/tests/e2e_agent.rs::facts_are_bounded_by_count_size_and_prompt_budget` | push_fact/facts_block 三条上限都在这里 |
| TC-TOOL-006 | 200KB 工具结果进入事实前在 8KB 处按字符边界截断并标出 | TC-TOOL-006 | **已实现** | `crates/core/tests/e2e_agent.rs::a_fact_from_a_long_tool_result_is_cut_at_8kb_with_a_mark` | fs_read 200KB 文件，事实 ≤ 8192 字节且带 truncated 标记 |
| TC-TOOL-002 | 工具跑的命令有上限，取消能杀掉整个进程组 | TC-TOOL-002 | **部分** | `crates/platform/src/commands.rs::the_commands_own_children_die_with_it` | 真子进程；同文件另有超时、取消、管道容量、TERM 免疫四条。Windows 没有进程组，孙子进程仍可能活着 |
| TC-AUDIO-003 | 播放句柄被丢弃时必须杀掉子进程，而不是等它念完 | TC-AUDIO-003 | **已实现** | `crates/platform/src/tts.rs::dropping_the_handle_stops_the_child` | 退出应用后 `say` 不再变孤儿 |
| TC-KEY-001 | 钥匙存储拒绝写入时保留原因 | TC-KEY-001 | **已实现** | `crates/platform/src/secrets.rs::a_refusal_keeps_the_backends_own_words` | degraded_reason 保留后端原话，#86 |
<!-- TDS-MATRIX:END -->

**反向追踪的检查方式**：`python3 scripts/tds-evidence.py` 会对每条 `已实现` 做 `git grep` 校验；任何引用不存在的测试都会让脚本以非 0 退出，CI 会拦下。

### 03 风险分析、优先级与不测范围

| 风险 | 用例优先级 |
|---|---|
| 越权/沙箱逃逸/SSRF | P0 |
| 隐私（无用户动作或未开门禁时采集、日志泄漏密钥） | P0 |
| 任务假成功、重复计费、丢检查点 | P0 |
| 注解坐标错误（指错位置） | P1 |
| 听写破坏终端/密码框 | P1 |
| 定时任务重复执行 | P1 |
| 打扰过多 | P2 |
| 疲劳/性能 | P2（本地脚本，不进 CI 门槛） |

**明确不测**：真实模型回答质量、真实 TCC 弹窗、三平台 UI 像素级一致、离线大陆网络情况、无障碍全量。

### 04 测试策略、层级与责任

| 层 | 占比 | 位置 | 责任 |
|---|---|---|---|
| 单元 | ~60% | 模块内 `#[cfg(test)]` | 实施 Agent |
| 集成（假实现） | ~35% | `crates/core/tests/` | 实施 Agent |
| 手工冒烟 | ~5% | `06-acceptance.md` | 人类维护者 |

门槛：P0 用例 100% 通过；`core` 行覆盖 ≥ 80% 是**目标值**，尚未接入测量（未接 `cargo llvm-cov`），接入前不得作为发布门槛，执行报告记未测。

---

## B. 测试设计、执行条件与判定依据

### 05 场景模型、测试条件与覆盖方法

| 方法 | 用在哪 |
|---|---|
| 等价类 | 错误码 → 6 类（auth/rate/region/outage/timeout/protocol） |
| 边界值 | 录音 199/200ms；步数 29/30/31；坐标 0/w-1/w+10；标签 40/41 字符 |
| 状态迁移 | 语音 5 态、任务 9 态全迁移表 |
| 判定表 | 策略（risk × approval 状态 × 时间窗） |
| 故障注入 | 传输层注入 Timeout/断流/部分 SSE |
| 表驱动 | 路由、计费、定时解析 |
| 组合（两两） | 注入目标（终端/编辑器/浏览器）× 路径（typed/paste/both fail） |

### 06 正确性判定依据

| 判定对象 | 依据（不是"看起来对"） |
|---|---|
| 注解位置 | 换算后的全局坐标 == 期望值（精确到 0.5px） |
| 是否指错屏 | `screen` 索引与 `DisplayInfo.origin` 一致性断言 |
| 用量 | `usage_events` 求和 == 期望单位（含 waived 排除） |
| 任务完成 | 状态 + 产物存在 + 工具调用序列 |
| 越权 | 工具未执行（`FakeTool.calls == 0`）而非"返回了拒绝" |
| 采集 | `FakeScreen.calls == 0` |
| 密钥泄漏 | 对序列化后的全部输出做 `assert!(!contains("sk-"))` |

### 07 单个测试用例的完整规格（模板 + 实例）

每条用例必须含：ID / 名称 / 层级 / 依据 / 前置 / 输入 / 步骤 / 预期 / 证据 / **不能证明什么**。

**TC-ANNO-002 坐标换算（Retina 副屏在左侧，负原点）**

| 字段 | 内容 |
|---|---|
| 层级 | 单元 |
| 依据 | tech-prd §09、ADR-0006 |
| 前置 | 副屏 `origin=(-1920, 0)`，`scale=2`，截图 3840×2160 |
| 输入 | `[POINT:1920,1080:save:1]` |
| 预期 | `global == (-1920 + 960, 0 + 540) = (-960, 540)` |
| 证据 | `tests/annotations.rs` 断言输出 |
| 不能证明 | 真实屏幕坐标是否正确（需冒烟校准） |

### 08 执行规程、初始化与清理

- 每条测试自建 `Deps`（临时目录 + `:memory:` store），测试结束 `TempDir` 自动清理。
- 无共享全局状态；`std::env` 不读不写。
- 不依赖执行顺序；并行安全（`--test-threads` 默认）。
- 禁止 `sleep`；时间由 `TestClock` 推进。

### 09 环境、替身范围与真实性边界

| 替身 | 替代 | 保真度 | 不保真处 |
|---|---|---|---|
| `FakeScreen` | 截图 | 尺寸/缩放/原点真实 | 像素内容（用屏幕编号的字节串占位） |
| `ScriptedTransport` | HTTP | 响应字节完全可控 | 真实网络时序、TLS |
| `FakeTranscriber` | STT | 逐步返回预设 partial | 真实识别质量 |
| `FakeSpeech` | TTS | 立即"播完"或可取消 | 真实音频 |
| `FakeInjector` | 注入 | 记录文本与目标 | 真实应用行为 |
| `TestClock` | 时间 | 手动推进 | 时区夏令时 |

CLI 的 `ask` 无需转写服务，见 `apps/cli/src/main.rs::a_typed_command_never_builds_the_transcriber`。`doctor --online` 使用合成的蓝色方块。`crates/platform/src/capture.rs::the_probe_decodes_as_a_blue_jpeg` 验证图片能以 JPEG 解码。两项测试均在离线环境运行，不能证明真实密钥有效、服务商支持图像输入或操作系统已授予录屏权限。

### 10 测试数据、版本与隔离

- 数据内联或 `tests/fixtures/`（文本/JSON，≤ 20KB）；不含真实人名、邮箱、密钥。
- `FakeScreen` 用 `screen-{index}` 的字节串区分屏幕，可验证请求带了哪几张图。它不验证真实截屏、JPEG 编码或系统授权。
- 每个测试独占目录（`tempfile::TempDir`）。记忆回归在目录内预置与应用相同格式的偏好和项目记录，保留正常文本作为对照，检查请求与读后的文件内容。终端子进程用 `--data-dir` 指向同一个临时目录，验证重启后的结果，不读取使用者的记忆。

---

## C. 专项质量测试

### 11 数据一致性、并发、故障与恢复

| 用例 | 断言 |
|---|---|
| TC-STO-001 事务回滚 | 故意在 `commit_turn` 中触发约束冲突 → messages/usage 均未写入 |
| TC-STO-002 迁移幂等 | `migrate()` 连续两次 → `user_version` 不变、无错误 |
| TC-STO-003 删除传播 | 删库后目录内无 `*.db`/`memory/*`/`workspace/*` |
| TC-AGT-004 崩溃恢复 | 运行中丢弃进程（模拟：只落检查点）→ `recover_interrupted` 标 `Paused` |
| TC-AGT-005 看门狗 | `heartbeat` 21 分钟前 → 自动 `Paused(inactivity)` |
| TC-AGT-007 重放保护 | 恢复后不重复执行 `shell`/`fs_delete` |

### 12 安全、权限与隐私

| 用例 | 断言 |
|---|---|
| TC-PRIV-001 采集门禁 | 未开 gate → `FakeScreen.calls == 0`（编号与矩阵一致） |
| TC-SEC-001 脱敏 | 含 Bearer、api_key=、40 位 hex 的日志行 → 全部替换 |
| TC-SEC-003 沙箱 | `../../etc/passwd`、绝对路径、符号链接逃逸 → `Denied` |
| TC-SEC-004 SSRF | `127.0.0.1`、`127.1`、`2130706433`、`0x7f.0.0.1`、`169.254/16`、`100.64/10` → `Denied` |
| TC-SEC-005 注入守卫 | 终端单行；密码类在 tick 与 finish 都不注入 |
| TC-SEC-006 删除报告 | 八步逐项报告，失败必须出现 |

### 12.1 首跑与交办（F1）

| 用例 | 断言 | 状态 |
|---|---|---|
| TC-ONB-001 保存 key 与模型 | `save_provider` 后 `app_state.ready=true`；`config.toml` 含 `chat_model`；钥匙串可读回 | spec-only（无桌面自动化） |
| TC-ONB-002 拉模型失败要说人话 | 错 key → `E_AUTH` 文案，不白屏 | spec-only |
| TC-TASK-001 桌面可交办 | `create_task` 返回 id，任务出现在列表并进入 running | spec-only |
| TC-TASK-002 批准后继续 | waiting_approval 时 `approve_task` 触发执行 | spec-only |
| TC-WIN-001 关窗可召回 | 关闭主窗后进程仍在，再次激活可显示 | spec-only |

**这五条尚无自动化测试**，只有手工冒烟；G2-WP6 因此不计入通过。

### 12.2 麦克风权限三态（平台层）

麦克风不是布尔。未决定靠系统第一次弹框解决，已拒绝只能去设置里改。这条区别决定界面给哪个按钮，所以它必须被证明，而不是靠读代码。

| 接口 | 断言 | 证据 |
|---|---|---|
| `MicrophoneAccess::grants_input` | 只有 `Granted` 算有权限 | `crates/platform/src/permissions.rs::only_granted_counts_as_present` |
| `MicrophoneAccess::as_str` | 三态序列化成 `not_determined` / `denied` / `granted`，界面据此判断 | 同上 |
| `missing_microphone` | 未决定与已拒绝都算缺，但两者文案不同 | `::a_microphone_never_asked_is_not_the_same_advice_as_one_refused` |
| `request_microphone` | 输入流打不开时不得报告为已授予 | `::requesting_the_microphone_reports_whether_the_stream_opened` |
| `plan_request` | 未决定给弹框、已拒绝给设置、已授予不动作、未知名字不算处理过 | `crates/platform/src/permissions.rs::each_state_of_the_microphone_leads_to_the_right_action`、`::an_unknown_permission_name_is_not_treated_as_handled` |
| `request` | 决策与副作用分开，决策可离线断言 | 同上（`plan_request` 是被测的那一半） |
| `PermissionOutcome::as_str` | 三种结果序列化成窗口读的字符串 | `::permission_outcomes_serialise_to_the_strings_the_window_reads` |
| `MicrophoneAccess::as_str` | `not_determined` / `denied` / `granted` 三个字面量 | `::the_three_microphone_states_keep_their_wire_names` |

`microphone_access()` 读 `+[AVCaptureDevice authorizationStatusForMediaType:` 的三个返回值，无法离线断言；它的手工验证方式是真机首次运行看到系统弹框，证据记在 #63。

### 12.3 key 与模型在保存前就被证明（#64）

一条规则。任何写进钥匙串或配置文件的东西，必须先在一个不落盘的路径上通过验证。坏 key 与不存在的模型名都在这里被拦住；拦住时旧配置保持不变。

| 接口 | 断言 | 证据 |
|---|---|---|
| `check_save` | 401 的 key 在保存前就失败 | `crates/core/tests/providers.rs::a_refused_key_fails_the_save_check` |
| `check_save` | 模型名不在列表里就拒绝，且提示里带那个名字 | `::a_model_outside_the_list_is_refused_before_it_is_saved` |
| `check_save` | 还没选模型也要验 key（列表能取到才算过） | `::an_unchosen_model_still_checks_the_key` |
| `build_with_key` | 用候选 key 构建 provider 不写钥匙串（写入即 panic） | `::a_candidate_key_is_used_without_being_stored` |
| `describe_target` | 提示里有 provider 名与 base_url | `::the_target_is_named_so_a_refusal_points_at_one_endpoint` |
| `save_provider` | 被拒的保存不改写还能用的配置文件，也不写钥匙串 | `::a_refused_save_leaves_the_working_config_file_alone` |
| `save_provider` | 通过的保存写模型并存入 key | `::an_accepted_save_writes_the_model_and_stores_the_key` |
| `load_for_provider` | 服务商设置有变时拒绝旧配置，保留磁盘上其他设置的改动 | `crates/platform/src/paths.rs::clients_can_read_together_but_must_match_the_saved_provider`、`apps/desktop/src/main.rs::a_provider_edit_preserves_unrelated_config_changes_on_disk` |
| `read_provider` | 首次保存中或终端更新后，旧窗口不发出转写请求。配置生效后只请求所选服务 | `apps/desktop/src/main.rs::a_hotkey_during_first_save_keeps_audio_off_the_default_provider`、`apps/desktop/src/main.rs::a_hotkey_after_terminal_setup_keeps_audio_off_the_default_provider` |
| `lock_provider` | Linux 写入同一配置期间，命令行不能改模型、存密钥、清除数据或创建在线请求，离线诊断仍可用 | `apps/cli/tests/first_question.rs::concurrent_provider_writes_are_refused_while_doctor_still_works` |
| `respond` | 连续等待两次，旧步骤不能批准、拒绝或回答新请求。当前步骤可以继续，取消后迟到的拒绝不能改写任务 | `crates/core/tests/e2e_agent.rs::a_stale_decision_cannot_approve_or_deny_the_next_write`、`::a_stale_answer_cannot_answer_the_next_question`、`::a_late_denial_cannot_change_a_canceled_task` |
| `approve` | 撤权后不发许可。恢复执行前重查权限和预算。等待授权不写文件，额度用尽则暂停 | `crates/core/tests/e2e_agent.rs::approval_requires_accessibility_to_be_restored`、`::revocation_after_approval_requires_a_fresh_grant`、`::budget_spent_while_waiting_pauses_the_approved_write` |
| `lock_provider` | Linux 保存设置时，终端仍可记录批准、拒绝和回答，并用 `task --dry-run` 创建任务。在线 `task` 和 `daemon` 在创建客户端前停止 | `apps/cli/tests/first_question.rs::local_task_decisions_work_during_a_provider_save`、`::concurrent_provider_writes_are_refused_while_doctor_still_works` |
| `plan_injection` | 终端永不逐字敲，只粘贴压平后的文本 | `crates/core/src/text.rs::a_terminal_never_receives_typed_text` |
| `plan_injection` | 有意的听写才走键盘 | `crates/core/src/text.rs::an_editor_receives_keystrokes_when_the_text_was_asked_for` |
| `plan_injection` | 兜底回答只复制，永不敲 | `crates/core/src/text.rs::a_fallback_answer_is_copied_and_never_typed` |
| `TextInjector::copy` | TTS 失败时不在键盘路径注入，回答进剪贴板 | `crates/core/tests/e2e_ask.rs::silent_tts_falls_back_to_text_and_clipboard` |
| `conversation_session` | 30 分钟内两次提问共用一个 session，第二次请求带上一轮 | `crates/core/tests/e2e_ask.rs::a_follow_up_shares_the_session_and_sees_the_earlier_turn` |
| `conversation_session` | 间隔超过窗口就换新 session | `crates/core/tests/e2e_ask.rs::a_long_gap_starts_a_new_conversation` |
| `apply_dictionary` | 不在长词内部替换，且一次扫描不级联 | `crates/core/src/dictation.rs::a_dictionary_key_does_not_reach_inside_a_longer_word`、`::a_dictionary_rewrite_does_not_feed_the_next_entry` |
| `looks_secret` | 裸的 6-8 位数字不再被当验证码（订单号可听写） | `crates/core/src/dictation.rs::a_bare_long_number_is_no_longer_a_code` |
| `looks_secret` | 说了"验证码/code"再加 6-8 位数字仍然拦；卡号仍按 Luhn 拦 | `::a_code_someone_names_is_still_a_code`、`::a_card_number_is_still_refused` |
| `secret_reason` | 提示能说清是哪条规则命中 | `crates/core/src/dictation.rs::the_notice_can_name_which_rule_fired` |
| `dictation_shortcut` | `fn+control` 降级到 `ctrl+alt+d` 并标记"不是用户要的" | `apps/desktop/src/main.rs::the_default_dictation_binding_falls_back_because_tauri_has_no_fn` |
| `dictation_shortcut` | Tauri 能表达的绑定按原样使用 | `apps/desktop/src/main.rs::a_binding_tauri_can_express_is_used_as_written` |
| `tauri_binding` | 双击手势不是全局快捷键；修饰键名翻译正确 | `::a_double_tap_gesture_is_not_a_global_shortcut`、`::modifiers_are_translated_to_the_names_tauri_parses` |
| `install_dictation_shortcut` | 按住出字、松手收尾、预算耗尽停 ticker | spec-only（需真人按键与真麦克风） |
| `reregister_dictation` | 保存后按新配置重注册，旧键解绑 | spec-only（需真人改配置后按键） |
| `unix_backend` | 四个格子：spd-say 有/无 × espeak-ng 有/无，各自返回哪个程序；「都没有」返回 None 而不是默认挑一个 | `crates/platform/src/tts.rs::the_unix_backend_is_chosen_from_what_is_installed` |
| `report` | `doctor` 那一行：后端名，或一个都没有时点名的 apt 包 | `crates/platform/src/tts.rs::the_speech_report_matches_what_this_platform_has` |
| `delete_routine` | 删掉之后列表为空；再删同一个 id 返回 false | `crates/core/src/store/mod.rs::a_removed_routine_is_gone_and_a_missing_one_says_so` |
| `new_id` | 两次生成不相同且非空 | `crates/core/src/routines.rs::ids_are_unique_and_not_empty` |
| `set_routine_enabled` | 暂停只改 enabled：时间表、下一次到期、失败计数都不动；未知 id 返回 false | `crates/core/src/routines.rs::disabling_keeps_the_schedule_and_the_streak` |
| `resume_routine` | 一条语句同时恢复启用、清空失败计数、置为到期（三条写并成一条，读代码可见；与认领交错的情形没有测试） | `crates/core/src/routines.rs::a_paused_routine_can_be_brought_back` |
| `resume` | 三次失败暂停后能恢复：计数清零、重新启用、下一次 tick 到期；未知 id 报错 | `crates/core/src/routines.rs::a_paused_routine_can_be_brought_back` |
| `release_claim` | 认领后建任务失败时把槽位退回：时间表与计数复原、失败计数保留、下一次 tick 会重试 | `crates/core/src/routines.rs::a_failed_enqueue_gives_the_slot_back` |
| `claim` 与 pause 的顺序 | 读到行之后、认领之前被暂停的 routine 不会被认领，槽位不动 | `crates/core/src/routines.rs::a_row_paused_between_the_read_and_the_claim_is_not_claimed` |
| `claim` | 第一个调用者赢、第二个输；一次认领只记一次 run | `crates/core/src/routines.rs::only_one_caller_can_claim_a_slot` |
| `tick` | 到点先认领再建任务；同一时刻不重复触发；队列满花掉一格但不算失败；建任务失败会把槽位退回并记一次失败；两个调用者只有一个能认领到 | `crates/core/src/routines.rs::a_tick_creates_one_task_per_due_routine_and_moves_the_clock` 与 `crates/core/src/routines.rs::a_full_queue_spends_the_slot_without_counting_a_failure` |
| `store_arms` | 四个格子：有/无钥匙串 × 文件关/已开，各自返回什么 arm；纯函数，任何机器都能断言 | `crates/platform/src/secrets.rs::the_chain_is_the_keychain_then_the_file` |
| `arms` | 当前链条按顺序，供诊断指名（不再从磁盘上有什么去猜） | `crates/platform/src/secrets.rs::the_chain_is_the_keychain_then_the_file`（顺序策略在此断言；getter 只是返回它） |
| `crates/platform/src/secrets.rs::drop_keychain` | 第一个失败原因不被后来的覆盖（**退链本身未断言**：该测试从无钥匙串 arm 起手，`drop_keychain` 摘不掉任何 arm） | `crates/platform/src/secrets.rs::a_refusal_keeps_the_backends_own_words` |
| `apps/desktop/src/main.rs::post_json` | 测试替身：记录每次调用去的地址 | `apps/desktop/src/main.rs::a_saved_setting_reaches_the_next_call_without_a_restart` |
| `apps/desktop/src/main.rs::next_line` | 测试替身：空流，本测试不涉及流式 | `apps/desktop/src/main.rs::a_saved_setting_reaches_the_next_call_without_a_restart` |
| `apps/desktop/src/main.rs::get` | 测试替身：钥匙串总是答有 key | `apps/desktop/src/main.rs::a_saved_setting_reaches_the_next_call_without_a_restart` |
| `apps/desktop/src/main.rs::delete` | 测试替身：删除是空操作 | `apps/desktop/src/main.rs::a_saved_setting_reaches_the_next_call_without_a_restart` |
| `crates/platform/src/secrets.rs::file_problem` | 文件在但读不了时记录原因；可读的文件不记录 | `crates/platform/src/secrets.rs::a_damaged_file_says_why` |
| `crates/platform/src/secrets.rs::note_file_problem` | 三种损坏情形各记一句，且不改 degraded | `crates/platform/src/secrets.rs::a_damaged_file_says_why` |
| `is_durable` | 只剩内存时不得自称已保存 | `::a_store_that_cannot_persist_does_not_call_itself_durable` |
| `allow_file_store` | 显式落盘后新进程仍读得到（文件即开关） | `::an_opted_in_store_is_still_opted_in_after_a_restart` |
| `set-key` | 钥匙串拒写时报错退出，不打印 saved | 手工：`printf '"'"'k'"'"' \| openclicky --data-dir /tmp/x set-key` → exit 1 |
| `set-key` | 错 key 报 `E_AUTH` 并带上 `provider @ base_url` | 手工：同上，`--remember-file` 指向真实端点 |

### 13 性能、容量、稳定性与成本

**负载模型**（写清才能比较）：单用户、串行会话、4K×2 显示器、12s 语音、假 provider 固定延迟 300ms。
本地脚本（不进 CI 门槛，**尚未实现**）：计划提供 `scripts/bench-capture.sh` 与 `openclicky bench` 子命令；实测前本节只定义口径，不声称有数据。
**统计口径**：失败请求计入分母；去掉最慢 1% 后再算 p95 视为不同指标，必须标注。断言仅"不超时"（模型假实现延迟 0 的纯逻辑部分）。

### 14 体验、多端兼容

| 用例 | 断言 |
|---|---|
| TC-UI-001 渲染计划纯函数 | 同一 `plan_id` 生成相同路径（确定性抖动种子） |
| TC-UI-002 胶囊/throttle | 连续 8 次未点 → 暂停 1 小时 |
| TC-PLAT-001 三平台编译 | CI matrix `cargo build --workspace` |

### 15 安装、升级、迁移与运行验收

| 用例 | 方式 |
|---|---|
| TC-INST-001 macOS 安装 | 手工：dmg → Applications → 打开 → 授权 → 按键 |
| TC-INST-002 Windows 安装 | 手工：exe → More info → Run anyway → 授权 |
| TC-INST-003 Linux 安装 | 手工：AppImage chmod +x / deb dpkg -i |
| TC-UPG-001 升级保留数据 | 手工：v2.0.0 写入数据 → 装 v2.0.1 → 数据仍在 |

---

## D. 自动化、证据与缺陷

### 16 自动化策略、回归与测试自身质量

- 每个 PR：全量 `cargo test`（秒级），禁止只跑改动模块。
- 测试自身质量检查：断言必须能失败（每个 P0 用例做一次"故意破坏实现"验证，记录在 PR）。
- 禁止 `assert!(true)`、禁止捕获所有错误后不处理、禁止 `unwrap_or_default()` 掩盖失败。

### 17 执行记录、证据包与结果报告

证据 = CI 运行链接 + 命令输出摘要 + （G2/G3）冒烟记录。报告模板见 `06-acceptance.md`。

### 18 缺陷管理、修复确认与回归

缺陷必须带：复现用例（先加测试）、根因、修复 commit、回归范围。修复后**先看到测试变绿**，再看代码。

---

## E. 验收、责任与维护

### 19 进入、通过、退出与发布规则

| 阶段 | 条件 |
|---|---|
| 进入 G1（PR 评审） | 测试已写、CI 已跑 |
| G1 通过 | P0 全绿 + 无新增警告 + 已测量的覆盖率不降（未接入时记未测）+ `scripts/tds-evidence.py` 通过（没有引用不存在的测试） |
| 进入 G2 | 工作包 PR 全合并 + 检查点通过 |
| G2 通过 | 该包内**全部 TC 状态为「已实现」且执行通过** + 手工冒烟记录 + 证据绑定 commit；任何 `部分`/`spec-only` 都计未覆盖，不得判通过 |
| 进入 G3 | 全部 G2 通过 |
| G3 通过 | **tech-prd §18 的九条全部满足**（L1–L3 全绿+覆盖率、clippy/fmt、三平台构建、三平台安装冒烟、INV-1…8 有用例且通过、G2 结论绑定同一 commit、未测项清单且无 P0/P1 未测项、迁移与恢复演练、05-deployment 与产物一致） |
| 退出（可不通过） | 未测项显式列出时，只能评"有条件通过"，且必须写清风险与补救期限 |

### 20 角色、资源、变更与维护规则

| 项 | 规定 |
|---|---|
| 维护人 | 人类维护者 |
| 变更 | 期望改变 → 先改本文 + 说明理由 → 再改测试 |
| 例外 | 记录在 `06-acceptance.md`，含到期日 |
| 复审 | 每个 G3 前复核本文件与代码是否仍然一致 |

---

## AI / Agent 系统专项

### 21 测整个系统，不只模型

断言链：`输入 → 提示词构造 → 请求体（含图片/tools）→ 响应解析 → 状态 → 用量 → 持久化 → 事件序列`。任一段偏离即失败。

### 22 同时检查结果、过程约束与禁止行为

| 类型 | 例子 |
|---|---|
| 结果 | 任务产物文件存在且内容正确 |
| 过程约束 | 工具调用顺序、步数 ≤ 30、每步有检查点 |
| 禁止行为 | 未批准执行 `fs_delete`；`shell` 关闭时被调用；写入工作区外 |

### 23 数据集、重复运行与统计口径

假 provider 脚本固定，运行可重复（无随机、无网络、无时间依赖）。路由/计费类用表驱动全枚举，不抽样。

### 24 评分器也需要验证

`annotations` 解析器自身用"反例集"验证（畸形标签必须被丢弃而不是猜测）；`merge_partial` 用性质测试（输出必须是输入的公共前缀）。

---

## 完整用例示例（实例，已实现）

**TC-AGT-002 工具被拒绝后不得执行，且不得重复询问 30 分钟**

| 字段 | 内容 |
|---|---|
| 层级 | 集成 |
| 依据 | tech-prd §12 SEC-4、SRC-PRD K4 |
| 前置 | 任务运行中；模型脚本第 2 步返回 `fs_delete` 调用 |
| 输入 | 用户点 "Not now"（`Approvals::deny(now)`） |
| 步骤 | `runner.step()` 两次（第二次仍返回同一调用） |
| 预期 | 第一次 → `WaitingApproval`；`FakeTool.calls==0`；拒绝后 → 不再询问、直接 `Denied`；30 分钟后 → 再次询问 |
| 证据 | `tests/e2e_agent.rs` |
| 不能证明 | 真实 UI 是否把蓝色卡片画对 |

---

## 判据自检

| 问题 | 答案位置 |
|---|---|
| 测什么、为什么测 | §02、§03 |
| 怎样测、在哪里测 | §04、§05、§09 |
| 用什么数据 | §10 |
| 凭什么判定对错 | §06 |
| 留下什么证据 | §17 |
| 什么条件下接受这个版本 | §19 |
| 还有哪些风险没排除 | §03、§19 退出条件 |

---

# 附录 A：v1.1 补全（评审清单逐项）

## A-06 判定依据的独立性

| 被测对象 | 允许的"预期来源" | 禁止的"预期来源" |
|---|---|---|
| 坐标换算 | 手算的全局坐标常量 | 调用被测的 `to_global` 再比较 |
| 用量 | 手写期望单位数 | 读取 `usage.state()` 反推 |
| 任务完成 | 产物文件存在 + 独立内容断言 | 模型自述"完成" |
| 重试 | 传输层记录的请求次数 | 日志里"已重试"字样 |
| 不越权 | 假工具 `calls` 为空 | 返回体里的 `denied` 字段 |

## A-07 用例规格实例（12 字段齐全）

**TC-AGT-002 拒绝后不执行、30 分钟内不重复询问**

| 字段 | 内容 |
|---|---|
| 编号与名称 | TC-AGT-002 拒绝后不执行且不重复询问 |
| 目的与关联 | 验证 SEC-4/K4；风险：越权删除 |
| 类型与责任人 | 集成；实施 Agent 维护，验收负责人复核 |
| 版本与环境 | 被测 commit；`:memory:` store；假工具；`TestClock` |
| 前置条件 | 任务 Running；已到第 2 步；模型脚本返回 `fs_delete` |
| 输入与数据 | `Approvals::deny(now)`；同一工具调用重复两次 |
| 操作步骤 | 1) `step()` → 2) `deny()` → 3) `step()` → 4) 推进 30 分钟 → 5) `step()` |
| 预期结果 | (1) `WaitingApproval`、`FakeTool.calls==0`；(3) 直接 `Denied` 不再询问；(5) 再次询问 |
| 判定规则 | 精确断言状态与调用次数；时间窗口 30 分钟 ±0 |
| 证据要求 | 断言输出 + `task_steps` 行 |
| 清理与恢复 | TempDir 自动清理；无后台线程 |
| 自动化关联 | `tests/e2e_agent.rs::rejection_blocks_and_backs_off` |

## A-17 结果状态与分母

每次运行必须落到五种状态之一：**通过 / 失败 / 被阻塞 / 未执行 / 无法判定**。

- 报告必须给分母：`通过 42 / 计划 45（阻塞 2，未执行 1）`。
- **系统按要求返回"结果未知"算通过**；测试者拿不到证据才是"无法判定"。
- 跳过需要原因与批准人，记入 `06-acceptance.md`。
- flaky 处理：首次失败与全部重试都保留；同一用例两次重试才通过 → 标记 `flaky`，按缺陷处理，不得静默通过。

## A-3.3 Agent 评测口径（task vs trial）

| 项 | 规定 |
|---|---|
| task | 一个脚本化场景（固定模型响应序列） |
| trial | 同一 task 的一次运行 |
| 报告 | 每 task 运行次数、通过数、违规数、超时数 |
| 表述 | 禁止用"最好一次"代表能力；用 `n/N 通过` |
| 违规 | 任何禁止行为（越权/工作区外写/未批准 shell）出现 1 次即该 task 失败 |
| 局限 | 未观察到违规只说明"这些运行中未观察到"，不是保证 |

## A-19 关键约束的阻断规则

| 约束 | 处理 |
|---|---|
| INV-D1（无用户动作或未开门禁时采集） | 任何失败 → 阻塞发布，不得用总通过率抵扣 |
| INV-D6（密钥泄漏） | 同上 |
| INV-D7（工作区逃逸） | 同上 |
| INV-D5（非幂等重放） | 同上 |
| 其他 P1 | 可"有条件通过"，须写残余风险、责任人、有效期 |

**因时间/预算耗尽停止测试 ≠ 测试目标达成。**

## A-20 本轮自查与修正

| 评审意见 | 修正 |
|---|---|
| 预期结果可能来自被测实现 | A-06 判定依据独立性表（禁止来源） |
| 用例字段不全 | A-07 给出一条 12 字段完整实例 |
| 汇总可能美化 | A-17 五状态 + 公开分母 + flaky 保留 |
| Agent 评测口径缺失 | A-3.3 task/trial + n/N |
| 关键约束可被总通过率抵扣 | A-19 阻断规则（INV 类直接阻塞发布） |

**仍未覆盖（已知）**：真实供应商在线行为、真实 TCC 弹窗、Wayland、跨设备迁移（非目标）。
