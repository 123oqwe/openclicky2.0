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
use crate::ports::{ChatMessage, ChatRequest, InjectOutcome, Role, SpeechOptions};
use crate::privacy::CaptureReason;
use crate::prompt::{self, PromptContext};
use crate::router::{self, RouteInput};
use crate::store::{MessageRow, Turn, UsageRow};
use crate::usage::{MeterInput, UsageKind, UsageOutcome};
use crate::AppEvent;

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
    if let Some(handle) = slot.lock().unwrap().take() {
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

pub struct VoiceEngine {
    deps: Arc<Deps>,
    state: Mutex<State>,
    conversation: Mutex<Option<Conversation>>,
    cancel: Arc<AtomicBool>,
    /// The utterance currently playing, so a new press can stop it.
    speech: Mutex<Option<std::sync::Arc<dyn crate::ports::SpeechHandle>>>,
}

impl VoiceEngine {
    pub fn new(deps: Arc<Deps>) -> Self {
        Self {
            deps,
            state: Mutex::new(State::Idle),
            conversation: Mutex::new(None),
            cancel: Arc::new(AtomicBool::new(false)),
            speech: Mutex::new(None),
        }
    }

    pub fn usage_meter(&self) -> &Arc<crate::usage::UsageMeter> {
        &self.deps.usage
    }

    pub fn state(&self) -> State {
        *self.state.lock().unwrap()
    }

    fn set_state(&self, s: State) {
        *self.state.lock().unwrap() = s;
        self.deps.emit(AppEvent::State(s));
    }

    /// Start a session. Called from the global hotkey handler.
    pub fn on_hotkey_down(&self) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if *state == State::Listening {
            return Ok(());
        }
        // Pressing the key while an answer is in flight interrupts it. The flag
        // stays set until the next request starts (`begin_request`), so the
        // in-flight stream actually observes the interruption instead of the
        // reset wiping it out in the same breath.
        if matches!(*state, State::Speaking | State::Thinking) {
            self.cancel.store(true, Ordering::SeqCst);
        }
        // Cut the audio off before the microphone opens. The cancel flag stops the next
        // step, but `say` is a subprocess that keeps talking, and whatever it says next
        // is what this recording captures.
        stop_live(&self.speech);
        self.deps.audio.start()?;
        *state = State::Listening;
        drop(state);
        self.deps.emit(AppEvent::State(State::Listening));
        Ok(())
    }

    /// Reset the cancel flag for a brand new request. Safe because an interrupted
    /// previous stream had the whole key-hold to notice its own cancellation.
    /// The session a turn belongs to. Reusing one for a while is what makes a
    /// follow-up a follow-up instead of a stranger's question.
    fn conversation_session(&self, kind: &str) -> Result<String> {
        let now = self.deps.clock.now();
        {
            let slot = self.conversation.lock().unwrap();
            if let Some(current) = slot.as_ref() {
                let age = now.signed_duration_since(current.started).num_seconds();
                if (0..CONVERSATION_TTL_SECS).contains(&age) {
                    return Ok(current.id.clone());
                }
            }
        }
        let id = self.deps.store.insert_session(kind, now)?;
        *self.conversation.lock().unwrap() = Some(Conversation {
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

    ///
    /// Two refusals, and the order between them is the point: a press too short to
    /// hold speech is not worth charging for, so the length is checked before the
    /// budget. Both leave the engine idle — a refused press has started nothing.
    /// `Thinking` is set between them, because a press that passes the length check
    /// has begun and the person should see that.
    fn open_turn(&self, clip: &crate::ports::AudioClip) -> Result<()> {
        if clip.duration_ms() < 200 {
            self.set_state(State::Idle);
            return Err(Error::TooShort);
        }
        self.set_state(State::Thinking);
        // Budget is checked before anything expensive: no capture, no STT, no
        // request when the day is spent (ADR-0010).
        let now = self.deps.clock.now();
        if !self.deps.usage.can_start(now)? {
            self.set_state(State::Idle);
            return Err(Error::BudgetExhausted);
        }
        Ok(())
    }

    /// Authorise the capture, take it, and report how long it took.
    ///
    /// The gate is opened here and closed before the result is handled, and any
    /// capture failure or permission refusal leaves the engine idle rather than
    /// thinking: a key press that cannot capture has not started a turn.
    pub(crate) fn capture_for_hotkey(
        &self,
        started: u64,
    ) -> Result<(Vec<crate::ports::DisplayShot>, u64)> {
        // Capture is authorised here and nowhere else (TR-02).
        if !self.deps.permissions.screen_recording() {
            self.set_state(State::Idle);
            return Err(Error::NoPermission(
                crate::error::Permission::ScreenRecording,
            ));
        }
        let shots = {
            let guard = self.deps.gate.authorize(CaptureReason::Hotkey);
            let result = self.deps.screen.capture_all(&guard);
            guard.close();
            match result {
                Ok(shots) => shots,
                Err(err) => {
                    self.set_state(State::Idle);
                    return Err(err);
                }
            }
        };
        let capture_ms = self.deps.clock.monotonic_ms().saturating_sub(started);
        Ok((shots, capture_ms))
    }

    fn begin_request(&self) {
        // A new press interrupts the previous answer, spoken or streaming.
        stop_live(&self.speech);
        self.cancel.store(false, Ordering::SeqCst);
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

    /// The raw cancel flag, for callers and tests that need to interrupt a
    /// request from outside the engine.
    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    /// The hotkey path's answer is consumed by the task runner, so this shorthand
    /// is the unread case.
    pub fn on_hotkey_up(&self) -> Result<AskOutcome> {
        self.on_hotkey_up_with_trail(None, false)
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
        let started = self.deps.clock.monotonic_ms();
        let started_at = self.deps.clock.now();
        let clip = self.deps.audio.stop()?;
        self.open_turn(&clip)?;
        self.begin_request();

        let config = self.deps.config_snapshot();
        let session_id = self.conversation_session("ask")?;

        let (shots, capture_ms) = self.capture_for_hotkey(started)?;

        let stt_started = self.deps.clock.monotonic_ms();
        let dict_hint = None;
        let transcript = self.deps.stt.transcribe(&clip, dict_hint)?;
        let stt_ms = self.deps.clock.monotonic_ms().saturating_sub(stt_started);

        if transcript.text.trim().is_empty() {
            self.set_state(State::Idle);
            return Err(Error::EmptyAudio);
        }
        self.deps.emit(AppEvent::Transcript {
            text: transcript.text.clone(),
            partial: false,
        });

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

        let drawing_region = Self::drawing_region_for(trail.as_ref(), &displays, cursor_display);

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

        let answer_is_shown = shows_task_answers || !router::looks_like_task(&transcript.text);
        let tier = router::route(RouteInput {
            text: &transcript.text,
            has_screen: !shots.is_empty(),
            // The typed path decides `is_task` from the sentence; here the caller has
            // already said whether it wants the task path at all.
            is_task: false,
            answer_is_shown,
        });
        let model = config.effective_model(tier);
        if model.is_empty() {
            self.set_state(State::Idle);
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
            .recent_messages(&session_id, 10)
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
        messages.push(ChatMessage::user(prompt::user_turn(
            &transcript.text,
            &labels,
        )));

        let request = ChatRequest {
            model: model.clone(),
            system,
            messages,
            images,
            tools: Vec::new(),
            max_tokens: config.voice.max_answer_tokens,
            temperature: 0.3,
        };

        let mut first_delta_at: Option<u64> = None;
        let mut emitted = 0usize;
        let response = {
            let deps = self.deps.clone();
            let cancel = self.cancel.clone();
            let mut on_delta = |delta: &str| {
                // A second key press stops the stream where it is.
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                if first_delta_at.is_none() {
                    first_delta_at = Some(deps.clock.monotonic_ms());
                }
                emitted += delta.len();
                if config.voice.captions {
                    deps.emit(AppEvent::Subtitle {
                        text: delta.to_string(),
                    });
                }
                deps.emit(AppEvent::Delta {
                    text: delta.to_string(),
                });
            };
            let stop = || cancel.load(Ordering::SeqCst);
            match self
                .deps
                .chat
                .complete_stream(&request, &mut on_delta, &stop)
            {
                Ok(r) => r,
                // A cancelled turn is what the user asked for, so it is not an
                // error: the caller sees the same cancelled state it always did.
                Err(Error::Cancelled) => {
                    self.set_state(State::Idle);
                    self.deps.overlay.clear().ok();
                    // The ledger has to say a turn happened, or "I stopped it" means
                    // "nothing was billed and nothing was written".
                    let _ = self.deps.usage.record_cancelled(
                        &self.deps.store,
                        crate::usage::UsageKind::Voice,
                        &session_id,
                        started_at,
                        self.deps.clock.now(),
                    );
                    return Err(Error::State("已取消".into()));
                }
                Err(e) => return Err(e),
            }
        };

        // A cancel that lands after the stream finished is still a turn the user stopped,
        // and it still has to reach the ledger: the answer was produced and paid for.
        if self.cancel.load(Ordering::SeqCst) {
            self.set_state(State::Idle);
            self.deps.overlay.clear().ok();
            let _ = self.deps.usage.record_cancelled_with(
                &self.deps.store,
                crate::usage::UsageKind::Voice,
                &session_id,
                started_at,
                self.deps.clock.now(),
                Some((response.usage.input_tokens, response.usage.output_tokens)),
            );
            return Err(Error::State("已取消".into()));
        }

        let parsed = annotations::parse_reply(&response.text, &displays, cursor_display);
        let plan_id = format!(
            "{}-{}",
            session_id,
            self.deps.clock.now().timestamp_millis()
        );
        let plan = annotations::plan_from(&parsed, &displays, &plan_id);

        self.set_state(State::Speaking);
        self.deps.emit(AppEvent::Answer {
            text: parsed.plain_text.clone(),
        });
        if let Some(p) = &plan {
            if let Err(e) = self.deps.overlay.show(p) {
                self.deps.emit(AppEvent::Notice {
                    code: "E_OVERLAY".into(),
                    message: e.user_message(),
                });
            }
            self.deps.emit(AppEvent::Annotations {
                plan_id: p.plan_id.clone(),
            });
        }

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
                // Shared, and the wait happens outside the lock: the press that should cut
                // this off takes the same lock, so waiting under it made "press again to
                // stop the speech" wait for the speech to end on its own.
                *self.speech.lock().unwrap() = Some(handle.clone());
                handle.wait();
                let mut slot = self.speech.lock().unwrap();
                if slot
                    .as_ref()
                    .is_some_and(|h| std::sync::Arc::ptr_eq(h, &handle))
                {
                    *slot = None;
                }
            }
            Err(e) => {
                speech_fallback = true;
                self.deps.emit(AppEvent::Notice {
                    code: "E_TTS".into(),
                    message: format!("{}（改为字幕与剪贴板）", e.user_message()),
                });
                // A fallback answer was not dictated, so it must never be
                // typed. Copying is the whole point of the fallback.
                if let Ok(InjectOutcome::CopiedOnly { replaced: true }) =
                    self.deps.injector.copy(&spoken)
                {
                    // The answer has to be somewhere, and the clipboard is the only place
                    // it can go. Replacing a screenshot or a copied file is still a loss,
                    // and staying quiet about it is the part worth fixing here: the person
                    // can copy it again if they know.
                    self.deps.emit(AppEvent::Notice {
                        code: "E_CLIPBOARD_REPLACED".into(),
                        message: "答案已复制到剪贴板，剪贴板里原来的内容被替换了。".into(),
                    });
                }
            }
        }

        // A press during playback sets the flag and stops the audio, and the answer it
        // was reading has already been produced and paid for. Recording it as completed
        // would bill a turn the user interrupted, so the cancelled row goes in here and
        // the turn ends without being typed.
        if self.cancel.load(Ordering::SeqCst) {
            self.deps.emit(AppEvent::Subtitle {
                text: spoken.clone(),
            });
            let _ = self.deps.usage.record_cancelled_with(
                &self.deps.store,
                UsageKind::Voice,
                &session_id,
                started_at,
                self.deps.clock.now(),
                Some((response.usage.input_tokens, response.usage.output_tokens)),
            );
            self.set_state(State::Idle);
            return Err(Error::State("已取消".into()));
        }

        // Expose the answer on the clipboard only when we could not speak.
        if speech_fallback {
            self.deps.emit(AppEvent::Subtitle {
                text: spoken.clone(),
            });
            // Nothing is spoken over this plan, so "until the speech ends" would
            // mean milliseconds. Hand the overlay a duration instead.
            if plan.is_some() {
                let _ = self.deps.overlay.clear_after(UNSPOKEN_POINTER_MS);
            }
        }

        let (units, now) = self.record_voice_turn(
            &session_id,
            &transcript.text,
            &parsed.plain_text,
            &model,
            started_at,
            response.usage,
        )?;

        // The pointer's life was the utterance, and the utterance is over. When
        // there was no utterance, the plan carries its own lifetime and the
        // overlay is what ends it.
        if !speech_fallback {
            self.deps.overlay.clear().ok();
        }
        self.set_state(State::Idle);

        let percent = self.deps.usage.state(now)?.percent;
        self.deps.emit(AppEvent::Usage { percent });
        let _ = emitted;

        let timings = Timings {
            capture_ms,
            stt_ms,
            // From the key press, not from the stream: the wait a person feels includes
            // capture and transcription, and starting the clock at the first byte of the
            // request would report a number nobody experiences.
            first_delta_ms: first_delta_at.map(|t| t - started).unwrap_or(0),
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
            task_input: if answer_is_shown {
                TaskInput::NoScreen
            } else {
                TaskInput::Spoken(request.images)
            },
            answer_text: parsed.plain_text.clone(),
            parsed,
            model,
            charged_units: units,
            timings,
        })
    }

    pub fn cancel(&self) -> Result<()> {
        self.cancel.store(true, Ordering::SeqCst);
        // A spoken answer is a child process, not a request: the flag above stops the
        // next step, and this stops the audio the user can hear.
        stop_live(&self.speech);
        self.deps.overlay.clear().ok();
        if self.state() != State::Idle {
            self.set_state(State::Idle);
        }
        Ok(())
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
        self.set_state(State::Thinking);
        let config = self.deps.config_snapshot();
        let session_id = self.conversation_session("typed")?;

        // A typed question may point at the screen too (SRC-PRD C4). Capture
        // still goes through the single gate; without permission we answer
        // without pointing instead of failing the question.
        let shots = if self.deps.permissions.screen_recording() {
            let guard = self.deps.gate.authorize(CaptureReason::TypedQuestion);
            let result = self.deps.screen.capture_all(&guard);
            guard.close();
            result.unwrap_or_default()
        } else {
            Vec::new()
        };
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
            self.set_state(State::Idle);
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
        self.begin_request();
        let cancel = self.cancel.clone();
        let mut first_delta_at: Option<u64> = None;
        let mut cancelled = false;
        let response = {
            let deps = self.deps.clone();
            let cancel = cancel.clone();
            let mut on_delta = |delta: &str| {
                if cancel.load(Ordering::SeqCst) {
                    cancelled = true;
                    return;
                }
                if first_delta_at.is_none() {
                    first_delta_at = Some(deps.clock.monotonic_ms());
                }
                if config.voice.captions {
                    deps.emit(AppEvent::Subtitle {
                        text: delta.to_string(),
                    });
                }
                deps.emit(AppEvent::Delta {
                    text: delta.to_string(),
                });
            };
            let stop = || cancel.load(Ordering::SeqCst);
            match self
                .deps
                .chat
                .complete_stream(&request, &mut on_delta, &stop)
            {
                Ok(r) => r,
                // A cancelled turn is what the user asked for, so it is not an
                // error: the caller sees the same cancelled state it always did.
                Err(Error::Cancelled) => {
                    self.set_state(State::Idle);
                    self.deps.overlay.clear().ok();
                    // The ledger has to say a turn happened, or "I stopped it" means
                    // "nothing was billed and nothing was written".
                    let _ = self.deps.usage.record_cancelled(
                        &self.deps.store,
                        crate::usage::UsageKind::Voice,
                        &session_id,
                        started_at,
                        self.deps.clock.now(),
                    );
                    return Err(Error::State("已取消".into()));
                }
                Err(e) => return Err(e),
            }
        };

        if cancelled || self.cancel.load(Ordering::SeqCst) {
            // Cancelled mid-stream: no Answer event, back to Idle, but the turn is still
            // recorded. The stream is stopped, so the provider bills part of it, and a
            // ledger with no row is a cost the user cannot see.
            self.set_state(State::Idle);
            self.deps.overlay.clear().ok();
            // The ledger has to say a turn happened, or "I stopped it" means
            // "nothing was billed and nothing was written".
            let _ = self.deps.usage.record_cancelled(
                &self.deps.store,
                crate::usage::UsageKind::Voice,
                &session_id,
                started_at,
                self.deps.clock.now(),
            );
            return Err(Error::State("已取消".into()));
        }
        let parsed = annotations::parse_reply(&response.text, &displays, cursor_display);
        self.set_state(State::Speaking);
        self.deps.emit(AppEvent::Answer {
            text: parsed.plain_text.clone(),
        });
        if let Some(plan) = annotations::plan_from(
            &parsed,
            &displays,
            &format!("{session_id}-{}", self.deps.clock.now().timestamp_millis()),
        ) {
            if self.deps.overlay.show(&plan).is_ok() {
                self.deps.emit(AppEvent::Annotations {
                    plan_id: plan.plan_id.clone(),
                });
                // A typed answer is never spoken, so nothing else would ever end
                // this pointer: no utterance, no end of turn, no next question.
                let _ = self.deps.overlay.clear_after(UNSPOKEN_POINTER_MS);
            }
        }
        // A cancelled ask never reaches this point: it returns before the turn is
        // written, so it costs nothing and records nothing. What is charged here
        // measures from the start of this ask to its answer.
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
                    content: parsed.plain_text.clone(),
                    model: Some(model.clone()),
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
                meta_json: token_meta(response.usage),
                step: None,
            }),
            task_update: None,
        })?;
        self.set_state(State::Idle);
        Ok(AskOutcome {
            session_id,
            transcript: text.to_string(),
            task_input: TaskInput::NoScreen,
            answer_text: parsed.plain_text.clone(),
            parsed,
            model,
            charged_units: units,
            timings: Timings {
                first_delta_ms: first_delta_at.map(|t| t - started).unwrap_or(0),
                total_ms: self.deps.clock.monotonic_ms().saturating_sub(started),
                ..Default::default()
            },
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
