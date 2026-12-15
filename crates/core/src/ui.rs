//! Labels the window shows, in both languages.
//!
//! The window is one HTML file with its labels written into it. That made the product
//! Chinese-only no matter what `OPENCLICKY_LANG` said, because the language never reached
//! the view. These are the static labels; text the app builds at runtime is a separate
//! pass, because it carries values and needs formatting rather than a lookup.
use crate::error::Lang;

/// Every label, in the order the window uses them. `key` is what the HTML carries.
pub const KEYS: &[&str] = &[
    "settings",
    "config_fix_hint",
    "base_url_placeholder",
    "ask_placeholder",
    "goal_placeholder",
    "listening",
    "config_broken",
    "open_accessibility",
    "reload_config",
    "start_here",
    "paste_key",
    "key_for_address",
    "key_storage_note",
    "fetch_models",
    "fetch_first",
    "save_and_start",
    "permissions_three",
    "permissions_hint",
    "recheck",
    "memory",
    "memory_hint",
    "memory_over_budget",
    "remember",
    "remember_placeholder",
    "forget_placeholder",
    "forget",
    "routines",
    "routine_hint",
    "routine_add",
    "routine_spec_placeholder",
    "routine_goal_placeholder",
    "routine_on",
    "routine_off",
    "routine_delete",
    "routine_paused",
    "self_check",
    "self_check_hint",
    "wipe_data",
    "wipe_confirm",
    "wipe_hint",
    "wipe_done",
    "send",
    "stop",
    "answer",
    "plan",
    "selftest",
    "usage",
    "tasks",
    "placeholder",
    "dispatch",
    "no_tasks",
    "approval_hint",
    "approval_hidden",
    "tool_risk",
    "undoable",
    "not_undoable",
    "approve",
    "deny",
    "waiting_answer",
    "answer_here",
    "waiting_since",
    "state",
    "task_waiting",
    "not_finished",
    "task_unverified",
    "details",
    "cancel",
    "needs_you",
    "origin_loading",
    "origin",
    "origin_task",
    "screen",
    "strokes",
    "no_model",
    "request_to",
    "today_usage",
    "today_tokens",
    "today_tokens_none",
    "about_questions",
    "blocked",
    "missing_permission",
    "ask_mic",
    "open_settings",
    "requested",
    "requested_allow",
    "collapse",
    "connecting",
    "choose_model",
    "found_models",
    "verified_model",
    "to_encrypted",
    "dictation",
    "dictate_goal",
    "you_said",
    "task_needs_tool",
    "plan_created",
    "accessibility",
    "screen_recording",
    "microphone",
];

pub fn label(key: &str, lang: Lang) -> &'static str {
    match (key, lang) {
        ("config_fix_hint", Lang::Zh) => "改好之后点上面的按钮：",
        ("config_fix_hint", Lang::En) => "Fix it, then press the button above:",
        ("base_url_placeholder", Lang::Zh) => "服务地址，留空用官方地址",
        ("base_url_placeholder", Lang::En) => "Service address; leave blank for the official one",
        ("ask_placeholder", Lang::Zh) => "问点什么，或按住 Ctrl+Alt+Space 说话",
        ("ask_placeholder", Lang::En) => "Ask something, or hold Ctrl+Alt+Space and speak",
        ("goal_placeholder", Lang::Zh) => "例如：把桌面上的三张截图整理成一个清单",
        ("goal_placeholder", Lang::En) => "For example: turn the three screenshots on my desktop into a checklist",
        ("listening", Lang::Zh) => "正在听…",
        ("listening", Lang::En) => "Listening…",
        ("settings", Lang::Zh) => "设置",
        ("settings", Lang::En) => "Settings",
        ("config_broken", Lang::Zh) => "配置有问题",
        ("config_broken", Lang::En) => "The config has a problem",
        ("open_accessibility", Lang::Zh) => "打开辅助功能设置",
        ("open_accessibility", Lang::En) => "Open accessibility settings",
        ("reload_config", Lang::Zh) => "重新读取配置",
        ("reload_config", Lang::En) => "Reload the config",
        ("start_here", Lang::Zh) => "三步开始",
        ("start_here", Lang::En) => "Three steps",
        ("key_storage_note", Lang::Zh) => "放在系统钥匙串里；钥匙串不可用时才会退到本机的 secrets.enc，那是一层混淆，不是加密。",
        ("key_storage_note", Lang::En) => "It goes in the system keychain. Only when that is unavailable does it fall back to secrets.enc on this machine, which is obfuscation rather than encryption.",
        ("paste_key", Lang::Zh) => "粘贴你自己的 API key",
        ("paste_key", Lang::En) => "Paste your own API key",
        ("key_for_address", Lang::Zh) => "服务地址已更改。请为新地址输入 API 密钥。",
        ("key_for_address", Lang::En) => "The service address changed. Enter an API key for the new address.",
        ("fetch_models", Lang::Zh) => "拉取模型",
        ("fetch_models", Lang::En) => "Fetch models",
        ("fetch_first", Lang::Zh) => "先拉取模型",
        ("fetch_first", Lang::En) => "Fetch models first",
        ("save_and_start", Lang::Zh) => "保存并开始",
        ("save_and_start", Lang::En) => "Save and start",
        ("permissions_three", Lang::Zh) => "打开这三项系统权限",
        ("permissions_three", Lang::En) => "Turn on these three permissions",
        ("permissions_hint", Lang::Zh) => "缺哪项就点哪项；改完回到这里会自动刷新。",
        ("permissions_hint", Lang::En) => {
            "Click the one that is missing; coming back here refreshes it."
        }
        ("memory", Lang::Zh) => "它记住的事",
        ("memory", Lang::En) => "What it remembers",
        ("memory_over_budget", Lang::Zh) => "偏好已经超过预算。不会截断，模型仍然读到全部；只有项目记录会被折叠。",
        ("memory_over_budget", Lang::En) => "Preferences are over budget. Nothing is truncated and the model still reads all of them; only project facts get folded.",
        ("memory_hint", Lang::Zh) => "这里写的会进每一轮的提示词。写一句就记一句，重复的不会记两次。",
        ("memory_hint", Lang::En) => "What is here goes into every turn's prompt. One line at a time; a repeated line is stored once.",
        ("remember_placeholder", Lang::Zh) => "说短一点",
        ("remember_placeholder", Lang::En) => "Keep it short",
        ("forget_placeholder", Lang::Zh) => "关键词",
        ("forget_placeholder", Lang::En) => "A keyword",
        ("remember", Lang::Zh) => "记住",
        ("remember", Lang::En) => "Remember",
        ("forget", Lang::Zh) => "忘掉",
        ("forget", Lang::En) => "Forget",
        ("routines", Lang::Zh) => "定时任务",
        ("routines", Lang::En) => "Scheduled tasks",
        ("routine_hint", Lang::Zh) => "写在下面，窗口开着的时候每分钟检查一次。连坏三次会停下；关掉再打开就把失败计数清零。",
        ("routine_hint", Lang::En) => "Add one below. The window checks every minute while it is open. Three failures in a row pause it; turning it off and on clears the streak.",
        ("routine_add", Lang::Zh) => "加一条",
        ("routine_add", Lang::En) => "Add",
        ("routine_spec_placeholder", Lang::Zh) => "例如：daily at 09:00",
        ("routine_spec_placeholder", Lang::En) => "For example: daily at 09:00",
        ("routine_goal_placeholder", Lang::Zh) => "例如：看今天的邮件",
        ("routine_goal_placeholder", Lang::En) => "For example: read today's mail",
        ("routine_on", Lang::Zh) => "开着",
        ("routine_on", Lang::En) => "On",
        ("routine_off", Lang::Zh) => "关掉",
        ("routine_off", Lang::En) => "Off",
        ("routine_delete", Lang::Zh) => "删除",
        ("routine_delete", Lang::En) => "Delete",
        ("routine_paused", Lang::Zh) => "已暂停：连续失败三次",
        ("routine_paused", Lang::En) => "paused: three failures in a row",
        ("self_check", Lang::Zh) => "运行自检",
        ("self_check", Lang::En) => "Run a self-check",
        ("self_check_hint", Lang::Zh) => "四项：屏幕录制、辅助功能、麦克风、模型。缺哪项这里会写清楚。",
        ("self_check_hint", Lang::En) => "Four things: screen recording, accessibility, microphone, model. This says which one is missing.",
        ("wipe_data", Lang::Zh) => "删除全部本机数据",
        ("wipe_data", Lang::En) => "Delete all local data",
        ("wipe_confirm", Lang::Zh) => "再点一次确认删除",
        ("wipe_confirm", Lang::En) => "Click again to confirm",
        ("wipe_hint", Lang::Zh) => "会删掉任务、工作区、日志、本地库和钥匙串里的 key。系统备份不在范围内。",
        ("wipe_hint", Lang::En) => "Removes tasks, workspace, logs, the local database and the keys in the keychain. System backups are out of scope.",
        ("wipe_done", Lang::Zh) => "删除完成",
        ("wipe_done", Lang::En) => "Deleted",
        ("recheck", Lang::Zh) => "重新检查",
        ("recheck", Lang::En) => "Check again",
        ("send", Lang::Zh) => "发送",
        ("send", Lang::En) => "Send",
        ("stop", Lang::Zh) => "停止",
        ("stop", Lang::En) => "Stop",
        ("answer", Lang::Zh) => "回答",
        ("answer", Lang::En) => "Answer",
        ("plan", Lang::Zh) => "标注计划",
        ("plan", Lang::En) => "Pointer plan",
        ("selftest", Lang::Zh) => "抓屏自检",
        ("selftest", Lang::En) => "Screen self-test",
        ("usage", Lang::Zh) => "用量",
        ("usage", Lang::En) => "Usage",
        ("tasks", Lang::Zh) => "任务",
        ("tasks", Lang::En) => "Tasks",
        ("placeholder", Lang::Zh) => "说一件事，或在这里写下来；需要你同意时会出现按钮",
        ("placeholder", Lang::En) => {
            "Say something, or type it here. A button appears when your approval is needed."
        }
        ("dispatch", Lang::Zh) => "交办",
        ("dispatch", Lang::En) => "Hand it over",
        ("no_tasks", Lang::Zh) => "还没有任务",
        ("no_tasks", Lang::En) => "No tasks yet",
        ("approval_hidden", Lang::Zh) => "…还有 {n} 个字符未显示",
        ("approval_hidden", Lang::En) => "…{n} more characters not shown",
        ("approval_hint", Lang::Zh) => "要动你的文件或对外发东西，需要你点头",
        ("approval_hint", Lang::En) => {
            "This touches your files or sends something out, so it needs your approval"
        }
        ("tool_risk", Lang::Zh) => "工具 {tool} · 风险 {risk}",
        ("tool_risk", Lang::En) => "Tool {tool} · risk {risk}",
        ("undoable", Lang::Zh) => "这一步可以撤销",
        ("undoable", Lang::En) => "This step can be undone",
        ("not_undoable", Lang::Zh) => "这一步不可撤销，请确认目标没错",
        ("not_undoable", Lang::En) => "This step cannot be undone. Check the target.",
        ("approve", Lang::Zh) => "同意",
        ("approve", Lang::En) => "Approve",
        ("deny", Lang::Zh) => "拒绝",
        ("deny", Lang::En) => "Deny",
        ("waiting_answer", Lang::Zh) => "它在等你回答",
        ("waiting_answer", Lang::En) => "It is waiting for your answer",
        ("answer_here", Lang::Zh) => "在这里回答",
        ("answer_here", Lang::En) => "Answer here",
        ("waiting_since", Lang::Zh) => "等待自 {since}",
        ("waiting_since", Lang::En) => "Waiting since {since}",
        ("state", Lang::Zh) => "状态 {state}",
        ("state", Lang::En) => "State {state}",
        ("task_waiting", Lang::Zh) => "在等你回答：{question}",
        ("task_waiting", Lang::En) => "Waiting for your answer: {question}",
        ("not_finished", Lang::Zh) => "这轮没跑完",
        ("not_finished", Lang::En) => "This turn did not finish",
        ("task_unverified", Lang::Zh) => "已完成，结果未经核实",
        ("task_unverified", Lang::En) => "Finished with an unverified result",
        ("details", Lang::Zh) => "详情",
        ("details", Lang::En) => "Details",
        ("cancel", Lang::Zh) => "取消",
        ("cancel", Lang::En) => "Cancel",
        ("needs_you", Lang::Zh) => "要你点头",
        ("needs_you", Lang::En) => "Needs you",
        ("origin_loading", Lang::Zh) => "来历：读取中…",
        ("origin_loading", Lang::En) => "From: loading…",
        ("origin", Lang::Zh) => "来历：{origin}",
        ("origin", Lang::En) => "From: {origin}",
        ("origin_task", Lang::Zh) => "来历：任务 {id}（{why}）",
        ("origin_task", Lang::En) => "From: task {id} ({why})",
        ("screen", Lang::Zh) => "屏幕 {screen}",
        ("screen", Lang::En) => "Screen {screen}",
        ("strokes", Lang::Zh) => "{n} 笔标记",
        ("strokes", Lang::En) => "{n} marks",
        ("no_model", Lang::Zh) => "未选择模型",
        ("no_model", Lang::En) => "no model selected",
        ("request_to", Lang::Zh) => "请求发给 {kind} @ {base}",
        ("request_to", Lang::En) => "Request goes to {kind} @ {base}",
        ("today_tokens", Lang::Zh) => "今日 token：输入 {input}、输出 {output}",
        ("today_tokens", Lang::En) => "Tokens today: {input} in, {output} out",
        ("today_tokens_none", Lang::Zh) => "今日 token：厂商未上报",
        ("today_tokens_none", Lang::En) => "Tokens today: not reported",
        ("today_usage", Lang::Zh) => "今日 {used}/{limit}（{percent}%）",
        ("today_usage", Lang::En) => "Today {used}/{limit} ({percent}%)",
        ("about_questions", Lang::Zh) => "· 约可问 {n} 次",
        ("about_questions", Lang::En) => "· about {n} questions left",
        ("blocked", Lang::Zh) => "· 已阻断",
        ("blocked", Lang::En) => "· blocked",
        ("missing_permission", Lang::Zh) => "缺 {name}",
        ("missing_permission", Lang::En) => "Missing {name}",
        ("ask_mic", Lang::Zh) => "请求麦克风授权",
        ("ask_mic", Lang::En) => "Request microphone access",
        ("open_settings", Lang::Zh) => "打开系统设置",
        ("open_settings", Lang::En) => "Open system settings",
        ("requested", Lang::Zh) => "已向系统请求…",
        ("requested", Lang::En) => "Asked the system…",
        ("requested_allow", Lang::Zh) => "已向系统请求，请在弹框里允许",
        ("requested_allow", Lang::En) => "Asked the system. Allow it in the dialog.",
        ("collapse", Lang::Zh) => "收起设置",
        ("collapse", Lang::En) => "Collapse settings",
        ("connecting", Lang::Zh) => "正在连接…",
        ("connecting", Lang::En) => "Connecting…",
        ("choose_model", Lang::Zh) => "选择支持图片的对话模型",
        ("choose_model", Lang::En) => "Choose a chat model that accepts images",
        ("found_models", Lang::Zh) => "找到 {n} 个模型。看屏需要视觉模型，语音输入还需要转写服务。",
        ("found_models", Lang::En) => {
            "Found {n} models. Screen questions need vision. Voice input also needs transcription."
        }
        ("verified_model", Lang::Zh) => "已保存 {model}。还未测试看屏和语音。",
        ("verified_model", Lang::En) => "Saved {model}. Vision and speech are still untested.",
        ("to_encrypted", Lang::Zh) => "改为存到加密文件",
        ("to_encrypted", Lang::En) => "Store it in the encrypted file",
        ("dictate_goal", Lang::Zh) => "听写目标",
        ("dictate_goal", Lang::En) => "Dictate the task",
        ("dictation", Lang::Zh) => "听写：{text}",
        ("dictation", Lang::En) => "Dictation: {text}",
        ("you_said", Lang::Zh) => "你说：{text}",
        ("you_said", Lang::En) => "You said: {text}",
        ("task_needs_tool", Lang::Zh) => "任务 {id} 要用 {tool}",
        ("task_needs_tool", Lang::En) => "Task {id} wants to use {tool}",
        ("plan_created", Lang::Zh) => "已生成标注计划 {plan}",
        ("accessibility", Lang::Zh) => "辅助功能",
        ("accessibility", Lang::En) => "accessibility",
        ("screen_recording", Lang::Zh) => "屏幕录制",
        ("screen_recording", Lang::En) => "screen recording",
        ("microphone", Lang::Zh) => "麦克风",
        ("microphone", Lang::En) => "microphone",
        ("plan_created", Lang::En) => "Pointer plan {plan} generated",
        (_, Lang::Zh) => "（缺少文案）",
        (_, Lang::En) => "(missing label)",
    }
}

/// The whole table for one language, as key/value pairs the window can index.
pub fn table(lang: Lang) -> Vec<(&'static str, &'static str)> {
    KEYS.iter().map(|k| (*k, label(k, lang))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_both_languages_and_they_differ() {
        for key in KEYS {
            let zh = label(key, Lang::Zh);
            let en = label(key, Lang::En);
            // The sentinels differ per language, so both are named: checking only the
            // English one let a missing Chinese arm through.
            assert_ne!(zh, "（缺少文案）", "{key} has no Chinese label");
            assert_ne!(en, "(missing label)", "{key} has no English label");
            assert_ne!(
                zh, en,
                "{key}: the English label is a copy of the Chinese one"
            );
        }
    }

    /// The placeholders are the contract: a label whose English arm drops `{n}` renders
    /// the number nowhere, and nothing else would notice.
    #[test]
    fn both_arms_carry_the_same_placeholders() {
        fn names(text: &str) -> Vec<&str> {
            text.match_indices('{')
                .filter_map(|(i, _)| text[i + 1..].split('}').next())
                .collect()
        }
        for key in KEYS {
            // Sorted, because `t()` substitutes by name: a translation may reorder them.
            let mut zh = names(label(key, Lang::Zh));
            let mut en = names(label(key, Lang::En));
            zh.sort_unstable();
            en.sort_unstable();
            assert_eq!(
                zh, en,
                "{key}: the two arms do not take the same placeholders"
            );
        }
    }

    #[test]
    fn the_table_is_the_keys_the_window_asks_for() {
        assert_eq!(table(Lang::En).len(), KEYS.len());
        assert!(table(Lang::En)
            .iter()
            .any(|(k, v)| *k == "send" && *v == "Send"));
    }
}
