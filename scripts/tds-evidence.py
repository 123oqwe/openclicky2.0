#!/usr/bin/env python3
"""Generate the TDS traceability matrix from the tests that actually exist.

A row may only claim `已实现` when every cited `path::test_name` is found on the
implementation branch. Anything else is `spec-only` or `部分`. This is the fix
for the audit finding "the matrix cites seven test files that do not exist".
"""
import os, subprocess, sys, pathlib, re

# A Windows console defaults to cp1252; printing Chinese would raise before any
# check ran. The scripts are the portable part, so they force their own encoding.
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Where the tests live. The docs branch does not carry code, so we read a branch.
CANDIDATES = [os.environ.get("TDS_SOURCE_BRANCH", ""), "HEAD"]


def source_branch():
    for c in CANDIDATES:
        if not c:
            continue
        r = subprocess.run(["git", "rev-parse", "--verify", "--quiet", c],
                           cwd=ROOT, capture_output=True,
                           encoding="utf-8", errors="replace")
        if r.returncode == 0:
            return c
    return None

# code, requirement, cases, status, evidence (path::test or "-"), note
ROWS = [
 ("TC-UI-003", "切换窗口后草稿与附件仍在，向上翻阅时回答不会抢走滚动位置", "TC-UI-003", "spec-only", "-", "须在桌面窗口核对。轮询期间保留任务回答的用例不覆盖聊天草稿、附件或滚动位置"),
 ("TC-UI-101", "界面标签两种语言都有，且英文不是中文的副本", "TC-UI-101", "已实现",
  "crates/core/src/ui.rs::every_key_has_both_languages_and_they_differ", ""),
 ("TC-UI-102", "表里每一条 key 都在，长度与 KEYS 一致", "TC-UI-102", "已实现",
  "crates/core/src/ui.rs::the_table_is_the_keys_the_window_asks_for", ""),
 ("TC-AUDIO-001", "上限是一个按帧计的单一数字，回调与 clip 都用它", "TC-AUDIO-001", "已实现",
  "crates/core/src/ports.rs::the_ceiling_is_two_minutes_of_frames_not_samples", ""),
 ("TC-AUDIO-005", "占用中的录音源拒绝第二次启动", "TC-AUDIO-005", "已实现",
  "crates/platform/src/audio.rs::a_busy_microphone_keeps_its_original_clip", "用内存中的 250ms 样本模拟已在录音的设备，第二次启动报错，原始时长保留。未打开真实麦克风"),
 ("TC-AUDIO-006", "取消提问时保留听写录音", "TC-AUDIO-006", "已实现",
  "crates/core/tests/e2e_ask.rs::a_refused_talk_press_cannot_discard_a_timed_dictation", "听写占用麦克风时按提问键，再取消提问。听写仍能返回原文"),
 ("TC-AUDIO-007", "听写启动失败后不能停止提问的录音", "TC-AUDIO-007", "已实现",
  "crates/core/tests/e2e_ask.rs::a_refused_dictation_cannot_read_or_stop_a_talk_recording", "听写的结束和取消操作都不能关掉提问占用的麦克风"),
 ("TC-AUDIO-008", "改用文字提问时保留听写录音", "TC-AUDIO-008", "已实现",
  "crates/core/tests/e2e_ask.rs::typing_after_a_refused_talk_press_preserves_timed_dictation", "按提问键被拒绝后改用文字。听写仍能返回原文"),
 ("TC-AUDIO-009", "听写启动失败后定时检查不转写提问的录音", "TC-AUDIO-009", "已实现",
  "crates/core/tests/e2e_ask.rs::a_refused_dictation_tick_cannot_transcribe_a_talk_recording", "调用听写的 tick，转写调用次数为零"),
 ("TC-AUDIO-010", "听写启动失败后松开提问键只提交一次", "TC-AUDIO-010", "已实现",
  "crates/core/tests/e2e_ask.rs::talk_submits_once_on_release_after_refusing_dictation", "松键前模型未收到请求，松键后只有一次请求"),
 ("TC-AUDIO-011", "松开提问键后能重新开始听写", "TC-AUDIO-011", "已实现",
  "crates/core/tests/e2e_ask.rs::dictation_can_start_after_talk_releases_the_microphone", "提问结束后，先前未取得麦克风的听写引擎可以重新录音"),
 ("TC-AUDIO-002", "采样率为零不算除零，也不触发上限", "TC-AUDIO-002", "已实现",
  "crates/core/src/ports.rs::a_zero_rate_has_no_frames_rather_than_dividing_by_zero", ""),
 ("TC-I18N-001", "中文是默认语言，英文由 OPENCLICKY_LANG 开关打开（解析与读取都有用例）", "TC-I18N-001", "已实现",
  "crates/core/src/error.rs::chinese_is_the_default_language", ""),
 ("TC-I18N-002", "核心每条 Error 变体（含三种权限）的英文不是中文的副本", "TC-I18N-002", "已实现",
  "crates/core/src/error.rs::every_message_is_written_in_both_languages", ""),
 ("TC-ROUTINE-001", "到点的例行任务只跑一次，跑完自动排下一次", "TC-ROUTINE-001", "已实现",
  "crates/core/src/routines.rs::a_due_routine_fires_once_and_not_twice", ""),
 ("TC-ROUTINE-002", "停用或连续失败三次的例行任务不会被触发", "TC-ROUTINE-002", "已实现",
  "crates/core/src/routines.rs::a_disabled_or_exhausted_routine_never_becomes_due", ""),
 ("TC-OBS-001", "一轮问答写入四个延迟样本，均值可读", "TC-OBS-001", "已实现",
  "crates/core/src/metrics.rs::a_turn_leaves_four_samples_and_a_mean", ""),
 ("TC-OBS-002", "没有轮次的一天没有均值，而不是 0", "TC-OBS-002", "已实现",
  "crates/core/src/metrics.rs::a_day_with_no_turns_has_no_mean_rather_than_zero", ""),
 ("TC-PRIV-001", "INV-1 未开启采集门禁时零采集", "TC-PRIV-001", "已实现",
  "crates/core/tests/security.rs::no_capture_without_a_gate", ""),
 ("TC-PRIV-002", "一次语音提问只开启一次采集门禁", "TC-PRIV-002", "已实现",
  "crates/core/tests/security.rs::capture_gate_counts_only_user_actions", ""),
 ("TC-CAP-001", "一次提问只采集一次", "TC-CAP-001", "已实现",
  "crates/core/tests/e2e_ask.rs::capture_happens_exactly_once_per_question", ""),
 ("TC-CAP-002", "副屏负原点坐标换算（按图片比例）", "TC-CAP-002", "已实现",
  "crates/core/tests/e2e_ask.rs::pointing_on_a_negative_origin_display_uses_the_right_offset", "缩比在 annotations::picture_shrink 中锁定"),
 ("TC-HK-001", "默认 talk 键解析", "TC-HK-001", "已实现",
  "crates/core/src/hotkey.rs::parses_mac_default_talk_binding", ""),
 ("TC-HK-002", "别名归一（ctrl/option）", "TC-HK-002", "已实现",
  "crates/core/src/hotkey.rs::parses_aliases", ""),
 ("TC-HK-003", "听写键含 Fn", "TC-HK-003", "已实现",
  "crates/core/src/hotkey.rs::parses_dictation_with_fn", ""),
 ("TC-HK-004", "双击手势", "TC-HK-004", "已实现",
  "crates/core/src/hotkey.rs::parses_double_tap_gesture", ""),
 ("TC-HK-005", "非法组合被拒", "TC-HK-005", "已实现",
  "crates/core/src/hotkey.rs::rejects_mid_typo", ""),
 ("TC-HK-006", "按住期间的改绑请求在松键后交付一次", "TC-HK-006", "已实现",
  "apps/desktop/src/main.rs::a_key_change_while_speaking_waits_for_the_turn_to_end", "在 Rebinder 中按下、请求改绑再松开。只检查待处理的键值"),
 ("TC-HK-007", "改绑期间不接受新的按下事件", "TC-HK-007", "已实现",
  "apps/desktop/src/main.rs::a_press_cannot_start_between_a_rebind_decision_and_unregister", "Rebinder 进入改绑状态后，尝试按下会返回 None。未注册原生快捷键"),
 ("TC-HK-008", "再次按下热键不能恢复上一轮采样", "TC-HK-008", "已实现",
  "apps/desktop/src/main.rs::the_next_press_cannot_restart_the_old_sampler", "松开再按下，旧采样标记保持关闭。新采样在本轮松开前有效"),
 ("TC-HK-009", "迟到的工作线程不能收走下一次按键", "TC-HK-009", "已实现",
  "apps/desktop/src/main.rs::only_the_matching_release_can_finish_a_press", "再次按下后执行旧回调，新按键仍然保持按下状态"),
 ("TC-HK-010", "改绑完成后仍采用最后一次保存的按键", "TC-HK-010", "已实现",
  "apps/desktop/src/main.rs::a_save_during_replacement_keeps_the_last_requested_key", "更换快捷键过程中又保存两次，最后一次改回原键，确认最终可用的是原键"),
 ("TC-HK-011", "重复按下不能替换当前按键", "TC-HK-011", "已实现",
  "apps/desktop/src/main.rs::a_repeat_cannot_replace_the_held_press", "松开时取回的仍是第一次按下的对象"),
 ("TC-HK-012", "改绑请求等待时仍能用原键松开", "TC-HK-012", "已实现",
  "apps/desktop/src/main.rs::a_pending_rebind_accepts_release_of_the_original_key", "按住原键时请求改绑，原键的松开事件仍被接受。仅验证应用内绑定状态"),
 ("TC-HK-013", "备用键没有变化时不重复提示", "TC-HK-013", "已实现",
  "apps/desktop/src/main.rs::saving_an_unchanged_fallback_does_not_repeat_the_notice", "用默认配置核对两种快捷键。检查是否需要提示，未启动原生窗口"),
 ("TC-E2E-ASK-001", "问答全链路（回答+指+计费）", "TC-E2E-ASK-001", "已实现",
  "crates/core/tests/e2e_ask.rs::asks_answers_points_and_charges_once", ""),
 ("TC-E2E-ASK-002", "TTS 失败回退剪贴板", "TC-E2E-ASK-002", "已实现",
  "crates/core/tests/e2e_ask.rs::silent_tts_falls_back_to_text_and_clipboard", ""),
 ("TC-E2E-ASK-003", "缺模型报 E_MODEL", "TC-E2E-ASK-003", "已实现",
  "crates/core/tests/e2e_ask.rs::missing_model_is_a_clear_error", ""),
 ("TC-E2E-ASK-004", "消息与用量同事务落库", "TC-E2E-ASK-004", "已实现",
  "crates/core/tests/e2e_ask.rs::messages_and_usage_are_persisted_together", "VoiceEngine 通过 `commit_turn` 保存两条消息和一笔用量，回滚见 TC-STO-001"),
 ("TC-STO-001", "重复计费触发约束冲突时整轮回滚", "TC-STO-001", "已实现",
  "crates/core/src/store/mod.rs::a_duplicate_charge_rolls_back_the_reply", "直接调用 `commit_turn`，拒绝重复计费后没有新消息，只保留原来的用量"),
 ("TC-E2E-ASK-005", "打字不录音，授权可附图", "TC-E2E-ASK-005", "已实现",
  "crates/core/tests/e2e_ask.rs::typed_question_captures_once_and_can_point", "模拟授权，麦克风启动零次，采集一次。两块屏幕的标记各随请求发送一次，回答含有效标注时显示"),
 ("TC-E2E-ASK-009", "语音因缺录屏权限中止后，打字仍可提问", "TC-E2E-ASK-009", "已实现",
  "crates/core/tests/e2e_ask.rs::first_typed_question_works_after_a_spoken_question_is_denied_screen_access", "同一引擎收到模拟拒绝后回到空闲。打字未再次打开麦克风，未开启采集门禁，只发一次无图文字请求，不显示标注"),
 ("TC-E2E-ASK-010", "权限检查通过但无可用显示器时可改用纯文字提问", "TC-E2E-ASK-010", "已实现",
  "crates/core/tests/e2e_ask.rs::a_failed_capture_ends_the_spoken_turn_and_allows_a_text_only_question", "首次采集报错后语音回到空闲且未请求模型。下一次打字提问采集也失败，仍发出无图请求，不显示标注"),
 ("TC-E2E-ASK-011", "上一轮采集失败不能结束下一轮录音", "TC-E2E-ASK-011", "已实现",
  "crates/core/tests/e2e_ask.rs::a_late_capture_failure_does_not_end_the_next_recording", "阻塞模拟采集，等下一次按键开始录音再让前次采集失败。保留原错误，确认麦克风和引擎都仍在录音状态"),
 ("TC-E2E-ASK-012", "松开新按键不能让旧回答继续输出", "TC-E2E-ASK-012", "已实现",
  "crates/core/tests/e2e_ask.rs::releasing_a_new_press_does_not_revive_an_interrupted_stream", "语音和文字各试一次。第一段输出后按下并松开热键，等新回答完成再让旧流继续。只有新回答可以播放或显示为完整答案"),
 ("TC-E2E-ASK-013", "取消录音后松开热键不再提问", "TC-E2E-ASK-013", "已实现",
  "crates/core/tests/e2e_ask.rs::releasing_a_canceled_recording_sends_nothing", "录音期间调用取消，松键前麦克风已停止。松开后零采集、零聊天请求。用引擎接口取消，未模拟 Esc"),
 ("TC-E2E-ASK-014", "按住热键时改用文字提问，松开后不重复发送", "TC-E2E-ASK-014", "已实现",
  "crates/core/tests/e2e_ask.rs::a_typed_question_does_not_submit_the_held_recording_on_release", "只有文字请求的一次采集和一次聊天请求。松开按键前麦克风已停止"),
 ("TC-E2E-ASK-015", "改用文字提问后清除被打断的语音指向", "TC-E2E-ASK-015", "已实现",
  "crates/core/tests/e2e_ask.rs::a_typed_question_retires_the_pointer_of_the_speech_it_stopped", "模拟朗读中的箭头。新文字回答没有标注。旧朗读被取消，旧箭头清除一次"),
 ("TC-E2E-ASK-016", "迟到的状态通知不会遮住新录音", "TC-E2E-ASK-016", "已实现",
  "crates/core/tests/e2e_ask.rs::a_delayed_state_notification_cannot_hide_the_next_recording", "送达 Thinking 事件前按下热键，检查最后送达的状态与录音状态一致"),
 ("TC-E2E-ASK-017", "打断回答后麦克风启动失败时通知空闲", "TC-E2E-ASK-017", "已实现",
  "crates/core/tests/e2e_ask.rs::a_failed_microphone_start_after_interrupting_an_answer_announces_idle", "在模型输出时模拟麦克风启动失败，检查引擎和事件接收端都回到空闲"),
 ("TC-E2E-ASK-018", "按键重复事件不能重新提交已放弃的录音", "TC-E2E-ASK-018", "已实现",
  "crates/core/tests/e2e_ask.rs::a_repeated_press_cannot_submit_discarded_audio", "取消或改用文字后再次收到按下事件。麦克风只启动一次，松开后不再提交"),
 ("TC-E2E-ASK-019", "旧的松键处理不能停止下一段录音", "TC-E2E-ASK-019", "已实现",
  "crates/core/tests/e2e_ask.rs::a_queued_release_cannot_stop_or_submit_the_next_recording", "正常松开、取消和改用文字各试一次。下一次按下后再执行旧的松键回调。新录音继续，直到松开自己的按键才提交"),
 ("TC-E2E-ASK-020", "模型生成文字回答后取消仍保留已报告的用量", "TC-E2E-ASK-020", "已实现",
  "crates/core/tests/e2e_ask.rs::a_typed_answer_cancelled_after_generation_keeps_the_reported_tokens", "在收到完整回答的回调中取消。只有一条取消记录，保留服务商报告的 800 个输入 token 与 90 个输出 token。未改变预算规则"),
 ("TC-E2E-ASK-006", "199ms 短按拒绝（不采集不计费）", "TC-E2E-ASK-006", "已实现",
  "crates/core/tests/e2e_ask.rs::short_press_is_rejected_and_not_charged", ""),
 ("TC-E2E-ASK-008", "语音句柄在播报中途可被别的线程叫停", "TC-E2E-ASK-008", "已实现",
  "crates/core/tests/e2e_ask.rs::a_speech_handle_can_be_cancelled_before_it_finishes", "Box 换成 Arc 之后，按键才够得着"),
 ("TC-E2E-ASK-007", "被打断的一轮也要落一行并说明是取消（三秒内免费，超过计费）", "TC-E2E-ASK-007", "已实现",
  "crates/core/src/usage.rs::a_cancelled_turn_writes_a_row_that_says_so", "停止流已有用例；这条管账本"),
 ("TC-ANNO-001", "POINT 解析与剥离标签", "TC-ANNO-001…006", "已实现",
  "crates/core/tests/e2e_ask.rs::asks_answers_points_and_charges_once", "13 条细项见 spec-only"),
 ("TC-ANNO-002", "越界裁剪/坏标签丢弃/多形状", "TC-ANNO-002", "已实现",
  "crates/core/src/annotations.rs::parses_every_draw_shape", "另有 9 条同模块单测"),
 ("TC-GEST-001", "提问提示词包含画圈区域的包围盒尺寸", "TC-GEST-001", "已实现",
  "crates/core/tests/e2e_ask.rs::a_gesture_puts_the_circled_region_into_the_prompt", "传入四个点，检查图片坐标中的宽和高"),
 ("TC-GEST-002", "提问键先发起轨迹采样，再启动录音", "TC-GEST-002", "已实现",
  "apps/desktop/src/main.rs::the_talk_trail_starts_before_the_microphone_opens", "在采样回调写入三个点，检查打开录音时的轨迹。不保证系统调度时刻或实际采样率"),
 ("TC-WALK-001", "命中推进/点偏释放", "TC-WALK-001", "部分",
  "crates/core/src/walkthrough.rs::hit_advances_and_miss_releases", "类型与规则有测试，但生产代码零调用方；接上需要屏幕上下文（#73/#140），见 #47"),
 ("TC-WALK-002", "容差内命中", "TC-WALK-002", "部分",
  "crates/core/src/walkthrough.rs::click_near_the_edge_still_hits", "类型与规则有测试，但生产代码零调用方；接上需要屏幕上下文（#73/#140），见 #47"),
 ("TC-WALK-003", "最多 15 步", "TC-WALK-003", "部分",
  "crates/core/src/walkthrough.rs::at_most_fifteen_steps", "类型与规则有测试，但生产代码零调用方；接上需要屏幕上下文（#73/#140），见 #47"),
 ("TC-WALK-004", "continue 推进且不可重放", "TC-WALK-004", "部分",
  "crates/core/src/walkthrough.rs::continue_moves_on_and_cannot_replay", "类型与规则有测试，但生产代码零调用方；接上需要屏幕上下文（#73/#140），见 #47"),
 ("TC-WALK-005", "空带做被拒", "TC-WALK-005", "部分",
  "crates/core/src/walkthrough.rs::empty_walkthrough_is_rejected", "类型与规则有测试，但生产代码零调用方；接上需要屏幕上下文（#73/#140），见 #47"),
 ("TC-DICT-001", "只注入新增后缀", "TC-DICT-001", "已实现",
  "crates/core/tests/e2e_dictation.rs::only_the_new_suffix_is_typed", ""),
 ("TC-DICT-002", "终端只注入单行", "TC-DICT-002", "已实现",
  "crates/core/tests/e2e_dictation.rs::terminal_targets_get_a_single_line", ""),
 ("TC-DICT-003", "疑似密码不注入", "TC-DICT-003", "已实现",
  "crates/core/tests/e2e_dictation.rs::tick_refuses_password_like_speech", "tick 与 finish 都过守卫"),
 ("TC-DICT-004", "词典学习与复用", "TC-DICT-004", "已实现",
  "crates/core/tests/e2e_dictation.rs::corrections_are_learned_and_reused", ""),
 ("TC-DICT-005", "学习窗口关闭", "TC-DICT-005", "已实现",
  "crates/core/tests/e2e_dictation.rs::learning_window_closes_after_finish", ""),
 ("TC-DICT-006", "前缀合并/回退/清理/词典优先", "TC-DICT-006…008", "已实现",
  "crates/core/src/dictation.rs::merge_handles_rewrite", "另有 7 条同模块单测"),
 ("TC-USE-001", "10 秒内取消不计费", "TC-USE-001", "已实现",
  "crates/core/src/usage.rs::task_stopped_within_ten_seconds_is_free", ""),
 ("TC-USE-002", "语音 1u", "TC-USE-002", "已实现",
  "crates/core/src/usage.rs::voice_costs_one_unit", ""),
 ("TC-USE-003", "80% 提醒 / 100% 阻断", "TC-USE-003", "已实现",
  "crates/core/src/usage.rs::budget_blocks_at_limit_and_warns_at_80_percent", ""),
 ("TC-USE-004", "每日重置", "TC-USE-004", "已实现",
  "crates/core/src/usage.rs::daily_reset_clears_usage", ""),
 ("TC-USE-005", "当日提额解除阻断", "TC-USE-005", "已实现",
  "crates/core/src/usage.rs::temporary_grant_unblocks_today", "月度提额待 F3"),
 ("TC-USE-006", "长任务只计一次", "TC-USE-006", "已实现",
  "crates/core/src/usage.rs::agent_steps_are_always_metered_even_after_twenty_minutes", "20 分钟后步数仍如实计量"),
 ("TC-AGT-001", "写文件后带证据完成", "TC-AGT-001", "已实现",
  "crates/core/tests/e2e_agent.rs::writes_a_file_then_finishes_with_evidence", ""),
 ("TC-AGT-002", "拒绝后不执行且 30 分钟内不问", "TC-AGT-002", "已实现",
  "crates/core/src/tools/policy.rs::destructive_asks_then_respects_not_now", "拒绝路径见 e2e_agent"),
 ("TC-AGT-003", "无证据完成标 unverified", "TC-AGT-003", "已实现",
  "crates/core/tests/e2e_agent.rs::claim_without_artifact_is_unverified", ""),
 ("TC-AGT-004", "取消终态且保留检查点", "TC-AGT-004", "已实现",
  "crates/core/tests/e2e_agent.rs::cancellation_is_terminal_and_keeps_the_checkpoint", ""),
 ("TC-AGT-005", "启动恢复置 Paused", "TC-AGT-005", "已实现",
  "crates/core/tests/e2e_agent.rs::startup_recovery_pauses_stale_running_tasks", ""),
 ("TC-AGT-006", "批准后动作只执行一次", "TC-AGT-006", "已实现",
  "crates/core/tests/e2e_agent.rs::approval_lets_the_action_run_once", ""),
 ("TC-AGT-007", "循环检测停止任务", "TC-AGT-007", "已实现",
  "crates/core/tests/e2e_agent.rs::a_repeated_read_is_steered_before_it_stops_the_task",
  "当前是 Failed(loop)，规范要求改道 + 事件（F3）"),
 ("TC-AGT-008", "shell 关闭时拒绝", "TC-AGT-008", "已实现",
  "crates/core/tests/e2e_agent.rs::shell_is_denied_when_disabled", ""),
 ("TC-AGT-009", "状态机转换表", "TC-AGT-009", "已实现",
  "crates/core/src/agent/mod.rs::transitions_follow_the_table", "覆盖 SDD 表全部允许/禁止边"),
 ("TC-RTN-001", "条件不满足等待", "TC-RTN-001", "已实现",
  "crates/core/src/routines.rs::wakes_up_only_when_conditions_are_met", ""),
 ("TC-RTN-002", "三连失败暂停", "TC-RTN-002", "已实现",
  "crates/core/src/routines.rs::wakes_up_only_when_conditions_are_met", ""),
 ("TC-RTN-003", "时间表解析与下次触发", "TC-RTN-003", "已实现",
  "crates/core/src/routines.rs::weekly_picks_the_next_matching_day", ""),
 ("TC-RTN-004", "非法时间表被拒", "TC-RTN-004", "已实现",
  "crates/core/src/routines.rs::rejects_garbage", ""),
 ("TC-RTN-005", "窗口里能加一条定时任务，并显示它的下次运行时间", "TC-RTN-005", "已实现",
  "apps/desktop/ui/app.test.js::a routine is added with its schedule and goal, and listed back", "routines::draft 一个门（CLI 共用）"),
 ("TC-RTN-006", "定时任务可以在窗口里关掉和删除", "TC-RTN-006", "已实现",
  "apps/desktop/ui/app.test.js::a routine can be turned off and deleted from its row", "set_routine_enabled(id,false) 与 delete_routine(id)"),
 ("TC-RTN-007", "暂停的定时任务在卡片上说出原因", "TC-RTN-007", "已实现",
  "apps/desktop/ui/app.test.js::a paused routine says why it stopped", "paused 时显示 routine_paused 那句"),
 ("TC-RTN-008", "九种任务状态的存储名称与结果分类一致", "TC-RTN-008", "已实现",
  "crates/core/src/routines.rs::every_stored_task_state_has_one_outcome", "核对 TaskState::parse 和 outcome_of 的分类"),
 ("TC-RTN-009", "六种中性状态保留连续失败次数和上一次失败原因", "TC-RTN-009", "已实现",
  "crates/core/src/routines.rs::a_successful_completion_clears_the_streak_and_a_waiting_turn_adds_no_strike", "在已有两次失败的记录上逐项回读"),
 ("TC-RTN-010", "两次调度争用同一个到期时段只入队一次", "TC-RTN-010", "已实现",
  "crates/core/src/routines.rs::two_dispatchers_reading_one_due_row_enqueue_it_once", "第一次入队尚未返回就调用第二次 tick，共用内存数据库和固定时刻，入队计数为一"),
 ("TC-RTN-011", "后续认领失败时保留已入队的任务", "TC-RTN-011", "已实现",
  "crates/core/src/routines.rs::a_later_claim_error_keeps_the_task_already_enqueued", "第二次认领报错时 tick_into 仍把第一项任务标识留给调用方"),
 ("TC-RTN-012", "两种完成状态都能清零当前失败次数", "TC-RTN-012", "已实现",
  "crates/core/src/routines.rs::each_completion_clears_the_current_streak_without_restoring_an_old_reason", "两次都从旧快照报告成功，保留最近的原因"),
 ("TC-RTN-013", "连续三次失败后，已读到该时段的调度方也不能认领", "TC-RTN-013", "已实现",
  "crates/core/src/routines.rs::the_third_failure_blocks_an_already_read_claim", "三次从同一快照报告失败，回读三次失败及最后一次原因"),
 ("TC-RTN-014", "原调度方退出后，另一运行器回答问题并完成任务会清零失败次数", "TC-RTN-014", "已实现",
  "crates/core/tests/e2e_agent.rs::a_waiting_routine_skips_the_next_slot_and_finishes_on_another_runner", "两个运行器使用同一数据库，原运行器不再轮询"),
 ("TC-RTN-015", "上一次任务仍在等待时跳过本次时段", "TC-RTN-015", "已实现",
  "crates/core/tests/e2e_agent.rs::a_waiting_routine_skips_the_next_slot_and_finishes_on_another_runner", "推进测试时钟一个周期，schedule_due_into 不新增任务，推进下一次时间并记 skipped"),
 ("TC-RTN-016", "手动重试失败不会重复计算同一次定时运行", "TC-RTN-016", "已实现",
  "crates/core/tests/e2e_agent.rs::a_manual_retry_cannot_count_a_failed_routine_twice", "定时任务和手动重试各失败一次，定时记录只增加一次失败"),
 ("TC-RTN-017", "任务失败的事务提交后，即使运行器回读失败也保留这一次失败", "TC-RTN-017", "已实现",
  "crates/core/tests/e2e_agent.rs::the_routine_verdict_survives_a_failed_read_after_commit", "收到失败事件后关闭临时数据库，重新打开并核对任务状态、计数和错误码"),
 ("TC-RTN-018", "取消等待中的定时任务不改变失败记录", "TC-RTN-018", "已实现",
  "crates/core/tests/e2e_agent.rs::canceling_a_waiting_routine_preserves_its_last_failure", "核对取消前后完整的定时任务记录"),
 ("TC-RTN-019", "先前读到的任务不能在已完成后再被恢复流程暂停", "TC-RTN-019", "已实现",
  "crates/core/src/store/mod.rs::a_stale_sweep_cannot_restore_a_finished_routine_link", "对三种旧状态尝试暂停，核对完成后的整行数据"),
 ("TC-RTN-020", "两个定时任务准备完成后只能占用一个剩余名额", "TC-RTN-020", "已实现",
  "crates/core/src/store/mod.rs::two_prepared_slots_share_the_last_queue_place", "在已有两项任务时依次提交两次认领，队列只有三项"),
 ("TC-RTN-021", "终端留下的定时任务回答只能被一个调度方认领", "TC-RTN-021", "已实现",
  "crates/core/tests/e2e_agent.rs::a_scheduler_claims_a_local_reply_once_and_finishes_the_same_task", "reply_for_dispatch 后推进时钟，额度不足时等待，补足后同一任务只交接一次"),
 ("TC-RTN-022", "拒绝定时任务只暂停本次运行", "TC-RTN-022", "已实现",
  "crates/core/tests/e2e_agent.rs::denying_a_routine_pauses_it_without_a_strike", "核对暂停状态，原时段不重复调度，失败计数不变"),
 ("TC-RTN-023", "批准定时任务时保留交接所需的关联", "TC-RTN-023", "已实现",
  "apps/cli/tests/first_question.rs::a_cli_approval_hands_the_linked_routine_to_the_scheduler", "Linux 下持有设置锁，核对批准记录、运行状态、所有者和定时任务标识"),
 ("TC-RTN-024", "取消当前任务后，下一时段可以重新入队", "TC-RTN-024", "已实现",
  "crates/core/tests/e2e_agent.rs::canceling_a_routine_frees_its_next_slot_without_a_strike", "推进测试时钟并核对新任务标识"),
 ("TC-RTN-025", "任务所有者不一致时不能结算定时任务", "TC-RTN-025", "已实现",
  "crates/core/src/store/mod.rs::a_different_owner_cannot_settle_a_routine", "只改变预期所有者，核对拒绝写入后两行都不变"),
 ("TC-RTN-026", "被拒绝的定时任务在下一时段仍能入队", "TC-RTN-026", "已实现",
  "crates/core/tests/e2e_agent.rs::a_denied_routine_can_run_at_the_next_slot", "推进测试时钟，核对新任务标识与计数"),
 ("TC-RTN-027", "新一轮入队后手动恢复上次被拒绝的任务不再关联定时任务", "TC-RTN-027", "已实现",
  "crates/core/tests/e2e_agent.rs::resuming_a_denied_task_after_a_new_slot_keeps_it_detached", "核对旧任务没有定时标识，定时任务计数不变"),
 ("TC-RTN-028", "回答定时任务的问题时保留交接所需的关联", "TC-RTN-028", "已实现",
  "apps/cli/tests/first_question.rs::a_cli_answer_hands_the_linked_routine_to_the_scheduler", "Linux 下持有设置锁，核对回答内容、运行状态、所有者和定时任务标识"),
 ("TC-RTN-029", "运行中的旧写入不能结算已转为等待的定时任务", "TC-RTN-029", "已实现",
  "crates/core/src/store/mod.rs::a_stale_running_turn_cannot_settle_a_waiting_routine", "只改变预期状态，核对拒绝写入后两行都不变"),
 ("TC-RTN-030", "重复提交定时任务的失败结果只记一次", "TC-RTN-030", "已实现",
  "crates/core/src/store/mod.rs::replaying_a_routine_failure_does_not_add_a_second_strike", "第二次提交被拒绝，失败计数为一，保留面向用户的错误提示"),
 ("TC-RTN-031", "终端列出等待中的任务时显示回复所需的步号", "TC-RTN-031", "已实现",
  "apps/cli/tests/first_question.rs::tasks_shows_the_step_for_each_waiting_decision", "Linux 下检查等待批准和等待回答时 tasks 列出的 --step"),
 ("TC-RTN-032", "终端批准时必须使用所见步号", "TC-RTN-032", "已实现",
  "apps/cli/tests/first_question.rs::approving_requires_the_displayed_step", "Linux 下对下一次写入调用 approve，不带步号和使用旧步号时任务整行不变"),
 ("TC-RTN-033", "终端拒绝时必须使用所见步号", "TC-RTN-033", "已实现",
  "apps/cli/tests/first_question.rs::denying_requires_the_displayed_step", "Linux 下对下一次写入调用 deny，不带步号和使用旧步号时任务整行不变"),
 ("TC-RTN-034", "终端回答时必须使用所见步号", "TC-RTN-034", "已实现",
  "apps/cli/tests/first_question.rs::answering_requires_the_displayed_step", "Linux 下对下一个问题调用 answer，不带步号和使用旧步号时任务整行不变"),
 ("TC-RTN-035", "终端显式查看当前请求时同时显示它对应的步号", "TC-RTN-035", "已实现",
  "apps/cli/tests/first_question.rs::an_explicit_review_pairs_the_request_with_its_step", "Linux 下比较默认列表和 tasks --review 的输出，核对查看前后任务整行不变"),
 ("TC-RTN-036", "终端无法读取请求时不显示回复步号", "TC-RTN-036", "已实现",
  "apps/cli/tests/first_question.rs::an_unreadable_request_does_not_offer_a_review_step", "Linux 下显式查看损坏的任务，核对不回显原数据和步号"),
 ("TC-RTN-037", "终端显式查看批准请求时保留目标路径并提示省略内容", "TC-RTN-037", "已实现",
  "apps/cli/tests/first_question.rs::a_cli_review_shows_the_path_and_warns_about_omitted_content", "Linux 下对超长内容检查省略提示和目标路径，控制字符不直接送到终端"),
 ("TC-DICT-007", "窗口听写只把文字交给调用方，不往焦点窗口打字；并发的第二次录音被拒", "TC-DICT-007", "已实现",
  "crates/core/tests/e2e_dictation.rs::a_caller_finish_returns_the_text_and_types_nothing", "FinishTarget::Caller + start 拒绝重叠；桌面只做守卫"),
 ("TC-DICT-008", "窗口只允许录制 1 到 30 秒的听写", "TC-DICT-008", "已实现",
  "apps/desktop/src/main.rs::the_seconds_are_bounded", "同时断言上下界与越界值"),
 ("TC-DICT-013", "转写结果只有空白时返回错误", "TC-DICT-013", "已实现",
  "apps/desktop/src/main.rs::an_empty_transcript_says_so", "输入三个空格，断言 dictate_text 返回错误"),
 ("TC-DICT-015", "非空转写去除两端空白", "TC-DICT-015", "已实现",
  "apps/desktop/src/main.rs::a_nonempty_transcript_is_trimmed", "核对去除空白后的完整文本"),
 ("TC-DICT-014", "点击听写后把转写文本放入目标框", "TC-DICT-014", "已实现",
  "apps/desktop/ui/app.test.js::dictation lands in the goal box, not in the focused app", "模拟 IPC 返回文本，未使用真实麦克风"),
 ("TC-SUG-008", "点建议 chip 只把目标填进输入框，不直接下发任务", "TC-SUG-008", "已实现",
  "apps/desktop/ui/app.test.js::a suggestion chip fills the goal box instead of dispatching", "create_task 调用次数为 0"),
 ("TC-SUG-006", "建议来自已完成任务：最新在前、同一目标只出现一次、空目标与未完成跳过", "TC-SUG-006", "已实现",
  "crates/core/src/suggest.rs::the_chips_are_newest_first_and_one_per_goal", "suggest::chips 接上真实来源；complete 与 completed_unverified 都算完成"),
 ("TC-SUG-007", "建议受预算约束：暂停时不出、恢复后出、上限与 limit 0 都遵守", "TC-SUG-007", "已实现",
  "crates/core/src/suggest.rs::a_paused_budget_offers_nothing", "暂停/恢复、上限、limit 0 各有用例"),
 ("TC-SUG-001", "6 点前/通话/专注不打扰", "TC-SUG-001", "部分",
  "crates/core/src/suggest.rs::no_suggestions_before_six", "预算决策有测试，但没有任何地方产出建议；接上需要生成器，见 #46"),
 ("TC-SUG-002", "连续 3 个早上忽略暂停并翻倍", "TC-SUG-002", "部分",
  "crates/core/src/suggest.rs::three_ignored_mornings_pause_one_day_then_double", "预算决策有测试，但没有任何地方产出建议；接上需要生成器，见 #46"),
 ("TC-SUG-003", "暂停上限 7 天", "TC-SUG-003", "部分",
  "crates/core/src/suggest.rs::pause_is_capped_at_a_week", "预算决策有测试，但没有任何地方产出建议；接上需要生成器，见 #46"),
 ("TC-SUG-004", "8 次未点胶囊停 1 小时", "TC-SUG-004", "部分",
  "crates/core/src/suggest.rs::eight_ignored_chips_pause_one_hour", "预算决策有测试，但没有任何地方产出建议；接上需要生成器，见 #46"),
 ("TC-MEM-001", "偏好去重并持久化", "TC-MEM-001", "已实现",
  "crates/core/src/memory.rs::preferences_are_deduplicated_and_persisted", ""),
 ("TC-MEM-002", "偏好不截断", "TC-MEM-002", "已实现",
  "crates/core/src/memory.rs::profile_is_never_truncated", ""),
 ("TC-MEM-003", "项目记忆压缩", "TC-MEM-003", "已实现",
  "crates/core/src/memory.rs::projects_are_compacted", ""),
 ("TC-MEM-004", "遗忘删除匹配行", "TC-MEM-004", "已实现",
  "crates/core/src/memory.rs::forget_removes_matching_lines_everywhere", ""),
 ("TC-RTE-001", "快/深路由表", "TC-RTE-001", "已实现",
  "crates/core/src/router.rs::tasks_are_always_deep", "另有 5 条同模块单测"),
 ("TC-PRV-001", "OpenAI 文本/工具解析", "TC-PRV-001", "已实现",
  "crates/core/tests/providers.rs::openai_parses_text_tools_and_usage", ""),
 ("TC-PRV-002", "流式增量", "TC-PRV-002", "已实现",
  "crates/core/tests/providers.rs::openai_stream_accumulates_deltas", ""),
 ("TC-PRV-003", "请求带图与 tools", "TC-PRV-003", "已实现",
  "crates/core/tests/providers.rs::openai_request_carries_images_and_tools", ""),
 ("TC-PRV-004", "Anthropic 工具块", "TC-PRV-004", "已实现",
  "crates/core/tests/providers.rs::anthropic_parses_tool_use", ""),
 ("TC-PRV-005", "Anthropic 流式", "TC-PRV-005", "已实现",
  "crates/core/tests/providers.rs::anthropic_stream_reads_deltas", ""),
 ("TC-ERR-001", "错误码映射", "TC-ERR-001", "已实现",
  "crates/core/tests/providers.rs::error_statuses_map_to_stable_codes", ""),
 ("TC-ERR-002", "无 key 报 E_NO_KEY", "TC-ERR-002", "已实现",
  "crates/core/tests/providers.rs::build_requires_a_key", ""),
 ("TC-SEC-001", "密钥脱敏", "TC-SEC-001", "已实现",
  "crates/core/tests/security.rs::credentials_are_redacted_from_logs", ""),
 ("TC-SEC-002", "行内密钥识别", "TC-SEC-002", "已实现",
  "crates/core/tests/security.rs::secret_detection_catches_inline_keys", ""),
 ("TC-SEC-003", "沙箱拒绝 ../绝对路径/符号链接", "TC-SEC-003", "已实现",
  "crates/core/src/tools/fs.rs::rejects_symlink_escape", "另有 3 条同模块单测"),
 ("TC-SEC-004", "SSRF 拒绝内网（含简写形式）", "TC-SEC-004", "已实现",
  "crates/core/src/tools/net.rs::blocks_shorthand_ipv4_forms", "另有 5 条同模块用例"),
 ("TC-SEC-005", "注入守卫（终端/密码）", "TC-SEC-005", "已实现",
  "crates/core/tests/e2e_dictation.rs::tick_refuses_password_like_speech", "终端单行见 terminal_targets_get_a_single_line"),
 ("TC-SEC-006", "删除逐表报告", "TC-SEC-006", "已实现",
  "crates/core/src/deletion.rs::removes_every_local_artifact_and_reports_it", "八步 + 范围外声明"),
 ("TC-APP-001", "单实例锁", "TC-APP-001", "已实现",
  "crates/platform/src/singleton.rs::second_instance_is_refused", ""),
 ("TC-APP-002", "更新包验签", "TC-APP-002", "spec-only", "-", "桌面外壳落地后补"),
 ("TC-TOOL-001", "\u5de5\u5177\u4e0d\u80fd\u5199\u5e94\u7528\u81ea\u5df1\u7684\u914d\u7f6e\u4e0e\u6570\u636e", "TC-TOOL-001", "\u5df2\u5b9e\u73b0",
  "crates/core/tests/e2e_agent.rs::an_approved_outside_write_still_cannot_touch_the_apps_own_files",
  "protected_hit \u62e6\u914d\u7f6e\u3001app.db \u540c\u65cf\u3001\u7b26\u53f7\u94fe\u63a5\uff0c\u5e76\u4fdd\u7559\u666e\u901a\u8d8a\u754c\u5199"),
 ("TC-AUDIO-004", "取消也要让正在朗读的答案停下来，而不只是停掉请求", "TC-AUDIO-004", "已实现",
  "crates/core/tests/e2e_ask.rs::cancelling_silences_the_answer_that_is_still_speaking", "退出前先叫停，app.exit 不跑析构；stop_live/begin_request 都走这里"),
 ("TC-ERROR-001", "任务错误码是封闭集合，写错或重复都编译或测试失败", "TC-ERROR-001", "已实现",
  "crates/core/src/error.rs::the_task_codes_are_a_closed_set", "14 处字面量改成 TaskCode，宏生成变体与清单"),
 ("TC-VOICE-004", "没有转写端点的 provider 在开口之前被拒，且句子点名 stt_base_url；两端口径同一处", "TC-VOICE-004", "部分",
  "crates/core/src/providers/mod.rs::an_anthropic_key_without_an_stt_endpoint_is_refused_by_name", "provider 接缝有测试；两个 shell 的调用路径与按下热键前的时点没有，需真机"),
 ("TC-VOICE-003", "选一个没有转写端点的 provider 时，语音在开口之前就被拒绝并说明原因", "TC-VOICE-003", "已实现",
  "crates/core/src/providers/mod.rs::an_anthropic_key_cannot_transcribe", "stt_supported 是规则本身；CLI 在取 key 之前就问它"),
 ("TC-DEL-002", "窗口里删除要点两下：第一下不发命令，第二下才带 confirmed", "TC-DEL-002", "已实现",
  "apps/desktop/ui/app.test.js::the wipe asks twice and only the second click confirms", "报告视图另有 the_report_the_app_shows_names_what_survived"),
 ("TC-DEL-003", "删除失败时窗口逐行显示每步结果，并写出还留在磁盘上的路径", "TC-DEL-003", "已实现",
  "apps/desktop/ui/app.test.js::a wipe that failed shows each step and what is still on disk", "wipeSteps 逐行 ok/FAIL，wipeMsg 显示 remaining"),
 ("TC-DEL-001", "删除是一个可续跑的操作：未完成的步骤会被记下，报告列出还剩什么", "TC-DEL-001", "已实现",
  "crates/core/src/deletion.rs::the_second_run_finishes_the_job_and_clears_the_marker", "标记文件 + Report.remaining；第二次运行重跑全部步骤（跳过不安全），完成后删标记"),
 ("TC-MEM-006", "看起来像凭据的一行不写进记忆，判断复用批准卡的脱敏规则", "TC-MEM-006", "已实现",
  "crates/core/src/tools/memory.rs::a_credential_shaped_line_is_refused", "sk- 前缀、api_key=、Bearer 三种形状都拒；与 approval 卡的 redact 同一函数"),
 ("TC-MEM-009", "用户批准后才保存模型提议的偏好，下一项任务的系统提示词包含该行", "TC-MEM-009", "已实现",
  "crates/core/tests/e2e_agent.rs::a_remembered_line_waits_for_the_person", "remember 在 WaitingApproval 时未写入缓冲或文件。批准后核对 memory/profile.md 和下一项任务发给模拟模型的 ChatRequest.system"),
 ("TC-MEM-015", "手动记录偏好检查内容与长度，旧记录依然可按关键词删除", "TC-MEM-015", "已实现",
  "apps/cli/tests/first_question.rs::remember_refuses_unsafe_lines_and_forget_can_remove_a_hidden_one", "Linux 临时目录，逐次启动终端程序。拒绝的输入不回显，原有文件不变，允许正常的路径文本"),
 ("TC-MEM-016", "语音和文字提问都跳过命中脱敏规则的旧偏好和项目行", "TC-MEM-016", "已实现",
  "crates/core/tests/e2e_ask.rs::spoken_and_typed_prompts_skip_credential_lines_without_rewriting_memory", "核对同一引擎两次模拟请求的系统提示词，保留正常长偏好和项目事实，不改原文件"),
 ("TC-MEM-017", "任务系统提示词只包含可见的旧偏好", "TC-MEM-017", "已实现",
  "crates/core/tests/e2e_agent.rs::a_remembered_preference_reaches_the_task_prompt", "临时目录预置两条偏好，正常行进入下一项任务的请求，命中脱敏规则的行不进入"),
 ("TC-MEM-018", "偏好与项目事实在持久化前共用输入校验", "TC-MEM-018", "已实现",
  "crates/core/src/memory.rs::both_memory_writers_reject_unsafe_lines_before_persisting", "直接调用两个写入方法，验证超长、多行和命中脱敏规则的输入不会创建文件"),
 ("TC-MEM-010", "拒绝一条记忆就什么都不写，也不重试那次调用", "TC-MEM-010", "已实现",
  "crates/core/tests/e2e_agent.rs::a_denied_remember_writes_nothing", "deny 之后 tool 不是 remember，缓冲仍为空"),
 ("TC-MEM-011", "超过长度上限的一行被拒，并且句子说出上限是多少", "TC-MEM-011", "已实现",
  "crates/core/src/tools/memory.rs::a_line_over_the_limit_is_refused_and_the_limit_is_named", "MAX_LINE_CHARS 出现在英文句子里"),
 ("TC-MEM-012", "带控制字符或反斜杠的一行被拒，因为卡片会把它们转义", "TC-MEM-012", "已实现",
  "crates/core/src/tools/memory.rs::a_line_the_card_would_escape_is_refused", "转义后的宽度不是原宽度，所以直接拒绝"),
 ("TC-MEM-013", "除 text 之外的参数被拒，诱饵字段不能把要存的那句挤出卡片", "TC-MEM-013", "已实现",
  "crates/core/src/tools/memory.rs::an_extra_argument_is_refused", "schema 之外的字段直接报错，不参与渲染"),
 ("TC-MEM-005", "在窗口记住和忘掉一行后，卡片显示更新的内容", "TC-MEM-005", "已实现",
  "apps/desktop/ui/app.test.js::the memory card refreshes after remembering and forgetting a line", "核对发送的文本、删除条件与更新后的卡片，IPC 使用模拟数据"),
 ("TC-MEM-014", "卡片数据与已保存的偏好和项目文本一致", "TC-MEM-014", "已实现",
  "apps/desktop/src/main.rs::the_card_shows_the_stored_preferences_and_project_facts", "对照 profile_text 和 projects_text 去除首尾空白后的值，未生成提示词"),
 ("TC-HEALTH-001", "自检固定四条（屏幕录制/辅助功能/麦克风/模型），缺哪条就说清怎么修，CLI 与桌面同一份规则", "TC-HEALTH-001", "已实现",
  "crates/core/src/health.rs::every_check_appears_once_in_a_fixed_order", "core::health::report 由两端共用；apps/desktop 的 health IPC 只负责取事实"),
 ("TC-I18N-003", "界面上每一句用户可见的中文都有 i18n key，英文窗口里不会漏出中文", "TC-I18N-003", "已实现",
  "crates/core/src/ui.rs::every_key_has_both_languages_and_they_differ", "7 处裸中文接上 key（含 overlay 那句）；scripts/check-ui-strings.py 守住新增"),
 ("TC-CONFIG-001", "配置问题带字段名，且两种语言都能读", "TC-CONFIG-001", "已实现",
  "crates/core/tests/config.rs::a_config_issue_names_its_field_in_both_languages", "validate() 换成 issues()：ConfigIssue{field, Reason}；横幅文案随语言"),
 ("TC-CONFIG-002", "修复启动时解析失败的配置后，横幅只保留会话提示", "TC-CONFIG-002", "已实现",
  "apps/desktop/src/main.rs::repairing_the_config_clears_the_startup_warning_and_keeps_the_session_notice", "临时配置文件与模拟 Wayland 会话，窗口像素待实测"),
 ("TC-STATE-001", "只有表里列出的转换合法，未列出的自环不再被静默接受", "TC-STATE-001", "已实现",
  "crates/core/src/agent/mod.rs::a_self_loop_is_only_legal_where_it_is_listed", "删掉 (a,b) if a==b 兜底；Running→Running 是表里唯一自环"),
 ("TC-ERROR-002", "拒绝理由在两种语言里都完整，英文界面不出现中文", "TC-ERROR-002", "已实现",
  "crates/core/src/error.rs::the_reason_travels_in_both_languages", "31 处中文载荷改成 Reason；scripts/check-error-reasons.py 守住新增"),
 ("TC-AGENT-007", "所有者是进程实例，重试次数真实计数且到顶会说明", "TC-AGENT-007", "已实现",
  "crates/core/tests/e2e_agent.rs::a_stale_resume_cannot_lift_a_row_twice", "两个字段都不再是常量；resume_failed 是条件写"),
 ("TC-QUEUE-001", "从未开始的任务不占队列名额，启动时全部释放", "TC-QUEUE-001", "已实现",
  "crates/core/tests/e2e_agent.rs::a_task_that_never_started_stops_holding_a_slot", "park_queued_older_than 的两个入口都在这里"),
 ("TC-TOOL-005", "一条事实既有条数上限也有长度上限，超了就说", "TC-TOOL-005", "已实现",
  "crates/core/tests/e2e_agent.rs::facts_are_bounded_by_count_size_and_prompt_budget", "push_fact/facts_block 三条上限都在这里"),
 ("TC-TOOL-002", "工具跑的命令有上限，取消能杀掉整个进程组", "TC-TOOL-002", "部分",
  "crates/platform/src/commands.rs::the_commands_own_children_die_with_it",
  "真子进程；同文件另有超时、取消、管道容量、TERM 免疫四条。Windows 没有进程组，孙子进程仍可能活着"),
 ("TC-AUDIO-003", "播放句柄被丢弃时必须杀掉子进程，而不是等它念完", "TC-AUDIO-003", "已实现",
  "crates/platform/src/tts.rs::dropping_the_handle_stops_the_child", "退出应用后 `say` 不再变孤儿"),
 ("TC-KEY-001", "钥匙存储拒绝写入时保留原因", "TC-KEY-001", "已实现",
  "crates/platform/src/secrets.rs::a_refusal_keeps_the_backends_own_words", "degraded_reason 保留后端原话，#86"),
]

def tests_on_branch(branch):
    names = {}
    # `apps` too: the desktop shell holds real cases (the wipe report, the config
    # banner) and a matrix that cannot cite them sends the evidence somewhere it
    # does not live.
    out = subprocess.run(["git", "ls-tree", "-r", "--name-only", branch, "crates", "apps"],
                         cwd=ROOT, capture_output=True,
                         encoding="utf-8", errors="replace").stdout.split()
    for path in out:
        body = subprocess.run(["git", "show", f"{branch}:{path}"],
                              cwd=ROOT, capture_output=True,
                           encoding="utf-8", errors="replace").stdout
        if path.endswith(".rs"):
            for m in re.finditer(r'#\[test\]\s*(?:\n\s*)*fn\s+([a-z0-9_]+)', body):
                names.setdefault(path, set()).add(m.group(1))
        elif path.endswith(".test.js"):
            # The window's handlers are tested by the shipped `dist/app.js` running in a
            # VM; a row may cite one of those cases, and the title is the name.
            for m in re.finditer(r"""^[ \t]*test\(\s*['"]([^'"]+)['"]""", body, re.M):
                names.setdefault(path, set()).add(m.group(1).strip())
    return names

def main():
    branch = source_branch()
    if branch is None:
        print("tds-evidence: no source tree available")
        print("The matrix is generated from the tests in the tree under test.")
        return 2
    have = tests_on_branch(branch)
    print(f"tds-evidence: reading tests from {branch}")
    missing = []
    lines = []
    counts = {"已实现": 0, "部分": 0, "spec-only": 0}
    for code, req, cases, status, evidence, note in ROWS:
        counts[status] = counts.get(status, 0) + 1
        if evidence != "-":
            path, _, fn = evidence.partition("::")
            if fn not in have.get(path, set()):
                missing.append(f"{code}: {evidence}")
        ev = f"`{evidence}`" if evidence != "-" else "—"
        lines.append(f"| {code} | {req} | {cases} | **{status}** | {ev} | {note or '—'} |")
    if missing:
        print("MISSING TEST CITATIONS:", *missing, sep="\n")
        return 1
    total = len(ROWS)
    header = (f"共 {total} 条：已实现 {counts['已实现']}、部分 {counts['部分']}、"
              f"spec-only {counts.get('spec-only',0)}。**只有 `已实现` 才能在执行报告中计入通过；"
              f"`部分` 与 `spec-only` 一律计入未执行/未覆盖。**\n")
    table = ("| 用例 | 要求 | TC | 状态 | 证据（真实测试） | 备注 |\n"
             "|---|---|---|---|---|---|\n" + "\n".join(lines) + "\n")
    # Inject into the document itself: one source of truth, no copy to drift.
    doc_path = ROOT / "docs" / "04-test-design.md"
    doc = doc_path.read_text(encoding="utf-8")
    begin = "<!-- TDS-MATRIX:BEGIN -->"
    end = "<!-- TDS-MATRIX:END -->"
    if begin not in doc or end not in doc:
        print("markers missing in docs/04-test-design.md")
        return 1
    head, rest = doc.split(begin, 1)
    _, tail = rest.split(end, 1)
    doc_path.write_text(head + begin + "\n" + header + "\n" + table + end + tail, encoding="utf-8")
    print(header)
    print("injected into docs/04-test-design.md")
    return 0

if __name__ == "__main__":
    sys.exit(main())
