//! Configuration: TOML on disk, unknown fields preserved, validated on load.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

use crate::error::{Error, Lang, Reason, Result};

pub const CONFIG_VERSION: u32 = 1;

/// One problem with the config file, named by the field it is about.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigIssue {
    pub field: &'static str,
    pub message: Reason,
}

impl ConfigIssue {
    pub fn new(field: &'static str, message: Reason) -> Self {
        Self { field, message }
    }

    /// `provider.base_url: has to start with http(s)`. The field is part of the
    /// line on purpose: the banner has one row per problem and the row has to say
    /// where to look.
    pub fn text_in(&self, lang: Lang) -> String {
        format!("{}: {}", self.field, self.message.in_lang(lang))
    }

    pub fn text(&self) -> String {
        self.text_in(Lang::from_env())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub config_version: u32,
    pub provider: ProviderConfig,
    pub voice: VoiceConfig,
    pub shortcuts: Shortcuts,
    pub budget: BudgetConfig,
    pub tools: ToolsConfig,
    pub privacy: PrivacyConfig,
    pub ui: UiConfig,
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_version: CONFIG_VERSION,
            provider: ProviderConfig::default(),
            voice: VoiceConfig::default(),
            shortcuts: Shortcuts::default(),
            budget: BudgetConfig::default(),
            tools: ToolsConfig::default(),
            privacy: PrivacyConfig::default(),
            ui: UiConfig::default(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub base_url: String,
    pub chat_model: String,
    pub fast_model: String,
    pub deep_model: String,
    pub stt_model: String,
    pub tts_voice: String,
    pub stt_base_url: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    Openai,
    Anthropic,
    OpenaiCompatible,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::Openai => "openai",
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::OpenaiCompatible => "openai_compatible",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            ProviderKind::Openai => "https://api.openai.com/v1",
            ProviderKind::Anthropic => "https://api.anthropic.com/v1",
            ProviderKind::OpenaiCompatible => "http://localhost:1234/v1",
        }
    }
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            kind: ProviderKind::Openai,
            base_url: ProviderKind::Openai.default_base_url().to_string(),
            chat_model: String::new(),
            fast_model: String::new(),
            deep_model: String::new(),
            stt_model: "whisper-1".into(),
            tts_voice: "alloy".into(),
            stt_base_url: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VoiceConfig {
    pub captions: bool,
    pub speech_speed: f32,
    pub max_answer_tokens: u32,
    pub language: String,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            captions: true,
            speech_speed: 1.0,
            max_answer_tokens: 700,
            language: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Shortcuts {
    pub talk: String,
    pub dictation: String,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            talk: "control+alt".into(),
            dictation: "fn+control".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BudgetConfig {
    pub daily_units: f64,
    pub monthly_units: f64,
    pub weights: Weights,
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            daily_units: 200.0,
            monthly_units: 3000.0,
            weights: Weights::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Weights {
    pub voice: f64,
    pub dictation: f64,
    pub agent_step: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            voice: 1.0,
            dictation: 0.5,
            agent_step: 3.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ToolsConfig {
    pub shell: bool,
    pub allow_private_network: bool,
    /// Hosts whose external calls skip the approval prompt. Empty means every
    /// external call asks.
    pub allow_domains: Vec<String>,
    pub workspace: String,
    pub max_steps: u32,
}

impl Default for ToolsConfig {
    fn default() -> Self {
        Self {
            shell: false,
            allow_private_network: false,
            allow_domains: Vec::new(),
            workspace: String::new(),
            max_steps: 30,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PrivacyConfig {
    pub debug_allow_text: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UiConfig {
    pub cursor_color: String,
    pub hide_cursor_when_idle: bool,
    pub interface_language: String,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            cursor_color: "#ffd166".into(),
            hide_cursor_when_idle: false,
            interface_language: "zh".into(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path).map_err(|e| Error::Io(e.to_string()))?;
        let cfg: Config = toml::from_str(&raw)
            .map_err(|e| Error::BadRequest(format!("config.toml: {e}").into()))?;
        Ok(cfg)
    }

    pub fn load_for_provider(path: &Path, expected: &ProviderConfig) -> Result<Self> {
        let current = Self::load(path)?;
        if &current.provider != expected {
            return Err(Error::BadRequest(Reason::new(
                "服务商设置已更改。请重新运行命令，或从系统托盘退出并重新打开 OpenClicky，核对服务地址和模型。",
                "Provider settings changed. Run the command again or choose Quit (退出) in the tray and reopen OpenClicky. Check the service address and model.",
            )));
        }
        Ok(current)
    }

    pub fn from_toml(raw: &str) -> Result<Self> {
        toml::from_str(raw).map_err(|e| Error::BadRequest(format!("config.toml: {e}").into()))
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// Atomic save: write temp then rename, so a crash never truncates config.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| Error::Io(e.to_string()))?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, self.to_toml()).map_err(|e| Error::Io(e.to_string()))?;
        std::fs::rename(&tmp, path).map_err(|e| Error::Io(e.to_string()))
    }

    /// Everything wrong with this config, named by the field it is about.
    ///
    /// The banner used to receive finished sentences, which left the shell matching
    /// prose to find the line it could act on. A field name is stable across
    /// languages; a sentence is not (#49).
    pub fn issues(&self) -> Vec<ConfigIssue> {
        let mut issues = Vec::new();
        // Both checks read the value the client will use. Trimming first accepted
        // `" https://x"`, which the request path does not trim, so the banner went
        // quiet about a URL that fails on the first call.
        if self.provider.base_url.trim().is_empty() {
            issues.push(ConfigIssue::new(
                "provider.base_url",
                Reason::new("不能为空", "cannot be empty"),
            ));
        }
        if !self.provider.base_url.starts_with("http") {
            issues.push(ConfigIssue::new(
                "provider.base_url",
                Reason::new("必须以 http(s) 开头", "has to start with http(s)"),
            ));
        }
        if self.provider.chat_model.trim().is_empty() {
            issues.push(ConfigIssue::new(
                "provider.chat_model",
                Reason::new(
                    "还没有选模型（设置 → 模型）",
                    "no model is chosen yet (Settings, then models)",
                ),
            ));
        }
        if !(0.5..=1.5).contains(&self.voice.speech_speed) {
            issues.push(ConfigIssue::new(
                "voice.speech_speed",
                Reason::new("必须在 0.5 到 1.5 之间", "has to be between 0.5 and 1.5"),
            ));
        }
        for (field, units) in [
            ("budget.daily_units", self.budget.daily_units),
            ("budget.monthly_units", self.budget.monthly_units),
        ] {
            if units <= 0.0 {
                issues.push(ConfigIssue::new(
                    field,
                    Reason::new("必须大于 0", "has to be greater than 0"),
                ));
            }
        }
        for (field, binding) in [
            ("shortcuts.talk", &self.shortcuts.talk),
            ("shortcuts.dictation", &self.shortcuts.dictation),
        ] {
            if let Err(Error::BadRequest(cause)) = crate::hotkey::Binding::parse(binding) {
                // The parser's reason is already written in both languages, so the
                // banner keeps saying which key was wrong instead of only that
                // something was.
                issues.push(ConfigIssue::new(
                    field,
                    Reason::owned(
                        format!("快捷键 {binding:?} 无效：{}", cause.in_lang(Lang::Zh)),
                        format!(
                            "{} is not a valid shortcut: {}",
                            binding,
                            cause.in_lang(Lang::En)
                        ),
                    ),
                ));
            }
        }
        issues
    }

    pub fn effective_model(&self, tier: crate::router::Tier) -> String {
        match tier {
            crate::router::Tier::Deep if !self.provider.deep_model.is_empty() => {
                self.provider.deep_model.clone()
            }
            crate::router::Tier::Fast if !self.provider.fast_model.is_empty() => {
                self.provider.fast_model.clone()
            }
            _ => self.provider.chat_model.clone(),
        }
    }

    pub fn stt_endpoint_base(&self) -> &str {
        if self.provider.stt_base_url.is_empty() {
            &self.provider.base_url
        } else {
            &self.provider.stt_base_url
        }
    }
}
