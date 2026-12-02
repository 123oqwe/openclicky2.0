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
    "config_broken",
    "open_accessibility",
    "reload_config",
    "start_here",
    "paste_key",
    "fetch_models",
    "fetch_first",
    "save_and_start",
    "permissions_three",
    "permissions_hint",
    "recheck",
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
];

pub fn label(key: &str, lang: Lang) -> &'static str {
    match (key, lang) {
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
        ("paste_key", Lang::Zh) => "粘贴你自己的 API key",
        ("paste_key", Lang::En) => "Paste your own API key",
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

    #[test]
    fn the_table_is_the_keys_the_window_asks_for() {
        assert_eq!(table(Lang::En).len(), KEYS.len());
        assert!(table(Lang::En)
            .iter()
            .any(|(k, v)| *k == "send" && *v == "Send"));
    }
}
