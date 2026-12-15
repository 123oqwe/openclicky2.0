//! Deterministic fakes for every port. No network, no filesystem outside
//! TempDir, no sleeping.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use openclicky_core::annotations::PointerPlan;
use openclicky_core::config::Config;
use openclicky_core::deps::Deps;
use openclicky_core::memory::Memory;
use openclicky_core::ports::*;
use openclicky_core::store::Store;
use openclicky_core::{AppEvent, Result};

// ---------------------------------------------------------------- screen

#[derive(Default)]
pub struct FakeScreen {
    pub captures: Mutex<u32>,
    pub displays: Mutex<Vec<DisplayInfo>>,
}

impl FakeScreen {
    pub fn new() -> Arc<Self> {
        let base = vec![
            DisplayInfo {
                index: 0,
                id: 1,
                name: "built-in".into(),
                origin_x: 0.0,
                origin_y: 0.0,
                width: 1440.0,
                height: 900.0,
                scale: 2.0,
                is_primary: true,
                is_cursor_display: true,
            },
            DisplayInfo {
                index: 1,
                id: 2,
                name: "external".into(),
                origin_x: -1920.0,
                origin_y: 0.0,
                width: 1920.0,
                height: 1080.0,
                scale: 1.0,
                is_primary: false,
                is_cursor_display: false,
            },
        ];
        Arc::new(Self {
            captures: Mutex::new(0),
            displays: Mutex::new(base),
        })
    }

    pub fn capture_count(&self) -> u32 {
        *self.captures.lock().unwrap()
    }
}

// Distinct markers let tests detect a swapped or repeated screen without a codec.
pub fn screen_marker(index: usize) -> Vec<u8> {
    format!("screen-{index}").into_bytes()
}

impl ScreenSource for FakeScreen {
    fn displays(&self) -> Result<Vec<DisplayInfo>> {
        Ok(self.displays.lock().unwrap().clone())
    }
    fn capture_all(
        &self,
        guard: &openclicky_core::privacy::CaptureGuard<'_>,
    ) -> Result<Vec<DisplayShot>> {
        let _ = guard.reason();
        *self.captures.lock().unwrap() += 1;
        let displays = self.displays.lock().unwrap();
        if displays.is_empty() {
            return Err(openclicky_core::Error::Internal("no display".into()));
        }
        Ok(displays
            .iter()
            .map(|d| DisplayShot {
                display: d.clone(),
                width_px: d.width_px(),
                height_px: d.height_px(),
                png: screen_marker(d.index),
            })
            .collect())
    }
}

// ---------------------------------------------------------------- audio

#[derive(Default)]
pub struct FakeAudio {
    pub starts: Mutex<u32>,
    pub fail_start: Mutex<bool>,
    recording: Mutex<bool>,
    pcm: Mutex<Vec<i16>>,
    /// What the fixture was asked to produce, so `truncated` can reflect the ceiling.
    ms: usize,
}

impl FakeAudio {
    pub fn new(ms: usize) -> Arc<Self> {
        let samples = 16_000 / 1000 * ms;
        Arc::new(Self {
            starts: Mutex::new(0),
            fail_start: Mutex::new(false),
            recording: Mutex::new(false),
            pcm: Mutex::new(vec![120i16; samples]),
            ms,
        })
    }
}

impl AudioSource for FakeAudio {
    fn start(&self) -> Result<()> {
        *self.starts.lock().unwrap() += 1;
        let mut recording = self.recording.lock().unwrap();
        if *recording {
            return Err(openclicky_core::Error::State("已经在录音了".into()));
        }
        if *self.fail_start.lock().unwrap() {
            return Err(openclicky_core::Error::Internal("no microphone".into()));
        }
        *recording = true;
        Ok(())
    }
    fn stop(&self) -> Result<AudioClip> {
        *self.recording.lock().unwrap() = false;
        Ok(AudioClip {
            pcm: self.pcm.lock().unwrap().clone(),
            sample_rate: 16_000,
            channels: 1,
            truncated: self.ms as u64 > openclicky_core::ports::MAX_RECORDING_MS,
        })
    }
    fn snapshot(&self) -> Result<AudioClip> {
        Ok(AudioClip {
            pcm: self.pcm.lock().unwrap().clone(),
            sample_rate: 16_000,
            channels: 1,
            truncated: false,
        })
    }
    fn is_recording(&self) -> bool {
        *self.recording.lock().unwrap()
    }
}

// ---------------------------------------------------------------- stt

pub struct FakeTranscriber {
    pub script: Mutex<Vec<Transcript>>,
    pub last: Mutex<String>,
    pub calls: Mutex<u32>,
}

impl FakeTranscriber {
    pub fn new(text: &str) -> Arc<Self> {
        Arc::new(Self {
            script: Mutex::new(vec![Transcript {
                text: text.into(),
                language: Some("zh".into()),
                is_partial: false,
            }]),
            last: Mutex::new(text.into()),
            calls: Mutex::new(0),
        })
    }
    pub fn with_script(items: Vec<&str>) -> Arc<Self> {
        Arc::new(Self {
            script: Mutex::new(
                items
                    .into_iter()
                    .map(|t| Transcript {
                        text: t.into(),
                        language: None,
                        is_partial: false,
                    })
                    .collect(),
            ),
            last: Mutex::new(String::new()),
            calls: Mutex::new(0),
        })
    }
}

impl Transcriber for FakeTranscriber {
    fn transcribe(&self, _clip: &AudioClip, _prompt: Option<&str>) -> Result<Transcript> {
        let mut calls = self.calls.lock().unwrap();
        *calls += 1;
        let mut script = self.script.lock().unwrap();
        if script.is_empty() {
            // Repeat the last answer so multi-question tests stay deterministic.
            Ok(Transcript {
                text: self.last.lock().unwrap().clone(),
                language: None,
                is_partial: false,
            })
        } else {
            let t = script.remove(0);
            *self.last.lock().unwrap() = t.text.clone();
            Ok(t)
        }
    }
}

// ---------------------------------------------------------------- clock

/// Deterministic clock. `now` only moves when a test moves it.
pub struct FakeClock {
    now: Mutex<chrono::DateTime<chrono::Utc>>,
    mono: Mutex<u64>,
}

impl FakeClock {
    pub fn new() -> Arc<Self> {
        Self::at(chrono::Utc::now())
    }
    pub fn at(now: chrono::DateTime<chrono::Utc>) -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(now),
            mono: Mutex::new(0),
        })
    }
    pub fn advance(&self, by: chrono::Duration) {
        let mut now = self.now.lock().unwrap();
        *now += by;
    }
    pub fn set(&self, to: chrono::DateTime<chrono::Utc>) {
        *self.now.lock().unwrap() = to;
    }
    pub fn now_utc(&self) -> chrono::DateTime<chrono::Utc> {
        *self.now.lock().unwrap()
    }
}

impl Clock for FakeClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        *self.now.lock().unwrap()
    }
    fn monotonic_ms(&self) -> u64 {
        let mut m = self.mono.lock().unwrap();
        *m += 1;
        *m
    }
}

// ---------------------------------------------------------------- chat

/// Called once per streamed delta. Lets a test react mid-stream.
pub type DeltaHook = Mutex<Option<Arc<dyn Fn(&str) + Send + Sync>>>;

pub struct ScriptedChat {
    pub responses: Mutex<Vec<ChatResponse>>,
    pub requests: Mutex<Vec<ChatRequest>>,
    /// Test hook: observes every streamed delta (used to cancel mid-stream).
    pub on_delta: DeltaHook,
}

impl ScriptedChat {
    pub fn new(responses: Vec<ChatResponse>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses),
            requests: Mutex::new(Vec::new()),
            on_delta: Mutex::new(None),
        })
    }
    pub fn text(text: &str) -> ChatResponse {
        ChatResponse {
            text: text.into(),
            tool_calls: Vec::new(),
            usage: Spend::default(),
            finish: FinishReason::Stop,
        }
    }
    /// An answer that says what it cost, the way a real provider does.
    pub fn priced(text: &str, input_tokens: u32, output_tokens: u32) -> ChatResponse {
        ChatResponse {
            text: text.into(),
            tool_calls: Vec::new(),
            usage: Spend {
                reported: true,
                input_tokens,
                output_tokens,
            },
            finish: FinishReason::Stop,
        }
    }
    pub fn tools(calls: Vec<ToolCall>) -> ChatResponse {
        ChatResponse {
            text: String::new(),
            tool_calls: calls,
            usage: Spend::default(),
            finish: FinishReason::ToolCalls,
        }
    }
    pub fn last_request(&self) -> Option<ChatRequest> {
        self.requests.lock().unwrap().last().cloned()
    }
}

impl ChatProvider for ScriptedChat {
    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse> {
        self.requests.lock().unwrap().push(req.clone());
        let mut r = self.responses.lock().unwrap();
        if r.is_empty() {
            // A default response made an under-scripted test pass: the provider was never
            // really asked anything, and the assertion still had something to look at.
            // The two paths name themselves so a mutation can target one of them.
            return Err(openclicky_core::error::Error::Internal(
                "ScriptedChat has no response queued for this call (complete path)".into(),
            ));
        }
        Ok(r.remove(0))
    }
    fn complete_stream(
        &self,
        req: &ChatRequest,
        on_delta: &mut dyn FnMut(&str),
        _stop: &dyn Fn() -> bool,
    ) -> Result<ChatResponse> {
        self.requests.lock().unwrap().push(req.clone());
        let mut r = self.responses.lock().unwrap();
        if r.is_empty() {
            return Err(openclicky_core::error::Error::Internal(
                "ScriptedChat has no response queued for this stream (complete_stream path)".into(),
            ));
        }
        let resp = r.remove(0);
        drop(r);
        let hook = self.on_delta.lock().unwrap().clone();
        for chunk in resp.text.as_bytes().chunks(8) {
            let s = String::from_utf8_lossy(chunk).to_string();
            on_delta(&s);
            if let Some(h) = &hook {
                h(&s);
            }
        }
        Ok(resp)
    }
    fn list_models(&self) -> Result<Vec<String>> {
        Ok(vec!["fake-model".into()])
    }
}

// ---------------------------------------------------------------- speech

pub struct FakeSpeech {
    pub spoken: Mutex<Vec<String>>,
    pub fail: bool,
    /// How many times a live utterance was asked to stop. A press during speech has to
    /// reach this, or the microphone records the model's own voice.
    pub cancels: Arc<std::sync::Mutex<usize>>,
    /// Set when the utterance was cut off, so `wait` can return instead of spinning.
    pub stopped: Arc<std::sync::atomic::AtomicBool>,
    /// Set once the handle is in the engine's slot and `wait` is in progress. Polling the
    /// speech log instead races the publication: `cancel` could arrive too early.
    pub active: Arc<std::sync::atomic::AtomicBool>,
}

impl FakeSpeech {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            spoken: Mutex::new(Vec::new()),
            fail: false,
            cancels: Arc::new(std::sync::Mutex::new(0)),
            stopped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }
    pub fn failing() -> Arc<Self> {
        Arc::new(Self {
            spoken: Mutex::new(Vec::new()),
            fail: true,
            cancels: Arc::new(std::sync::Mutex::new(0)),
            stopped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }
    pub fn said(&self) -> Vec<String> {
        self.spoken.lock().unwrap().clone()
    }
    pub fn cancels(&self) -> usize {
        *self.cancels.lock().unwrap()
    }
    /// Block until the fake has a live handle, so a test can press at the right moment.
    pub fn wait_until_speaking(&self) {
        let mut waited = 0;
        while !self.active.load(std::sync::atomic::Ordering::SeqCst) && waited < 400 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            waited += 1;
        }
        // Returning quietly let a caller assert against a turn that never reached
        // playback, so the test exercised a different cancellation path than it named.
        assert!(
            self.active.load(std::sync::atomic::Ordering::SeqCst),
            "speech never became active, so this test proved nothing"
        );
    }
}

struct Done;
impl SpeechHandle for Done {
    fn cancel(&self) {}
    fn wait(&self) {}
}

/// An utterance that is still playing when the handle is dropped, so a press can be
/// seen cutting it off.
struct Live {
    cancels: Arc<std::sync::Mutex<usize>>,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    active: Arc<std::sync::atomic::AtomicBool>,
}
impl SpeechHandle for Live {
    fn cancel(&self) {
        *self.cancels.lock().unwrap() += 1;
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    /// Blocks like a real `say` process does, so a test can press the key mid-utterance.
    fn wait(&self) {
        self.active.store(true, std::sync::atomic::Ordering::SeqCst);
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(150);
        while !self.stopped.load(std::sync::atomic::Ordering::SeqCst)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

impl SpeechOut for FakeSpeech {
    fn speak(&self, text: &str, _o: &SpeechOptions) -> Result<std::sync::Arc<dyn SpeechHandle>> {
        if self.fail {
            return Err(openclicky_core::Error::Internal("tts down".into()));
        }
        self.spoken.lock().unwrap().push(text.to_string());
        Ok(std::sync::Arc::new(Live {
            cancels: self.cancels.clone(),
            stopped: self.stopped.clone(),
            active: self.active.clone(),
        }))
    }
}

// ---------------------------------------------------------------- overlay

#[derive(Default)]
pub struct FakeOverlay {
    pub shown: Mutex<Vec<PointerPlan>>,
    pub clears: Mutex<u32>,
    pub delayed: Mutex<Vec<u64>>,
}

impl FakeOverlay {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    pub fn delayed(&self) -> Vec<u64> {
        self.delayed.lock().unwrap().clone()
    }
}

impl PointerOverlay for FakeOverlay {
    fn show(&self, plan: &PointerPlan) -> Result<()> {
        self.shown.lock().unwrap().push(plan.clone());
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        *self.clears.lock().unwrap() += 1;
        Ok(())
    }
    fn clear_after(&self, ms: u64) -> Result<()> {
        self.delayed.lock().unwrap().push(ms);
        Ok(())
    }
}

// ---------------------------------------------------------------- injector

#[derive(Default)]
pub struct FakeInjector {
    pub injected: Mutex<Vec<(String, String)>>,
    pub copied: Mutex<Vec<String>>,
    pub target: Mutex<Option<TargetInfo>>,
    /// What `copy` reports about the clipboard it overwrote.
    pub clipboard_replaced: std::sync::atomic::AtomicBool,
}

impl FakeInjector {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    pub fn copied(&self) -> Vec<String> {
        self.copied.lock().unwrap().clone()
    }
    pub fn with_target(target: TargetInfo) -> Arc<Self> {
        Arc::new(Self {
            injected: Mutex::new(Vec::new()),
            copied: Mutex::new(Vec::new()),
            target: Mutex::new(Some(target)),
            clipboard_replaced: std::sync::atomic::AtomicBool::new(false),
        })
    }
    pub fn texts(&self) -> Vec<String> {
        self.injected
            .lock()
            .unwrap()
            .iter()
            .map(|(t, _)| t.clone())
            .collect()
    }
}

impl TextInjector for FakeInjector {
    fn focused(&self) -> Option<TargetInfo> {
        self.target.lock().unwrap().clone()
    }
    fn inject(&self, text: &str, target: &TargetInfo) -> Result<InjectOutcome> {
        self.injected
            .lock()
            .unwrap()
            .push((text.to_string(), target.app.clone()));
        Ok(InjectOutcome::Typed)
    }
    fn copy(&self, text: &str) -> Result<InjectOutcome> {
        self.copied.lock().unwrap().push(text.to_string());
        Ok(InjectOutcome::CopiedOnly {
            replaced: self
                .clipboard_replaced
                .load(std::sync::atomic::Ordering::SeqCst),
        })
    }
}

// ---------------------------------------------------------------- http / commands

#[derive(Default)]
pub struct ScriptedHttp {
    pub responses: Mutex<Vec<HttpResponse>>,
    pub requests: Mutex<Vec<String>>,
}

impl ScriptedHttp {
    pub fn new(responses: Vec<HttpResponse>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(responses),
            requests: Mutex::new(Vec::new()),
        })
    }
    pub fn ok(body: &str) -> HttpResponse {
        HttpResponse {
            status: 200,
            headers: vec![],
            body: body.as_bytes().to_vec(),
        }
    }
}

impl HttpTransport for ScriptedHttp {
    fn get(&self, url: &str, _h: &[(String, String)], _t: Duration) -> Result<HttpResponse> {
        self.requests.lock().unwrap().push(url.to_string());
        let mut r = self.responses.lock().unwrap();
        if r.is_empty() {
            return Err(openclicky_core::Error::Internal(
                "ScriptedHttp has no response queued for this call (get path)".into(),
            ));
        }
        Ok(r.remove(0))
    }
    fn post_json(
        &self,
        url: &str,
        _h: &[(String, String)],
        _b: &serde_json::Value,
        _t: Duration,
    ) -> Result<HttpResponse> {
        self.requests.lock().unwrap().push(url.to_string());
        let mut r = self.responses.lock().unwrap();
        if r.is_empty() {
            return Err(openclicky_core::Error::Internal(
                "ScriptedHttp has no response queued for this call (post path)".into(),
            ));
        }
        Ok(r.remove(0))
    }
    fn post_multipart(
        &self,
        _u: &str,
        _h: &[(String, String)],
        _f: &MultipartForm,
        _t: Duration,
    ) -> Result<HttpResponse> {
        let mut r = self.responses.lock().unwrap();
        if r.is_empty() {
            return Err(openclicky_core::Error::Internal(
                "ScriptedHttp has no response queued for this call (multipart path)".into(),
            ));
        }
        Ok(r.remove(0))
    }
    fn post_json_stream(
        &self,
        _u: &str,
        _h: &[(String, String)],
        _b: &serde_json::Value,
        _t: Duration,
    ) -> Result<Box<dyn LineStream>> {
        Err(openclicky_core::Error::Internal("not used in tests".into()))
    }
}

pub struct FakeProbe {
    pub accessibility: std::sync::atomic::AtomicBool,
    pub screen: std::sync::atomic::AtomicBool,
    pub microphone: std::sync::Mutex<openclicky_core::ports::MicrophoneAccess>,
}

impl Default for FakeProbe {
    /// A fake that has not been told otherwise permits everything, so a test
    /// that forgets to configure permissions tests the feature, not the gate.
    fn default() -> Self {
        Self {
            accessibility: Default::default(),
            screen: Default::default(),
            microphone: std::sync::Mutex::new(openclicky_core::ports::MicrophoneAccess::Granted),
        }
    }
}

impl FakeProbe {
    pub fn allowing() -> std::sync::Arc<Self> {
        use std::sync::atomic::AtomicBool;
        std::sync::Arc::new(Self {
            accessibility: AtomicBool::new(true),
            screen: AtomicBool::new(true),
            microphone: std::sync::Mutex::new(openclicky_core::ports::MicrophoneAccess::Granted),
        })
    }
    pub fn deny_accessibility(&self) {
        self.accessibility
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl PermissionProbe for FakeProbe {
    fn screen_recording(&self) -> bool {
        self.screen.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn accessibility(&self) -> bool {
        self.accessibility.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn microphone(&self) -> openclicky_core::ports::MicrophoneAccess {
        *self.microphone.lock().unwrap()
    }
}

#[derive(Default)]
pub struct FakeCommands {
    pub calls: Mutex<Vec<String>>,
    /// Queued results, consumed in order. Empty means "succeed with ok", which is what
    /// most tests want; without a way to queue a failure, the shell tool's non-zero exit
    /// path had no test at all, because the fake could not produce one.
    pub scripted: Mutex<Vec<CommandOutput>>,
}

impl FakeCommands {
    pub fn failing(status: i32, stderr: &str) -> CommandOutput {
        CommandOutput {
            status,
            stdout: String::new(),
            stderr: stderr.into(),
        }
    }
}

impl FakeCommands {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
}

impl CommandRunner for FakeCommands {
    fn run(
        &self,
        program: &str,
        args: &[String],
        _cwd: &std::path::Path,
        limits: openclicky_core::ports::CommandLimits<'_>,
    ) -> Result<CommandOutput> {
        // A scripted command still honours the two ways a real one ends early, so a test
        // can see the tool layer reacting to them.
        if limits.cancel.is_some_and(|c| c.is_cancelled()) {
            return Err(openclicky_core::Error::Cancelled);
        }
        self.calls
            .lock()
            .unwrap()
            .push(format!("{program} {}", args.join(" ")));
        let mut queued = self.scripted.lock().unwrap();
        if !queued.is_empty() {
            return Ok(queued.remove(0));
        }
        Ok(CommandOutput {
            status: 0,
            stdout: "ok".into(),
            stderr: String::new(),
        })
    }
}

// ---------------------------------------------------------------- harness

pub struct Harness {
    pub deps: Arc<Deps>,
    /// The same lock the engine reads. A save goes through this one.
    pub config: Arc<std::sync::RwLock<Config>>,
    pub clock: Arc<FakeClock>,
    pub screen: Arc<FakeScreen>,
    pub audio: Arc<FakeAudio>,
    pub chat: Arc<ScriptedChat>,
    pub speech: Arc<FakeSpeech>,
    pub overlay: Arc<FakeOverlay>,
    pub injector: Arc<FakeInjector>,
    pub http: Arc<ScriptedHttp>,
    pub commands: Arc<FakeCommands>,
    pub probe: Arc<FakeProbe>,
    pub store: Arc<Store>,
    pub events: Arc<Mutex<Vec<AppEvent>>>,
    pub _dir: tempfile::TempDir,
    pub workspace: std::path::PathBuf,
}

pub struct HarnessOpts {
    pub transcript: String,
    pub audio_ms: usize,
    pub chat: Vec<ChatResponse>,
    pub target: Option<TargetInfo>,
    pub tts_fail: bool,
    pub http: Vec<HttpResponse>,
}

impl Default for HarnessOpts {
    fn default() -> Self {
        Self {
            transcript: "这个按钮是干什么的".into(),
            audio_ms: 1200,
            chat: vec![ScriptedChat::text("点了它会导出。")],
            target: None,
            tts_fail: false,
            http: vec![],
        }
    }
}

pub fn harness(opts: HarnessOpts) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_memory().unwrap());
    let screen = FakeScreen::new();
    let audio = FakeAudio::new(opts.audio_ms);
    let stt = FakeTranscriber::new(&opts.transcript);
    let chat = ScriptedChat::new(opts.chat);
    let speech = if opts.tts_fail {
        FakeSpeech::failing()
    } else {
        FakeSpeech::new()
    };
    let overlay = FakeOverlay::new();
    let injector = match opts.target {
        Some(t) => FakeInjector::with_target(t),
        None => FakeInjector::new(),
    };
    let http = ScriptedHttp::new(opts.http);
    let commands = FakeCommands::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let probe = FakeProbe::allowing();
    let sink = {
        let e = events.clone();
        Arc::new(move |ev: AppEvent| e.lock().unwrap().push(ev)) as openclicky_core::deps::EventSink
    };

    let mut config = Config::default();
    config.provider.chat_model = "fake-model".into();
    let memory = Arc::new(Memory::load(dir.path().join("memory").as_path()).unwrap());
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();

    let clock = FakeClock::new();
    let config = Arc::new(std::sync::RwLock::new(config));
    let deps = Deps::new(
        clock.clone(),
        screen.clone(),
        audio.clone(),
        stt,
        chat.clone(),
        speech.clone(),
        overlay.clone(),
        injector.clone(),
        probe.clone(),
        store.clone(),
        memory,
        config,
        sink,
    );

    Harness {
        config: deps.config.clone(),
        deps,
        clock,
        screen,
        audio,
        chat,
        speech,
        overlay,
        injector,
        http,
        commands,
        probe,
        store,
        events,
        _dir: dir,
        workspace,
    }
}
