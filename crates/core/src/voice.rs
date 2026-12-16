//! Voice orchestration: the only place that turns a key press into an answer.
//!
//! Invariants: one session at a time; capture only through the gate; tags are
//! stripped before speaking; usage is charged once, in the same transaction as
//! the messages.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{Local, Utc};

use crate::agent::runner::TaskInput;
use crate::annotations::{self, ParsedReply};
use crate::deps::Deps;
use crate::error::{Error, Reason, Result};
use crate::ports::{
    ChatMessage, ChatRequest, ChatResponse, InjectOutcome, Role, SpeechOptions, Spend,
};
use crate::privacy::CaptureReason;
use crate::prompt::{self, PromptContext};
use crate::router::{self, RouteInput};
use crate::store::{MessageRow, Turn, UsageRow};
use crate::usage::{MeterInput, UsageKind, UsageOutcome};
use crate::{lock_or_recover, AppEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum State {
    Idle,
    Listening,
    Thinking,
    Speaking,
    Dictating,
    Driving,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Listening => "listening",
            State::Thinking => "thinking",
            State::Speaking => "speaking",
            State::Dictating => "dictating",
            State::Driving => "driving",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timings {
    pub capture_ms: u64,
    pub stt_ms: u64,
    pub first_delta_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Clone)]
pub struct AskOutcome {
    pub session_id: String,
    pub transcript: String,
    /// Only the desktop's spoken handoff carries the already captured frame.
    pub task_input: TaskInput,
    pub answer_text: String,
    pub parsed: ParsedReply,
    pub model: String,
    pub charged_units: f64,
    pub timings: Timings,
}

/// One conversation survives for this long after it starts. Every request used to
/// get its own session, so the history lookup below always found nothing and the
/// model could not follow "make it bigger" after "move the box".
const CONVERSATION_TTL_SECS: i64 = 30 * 60;

/// How long a pointer stays when no speech is drawn over it. A plan with no
/// lifetime of its own is meant to last exactly as long as the answer being
/// spoken; without speech that is nothing at all, and a pointer nobody sees is
/// worse than no pointer feature.
const UNSPOKEN_POINTER_MS: u64 = 4000;

struct Conversation {
    id: String,
    started: chrono::DateTime<chrono::Utc>,
}

/// Stop a live utterance. Its handle owns a child process, so dropping the slot is not
/// enough: the process keeps talking.
fn stop_live(slot: &std::sync::Mutex<Option<std::sync::Arc<dyn crate::ports::SpeechHandle>>>) {
    if let Some(handle) = lock_or_recover(slot).take() {
        handle.cancel();
    }
}

/// What the provider said the turn cost, as the ledger records it. Zero tokens means the
/// provider reported none, and an empty object would claim otherwise.
fn token_meta(usage: crate::ports::Spend) -> Option<String> {
    // A provider that sent no usage leaves `reported` false, and a reported zero is a
    // real answer: the ledger keeps both apart instead of writing 0/0 for silence.
    if !usage.reported {
        return None;
    }
    let mut meta = serde_json::Map::new();
    meta.insert("input_tokens".into(), usage.input_tokens.into());
    meta.insert("output_tokens".into(), usage.output_tokens.into());
    Some(serde_json::Value::Object(meta).to_string())
}

struct VoiceState {
    phase: State,
    cancel: Arc<AtomicBool>,
    // Cancel and typed input can stop the microphone before the key comes up.
    hotkey_held: bool,
}

impl VoiceState {
    fn idle() -> Self {
        Self {
            phase: State::Idle,
            cancel: Arc::new(AtomicBool::new(false)),
            hotkey_held: false,
        }
    }

    fn finish_request(&mut self) {
        self.phase = State::Idle;
        self.cancel = Arc::new(AtomicBool::new(false));
    }
}

struct VoiceRequest<'a> {
    engine: &'a VoiceEngine,
    cancel: Arc<AtomicBool>,
}

impl Drop for VoiceRequest<'_> {
    fn drop(&mut self) {
        let mut state = lock_or_recover(&self.engine.state);
        if Arc::ptr_eq(&state.cancel, &self.cancel) {
            state.finish_request();
            drop(state);
            self.engine.publish_state();
        }
    }
}

impl VoiceRequest<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn check(&self) -> Result<()> {
        if self.cancelled() {
            return Err(Error::State("已取消".into()));
        }
        Ok(())
    }

    fn advance(&self, phase: State) -> Result<()> {
        let mut state = lock_or_recover(&self.engine.state);
        if !Arc::ptr_eq(&state.cancel, &self.cancel) || self.cancelled() {
            return Err(Error::State("已取消".into()));
        }
        state.phase = phase;
        drop(state);
        self.engine.publish_state();
        self.check()
    }

    fn publish_answer(&self, text: &str) -> Result<()> {
        self.advance(State::Speaking)?;
        self.engine.deps.emit(AppEvent::Answer {
            text: text.to_string(),
        });
        self.check()
    }

    fn record_cancelled(
        &self,
        session_id: &str,
        started_at: chrono::DateTime<Utc>,
        usage: Option<Spend>,
    ) -> Error {
        let deps = &self.engine.deps;
        if Arc::ptr_eq(&self.engine.cancel_token(), &self.cancel) {
            deps.overlay.clear().ok();
        }
        // An interrupted request still owns its cost, even after another takes the screen.
        let _ = deps.usage.record_cancelled_with(
            &deps.store,
            UsageKind::Voice,
            session_id,
            started_at,
            deps.clock.now(),
            usage.map(|u| (u.input_tokens, u.output_tokens)),
        );
        Error::State("已取消".into())
    }

    fn stream(
        &self,
        request: &ChatRequest,
        captions: bool,
        session_id: &str,
        started_at: chrono::DateTime<Utc>,
    ) -> Result<(ChatResponse, Option<u64>)> {
        self.check()?;
        let deps = &self.engine.deps;
        let mut first_delta_at = None;
        let mut on_delta = |delta: &str| {
            if self.cancelled() {
                return;
            }
            first_delta_at.get_or_insert_with(|| deps.clock.monotonic_ms());
            if captions {
                deps.emit(AppEvent::Subtitle {
                    text: delta.to_string(),
                });
            }
            if !self.cancelled() {
                deps.emit(AppEvent::Delta {
                    text: delta.to_string(),
                });
            }
        };
        match deps
            .chat
            .complete_stream(request, &mut on_delta, &|| self.cancelled())
        {
            Ok(response) => Ok((response, first_delta_at)),
            Err(Error::Cancelled) => Err(self.record_cancelled(session_id, started_at, None)),
            Err(e) => Err(e),
        }
    }
}

pub struct VoiceEngine {
    deps: Arc<Deps>,
    state: Mutex<VoiceState>,
    conversation: Mutex<Option<Conversation>>,
    /// The utterance currently playing, so a new press can stop it.
    speech: Mutex<Option<std::sync::Arc<dyn crate::ports::SpeechHandle>>>,
}

struct PreparedAsk {
    displays: Vec<crate::ports::DisplayInfo>,
    cursor_display: usize,
    answer_is_shown: bool,
    model: String,
    request: ChatRequest,
}

struct StreamedAnswer {
    response: ChatResponse,
    parsed: ParsedReply,
    plan: Option<annotations::PointerPlan>,
    first_delta_at: Option<u64>,
}

impl VoiceEngine {
    pub fn new(deps: Arc<Deps>) -> Self {
        Self {
            deps,
            state: Mutex::new(VoiceState::idle()),
            conversation: Mutex::new(None),
            speech: Mutex::new(None),
        }
    }

    pub fn usage_meter(&self) -> &Arc<crate::usage::UsageMeter> {
        &self.deps.usage
    }

    pub fn state(&self) -> State {
        lock_or_recover(&self.state).phase
    }

    /// Rebinding must leave the shortcut installed until it receives its release.
    pub fn hotkey_held(&self) -> bool {
        lock_or_recover(&self.state).hotkey_held
    }

    fn publish_state(&self) {
        let mut phase = self.state();
        loop {
            self.deps.emit(AppEvent::State(phase));
            // A callback can start another turn before delivering this event.
            let current = self.state();
            if current == phase {
                return;
            }
            phase = current;
        }
    }

    fn interrupt(&self, state: &mut VoiceState) -> Result<()> {
        let listening = state.phase == State::Listening;
        state.cancel.store(true, Ordering::SeqCst);
        state.finish_request();
        stop_live(&self.speech);
        if listening {
            self.deps.audio.stop()?;
        }
        Ok(())
    }

    fn begin_request(&self, phase: State) -> Result<Arc<AtomicBool>> {
        let mut state = lock_or_recover(&self.state);
        let previous = state.phase;
        if phase == State::Listening && state.hotkey_held {
            return Ok(state.cancel.clone());
        }
        let mut started = Ok(());
        if previous != State::Idle {
            started = self.interrupt(&mut state);
        }
        // Cut the audio off before the microphone opens.
        if started.is_ok() && phase == State::Listening {
            started = self.deps.audio.start();
            state.hotkey_held = started.is_ok();
        }
        if started.is_ok() {
            state.phase = phase;
        }
        let cancel = state.cancel.clone();
        drop(state);

        if previous == State::Speaking && !cancel.load(Ordering::SeqCst) {
            self.deps.overlay.clear().ok();
        }
        if started.is_ok() || previous != State::Idle {
            self.publish_state();
        }
        started.map(|()| cancel)
    }

    /// Start a session. Called from the global hotkey handler.
    pub fn on_hotkey_down(&self) -> Result<()> {
        self.begin_request(State::Listening).map(|_| ())
    }

    /// The session a turn belongs to. Reusing one for a while is what makes a
    /// follow-up a follow-up instead of a stranger's question.
    fn conversation_session(&self, kind: &str) -> Result<String> {
        let now = self.deps.clock.now();
        {
            let slot = lock_or_recover(&self.conversation);
            if let Some(current) = slot.as_ref() {
                let age = now.signed_duration_since(current.started).num_seconds();
                if (0..CONVERSATION_TTL_SECS).contains(&age) {
                    return Ok(current.id.clone());
                }
            }
        }
        let id = self.deps.store.insert_session(kind, now)?;
        *lock_or_recover(&self.conversation) = Some(Conversation {
            id: id.clone(),
            started: now,
        });
        Ok(id)
    }

    // The region the person drew, in picture pixels, with the display it belongs to.
    //
    // It lives outside the handler because it is coordinate arithmetic between three
    // spaces — the trail's global logical points, the display's logical origin, and the
    // picture the model was given — and the shape of that mistake is a pointer on the
    // wrong place, which is the hardest kind to notice from the outside.
    fn drawing_region_for(
        trail: Option<&crate::geom::Trail>,
        displays: &[crate::ports::DisplayInfo],
        cursor_display: usize,
    ) -> Option<(usize, crate::geom::Rect)> {
        let bbox = trail.filter(|t| t.is_meaningful()).and_then(|t| t.bbox())?;
        let d = displays.get(cursor_display.min(displays.len().saturating_sub(1)))?;
        let tl = crate::annotations::to_picture(
            d,
            crate::geom::Point {
                x: bbox.x,
                y: bbox.y,
            },
        );
        let br = crate::annotations::to_picture(
            d,
            crate::geom::Point {
                x: bbox.x + bbox.w,
                y: bbox.y + bbox.h,
            },
        );
        Some((
            d.index,
            crate::geom::Rect {
                x: tl.x.min(br.x),
                y: tl.y.min(br.y),
                w: (br.x - tl.x).abs(),
                h: (br.y - tl.y).abs(),
            },
        ))
    }

    fn stop_recording(&self) -> Result<crate::ports::AudioClip> {
        let clip = self.deps.audio.stop()?;
        if clip.duration_ms() < 200 {
            return Err(Error::TooShort);
        }
        Ok(clip)
    }

    fn open_turn(&self, turn: &VoiceRequest<'_>) -> Result<crate::ports::AudioClip> {
        // The next press can arrive before the release worker runs. Check ownership,
        // stop and leave Listening under the same lock that starts the microphone.
        let mut state = lock_or_recover(&self.state);
        if state.phase != State::Listening || !Arc::ptr_eq(&state.cancel, &turn.cancel) {
            return Err(Error::State("已取消".into()));
        }
        let clip = self.stop_recording();
        if clip.is_ok() && !turn.cancelled() {
            state.phase = State::Thinking;
        } else {
            state.finish_request();
        }
        drop(state);
        self.publish_state();
        let clip = clip?;
        turn.check()?;
        // Budget is checked before anything expensive: no capture, no STT, no
        // request when the day is spent (ADR-0010).
        let now = self.deps.clock.now();
        if !self.deps.usage.can_start(now)? {
            return Err(Error::BudgetExhausted);
        }
        Ok(clip)
    }

    /// Authorise the capture, take it, and report how long it took.
    ///
    /// Close the gate before handling the result. The caller owns the state
    /// transition because another press can interrupt a blocked capture.
    pub(crate) fn capture_for_hotkey(
        &self,
        started: u64,
    ) -> Result<(Vec<crate::ports::DisplayShot>, u64)> {
        // Capture is authorised here and nowhere else (TR-02).
        if !self.deps.permissions.screen_recording() {
            return Err(Error::NoPermission(
                crate::error::Permission::ScreenRecording,
            ));
        }
        let shots = {
            let guard = self.deps.gate.authorize(CaptureReason::Hotkey);
            let result = self.deps.screen.capture_all(&guard);
            guard.close();
            result?
        };
        let capture_ms = self.deps.clock.monotonic_ms().saturating_sub(started);
        Ok((shots, capture_ms))
    }

    /// Write the question, the answer and the charge as one turn.
    ///
    /// One `commit_turn` rather than three writes: INV-D2 says the reply and the charge
    /// live or die together, and a crash between them used to leave a paid-for answer
    /// with nothing to show.
    fn record_voice_turn(
        &self,
        session_id: &str,
        question: &str,
        answer: &str,
        model: &str,
        started_at: chrono::DateTime<Utc>,
        tokens: crate::ports::Spend,
    ) -> Result<(f64, chrono::DateTime<Utc>)> {
        // A cancelled ask returns before this point, so this charge measures a turn
        // that produced an answer. The cancel path records its own row.
        let (units, waived) = self.deps.usage.quote(&MeterInput {
            kind: UsageKind::Voice,
            task_id: None,
            session_id: Some(session_id.to_string()),
            step: None,
            started_at,
            now: self.deps.clock.now(),
            outcome: UsageOutcome::Completed,
            task_already_charged: false,
            tokens: None,
        });

        let now = Utc::now();
        self.deps.store.commit_turn(&Turn {
            session_id: session_id.to_string(),
            messages: vec![
                MessageRow {
                    id: uuid::Uuid::new_v4().to_string(),
                    session_id: session_id.to_string(),
                    role: "user".into(),
                    content: question.to_string(),
                    model: None,
                    created_at: now,
                    meta_json: None,
                },
                MessageRow {
                    id: uuid::Uuid::new_v4().to_string(),
                    session_id: session_id.to_string(),
                    role: "assistant".into(),
                    content: answer.to_string(),
                    model: Some(model.to_string()),
                    created_at: now,
                    meta_json: None,
                },
            ],
            usage: Some(UsageRow {
                kind: "voice".into(),
                units,
                task_id: None,
                session_id: Some(session_id.to_string()),
                waived,
                created_at: now,
                // The provider's own count, so a cheap answer and an expensive one are
                // not the same line in the ledger.
                meta_json: token_meta(tokens),
                step: None,
            }),
            task_update: None,
        })?;
        Ok((units, now))
    }

    /// The active request's flag, or the next request's flag when idle.
    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        lock_or_recover(&self.state).cancel.clone()
    }

    /// The hotkey path's answer is consumed by the task runner, so this shorthand
    /// is the unread case.
    pub fn on_hotkey_up(&self) -> Result<AskOutcome> {
        self.on_hotkey_up_with_trail(None, false)
    }

    fn take_hotkey_release(&self) -> Result<Arc<AtomicBool>> {
        let mut state = lock_or_recover(&self.state);
        if !std::mem::take(&mut state.hotkey_held) || state.phase != State::Listening {
            return Err(Error::State("已取消".into()));
        }
        Ok(state.cancel.clone())
    }

    /// Bind the physical release to its press before dispatching the worker.
    pub fn prepare_hotkey_release(
        self: &Arc<Self>,
        trail: crate::geom::Trail,
    ) -> impl FnOnce() -> Result<AskOutcome> + Send + 'static {
        let engine = self.clone();
        let release = self.take_hotkey_release();
        move || engine.finish_hotkey_turn(release?, Some(trail), false)
    }

    /// Finish a session: transcribe, capture, ask, point, speak.
    /// `trail` is the mouse path recorded while the key was held (SRC-PRD B4).
    pub fn on_hotkey_up_with_trail(
        &self,
        trail: Option<crate::geom::Trail>,
        // Whether this caller shows the answer for an utterance it turned into a
        // task. The desktop does not — main.rs creates a task and drops the text —
        // while `openclicky voice` prints whatever came back. An ordinary question
        // is shown by both, so the fact alone cannot decide the tier; the sentence
        // has to be read first, which happens inside.
        shows_task_answers: bool,
    ) -> Result<AskOutcome> {
        self.finish_hotkey_turn(self.take_hotkey_release()?, trail, shows_task_answers)
    }

    fn finish_hotkey_turn(
        &self,
        cancel: Arc<AtomicBool>,
        trail: Option<crate::geom::Trail>,
        shows_task_answers: bool,
    ) -> Result<AskOutcome> {
        let started = self.deps.clock.monotonic_ms();
        let started_at = self.deps.clock.now();
        let turn = VoiceRequest {
            engine: self,
            cancel,
        };
        let clip = self.open_turn(&turn)?;

        let config = self.deps.config_snapshot();
        let session_id = self.conversation_session("ask")?;

        let (shots, capture_ms) = self.capture_stage(&turn, started)?;
        let (transcript, stt_ms) = self.transcribe_stage(&turn, &clip)?;
        let prepared = self.prepare_ask(
            &config,
            &session_id,
            trail.as_ref(),
            shots,
            &transcript.text,
            shows_task_answers,
        )?;
        let answer = self.stream_answer(&turn, &config, &prepared, &session_id, started_at)?;
        let speech_fallback =
            self.speak_answer(&turn, &config, &session_id, started_at, &answer)?;

        let (units, now) = self.record_voice_turn(
            &session_id,
            &transcript.text,
            &answer.parsed.plain_text,
            &prepared.model,
            started_at,
            answer.response.usage,
        )?;

        // The pointer's life was the utterance, and the utterance is over. When
        // there was no utterance, the plan carries its own lifetime and the
        // overlay is what ends it.
        if !speech_fallback && !turn.cancelled() {
            self.deps.overlay.clear().ok();
        }

        let percent = self.deps.usage.state(now)?.percent;
        self.deps.emit(AppEvent::Usage { percent });

        let timings = Timings {
            capture_ms,
            stt_ms,
            // From the key press, not from the stream: the wait a person feels includes
            // capture and transcription, and starting the clock at the first byte of the
            // request would report a number nobody experiences.
            first_delta_ms: answer.first_delta_at.map(|t| t - started).unwrap_or(0),
            total_ms: self.deps.clock.monotonic_ms().saturating_sub(started),
        };
        // The numbers existed and went nowhere: `bump_metric` had no caller, so the
        // only latency figure this product had was the target in a design document.
        let day = now.with_timezone(&Local).format("%Y-%m-%d").to_string();
        // Best effort on purpose: the turn is already committed and charged, so a
        // failed telemetry write must not hand the caller an error for an answer it
        // received, or the same turn gets retried and billed twice.
        let _ = crate::metrics::record_turn(
            &self.deps.store,
            &day,
            crate::metrics::TurnSample {
                capture_ms: timings.capture_ms,
                first_delta_ms: timings.first_delta_ms,
                total_ms: timings.total_ms,
            },
        );

        Ok(AskOutcome {
            session_id,
            transcript: transcript.text,
            // A committed answer remains successful, but an interruption during
            // the write must not launch the command on the desktop.
            task_input: if prepared.answer_is_shown || turn.cancelled() {
                TaskInput::NoScreen
            } else {
                TaskInput::Spoken(prepared.request.images)
            },
            answer_text: answer.parsed.plain_text.clone(),
            parsed: answer.parsed,
            model: prepared.model,
            charged_units: units,
            timings,
        })
    }

    fn capture_stage(
        &self,
        turn: &VoiceRequest<'_>,
        started: u64,
    ) -> Result<(Vec<crate::ports::DisplayShot>, u64)> {
        turn.check()?;
        let (shots, capture_ms) = self.capture_for_hotkey(started)?;
        turn.check()?;
        Ok((shots, capture_ms))
    }

    fn transcribe_stage(
        &self,
        turn: &VoiceRequest<'_>,
        clip: &crate::ports::AudioClip,
    ) -> Result<(crate::ports::Transcript, u64)> {
        let stt_started = self.deps.clock.monotonic_ms();
        let dict_hint = None;
        let transcript = self.deps.stt.transcribe(clip, dict_hint)?;
        let stt_ms = self.deps.clock.monotonic_ms().saturating_sub(stt_started);

        turn.check()?;
        if transcript.text.trim().is_empty() {
            return Err(Error::EmptyAudio);
        }
        self.deps.emit(AppEvent::Transcript {
            text: transcript.text.clone(),
            partial: false,
        });
        Ok((transcript, stt_ms))
    }

    fn prepare_ask(
        &self,
        config: &crate::config::Config,
        session_id: &str,
        trail: Option<&crate::geom::Trail>,
        shots: Vec<crate::ports::DisplayShot>,
        transcript: &str,
        shows_task_answers: bool,
    ) -> Result<PreparedAsk> {
        let displays: Vec<_> = shots.iter().map(|s| s.display.clone()).collect();
        let cursor_display = displays
            .iter()
            .position(|d| d.is_cursor_display)
            .unwrap_or(0);
        let target = self.deps.injector.focused();
        let card = target.as_ref().and_then(|t| prompt::teaching_card(&t.app));

        let memory_profile = self.deps.memory.profile_text();
        let memory_projects = self.deps.memory.projects_text();
        let style_prefs: Vec<String> = memory_profile
            .lines()
            .filter(|l| {
                l.contains("短") || l.contains("简洁") || l.to_lowercase().contains("short")
            })
            .map(|l| l.to_string())
            .collect();

        let drawing_region = Self::drawing_region_for(trail, &displays, cursor_display);

        let ctx = PromptContext {
            app_name: target.as_ref().map(|t| t.app.as_str()),
            teaching_card: card,
            memory_profile: &memory_profile,
            memory_projects: &memory_projects,
            displays: &displays,
            cursor_display,
            language: if config.voice.language.is_empty() {
                None
            } else {
                Some(&config.voice.language)
            },
            style_prefs: &style_prefs,
            user_drawing: drawing_region.is_some(),
            drawing_region,
        };
        let system = prompt::system_prompt(&ctx);

        let answer_is_shown = shows_task_answers || !router::looks_like_task(transcript);
        let tier = router::route(RouteInput {
            text: transcript,
            has_screen: !shots.is_empty(),
            // The typed path decides `is_task` from the sentence; here the caller has
            // already said whether it wants the task path at all.
            is_task: false,
            answer_is_shown,
        });
        let model = config.effective_model(tier);
        if model.is_empty() {
            return Err(Error::NoModel);
        }

        let labels: Vec<String> = displays
            .iter()
            .map(|d| format!("screen{} {}x{}", d.index, d.width_px(), d.height_px()))
            .collect();
        let images = shots
            .into_iter()
            .map(|s| crate::ports::ImageInput {
                screen_index: s.display.index,
                jpeg: s.png,
            })
            .collect();

        let history = self
            .deps
            .store
            .recent_messages(session_id, 10)
            .unwrap_or_default();
        let mut messages: Vec<ChatMessage> = history
            .iter()
            .map(|m| ChatMessage {
                role: if m.role == "assistant" {
                    Role::Assistant
                } else {
                    Role::User
                },
                content: m.content.clone(),
            })
            .collect();
        messages.push(ChatMessage::user(prompt::user_turn(transcript, &labels)));

        let request = ChatRequest {
            model: model.clone(),
            system,
            messages,
            images,
            tools: Vec::new(),
            max_tokens: config.voice.max_answer_tokens,
            temperature: 0.3,
        };
        Ok(PreparedAsk {
            displays,
            cursor_display,
            answer_is_shown,
            model,
            request,
        })
    }

    fn stream_answer(
        &self,
        turn: &VoiceRequest<'_>,
        config: &crate::config::Config,
        prepared: &PreparedAsk,
        session_id: &str,
        started_at: chrono::DateTime<Utc>,
    ) -> Result<StreamedAnswer> {
        let (response, first_delta_at) = turn.stream(
            &prepared.request,
            config.voice.captions,
            session_id,
            started_at,
        )?;
        let cancelled = |_| turn.record_cancelled(session_id, started_at, Some(response.usage));
        let parsed =
            annotations::parse_reply(&response.text, &prepared.displays, prepared.cursor_display);
        let plan_id = format!(
            "{}-{}",
            session_id,
            self.deps.clock.now().timestamp_millis()
        );
        let plan = annotations::plan_from(&parsed, &prepared.displays, &plan_id);

        turn.publish_answer(&parsed.plain_text).map_err(cancelled)?;
        if let Some(p) = &plan {
            if let Err(e) = self.deps.overlay.show(p) {
                turn.check().map_err(cancelled)?;
                self.deps.emit(AppEvent::Notice {
                    code: "E_OVERLAY".into(),
                    message: e.user_message(),
                });
            }
            turn.check().map_err(cancelled)?;
            self.deps.emit(AppEvent::Annotations {
                plan_id: p.plan_id.clone(),
            });
            turn.check().map_err(cancelled)?;
        }
        Ok(StreamedAnswer {
            response,
            parsed,
            plan,
            first_delta_at,
        })
    }

    fn speak_answer(
        &self,
        turn: &VoiceRequest<'_>,
        config: &crate::config::Config,
        session_id: &str,
        started_at: chrono::DateTime<Utc>,
        answer: &StreamedAnswer,
    ) -> Result<bool> {
        let cancelled =
            |_| turn.record_cancelled(session_id, started_at, Some(answer.response.usage));
        let parsed = &answer.parsed;
        let response = &answer.response;
        let plan = &answer.plan;
        let spoken = if parsed.plain_text.trim().is_empty() {
            response.text.clone()
        } else {
            parsed.plain_text.clone()
        };
        let mut speech_fallback = false;
        match self.deps.speech.speak(
            &spoken,
            &SpeechOptions {
                voice: config.provider.tts_voice.clone(),
                speed: config.voice.speech_speed,
                captions: config.voice.captions,
            },
        ) {
            Ok(handle) => {
                // A press can interrupt speak() before it returns a handle to stop.
                let state = lock_or_recover(&self.state);
                if !Arc::ptr_eq(&state.cancel, &turn.cancel) || turn.cancelled() {
                    drop(state);
                    handle.cancel();
                    return Err(turn.record_cancelled(
                        session_id,
                        started_at,
                        Some(answer.response.usage),
                    ));
                }
                *lock_or_recover(&self.speech) = Some(handle.clone());
                drop(state);
                handle.wait();
                let mut slot = lock_or_recover(&self.speech);
                if slot
                    .as_ref()
                    .is_some_and(|h| std::sync::Arc::ptr_eq(h, &handle))
                {
                    *slot = None;
                }
            }
            Err(e) => {
                turn.check().map_err(cancelled)?;
                speech_fallback = true;
                self.deps.emit(AppEvent::Notice {
                    code: "E_TTS".into(),
                    message: format!("{}（改为字幕与剪贴板）", e.user_message()),
                });
                // A fallback answer was not dictated, so it must never be
                // typed. Copying is the whole point of the fallback.
                turn.check().map_err(cancelled)?;
                if let Ok(InjectOutcome::CopiedOnly { replaced: true }) =
                    self.deps.injector.copy(&spoken)
                {
                    // The answer has to be somewhere, and the clipboard is the only place
                    // it can go. Replacing a screenshot or a copied file is still a loss,
                    // and staying quiet about it is the part worth fixing here: the person
                    // can copy it again if they know.
                    turn.check().map_err(cancelled)?;
                    self.deps.emit(AppEvent::Notice {
                        code: "E_CLIPBOARD_REPLACED".into(),
                        message: "答案已复制到剪贴板，剪贴板里原来的内容被替换了。".into(),
                    });
                }
            }
        }

        turn.check().map_err(cancelled)?;

        // Expose the answer on the clipboard only when we could not speak.
        if speech_fallback {
            self.deps.emit(AppEvent::Subtitle {
                text: spoken.clone(),
            });
            // Nothing is spoken over this plan, so "until the speech ends" would
            // mean milliseconds. Hand the overlay a duration instead.
            if plan.is_some() {
                turn.check().map_err(cancelled)?;
                let _ = self.deps.overlay.clear_after(UNSPOKEN_POINTER_MS);
            }
            turn.check().map_err(cancelled)?;
        }
        Ok(speech_fallback)
    }

    pub fn cancel(&self) -> Result<()> {
        let mut state = lock_or_recover(&self.state);
        let was_active = state.phase != State::Idle;
        let result = self.interrupt(&mut state);
        drop(state);
        self.deps.overlay.clear().ok();
        if was_active {
            self.publish_state();
        }
        result
    }

    /// Typed questions skip audio and include screens only with recording permission.
    pub fn ask_typed(&self, text: &str) -> Result<AskOutcome> {
        if text.trim().is_empty() {
            return Err(Error::BadRequest(Reason::new(
                "问题为空",
                "the question is empty",
            )));
        }
        // Budget first: a blocked engine must not change state or write usage.
        let budget_now = self.deps.clock.now();
        if !self.deps.usage.can_start(budget_now)? {
            return Err(Error::BudgetExhausted);
        }
        let started = self.deps.clock.monotonic_ms();
        let started_at = self.deps.clock.now();
        let turn = VoiceRequest {
            engine: self,
            cancel: self.begin_request(State::Thinking)?,
        };
        turn.check()?;
        let config = self.deps.config_snapshot();
        let session_id = self.conversation_session("typed")?;

        let shots = self.typed_capture(&turn)?;
        let prepared = self.prepare_typed_ask(&config, text, shots)?;
        let answer =
            self.stream_typed_answer(&turn, &config, &prepared, &session_id, started_at)?;
        let (units, waived) = self.deps.usage.quote(&MeterInput {
            kind: UsageKind::Voice,
            task_id: None,
            session_id: Some(session_id.clone()),
            step: None,
            started_at,
            now: self.deps.clock.now(),
            outcome: UsageOutcome::Completed,
            task_already_charged: false,
            tokens: None,
        });
        let now = Utc::now();
        self.deps.store.commit_turn(&Turn {
            session_id: session_id.clone(),
            messages: vec![
                MessageRow {
                    id: uuid::Uuid::new_v4().to_string(),
                    session_id: session_id.clone(),
                    role: "user".into(),
                    content: text.to_string(),
                    model: None,
                    created_at: now,
                    meta_json: None,
                },
                MessageRow {
                    id: uuid::Uuid::new_v4().to_string(),
                    session_id: session_id.clone(),
                    role: "assistant".into(),
                    content: answer.parsed.plain_text.clone(),
                    model: Some(prepared.model.clone()),
                    created_at: now,
                    meta_json: None,
                },
            ],
            usage: Some(UsageRow {
                kind: "voice".into(),
                units,
                task_id: None,
                session_id: Some(session_id.clone()),
                waived,
                created_at: now,
                // The provider's own count, so a cheap answer and an expensive one are
                // not the same line in the ledger.
                meta_json: token_meta(answer.response.usage),
                step: None,
            }),
            task_update: None,
        })?;
        Ok(AskOutcome {
            session_id,
            transcript: text.to_string(),
            task_input: TaskInput::NoScreen,
            answer_text: answer.parsed.plain_text.clone(),
            parsed: answer.parsed,
            model: prepared.model,
            charged_units: units,
            timings: Timings {
                first_delta_ms: answer.first_delta_at.map(|t| t - started).unwrap_or(0),
                total_ms: self.deps.clock.monotonic_ms().saturating_sub(started),
                ..Default::default()
            },
        })
    }

    fn typed_capture(&self, turn: &VoiceRequest<'_>) -> Result<Vec<crate::ports::DisplayShot>> {
        // A typed question may point at the screen too (SRC-PRD C4). Capture
        // still goes through the single gate; without permission we answer
        // without pointing instead of failing the question.
        let shots = if self.deps.permissions.screen_recording() {
            turn.check()?;
            let guard = self.deps.gate.authorize(CaptureReason::TypedQuestion);
            let result = self.deps.screen.capture_all(&guard);
            guard.close();
            result.unwrap_or_default()
        } else {
            Vec::new()
        };
        turn.check()?;
        Ok(shots)
    }

    fn prepare_typed_ask(
        &self,
        config: &crate::config::Config,
        text: &str,
        shots: Vec<crate::ports::DisplayShot>,
    ) -> Result<PreparedAsk> {
        let displays: Vec<_> = shots.iter().map(|s| s.display.clone()).collect();
        let cursor_display = displays
            .iter()
            .position(|d| d.is_cursor_display)
            .unwrap_or(0);
        let target = self.deps.injector.focused();
        let card = target.as_ref().and_then(|t| prompt::teaching_card(&t.app));
        let images = shots
            .iter()
            .map(|s| crate::ports::ImageInput {
                screen_index: s.display.index,
                jpeg: s.png.clone(),
            })
            .collect::<Vec<_>>();

        let tier = router::route(RouteInput {
            text,
            has_screen: !shots.is_empty(),
            // The predicate existed and neither caller used it. Long text and the
            // keyword list still reached Deep on their own, but a short to-do that
            // matched neither fell back to the cheap tier however much work it asked
            // for.
            is_task: router::looks_like_task(text),
            // `ask_typed`'s answer is returned to a caller that renders it.
            answer_is_shown: true,
        });
        let model = config.effective_model(tier);
        if model.is_empty() {
            return Err(Error::NoModel);
        }
        let ctx = PromptContext {
            app_name: target.as_ref().map(|t| t.app.as_str()),
            teaching_card: card,
            memory_profile: &self.deps.memory.profile_text(),
            memory_projects: &self.deps.memory.projects_text(),
            displays: &displays,
            cursor_display,
            language: if config.voice.language.is_empty() {
                None
            } else {
                Some(&config.voice.language)
            },
            style_prefs: &[],
            user_drawing: false,
            drawing_region: None,
        };
        let request = ChatRequest {
            model: model.clone(),
            system: prompt::system_prompt(&ctx),
            messages: vec![ChatMessage::user(text)],
            images,
            tools: Vec::new(),
            max_tokens: config.voice.max_answer_tokens,
            temperature: 0.3,
        };
        Ok(PreparedAsk {
            displays,
            cursor_display,
            answer_is_shown: true,
            model,
            request,
        })
    }

    fn stream_typed_answer(
        &self,
        turn: &VoiceRequest<'_>,
        config: &crate::config::Config,
        prepared: &PreparedAsk,
        session_id: &str,
        started_at: chrono::DateTime<Utc>,
    ) -> Result<StreamedAnswer> {
        let (response, first_delta_at) = turn.stream(
            &prepared.request,
            config.voice.captions,
            session_id,
            started_at,
        )?;
        let cancelled = |_| turn.record_cancelled(session_id, started_at, Some(response.usage));
        let parsed =
            annotations::parse_reply(&response.text, &prepared.displays, prepared.cursor_display);
        turn.publish_answer(&parsed.plain_text).map_err(cancelled)?;
        let plan = annotations::plan_from(
            &parsed,
            &prepared.displays,
            &format!("{session_id}-{}", self.deps.clock.now().timestamp_millis()),
        );
        if let Some(plan) = &plan {
            turn.check().map_err(cancelled)?;
            if self.deps.overlay.show(plan).is_ok() {
                turn.check().map_err(cancelled)?;
                self.deps.emit(AppEvent::Annotations {
                    plan_id: plan.plan_id.clone(),
                });
                // A typed answer is never spoken, so nothing else would ever end
                // this pointer: no utterance, no end of turn, no next question.
                turn.check().map_err(cancelled)?;
                let _ = self.deps.overlay.clear_after(UNSPOKEN_POINTER_MS);
            }
        }
        turn.check().map_err(cancelled)?;
        Ok(StreamedAnswer {
            response,
            parsed,
            plan,
            first_delta_at,
        })
    }
}

#[cfg(test)]
mod drawing_region_tests {
    use super::VoiceEngine;
    use crate::geom::{Point, Trail};
    use crate::ports::DisplayInfo;

    fn display(index: usize, width: f64, scale: f64, cursor: bool) -> DisplayInfo {
        DisplayInfo {
            index,
            id: index as u32,
            name: format!("screen{index}"),
            origin_x: 0.0,
            origin_y: 0.0,
            width,
            height: 800.0,
            scale,
            is_primary: index == 0,
            is_cursor_display: cursor,
        }
    }

    fn trail(from: (f64, f64), to: (f64, f64)) -> Trail {
        Trail {
            // Three points, because a gesture needs a few before it means anything.
            points: vec![
                Point {
                    x: from.0,
                    y: from.1,
                },
                Point { x: to.0, y: to.1 },
                Point { x: to.0, y: from.1 },
            ],
        }
    }

    #[test]
    fn the_region_is_measured_on_the_display_the_cursor_is_on() {
        // Two displays, the second is the cursor's. The trail is in global logical
        // points, so the region has to be mapped through that display's scale and
        // picture shrink — using the first display would put the circle somewhere the
        // person never drew (#88 was that mistake in the overlay).
        let displays = vec![
            display(0, 1440.0, 1.0, false),
            display(1, 1920.0, 2.0, true),
        ];
        let region = VoiceEngine::drawing_region_for(
            Some(&trail((100.0, 100.0), (300.0, 300.0))),
            &displays,
            1,
        )
        .expect("a meaningful trail has a region");
        assert_eq!(region.0, 1, "the cursor's display");
        let scale = displays[1].to_picture(300.0, 300.0);
        assert!(
            (region.1.w - (scale.0 - displays[1].to_picture(100.0, 100.0).0).abs()).abs() < 1e-6,
            "the width is in picture pixels"
        );
    }

    #[test]
    fn a_trail_too_small_to_mean_anything_has_no_region() {
        let displays = vec![display(0, 1440.0, 2.0, true)];
        assert!(VoiceEngine::drawing_region_for(
            Some(&trail((10.0, 10.0), (11.0, 11.0))),
            &displays,
            0
        )
        .is_none());
        assert!(VoiceEngine::drawing_region_for(None, &displays, 0).is_none());
    }
}
