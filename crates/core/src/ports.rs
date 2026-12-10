//! Ports: the only contract between the domain and the outside world.
//!
//! Production implementations live in `openclicky-platform`; fakes used by
//! tests live in `tests/support`. Nothing in this crate may reach the network,
//! the screen or the OS directly.

use chrono::{DateTime, Utc};
use std::fmt;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::geom::PointerPlan;

pub type Secs = f64;

pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
    fn monotonic_ms(&self) -> u64;
}

// ---------------------------------------------------------------- HTTP

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
}

/// Blocking HTTP. `stream` returns a line reader for SSE responses.
pub trait HttpTransport: Send + Sync {
    fn get(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout: Duration,
    ) -> Result<HttpResponse>;

    fn post_json(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &serde_json::Value,
        timeout: Duration,
    ) -> Result<HttpResponse>;

    fn post_multipart(
        &self,
        url: &str,
        headers: &[(String, String)],
        form: &MultipartForm,
        timeout: Duration,
    ) -> Result<HttpResponse>;

    fn post_json_stream(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &serde_json::Value,
        timeout: Duration,
    ) -> Result<Box<dyn LineStream>>;
}

pub trait LineStream: Send {
    /// Next line without the trailing newline; `None` at end of stream.
    fn next_line(&mut self) -> Result<Option<String>>;
}

#[derive(Debug, Clone, Default)]
pub struct MultipartForm {
    pub fields: Vec<(String, String)>,
    pub files: Vec<MultipartFile>,
}

#[derive(Debug, Clone)]
pub struct MultipartFile {
    pub field: String,
    pub filename: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

// ---------------------------------------------------------------- secrets

/// A secret that never prints itself.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString(***)")
    }
}

/// A microphone is not a boolean. "Never asked" and "asked and refused"
/// need different advice, and only one of them is fixed by a settings toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicrophoneAccess {
    NotDetermined,
    Denied,
    Granted,
}

impl MicrophoneAccess {
    pub fn grants_input(self) -> bool {
        matches!(self, Self::Granted)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotDetermined => "not_determined",
            Self::Denied => "denied",
            Self::Granted => "granted",
        }
    }
}

/// Re-checked before every tool call and before every capture (INV-7 / INV-D4).
pub trait PermissionProbe: Send + Sync {
    fn screen_recording(&self) -> bool;
    fn accessibility(&self) -> bool;
    fn microphone(&self) -> MicrophoneAccess;
}

pub trait Secrets: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<SecretString>>;
    fn set(&self, key: &str, value: &SecretString) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
    /// Whether a value written now survives this process. A store that cannot
    /// keep the key must not report a save, because the user will restart the
    /// app and find the key gone with no clue why.
    fn is_durable(&self) -> bool {
        true
    }
    /// Why the store gave up on the system keychain, in the words the backend
    /// used. `None` when nothing has failed. Without this the reason was thrown
    /// away and the user was told only that the key would not persist, which is
    /// the same message for a locked keychain, a refused ACL, and a missing
    /// backend.
    fn degraded_reason(&self) -> Option<String> {
        None
    }
    /// Ask the store to add a local encrypted file to the places it can keep a
    /// secret. It is a fallback, not a replacement: where the system keychain still
    /// takes a write it is asked first, and the file answers when it does not. Only
    /// a store that has such a fallback accepts.
    fn allow_file_store(&self) -> Result<()> {
        Err(crate::error::Error::BadRequest(
            "this key store has no file fallback".into(),
        ))
    }
}

// ---------------------------------------------------------------- screen

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayInfo {
    pub index: usize,
    pub id: u32,
    pub name: String,
    /// Logical (points) origin in the global virtual desktop. Can be negative.
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
    /// physical pixels per logical point
    pub scale: f64,
    pub is_primary: bool,
    pub is_cursor_display: bool,
}

/// The longest edge of the image handed to a model. Anything larger is shrunk, so
/// every coordinate the model returns is in this space.
pub const PICTURE_MAX_EDGE: f64 = 1280.0;

impl DisplayInfo {
    /// Physical pixels across: what the display pushes, not what the model sees.
    pub fn width_px(&self) -> u32 {
        (self.width * self.scale).round() as u32
    }
    pub fn height_px(&self) -> u32 {
        (self.height * self.scale).round() as u32
    }

    /// How much the picture was shrunk on its way to the model.
    ///
    /// One rule, here, because three modules each derived it separately once and the
    /// prompt ended up quoting a size the model had never been given (#87).
    pub fn picture_shrink(&self) -> f64 {
        let longest = self.width_px().max(self.height_px()) as f64;
        if longest <= PICTURE_MAX_EDGE || longest <= 0.0 {
            1.0
        } else {
            PICTURE_MAX_EDGE / longest
        }
    }

    /// The size of the image the model was given.
    pub(crate) fn picture_width(&self) -> i64 {
        (self.width_px() as f64 * self.picture_shrink()).round() as i64
    }
    pub(crate) fn picture_height(&self) -> i64 {
        (self.height_px() as f64 * self.picture_shrink()).round() as i64
    }

    /// Picture pixels per logical point: what turns one into the other.
    fn picture_factor(&self) -> f64 {
        let scale = if self.scale > 0.0 { self.scale } else { 1.0 };
        scale * self.picture_shrink()
    }

    /// A global logical point, in the coordinates of the image the model saw.
    pub(crate) fn to_picture(&self, x: f64, y: f64) -> (f64, f64) {
        let f = self.picture_factor();
        ((x - self.origin_x) * f, (y - self.origin_y) * f)
    }

    /// A length in picture pixels, back in logical points.
    pub(crate) fn to_logical(&self, picture: f64) -> f64 {
        picture / self.picture_factor()
    }
}

#[derive(Debug, Clone)]
pub struct DisplayShot {
    pub display: DisplayInfo,
    pub width_px: u32,
    pub height_px: u32,
    pub png: Vec<u8>,
}

pub trait ScreenSource: Send + Sync {
    fn displays(&self) -> Result<Vec<DisplayInfo>>;
    /// The guard parameter is the enforcement: without a `CaptureGuard`
    /// (constructible only through `CaptureGate::authorize`) this cannot be called.
    fn capture_all(&self, guard: &crate::privacy::CaptureGuard<'_>) -> Result<Vec<DisplayShot>>;
}

// ---------------------------------------------------------------- audio

#[derive(Debug, Clone, PartialEq)]
pub struct AudioClip {
    pub pcm: Vec<i16>,
    pub sample_rate: u32,
    pub channels: u16,
    /// True when capture hit the ceiling and later audio was dropped. The clip is still
    /// usable; saying so is the difference between a truncated answer and a silent one.
    pub truncated: bool,
}

/// How much audio one utterance may hold. The buffer used to grow for as long as the key
/// was held, so a stuck key filled memory and then produced a request the provider
/// rejects outright. Two minutes is longer than anybody talks to a screen assistant.
pub const MAX_RECORDING_MS: u64 = 120_000;

/// How many frames one utterance may hold at this rate.
///
/// A single number, so the callback that stops capturing and the clip that reports
/// `truncated` cannot disagree about where the ceiling is. They do express it
/// differently on purpose: the callback stops at the ceiling, while a clip that ends
/// exactly on it was not truncated.
pub fn max_recording_frames(sample_rate: u32) -> usize {
    if sample_rate == 0 {
        return 0;
    }
    (MAX_RECORDING_MS * sample_rate as u64 / 1000) as usize
}

impl AudioClip {
    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate == 0 || self.channels == 0 {
            return 0;
        }
        (self.pcm.len() as u64 * 1000) / (self.sample_rate as u64 * self.channels as u64)
    }
}

pub trait AudioSource: Send + Sync {
    fn start(&self) -> Result<()>;
    fn stop(&self) -> Result<AudioClip>;
    /// Copy of everything captured so far, without stopping. Used by
    /// incremental dictation.
    fn snapshot(&self) -> Result<AudioClip>;
    fn is_recording(&self) -> bool;
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    pub text: String,
    pub language: Option<String>,
    pub is_partial: bool,
}

pub trait Transcriber: Send + Sync {
    fn transcribe(&self, clip: &AudioClip, prompt: Option<&str>) -> Result<Transcript>;
}

// ---------------------------------------------------------------- chat

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
}

impl ChatMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
        }
    }
    pub fn tool(content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageInput {
    pub screen_index: usize,
    /// JPEG bytes, which is what the serializers declare and what the capture path
    /// produces. The field used to be called `png`, and the name cost a regression:
    /// a review read the name, believed it, and changed the declared type to match
    /// (#305).
    pub jpeg: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    pub model: String,
    pub system: String,
    pub messages: Vec<ChatMessage>,
    pub images: Vec<ImageInput>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: u32,
    pub temperature: f32,
}

impl ChatRequest {
    pub fn simple(
        model: impl Into<String>,
        system: impl Into<String>,
        user: impl Into<String>,
    ) -> Self {
        Self {
            model: model.into(),
            system: system.into(),
            messages: vec![ChatMessage::user(user)],
            images: Vec::new(),
            tools: Vec::new(),
            max_tokens: 1024,
            temperature: 0.3,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Spend {
    /// True when the provider sent usage at all: a reported zero and a silent
    /// endpoint both give 0, and the ledger must not confuse them.
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub reported: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FinishReason {
    #[default]
    Stop,
    Length,
    ToolCalls,
    Error,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatResponse {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Spend,
    pub finish: FinishReason,
}

pub trait ChatProvider: Send + Sync {
    /// Non-streaming; supports tool calls (used by the agent loop).
    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse>;

    /// Streaming; every delta is delivered immediately (used by voice).
    fn complete_stream(
        &self,
        req: &ChatRequest,
        on_delta: &mut dyn FnMut(&str),
        // Asked before every read. `true` drops the transport, so the provider stops
        // generating instead of finishing a turn nobody will read. `#90`.
        stop: &dyn Fn() -> bool,
    ) -> Result<ChatResponse>;

    fn list_models(&self) -> Result<Vec<String>>;
}

// ---------------------------------------------------------------- speech

#[derive(Debug, Clone, PartialEq)]
pub struct SpeechOptions {
    pub voice: String,
    pub speed: f32,
    pub captions: bool,
}

impl Default for SpeechOptions {
    fn default() -> Self {
        Self {
            voice: "alloy".into(),
            speed: 1.0,
            captions: true,
        }
    }
}

pub trait SpeechHandle: Send + Sync {
    fn cancel(&self);
    /// Blocks until playback finished or was cancelled.
    fn wait(&self);
}

pub trait SpeechOut: Send + Sync {
    fn speak(&self, text: &str, opts: &SpeechOptions) -> Result<std::sync::Arc<dyn SpeechHandle>>;
}

// ---------------------------------------------------------------- overlay

pub trait PointerOverlay: Send + Sync {
    fn show(&self, plan: &PointerPlan) -> Result<()>;
    fn clear(&self) -> Result<()>;
    /// Take the plan down after `ms`, unless a newer plan replaces it first.
    ///
    /// A pointer drawn over spoken words lives as long as the words do, and the
    /// end of speech clears it. Nothing is spoken when the voice is unavailable,
    /// so the pointer needs a life of its own or it is gone in milliseconds.
    fn clear_after(&self, ms: u64) -> Result<()>;
}

// ---------------------------------------------------------------- injection

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Terminal,
    Editor,
    Browser,
    Other,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetInfo {
    pub app: String,
    pub kind: TargetKind,
}

impl TargetInfo {
    pub fn terminal(app: &str) -> Self {
        Self {
            app: app.into(),
            kind: TargetKind::Terminal,
        }
    }
    pub fn editor(app: &str) -> Self {
        Self {
            app: app.into(),
            kind: TargetKind::Editor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectOutcome {
    Typed,
    Pasted {
        clipboard_restored: bool,
    },
    /// The answer went to the clipboard. `replaced` says something else was there first:
    /// silently overwriting a screenshot or a copied file is a small loss the person
    /// cannot see, and the fallback exists precisely when things are already going wrong.
    CopiedOnly {
        replaced: bool,
    },
}

pub trait TextInjector: Send + Sync {
    fn focused(&self) -> Option<TargetInfo>;
    fn inject(&self, text: &str, target: &TargetInfo) -> Result<InjectOutcome>;
    /// Put the text on the clipboard and stop. The fallback when the answer was
    /// not something anyone asked to type.
    fn copy(&self, text: &str) -> Result<InjectOutcome>;
}

// ---------------------------------------------------------------- processes

#[derive(Debug, Clone, PartialEq)]
pub struct CommandOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

/// The only way the domain may run an external command. Implemented by the
/// platform layer so that `core` never touches `std::process`.
/// How long a child process may run, and how to stop it early.
///
/// A command with no ceiling is a hang the user cannot see: `sh -c` inherits the
/// window, the task looks busy, and cancelling only stops the next step.
pub struct CommandLimits<'a> {
    pub timeout: std::time::Duration,
    pub cancel: Option<&'a crate::agent::CancelToken>,
}

impl CommandLimits<'_> {
    /// The default ceiling for a tool's own command.
    pub const DEFAULT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
}

pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        program: &str,
        args: &[String],
        cwd: &std::path::Path,
        limits: CommandLimits<'_>,
    ) -> Result<CommandOutput>;
}

// ---------------------------------------------------------------- helper

/// Convert a `Permission` style failure into a typed error.
pub fn permission_error(p: crate::error::Permission) -> Error {
    Error::NoPermission(p)
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    #[test]
    fn secret_string_converts_from_str() {
        let s: SecretString = "abc".into();
        assert_eq!(s.expose(), "abc");
        let t: SecretString = String::from("xyz").into();
        assert_eq!(t.expose(), "xyz");
        assert!(!t.is_empty());
    }

    #[test]
    fn secret_string_debug_is_masked() {
        let s: SecretString = "super-secret".into();
        assert_eq!(format!("{s:?}"), "SecretString(***)");
    }
}

#[cfg(test)]
mod recording_limit_tests {
    use super::{max_recording_frames, MAX_RECORDING_MS};

    #[test]
    fn the_ceiling_is_two_minutes_of_frames_not_samples() {
        // 48 kHz: two minutes is 5 760 000 frames. Counted in samples it would fire at
        // half the duration on stereo and twice on mono, so the number is per channel.
        assert_eq!(max_recording_frames(48_000), 48_000 * 120);
        assert_eq!(max_recording_frames(16_000), 16_000 * 120);
        assert_eq!(
            max_recording_frames(48_000) as u64 * 1000 / 48_000,
            MAX_RECORDING_MS,
            "the frames divide back to the duration the constant states"
        );
    }

    #[test]
    fn a_zero_rate_has_no_frames_rather_than_dividing_by_zero() {
        assert_eq!(max_recording_frames(0), 0);
    }
}
