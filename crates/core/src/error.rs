use std::borrow::Cow;
use std::fmt::Display;

use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    ScreenRecording,
    Microphone,
    Accessibility,
}

impl Permission {
    pub fn label(self) -> &'static str {
        self.label_in(Lang::Zh)
    }

    /// The name a person reads in a system-settings dialog. Reusing the Chinese label
    /// inside an English sentence produced `The 麦克风 permission ...`.
    pub fn label_in(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Permission::ScreenRecording, Lang::Zh) => "屏幕录制",
            (Permission::Microphone, Lang::Zh) => "麦克风",
            (Permission::Accessibility, Lang::Zh) => "辅助功能",
            (Permission::ScreenRecording, Lang::En) => "screen recording",
            (Permission::Microphone, Lang::En) => "microphone",
            (Permission::Accessibility, Lang::En) => "accessibility",
        }
    }
}

/// Errors are part of the contract: every variant maps to a stable `code()`
/// and a user facing Chinese message. See docs/02-sdd.md §13.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum Error {
    #[error("no api key configured")]
    NoApiKey,
    #[error("provider rejected the credentials")]
    AuthFailed,
    #[error("provider blocked the request by region")]
    RegionBlocked,
    #[error("missing permission: {0:?}")]
    NoPermission(Permission),
    #[error("no model available")]
    NoModel,
    /// The user stopped the turn. Not a failure: it is what they asked for, and a
    /// cancelled round is not metered. `#90`.
    #[error("cancelled")]
    Cancelled,

    #[error("rate limited")]
    RateLimited { retry_after: Option<f64> },
    #[error("provider outage")]
    Outage,
    #[error("timed out")]
    Timeout,
    #[error("network error: {0}")]
    Network(String),

    #[error("recording too short")]
    TooShort,
    #[error("empty audio")]
    EmptyAudio,
    #[error("bad request")]
    BadRequest(Reason),
    #[error("budget exhausted")]
    BudgetExhausted,
    #[error("task queue is full")]
    QueueFull,
    #[error("policy denied")]
    PolicyDenied(Reason),

    #[error("invalid state transition: {0}")]
    State(String),
    #[error("storage error: {0}")]
    Store(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("{0}. Could not confirm the previous key.")]
    ProviderRecoveryUnconfirmed(#[source] Box<Error>),
    #[error("internal error: {0}")]
    Internal(String),
}

/// The reason a request was refused, held in both languages.
///
/// The payload used to be a `String` built at the call site, so a Chinese literal
/// froze into the error and the English UI printed `This needs your approval:
/// 不允许绝对路径`. Holding both texts and choosing at render time is what makes
/// `user_message_in(Lang::En)` speak for the reader rather than for whoever built
/// the error. `From<String>` exists for purely technical payloads (a scheme name,
/// an URL fragment) that read the same in every language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    zh: Cow<'static, str>,
    en: Cow<'static, str>,
}

impl Reason {
    pub fn new(zh: &'static str, en: &'static str) -> Self {
        Self {
            zh: Cow::Borrowed(zh),
            en: Cow::Borrowed(en),
        }
    }

    /// Both texts carry one `{}`; `value` is written into each, so the fact and the
    /// sentence around it stay translated together.
    pub fn arg(zh: &'static str, en: &'static str, value: impl Display) -> Self {
        Self::args(zh, en, &[&value as &dyn Display])
    }

    /// Each `{}` takes the next value, left to right, in both languages.
    pub fn args(zh: &'static str, en: &'static str, values: &[&dyn Display]) -> Self {
        fn fill(template: &str, values: &[&dyn Display]) -> String {
            let mut out = String::with_capacity(template.len());
            let mut rest = template;
            let mut values = values.iter();
            while let Some(at) = rest.find("{}") {
                out.push_str(&rest[..at]);
                match values.next() {
                    Some(value) => out.push_str(&value.to_string()),
                    None => out.push_str("{}"),
                }
                rest = &rest[at + 2..];
            }
            out.push_str(rest);
            out
        }
        Self {
            zh: Cow::Owned(fill(zh, values)),
            en: Cow::Owned(fill(en, values)),
        }
    }

    pub fn in_lang(&self, lang: Lang) -> &str {
        match lang {
            Lang::Zh => self.zh.as_ref(),
            Lang::En => self.en.as_ref(),
        }
    }
}

impl Reason {
    /// Both halves already built, because the value inside them needed the language
    /// to build it. `new` takes literals; this takes what a caller computed.
    pub fn owned(zh: impl Into<Cow<'static, str>>, en: impl Into<Cow<'static, str>>) -> Self {
        Self {
            zh: zh.into(),
            en: en.into(),
        }
    }
}

impl From<&str> for Reason {
    fn from(text: &str) -> Self {
        Self {
            zh: Cow::Owned(text.to_owned()),
            en: Cow::Owned(text.to_owned()),
        }
    }
}

impl From<String> for Reason {
    fn from(text: String) -> Self {
        Self {
            zh: Cow::Owned(text.clone()),
            en: Cow::Owned(text),
        }
    }
}

/// The language the person reading the error is in. Chinese is the default this
/// product ships in; English is here because the strings are already written once
/// and translating them later means touching every arm again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    Zh,
    En,
}

impl Lang {
    /// `OPENCLICKY_LANG=en` is the whole switch for now. There is no settings UI:
    /// the strings are translated, the picker is not built.
    pub fn parse(value: &str) -> Lang {
        match value.trim().to_lowercase().as_str() {
            "en" | "en-us" | "en-gb" | "english" => Lang::En,
            _ => Lang::Zh,
        }
    }

    /// The lookup is a parameter so a test can prove the hookup without mutating the
    /// process environment, which is global and racy under a parallel test runner.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Lang {
        get("OPENCLICKY_LANG")
            .map(|v| Lang::parse(&v))
            .unwrap_or_default()
    }

    pub fn from_env() -> Lang {
        Self::from_lookup(|k| std::env::var(k).ok())
    }
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Error::NoApiKey => "E_NO_KEY",
            Error::AuthFailed => "E_AUTH",
            Error::RegionBlocked => "E_REGION",
            Error::Cancelled => "E_CANCELLED",
            Error::NoPermission(_) => "E_PERM",
            Error::NoModel => "E_MODEL",
            Error::RateLimited { .. } => "E_RATE",
            Error::Outage => "E_OUTAGE",
            Error::Timeout => "E_TIMEOUT",
            Error::Network(_) => "E_NET",
            Error::TooShort => "E_SHORT",
            Error::EmptyAudio => "E_EMPTY_AUDIO",
            Error::BadRequest(_) => "E_BAD_REQ",
            Error::BudgetExhausted => "E_BUDGET",
            Error::QueueFull => "E_QUEUE",
            Error::PolicyDenied(_) => "E_POLICY",
            Error::State(_) => "E_STATE",
            Error::Store(_) => "E_STORE",
            Error::Protocol(_) => "E_PROTOCOL",
            Error::Io(_) | Error::ProviderRecoveryUnconfirmed(_) => "E_IO",
            Error::Internal(_) => "E_INTERNAL",
        }
    }

    pub fn user_message(&self) -> String {
        self.user_message_in(Lang::from_env())
    }

    /// The same list in English. Adding a variant without adding it here is a compile
    /// error on the `match`, which is the point of keeping both arms in one place.
    pub fn user_message_in(&self, lang: Lang) -> String {
        let zh = matches!(lang, Lang::Zh);
        match self {
            Error::Cancelled if zh => "这一轮已经停了，不计费。".into(),
            Error::Cancelled => "This turn was stopped. Nothing was charged.".into(),
            Error::NoApiKey if zh => {
                "还没有配置 API key。打开设置 → 模型，填入你自己的密钥。".into()
            }
            Error::NoApiKey => "No API key yet. Open settings, then models, then paste your own key.".into(),
            Error::AuthFailed if zh => "密钥被拒绝了，请在设置里更新。".into(),
            Error::AuthFailed => "The key was rejected. Update it in settings.".into(),
            Error::RegionBlocked if zh => {
                "上游按地区拦截了这个请求。换一个 provider，或改用本地兼容端点。".into()
            }
            Error::RegionBlocked => {
                "The upstream blocked this request by region. Try another provider, or a local compatible endpoint.".into()
            }
            Error::NoPermission(p) if zh => format!(
                "缺少「{}」权限。在系统设置里打开它，然后回到 OpenClicky。",
                p.label_in(lang)
            ),
            Error::NoPermission(p) => format!(
                "The {} permission is missing. Turn it on in system settings, then come back to OpenClicky.",
                p.label_in(lang)
            ),
            Error::NoModel if zh => "没有可用的模型。打开设置 → 模型，选一个。".into(),
            Error::NoModel => "No model is available. Open settings, then models, and pick one.".into(),
            Error::RateLimited { .. } if zh => "请求太频繁了，请过一会儿再试。".into(),
            Error::RateLimited { .. } => "Too many requests. Try again in a moment.".into(),
            Error::Outage if zh => "模型服务暂时不可用。".into(),
            Error::Outage => "The model service is temporarily unavailable.".into(),
            Error::Timeout if zh => "这次超时了。".into(),
            Error::Timeout => "This one timed out.".into(),
            Error::Network(e) if zh => format!("网络连不上：{e}"),
            Error::Network(e) => format!("Cannot reach the network: {e}"),
            Error::TooShort if zh => "按住的时间太短了。".into(),
            Error::TooShort => "That press was too short.".into(),
            Error::EmptyAudio if zh => "没听到声音。检查一下麦克风。".into(),
            Error::EmptyAudio => "No audio came through. Check the microphone.".into(),
            Error::BadRequest(m) if zh => format!("请求有问题：{}", m.in_lang(lang)),
            Error::BadRequest(m) => format!("The request was rejected: {}", m.in_lang(lang)),
            Error::BudgetExhausted if zh => {
                "今天的额度用完了。可以在设置里临时提额，或等明天恢复。".into()
            }
            Error::BudgetExhausted => {
                "Today's budget is spent. Raise it temporarily in settings, or wait until tomorrow.".into()
            }
            Error::QueueFull if zh => "同时跑的任务太多了。等一件办完再交办下一件。".into(),
            Error::QueueFull => "Too many tasks are running. Wait for one to finish before starting another.".into(),
            Error::PolicyDenied(m) if zh => format!("这个操作需要你确认：{}", m.in_lang(lang)),
            Error::PolicyDenied(m) => format!("This needs your approval: {}", m.in_lang(lang)),
            Error::State(m) if zh => format!("内部状态异常（{m}）。已经记录下来了。"),
            Error::State(m) => format!("Internal state error ({m}). It has been logged."),
            Error::Store(m) if zh => format!("本地存储出错了：{m}"),
            Error::Store(m) => format!("Local storage failed: {m}"),
            Error::Protocol(m) if zh => format!("模型返回了看不懂的内容：{m}"),
            Error::Protocol(m) => format!("The model returned something unreadable: {m}"),
            Error::Io(m) if zh => format!("文件读写失败：{m}"),
            Error::Io(m) => format!("File access failed: {m}"),
            Error::ProviderRecoveryUnconfirmed(cause) if zh => format!(
                "{}。无法确认是否已恢复原密钥。请在设置中核对服务商和密钥，然后重试。",
                cause.user_message_in(lang)
            ),
            Error::ProviderRecoveryUnconfirmed(cause) => format!(
                "{}. Could not confirm the previous key. Check the provider and key in Settings before retrying.",
                cause.user_message_in(lang)
            ),
            Error::Internal(m) if zh => format!("内部错误：{m}"),
            Error::Internal(m) => format!("Internal error: {m}"),
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Error::RateLimited { .. } | Error::Outage | Error::Timeout | Error::Network(_)
        )
    }
}

/// The codes a task can end with, other than the `E_*` ones `Error::code` already returns.
///
/// `Error::code` is closed by construction: a new variant will not compile without its
/// string. These were free string literals at fourteen call sites, so `waiting_timeout`
/// written as `waiting-timeout` compiled, reached the row, and showed the user a code no
/// branch matched.
///
/// One macro defines the variants, their strings and the list, so a variant cannot exist
/// without appearing in `all()`. A hand-written list beside the enum was the first version
/// of this, and it could not catch the one mistake that matters — a new variant the list
/// forgot.
macro_rules! task_codes {
    ($($variant:ident => $text:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum TaskCode {
            $($variant),+
        }

        impl TaskCode {
            pub fn as_str(self) -> &'static str {
                match self {
                    $(TaskCode::$variant => $text),+
                }
            }

            /// Every code, from the same declaration that made the variants.
            pub fn all() -> &'static [TaskCode] {
                &[$(TaskCode::$variant),+]
            }
        }
    };
}

task_codes! {
    Denied => "denied",
    WaitingTimeout => "waiting_timeout",
    Interrupted => "interrupted",
    NeverStarted => "never_started",
    Unreadable => "unreadable",
    NoEvidence => "no_evidence",
    UnknownTool => "unknown_tool",
    TooManySteps => "too_many_steps",
    Budget => "budget",
    Permission => "permission",
    Loop => "loop",
    Http => "http",
    TooLarge => "too_large",
    Exit => "exit",
}

#[cfg(test)]
mod lang_tests {
    use super::{Error, Lang, Permission, Reason, TaskCode};

    fn every_variant() -> Vec<Error> {
        vec![
            Error::Cancelled,
            Error::NoApiKey,
            Error::AuthFailed,
            Error::RegionBlocked,
            Error::NoModel,
            Error::NoPermission(Permission::Microphone),
            Error::NoPermission(Permission::ScreenRecording),
            Error::NoPermission(Permission::Accessibility),
            Error::RateLimited { retry_after: None },
            Error::Outage,
            Error::Timeout,
            Error::Network("connection refused".into()),
            Error::TooShort,
            Error::EmptyAudio,
            Error::BadRequest("bad".into()),
            Error::BudgetExhausted,
            Error::QueueFull,
            Error::PolicyDenied("write".into()),
            Error::State("odd".into()),
            Error::Store("disk".into()),
            Error::Protocol("garbage".into()),
            Error::Io("denied".into()),
            Error::ProviderRecoveryUnconfirmed(Box::new(Error::Io("denied".into()))),
            Error::Internal("bug".into()),
        ]
    }

    #[test]
    fn chinese_is_the_default_language() {
        assert_eq!(Lang::default(), Lang::Zh);
        assert_eq!(Lang::parse(""), Lang::Zh);
        assert_eq!(Lang::parse("zh-CN"), Lang::Zh);
        assert_eq!(Lang::parse("EN"), Lang::En);
        assert_eq!(Lang::parse(" en-gb "), Lang::En);
    }

    #[test]
    fn the_environment_is_read_under_the_documented_name() {
        assert_eq!(
            Lang::from_lookup(|k| Some("en".into()).filter(|_| k == "OPENCLICKY_LANG")),
            Lang::En
        );
        assert_eq!(Lang::from_lookup(|_| None), Lang::Zh);
        assert_eq!(
            Lang::from_lookup(|k| Some("zh-CN".into()).filter(|_| k == "OPENCLICKY_LANG")),
            Lang::Zh
        );
        assert_eq!(
            Lang::from_lookup(|k| Some("en".into()).filter(|_| k == "LANG")),
            Lang::Zh,
            "only the documented variable name switches the language"
        );
    }

    #[test]
    fn the_task_codes_are_a_closed_set() {
        // The macro generates the variants and `all()` together, so completeness is a
        // property of the declaration. What this pins is the *mapping*: a string that
        // drifts, duplicates another, or stops matching what the window expects fails here.
        let expected = [
            "denied",
            "waiting_timeout",
            "interrupted",
            "never_started",
            "unreadable",
            "no_evidence",
            "unknown_tool",
            "too_many_steps",
            "budget",
            "permission",
            "loop",
            "http",
            "too_large",
            "exit",
        ];
        let actual: Vec<&str> = TaskCode::all().iter().map(|c| c.as_str()).collect();
        assert_eq!(
            actual, expected,
            "the code set is what the window matches on"
        );
        for code in &actual {
            assert!(
                code.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "{code} is not the snake_case the window matches on"
            );
        }
    }

    #[test]
    fn every_message_is_written_in_both_languages() {
        for e in every_variant() {
            assert!(
                e.user_message_in(Lang::Zh) != e.user_message_in(Lang::En),
                "{}: the English arm is a copy of the Chinese one",
                e.code()
            );
        }
    }

    /// The payload is a fact with a sentence around it, and both have to arrive in
    /// the reader's language. `Reason` is what carries the two halves; the call
    /// sites used to freeze whichever one they were written in.
    #[test]
    fn the_reason_travels_in_both_languages() {
        let plain = Error::PolicyDenied(Reason::new(
            "不允许绝对路径",
            "absolute paths are not allowed",
        ));
        assert_eq!(
            plain.user_message_in(Lang::En),
            "This needs your approval: absolute paths are not allowed"
        );
        assert_eq!(
            plain.user_message_in(Lang::Zh),
            "这个操作需要你确认：不允许绝对路径"
        );

        // The fact and its sentence are translated together, so an English reader
        // does not get "no such file: 报告.pdf" inverted into Chinese scaffolding.
        let filled = Error::BadRequest(Reason::arg(
            "文件不存在：{}",
            "no such file: {}",
            "report.pdf",
        ));
        assert_eq!(
            filled.user_message_in(Lang::En),
            "The request was rejected: no such file: report.pdf"
        );
        assert_eq!(
            filled.user_message_in(Lang::Zh),
            "请求有问题：文件不存在：report.pdf"
        );

        // Two facts, two placeholders, in order, in both languages.
        let pair = Error::PolicyDenied(Reason::args(
            "{} 解析到 {}",
            "{} resolves to {}",
            &[&"example.com", &"10.0.0.7"],
        ));
        assert_eq!(
            pair.user_message_in(Lang::En),
            "This needs your approval: example.com resolves to 10.0.0.7"
        );
        assert!(pair
            .user_message_in(Lang::Zh)
            .contains("example.com 解析到 10.0.0.7"));

        // When the value inside the sentence had to be built per language, the caller
        // hands both halves over finished instead of interpolating one into both.
        let borrowed = Reason::owned(
            format!("模型 {} 不认识", "gpt-5"),
            format!("the model {} is not known", "gpt-5"),
        );
        assert_eq!(borrowed.in_lang(Lang::Zh), "模型 gpt-5 不认识");
        assert_eq!(borrowed.in_lang(Lang::En), "the model gpt-5 is not known");

        // A technical payload that reads the same in every language keeps two copies
        // of the same text rather than losing the second field.
        let technical = Error::BadRequest("scheme not allowed: gopher".into());
        assert!(technical
            .user_message_in(Lang::En)
            .contains("scheme not allowed: gopher"));
        assert!(technical
            .user_message_in(Lang::Zh)
            .contains("scheme not allowed: gopher"));
    }
}
