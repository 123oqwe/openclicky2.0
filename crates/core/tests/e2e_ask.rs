//! L3: the whole ask pipeline with fakes. Proves capture gating, tag stripping,
//! coordinate conversion, usage metering and persistence in one pass.

mod support;

use openclicky_core::dictation::{DictationEngine, FinishTarget};
use openclicky_core::ports::{AudioSource, Clock, TargetInfo, TextInjector};
use openclicky_core::store::UsageRow;
use openclicky_core::voice::{State, VoiceEngine};
use openclicky_core::AppEvent;
use support::*;

#[test]
fn asks_answers_points_and_charges_once() {
    let h = harness(HarnessOpts {
        transcript: "这个按钮是干什么的".into(),
        chat: vec![ScriptedChat::text(
            "点了它会导出视频。[POINT:200,100:export:0]",
        )],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());

    engine.on_hotkey_down().unwrap();
    assert_eq!(engine.state(), State::Listening);
    let outcome = engine.on_hotkey_up().unwrap();

    assert_eq!(outcome.transcript, "这个按钮是干什么的");
    assert_eq!(outcome.answer_text, "点了它会导出视频。");
    assert!(!outcome.answer_text.contains("POINT"));

    // Picture 1280 wide for a 2880-physical display at scale 2, so
    // 200 picture px => 200 / (2 * 0.4444) = 225 logical px.
    let plan = &h.overlay.shown.lock().unwrap()[0];
    let target = plan.items[0].target.unwrap();
    assert!((target.x - 225.0).abs() < 0.8, "x was {}", target.x);
    assert!((target.y - 112.5).abs() < 0.8, "y was {}", target.y);
    assert_eq!(plan.items[0].label.as_deref(), Some("export"));

    // Speakable text only.
    assert_eq!(h.speech.said(), vec!["点了它会导出视频。".to_string()]);
    assert_eq!(outcome.charged_units, 1.0);
    assert_eq!(engine.state(), State::Idle);
}

#[test]
fn a_turn_records_its_own_latency() {
    let h = harness(HarnessOpts::default());
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    let outcome = engine.on_hotkey_up().unwrap();

    let day = h
        .clock
        .now()
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d")
        .to_string();
    let count = h.store.metric(&day, "turn.count").unwrap();
    assert_eq!(count, 1.0, "one turn must leave exactly one sample");

    let sum = h.store.metric(&day, "turn.first_delta_ms").unwrap();
    assert_eq!(
        sum, outcome.timings.first_delta_ms as f64,
        "the recorded sum must be the number the turn reported"
    );
}

#[test]
fn replacing_the_clipboard_is_said_out_loud() {
    // The spoken answer could not be delivered, so it goes to the clipboard. If that
    // replaced a screenshot or a copied file, the person has to be told: the fallback is
    // silent by nature and the loss is invisible otherwise.
    let h = harness(HarnessOpts {
        tts_fail: true,
        chat: vec![ScriptedChat::text("好。")],
        ..Default::default()
    });
    h.injector
        .clipboard_replaced
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up().unwrap();
    let said = h
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, AppEvent::Notice { code, .. } if code == "E_CLIPBOARD_REPLACED"));
    assert!(said, "the turn must say the clipboard content was replaced");
}

#[test]
fn an_unscripted_turn_is_an_error_not_an_empty_answer() {
    // The fake used to answer `ChatResponse::default()`, which meant a test that forgot
    // to script a turn still had something to assert on and passed without the provider
    // being asked anything real.
    let h = harness(HarnessOpts {
        chat: Vec::new(),
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    let err = engine
        .on_hotkey_up()
        .expect_err("an unscripted turn must fail loudly");
    assert_eq!(err.code(), "E_INTERNAL");
    assert!(
        format!("{err:?}").contains("complete_stream path"),
        "the error must name the scripted fake, not an empty answer: {err:?}"
    );
}

#[test]
fn an_unscripted_complete_call_is_an_error_too() {
    // The stream path is what a turn uses; `complete` is used by the tools that ask for a
    // single answer. One test per path, so a mutation of either is attributable.
    let h = harness(HarnessOpts {
        chat: Vec::new(),
        ..Default::default()
    });
    let req = openclicky_core::ports::ChatRequest {
        model: "m".into(),
        system: String::new(),
        messages: Vec::new(),
        images: Vec::new(),
        tools: Vec::new(),
        max_tokens: 16,
        temperature: 0.0,
    };
    let err = openclicky_core::ports::ChatProvider::complete(h.chat.as_ref(), &req)
        .expect_err("an unscripted complete call must fail loudly");
    assert!(
        format!("{err:?}").contains("complete path"),
        "the error must name the call path: {err:?}"
    );
}

#[test]
fn capture_happens_exactly_once_per_question() {
    // Two turns, so two scripted answers. This test used to run the second turn against
    // a fake that answered nothing, and the empty default made that pass.
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("好。"), ScriptedChat::text("好。")],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());

    // No key, no capture (INV-1).
    assert_eq!(h.screen.capture_count(), 0);

    engine.on_hotkey_down().unwrap();
    assert_eq!(
        h.screen.capture_count(),
        0,
        "recording alone must not capture"
    );

    engine.on_hotkey_up().unwrap();
    assert_eq!(h.screen.capture_count(), 1);

    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up().unwrap();
    assert_eq!(h.screen.capture_count(), 2);
}

#[test]
fn short_press_is_rejected_and_not_charged() {
    let h = harness(HarnessOpts {
        audio_ms: 199,
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    let err = engine.on_hotkey_up().unwrap_err();
    assert_eq!(err.code(), "E_SHORT");
    assert_eq!(engine.state(), State::Idle);
    assert_eq!(
        h.screen.capture_count(),
        0,
        "no capture for a rejected press"
    );
    let now = chrono::Utc::now();
    let usage = h
        .store
        .usage_between(
            now - chrono::Duration::hours(1),
            now + chrono::Duration::hours(1),
        )
        .unwrap();
    assert!(usage.is_empty(), "a 199ms press costs nothing");
}

fn last_voice_state(h: &Harness) -> Option<State> {
    let events = h.events.lock().unwrap();
    events.iter().rev().find_map(|e| match e {
        AppEvent::State(state) => Some(*state),
        _ => None,
    })
}

#[test]
fn a_delayed_state_notification_cannot_hide_the_next_recording() {
    use std::sync::{Arc, Weak};

    let mut h = harness(HarnessOpts::default());
    let engine = Arc::new_cyclic(|weak: &Weak<VoiceEngine>| {
        let engine = weak.clone();
        let deps = Arc::get_mut(&mut h.deps).unwrap();
        let deliver = deps.events.clone();
        deps.events = Arc::new(move |event| {
            if matches!(event, AppEvent::State(State::Thinking)) {
                engine.upgrade().unwrap().on_hotkey_down().unwrap();
            }
            deliver(event);
        });
        VoiceEngine::new(h.deps.clone())
    });

    assert!(engine.ask_typed("first").is_err());
    assert!(h.audio.is_recording());
    assert_eq!(engine.state(), State::Listening);
    assert_eq!(last_voice_state(&h), Some(State::Listening));
}

#[test]
fn a_failed_microphone_start_after_interrupting_an_answer_announces_idle() {
    use std::sync::Arc;

    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("first")],
        ..Default::default()
    });
    let engine = Arc::new(VoiceEngine::new(h.deps.clone()));
    let weak = Arc::downgrade(&engine);
    *h.audio.fail_start.lock().unwrap() = true;
    *h.chat.on_delta.lock().unwrap() = Some(Arc::new(move |_| {
        assert!(weak.upgrade().unwrap().on_hotkey_down().is_err());
    }));

    assert!(engine.ask_typed("first").is_err());
    assert!(!h.audio.is_recording());
    assert!(!engine.hotkey_held());
    assert_eq!(engine.state(), State::Idle);
    assert_eq!(last_voice_state(&h), Some(State::Idle));
}

fn timed_dictation_after_refused_talk(action: impl FnOnce(&VoiceEngine)) -> Harness {
    let h = harness(HarnessOpts {
        transcript: "keep this note".into(),
        ..Default::default()
    });
    let dictation = DictationEngine::new(h.deps.clone());
    let voice = VoiceEngine::new(h.deps.clone());
    dictation.start().unwrap();
    assert!(voice.on_hotkey_down().is_err());
    action(&voice);
    assert!(h.audio.is_recording());
    assert!(voice.on_hotkey_up().is_err());
    assert!(h.audio.is_recording());
    let result = dictation.finish_with(FinishTarget::Caller).unwrap();
    assert_eq!(result.final_text, "keep this note");
    assert!(h.injector.texts().is_empty());
    h
}

#[test]
fn a_refused_talk_press_cannot_discard_a_timed_dictation() {
    let h = timed_dictation_after_refused_talk(|voice| voice.cancel().unwrap());
    assert_eq!(h.screen.capture_count(), 0);
    assert!(h.chat.requests.lock().unwrap().is_empty());
}

#[test]
fn typing_after_a_refused_talk_press_preserves_timed_dictation() {
    let h = timed_dictation_after_refused_talk(|voice| {
        voice.ask_typed("instead").unwrap();
    });
    assert_eq!(h.screen.capture_count(), 1);
    assert_eq!(h.chat.requests.lock().unwrap().len(), 1);
}

struct TalkRecording {
    harness: Harness,
    voice: VoiceEngine,
    dictation: DictationEngine,
    stt: std::sync::Arc<FakeTranscriber>,
}

impl TalkRecording {
    fn assert_untouched(&self) {
        assert!(self.harness.audio.is_recording());
        assert_eq!(*self.stt.calls.lock().unwrap(), 0);
        assert!(self.harness.injector.texts().is_empty());
        assert_eq!(self.harness.screen.capture_count(), 0);
        assert!(self.harness.chat.requests.lock().unwrap().is_empty());
    }
}

fn talk_with_refused_dictation() -> TalkRecording {
    let mut h = harness(HarnessOpts {
        target: Some(TargetInfo::editor("Notes")),
        ..Default::default()
    });
    let stt = FakeTranscriber::new("only for the model");
    std::sync::Arc::get_mut(&mut h.deps).unwrap().stt = stt.clone();
    let voice = VoiceEngine::new(h.deps.clone());
    let dictation = DictationEngine::new(h.deps.clone());
    voice.on_hotkey_down().unwrap();
    assert!(dictation.start().is_err());
    TalkRecording {
        harness: h,
        voice,
        dictation,
        stt,
    }
}

#[test]
fn a_refused_dictation_tick_cannot_transcribe_a_talk_recording() {
    let talk = talk_with_refused_dictation();
    assert!(talk.dictation.tick().unwrap().is_none());
    talk.assert_untouched();
}

#[test]
fn a_refused_dictation_cannot_read_or_stop_a_talk_recording() {
    let talk = talk_with_refused_dictation();
    assert!(talk.dictation.finish().is_err());
    talk.assert_untouched();
    talk.dictation.cancel().unwrap();
    talk.assert_untouched();
}

fn release_talk_after_refused_dictation() -> TalkRecording {
    let talk = talk_with_refused_dictation();
    assert!(talk.dictation.tick().unwrap().is_none());
    assert!(talk.dictation.finish().is_err());
    talk.dictation.cancel().unwrap();
    talk.assert_untouched();
    let outcome = talk.voice.on_hotkey_up().unwrap();
    assert_eq!(outcome.transcript, "only for the model");
    talk
}

#[test]
fn talk_submits_once_on_release_after_refusing_dictation() {
    let talk = release_talk_after_refused_dictation();
    assert_eq!(*talk.stt.calls.lock().unwrap(), 1);
    assert_eq!(talk.harness.chat.requests.lock().unwrap().len(), 1);
    assert_eq!(talk.harness.screen.capture_count(), 1);
}

#[test]
fn dictation_can_start_after_talk_releases_the_microphone() {
    let talk = release_talk_after_refused_dictation();
    talk.dictation.start().unwrap();
    assert!(talk.harness.audio.is_recording());
    talk.dictation.cancel().unwrap();
    assert!(!talk.harness.audio.is_recording());
}

#[test]
fn a_repeated_press_cannot_submit_discarded_audio() {
    for typed in [false, true] {
        let h = harness(HarnessOpts::default());
        let engine = VoiceEngine::new(h.deps.clone());
        engine.on_hotkey_down().unwrap();
        if typed {
            engine.ask_typed("instead").unwrap();
        } else {
            engine.cancel().unwrap();
        }

        assert!(engine.hotkey_held());
        engine.on_hotkey_down().unwrap();
        let released = engine.on_hotkey_up();
        assert!(!engine.hotkey_held());
        assert_eq!(*h.audio.starts.lock().unwrap(), 1);
        assert!(released.is_err());
        assert!(!h.audio.is_recording());
        assert_eq!(h.screen.capture_count(), u32::from(typed));
        assert_eq!(h.chat.requests.lock().unwrap().len(), usize::from(typed));
    }
}

#[test]
fn a_queued_release_cannot_stop_or_submit_the_next_recording() {
    for (typed, cancel) in [(false, true), (true, false), (false, false)] {
        let h = harness(HarnessOpts {
            chat: vec![ScriptedChat::text("ok"), ScriptedChat::text("next")],
            ..Default::default()
        });
        let engine = std::sync::Arc::new(VoiceEngine::new(h.deps.clone()));
        engine.on_hotkey_down().unwrap();
        if typed {
            engine.ask_typed("instead").unwrap();
        } else if cancel {
            engine.cancel().unwrap();
        }
        let old_release = engine.prepare_hotkey_release(Default::default());
        assert!(!engine.hotkey_held());
        engine.on_hotkey_down().unwrap();
        assert_eq!(*h.audio.starts.lock().unwrap(), 2);

        let old = old_release();
        assert!(h.audio.is_recording());
        assert!(engine.hotkey_held());
        assert_eq!(engine.state(), State::Listening);
        assert!(old.is_err());
        assert_eq!(h.screen.capture_count(), u32::from(typed));
        assert_eq!(h.chat.requests.lock().unwrap().len(), usize::from(typed));

        let current_release = engine.prepare_hotkey_release(Default::default());
        current_release().unwrap();
        assert!(!engine.hotkey_held());
        assert!(!h.audio.is_recording());
        assert_eq!(h.screen.capture_count(), u32::from(typed) + 1);
        assert_eq!(
            h.chat.requests.lock().unwrap().len(),
            usize::from(typed) + 1
        );
    }
}

#[test]
fn releasing_a_canceled_recording_sends_nothing() {
    let h = harness(HarnessOpts::default());
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.cancel().unwrap();
    assert!(!h.audio.is_recording());
    let released = engine.on_hotkey_up();

    assert!(!h.audio.is_recording());
    assert_eq!(h.screen.capture_count(), 0);
    assert!(h.chat.last_request().is_none());
    assert!(released.is_err());
    assert_eq!(engine.state(), State::Idle);
}

#[test]
fn a_typed_question_does_not_submit_the_held_recording_on_release() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("typed"), ScriptedChat::text("old")],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    assert_eq!(engine.ask_typed("first").unwrap().answer_text, "typed");
    assert!(!h.audio.is_recording());
    let released = engine.on_hotkey_up();

    assert!(!h.audio.is_recording());
    assert_eq!(h.screen.capture_count(), 1);
    assert_eq!(h.chat.requests.lock().unwrap().len(), 1);
    assert!(released.is_err());
    assert_eq!(engine.state(), State::Idle);
}

#[test]
fn silent_tts_falls_back_to_text_and_clipboard() {
    let h = harness(HarnessOpts {
        tts_fail: true,
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    let outcome = engine.on_hotkey_up().unwrap();

    assert!(h.speech.said().is_empty());
    assert!(
        h.injector.texts().is_empty(),
        "a fallback answer must never be typed, got {:?}",
        h.injector.texts()
    );
    assert!(
        h.injector
            .copied()
            .iter()
            .any(|t| t == &outcome.answer_text),
        "answer must still reach the clipboard"
    );
}

#[test]
fn missing_model_is_a_clear_error() {
    let h = harness(HarnessOpts::default());
    h.deps.config.write().unwrap().provider.chat_model.clear();
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    let err = engine.on_hotkey_up().unwrap_err();
    assert_eq!(err.code(), "E_MODEL");
}

#[test]
fn messages_and_usage_are_persisted_together() {
    let h = harness(HarnessOpts::default());
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    let outcome = engine.on_hotkey_up().unwrap();

    let msgs = h.store.recent_messages(&outcome.session_id, 10).unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].role, "user");
    assert_eq!(msgs[1].role, "assistant");

    let now = chrono::Utc::now();
    let usage = h
        .store
        .usage_between(
            now - chrono::Duration::hours(1),
            now + chrono::Duration::hours(1),
        )
        .unwrap();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].units, 1.0);
    assert!(!usage[0].waived);
}

#[test]
fn a_turn_and_its_charge_are_one_call() {
    // `commit_turn` moved into store/conversation.rs and the surface check asks the
    // cited tests to call it by name, not only through the engine. It is the one write
    // that puts messages, the charge and a task state change in a single transaction.
    let h = harness(HarnessOpts::default());
    let session = h.store.insert_session("ask", chrono::Utc::now()).unwrap();
    let now = chrono::Utc::now();
    h.store
        .commit_turn(&openclicky_core::store::Turn {
            session_id: session.clone(),
            messages: vec![openclicky_core::store::MessageRow {
                id: "m1".into(),
                session_id: session.clone(),
                role: "user".into(),
                content: "你好".into(),
                model: None,
                created_at: now,
                meta_json: None,
            }],
            usage: Some(openclicky_core::store::UsageRow {
                kind: "voice".into(),
                units: 1.0,
                task_id: None,
                session_id: Some(session.clone()),
                waived: false,
                created_at: now,
                meta_json: None,
                step: None,
            }),
            task_update: None,
        })
        .unwrap();
    assert_eq!(h.store.recent_messages(&session, 10).unwrap().len(), 1);
    let usage = h
        .store
        .usage_between(
            now - chrono::Duration::hours(1),
            now + chrono::Duration::hours(1),
        )
        .unwrap();
    assert_eq!(usage.len(), 1, "the charge committed with the message");
}

#[test]
fn typed_question_captures_once_and_can_point() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("在左边。[POINT:100,100:left:0]")],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    let outcome = engine.ask_typed("这个东西在哪").unwrap();
    assert_eq!(outcome.answer_text, "在左边。");
    // A typed question still goes through the gate, once (SRC-PRD C4).
    assert_eq!(*h.audio.starts.lock().unwrap(), 0);
    assert_eq!(h.screen.capture_count(), 1);
    let images = h.chat.last_request().unwrap().images;
    assert_eq!(images.len(), 2);
    for (index, image) in images.iter().enumerate() {
        assert_eq!(image.screen_index, index);
        assert_eq!(image.jpeg, screen_marker(index));
    }
    assert!(
        !h.overlay.shown.lock().unwrap().is_empty(),
        "a typed answer with a POINT tag must draw"
    );
    assert!(!h.audio.is_recording());
}

#[test]
fn spoken_and_typed_prompts_skip_credential_lines_without_rewriting_memory() {
    use openclicky_core::memory::Memory;
    use std::{fs, sync::Arc};

    let mut h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("好。"), ScriptedChat::text("好的。")],
        ..Default::default()
    });
    let dir = h._dir.path().join("memory");
    let long = "详".repeat(1201);
    let profile =
        format!("{long}\nprefer short Authorization: Bearer fixture-marker\nUse metric units");
    let projects = "- 2026-01-01 token=project-marker project-tail\n- 2026-01-02 Export as PDF";
    fs::write(dir.join("profile.md"), &profile).unwrap();
    fs::write(dir.join("projects.md"), projects).unwrap();
    Arc::get_mut(&mut h.deps).unwrap().memory = Arc::new(Memory::load(&dir).unwrap());

    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up().unwrap();
    engine.ask_typed("Which format?").unwrap();

    let requests = h.chat.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for req in requests.iter() {
        assert!(req.system.contains(&long));
        assert!(req.system.contains("Use metric units"));
        assert!(req.system.contains("Export as PDF"));
        assert!(!req.system.contains("fixture-marker"));
        assert!(!req.system.contains("prefer short"));
        assert!(!req.system.contains("2026-01-01"));
        assert!(!req.system.contains("project-marker"));
        assert!(!req.system.contains("project-tail"));
    }
    assert_eq!(fs::read_to_string(dir.join("profile.md")).unwrap(), profile);
    assert_eq!(
        fs::read_to_string(dir.join("projects.md")).unwrap(),
        projects
    );
}

#[test]
fn first_typed_question_works_after_a_spoken_question_is_denied_screen_access() {
    use openclicky_core::ports::ChatMessage;
    use openclicky_core::{Error, Permission};
    use std::sync::atomic::Ordering;

    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("在左边。[POINT:100,100:left:0]")],
        ..Default::default()
    });
    h.probe.screen.store(false, Ordering::SeqCst);
    let engine = VoiceEngine::new(h.deps.clone());

    engine.on_hotkey_down().unwrap();
    assert!(matches!(
        engine.on_hotkey_up(),
        Err(Error::NoPermission(Permission::ScreenRecording))
    ));
    assert_eq!(engine.state(), State::Idle);
    assert!(h.chat.last_request().is_none());
    assert!(!h.audio.is_recording());
    let starts_before_typing = *h.audio.starts.lock().unwrap();

    let question = "这个东西在哪";
    let outcome = engine.ask_typed(question).unwrap();
    assert_eq!(outcome.answer_text, "在左边。");
    assert_eq!(engine.state(), State::Idle);
    assert_eq!(*h.audio.starts.lock().unwrap(), starts_before_typing);
    assert_eq!(h.deps.gate.opens(), 0);
    assert_eq!(h.screen.capture_count(), 0);
    assert!(h.overlay.shown.lock().unwrap().is_empty());

    let requests = h.chat.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].messages, [ChatMessage::user(question)]);
    assert!(requests[0].images.is_empty());
}

#[test]
fn a_failed_capture_ends_the_spoken_turn_and_allows_a_text_only_question() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("答复。[POINT:100,100:left:0]")],
        ..Default::default()
    });
    h.screen.displays.lock().unwrap().clear();
    let engine = VoiceEngine::new(h.deps.clone());

    engine.on_hotkey_down().unwrap();
    assert!(matches!(
        engine.on_hotkey_up(),
        Err(openclicky_core::Error::Internal(message)) if message == "no display"
    ));
    assert_eq!(engine.state(), State::Idle);
    assert!(!h.audio.is_recording());
    assert_eq!(h.screen.capture_count(), 1);
    assert!(h.chat.last_request().is_none());

    engine.ask_typed("这个按钮是干什么的").unwrap();
    assert_eq!(engine.state(), State::Idle);
    assert_eq!(h.screen.capture_count(), 2);
    assert!(h.chat.last_request().unwrap().images.is_empty());
    assert!(h.overlay.shown.lock().unwrap().is_empty());
}

#[test]
fn a_late_capture_failure_does_not_end_the_next_recording() {
    use std::time::{Duration, Instant};

    let h = harness(HarnessOpts::default());
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();

    std::thread::scope(|scope| {
        let mut displays = h.screen.displays.lock().unwrap();
        displays.clear();
        let previous = scope.spawn(|| engine.on_hotkey_up());
        let deadline = Instant::now() + Duration::from_secs(5);
        while h.screen.capture_count() == 0 {
            assert!(Instant::now() < deadline, "capture did not start");
            std::thread::yield_now();
        }
        engine.on_hotkey_down().unwrap();
        drop(displays);
        assert!(matches!(
            previous.join().unwrap(),
            Err(openclicky_core::Error::Internal(message)) if message == "no display"
        ));
    });

    assert!(h.audio.is_recording());
    assert_eq!(engine.state(), State::Listening);
    assert!(h.chat.last_request().is_none());
}

#[test]
fn pointing_on_a_negative_origin_display_uses_the_right_offset() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("在左边那块屏。[POINT:100,100:left:1]")],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up().unwrap();
    let plan = &h.overlay.shown.lock().unwrap()[0];
    let t = plan.items[0].target.unwrap();
    // 1920-physical display shrinks to 1280 (x1.5), origin -1920.
    assert!((t.x - (-1770.0)).abs() < 0.8, "x was {}", t.x);
    assert!((t.y - 150.0).abs() < 0.8, "y was {}", t.y);
}

#[test]
fn injector_target_kind_is_passed_through() {
    let h = harness(HarnessOpts {
        target: Some(TargetInfo::editor("Final Cut Pro")),
        ..Default::default()
    });
    // Just assert the fake is wired; teaching cards are exercised in prompt tests.
    assert_eq!(h.injector.focused().unwrap().app, "Final Cut Pro");
}

#[test]
fn a_gesture_puts_the_circled_region_into_the_prompt() {
    use openclicky_core::geom::{Point, Trail};
    let h = harness(HarnessOpts::default());
    let mut trail = Trail::default();
    for (x, y) in [
        (100.0, 100.0),
        (300.0, 100.0),
        (300.0, 200.0),
        (100.0, 200.0),
    ] {
        trail.push(Point { x, y });
    }
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up_with_trail(Some(trail), false).unwrap();

    let req = h.chat.last_request().expect("a request was made");
    // 2880-physical display shrinks to 1280: x0.8889 in logical space.
    assert!(
        req.system.contains("the user circled"),
        "prompt: {}",
        req.system
    );
    assert!(
        req.system.contains("w=178"),
        "width in picture px: {}",
        req.system
    );
    assert!(
        req.system.contains("h=89"),
        "height in picture px: {}",
        req.system
    );
}

#[test]
fn no_gesture_leaves_the_prompt_clean() {
    let h = harness(HarnessOpts::default());
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up().unwrap();
    let req = h.chat.last_request().expect("a request was made");
    assert!(!req.system.contains("the user circled"));
}

// ---- budget and streaming contracts ----

/// Burn the daily allowance so the meter reports `blocked`.
fn exhaust_budget(h: &Harness) {
    h.store
        .insert_usage(&UsageRow {
            kind: "voice".into(),
            units: 1_000.0,
            task_id: None,
            session_id: None,
            waived: false,
            created_at: chrono::Utc::now(),
            step: None,
            meta_json: None,
        })
        .unwrap();
}

#[test]
fn exhausted_budget_blocks_a_typed_question_before_any_request() {
    let h = harness(HarnessOpts::default());
    let engine = VoiceEngine::new(h.deps.clone());
    exhaust_budget(&h);

    let err = engine.ask_typed("怎么打开设置").unwrap_err();
    assert_eq!(err.code(), "E_BUDGET");
    assert_eq!(engine.state(), State::Idle, "the state must not change");
    assert!(
        h.chat.last_request().is_none(),
        "no request may leave the machine when the budget is gone"
    );
    let rows = h
        .store
        .usage_between(
            chrono::Utc::now() - chrono::Duration::hours(1),
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .unwrap();
    assert_eq!(rows.len(), 1, "the guard writes no usage of its own");
}

#[test]
fn exhausted_budget_blocks_the_hotkey_path_too() {
    let h = harness(HarnessOpts::default());
    let engine = VoiceEngine::new(h.deps.clone());
    exhaust_budget(&h);

    engine.on_hotkey_down().unwrap();
    let err = engine.on_hotkey_up().unwrap_err();
    assert_eq!(err.code(), "E_BUDGET");
    assert_eq!(h.screen.capture_count(), 0, "no capture without budget");
    assert!(h.chat.last_request().is_none());
    assert_eq!(engine.state(), State::Idle);
}

#[test]
fn a_typed_imperative_takes_the_deep_tier_and_a_question_does_not() {
    // A typed answer reaches the screen, so the tier decides what a person reads.
    for (text, want_deep) in [("帮我整理这周的会议记录", true), ("怎么打开设置", false)]
    {
        let h = harness(HarnessOpts {
            chat: vec![ScriptedChat::text("好。")],
            ..Default::default()
        });
        {
            let mut config = h.config.write().unwrap();
            config.provider.deep_model = "deep-model-marker".into();
            config.provider.fast_model = "fast-model-marker".into();
        }
        let engine = VoiceEngine::new(h.deps.clone());
        let outcome = engine.ask_typed(text).unwrap();
        let want = if want_deep {
            "deep-model-marker"
        } else {
            "fast-model-marker"
        };
        assert_eq!(outcome.model, want, "typed {text:?} picked the wrong tier");
    }
}

#[test]
fn a_spoken_answer_nobody_reads_never_buys_the_deep_tier() {
    // "分析" is one of router::DEEP_KEYWORDS. apps/desktop/src/main.rs:1161 turns a
    // spoken transcript into a task and never emits answer_text, so the deep model
    // would be paid for, and waited on, to produce a string nobody reads.
    let h = harness(HarnessOpts {
        transcript: "帮我分析本周数据".into(),
        chat: vec![ScriptedChat::text("好。")],
        ..Default::default()
    });
    {
        let mut config = h.config.write().unwrap();
        config.provider.deep_model = "deep-model-marker".into();
        config.provider.fast_model = "fast-model-marker".into();
    }
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    let outcome = engine.on_hotkey_up().unwrap();
    assert_eq!(
        outcome.model, "fast-model-marker",
        "an unread answer must leave at the cheap tier however it is worded"
    );
    let openclicky_core::agent::runner::TaskInput::Spoken(images) = outcome.task_input else {
        panic!("the handoff needs the frame from the hotkey");
    };
    assert_eq!(h.screen.capture_count(), 1);
    assert!(!images.is_empty());
    assert_eq!(images, h.chat.last_request().unwrap().images);
}

#[test]
fn a_spoken_question_keeps_the_tier_its_words_earned() {
    // The desktop drops the answer for a task and shows it for a question, and it
    // cannot tell which before the sentence exists. Passing "nobody reads this" for
    // every spoken turn made every question cheap, 为什么 included.
    let h = harness(HarnessOpts {
        transcript: "这个报错为什么会出现".into(),
        chat: vec![ScriptedChat::text("好。")],
        ..Default::default()
    });
    {
        let mut config = h.config.write().unwrap();
        config.provider.deep_model = "deep-model-marker".into();
        config.provider.fast_model = "fast-model-marker".into();
    }
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    let spoken = engine.on_hotkey_up().unwrap();
    assert!(matches!(
        spoken.task_input,
        openclicky_core::agent::runner::TaskInput::NoScreen
    ));
    assert_eq!(
        spoken.model, "deep-model-marker",
        "a spoken question is shown, so the word that earned the deep tier still counts"
    );
}

#[test]
fn typed_answers_stream_deltas_then_the_answer() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text(
            "用快捷键就能打开设置，按两下 Control 试试看。",
        )],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    let outcome = engine.ask_typed("怎么打开设置").unwrap();
    assert_eq!(
        outcome.answer_text,
        "用快捷键就能打开设置，按两下 Control 试试看。"
    );

    let events = h.events.lock().unwrap();
    let deltas = events
        .iter()
        .filter(|e| matches!(e, AppEvent::Delta { .. }))
        .count();
    assert!(deltas >= 2, "expected a stream, got {deltas} delta events");
    let last_delta = events
        .iter()
        .rposition(|e| matches!(e, AppEvent::Delta { .. }))
        .unwrap();
    let answer = events
        .iter()
        .position(|e| matches!(e, AppEvent::Answer { .. }))
        .expect("an answer event closes the stream");
    assert!(answer > last_delta, "the answer comes after the deltas");
}

#[test]
fn cancelling_a_typed_answer_stops_the_stream_and_records_the_turn() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text(
            "第一段内容在这里，第二段内容在后面，第三段也要被丢掉。",
        )],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());

    // The fake chat calls this hook after every delta. The first one cancels the
    // request, exactly like a second key press would.
    let cancel_flag = engine.cancel_token();
    let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let armed_in_hook = armed.clone();
    *h.chat.on_delta.lock().unwrap() = Some(std::sync::Arc::new(move |_d: &str| {
        if armed_in_hook.swap(false, std::sync::atomic::Ordering::SeqCst) {
            cancel_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }));

    let err = engine.ask_typed("怎么打开设置").unwrap_err();
    assert_eq!(err.code(), "E_STATE");
    assert_eq!(engine.state(), State::Idle, "cancel returns to idle");

    let events = h.events.lock().unwrap();
    let deltas = events
        .iter()
        .filter(|e| matches!(e, AppEvent::Delta { .. }))
        .count();
    assert_eq!(deltas, 1, "nothing is emitted after the cancel");
    assert!(
        !events.iter().any(|e| matches!(e, AppEvent::Answer { .. })),
        "a canceled answer never gets an answer event"
    );
    drop(events);

    let rows = h
        .store
        .usage_between(
            chrono::Utc::now() - chrono::Duration::hours(1),
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .unwrap();
    // The stream is stopped, so the provider bills part of it. A ledger with no row made
    // that cost invisible: the user pressed again to save money and nothing moved.
    assert_eq!(rows.len(), 1, "a cancelled turn is still a turn: {rows:?}");
    assert!(rows[0].waived, "an abandoned question is not charged");
    assert!(
        rows[0].units > 0.0,
        "a waived row keeps its nominal units, like every other waived row: {}",
        rows[0].units
    );
    assert!(
        rows[0]
            .meta_json
            .as_deref()
            .unwrap_or("")
            .contains("cancelled"),
        "the row has to say what happened: {:?}",
        rows[0].meta_json
    );
}

#[test]
fn releasing_a_new_press_does_not_revive_an_interrupted_stream() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    for typed in [false, true] {
        let h = harness(HarnessOpts {
            chat: vec![
                ScriptedChat::text("old text that must stay interrupted"),
                ScriptedChat::text("new"),
            ],
            ..Default::default()
        });
        let engine = Arc::new(VoiceEngine::new(h.deps.clone()));
        let weak = Arc::downgrade(&engine);
        let first = AtomicBool::new(true);
        *h.chat.on_delta.lock().unwrap() = Some(Arc::new(move |_| {
            if first.swap(false, Ordering::SeqCst) {
                let engine = weak.upgrade().unwrap();
                engine.on_hotkey_down().unwrap();
                assert_eq!(engine.on_hotkey_up().unwrap().answer_text, "new");
            }
        }));

        let previous = if typed {
            engine.ask_typed("first")
        } else {
            engine.on_hotkey_down().unwrap();
            engine.on_hotkey_up()
        };

        let events = h.events.lock().unwrap();
        let answers: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                AppEvent::Answer { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(answers, ["new"], "typed first: {typed}");
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AppEvent::Delta { .. }))
                .count(),
            2
        );
        assert_eq!(previous.unwrap_err().code(), "E_STATE");
        assert_eq!(h.speech.said(), ["new"]);
        assert_eq!(engine.state(), State::Idle);
        drop(events);

        let now = h.clock.now();
        let rows = h
            .store
            .usage_between(
                now - chrono::Duration::hours(1),
                now + chrono::Duration::hours(1),
            )
            .unwrap();
        assert_eq!(rows.len(), 2);
        let cancelled = rows
            .iter()
            .filter(|row| {
                row.meta_json
                    .as_deref()
                    .is_some_and(|meta| meta.contains("cancelled"))
            })
            .count();
        assert_eq!(cancelled, 1);
    }
}

#[test]
fn a_speech_handle_can_be_cancelled_before_it_finishes() {
    // The contract the engine relies on: `speak` hands back something that can be stopped
    // from another thread while `wait` is in progress. When the handle was a `Box` owned
    // by the waiting call, the press had nothing to reach.
    let h = harness(HarnessOpts::default());
    let handle = h
        .deps
        .speech
        .speak(
            "你好",
            &openclicky_core::ports::SpeechOptions {
                voice: String::new(),
                speed: 1.0,
                captions: false,
            },
        )
        .unwrap();
    handle.cancel();
    handle.wait();
    assert_eq!(h.speech.cancels(), 1, "cancelling reaches the handle");
}

#[test]
fn a_press_during_playback_records_a_cancelled_turn() {
    // The answer was produced and spoken, then interrupted. Billing it as completed
    // charges a turn the user stopped; leaving no row hides it.
    let h = harness(HarnessOpts {
        transcript: "第一问".into(),
        chat: vec![ScriptedChat::text("第一答。")],
        ..Default::default()
    });
    let engine = std::sync::Arc::new(VoiceEngine::new(h.deps.clone()));
    let asking = {
        let engine = engine.clone();
        std::thread::spawn(move || {
            engine.on_hotkey_down().unwrap();
            engine.on_hotkey_up()
        })
    };
    h.speech.wait_until_speaking();
    engine.cancel().unwrap();
    assert!(asking.join().unwrap().is_err(), "the turn ended cancelled");

    let rows = h
        .store
        .usage_between(
            chrono::Utc::now() - chrono::Duration::hours(1),
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .unwrap();
    assert_eq!(rows.len(), 1, "one row, not zero and not two: {rows:?}");
    assert!(
        rows[0]
            .meta_json
            .as_deref()
            .unwrap_or("")
            .contains("cancelled"),
        "the row says the turn was stopped: {:?}",
        rows[0].meta_json
    );
}

#[test]
fn a_provider_that_says_nothing_leaves_no_zero_behind() {
    // `Spend` is all zeros when a provider sends no usage, so writing a row from the
    // numbers alone would claim "counted, free" for an endpoint that said nothing.
    let h = harness(HarnessOpts {
        transcript: "第一问".into(),
        chat: vec![ScriptedChat::text("第一答。")],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up().unwrap();

    let rows = h
        .store
        .usage_between(
            chrono::Utc::now() - chrono::Duration::hours(1),
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .unwrap();
    assert_eq!(rows.len(), 1, "the turn is still recorded");
    assert!(
        rows[0].meta_json.is_none(),
        "silence is not a count: {:?}",
        rows[0].meta_json
    );
}

#[test]
fn the_ledger_keeps_the_tokens_the_provider_reported() {
    // Both providers parse a token count and nothing read it, so a one-word answer and a
    // long one were the same line in the ledger.
    let h = harness(HarnessOpts {
        transcript: "第一问".into(),
        chat: vec![ScriptedChat::priced("第一答。", 1_200, 340)],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up().unwrap();

    let rows = h
        .store
        .usage_between(
            chrono::Utc::now() - chrono::Duration::hours(1),
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .unwrap();
    let meta = rows[0].meta_json.as_deref().unwrap_or("{}");
    assert!(
        meta.contains("\"input_tokens\":1200"),
        "the prompt tokens are recorded: {meta}"
    );
    assert!(
        meta.contains("\"output_tokens\":340"),
        "the completion tokens are recorded: {meta}"
    );
}

#[test]
fn a_typed_answer_cancelled_after_generation_keeps_the_reported_tokens() {
    use std::sync::{Arc, Weak};

    let mut h = harness(HarnessOpts {
        chat: vec![ScriptedChat::priced("already generated", 800, 90)],
        ..Default::default()
    });
    let engine = Arc::new_cyclic(|weak: &Weak<VoiceEngine>| {
        let engine = weak.clone();
        let deps = Arc::get_mut(&mut h.deps).unwrap();
        let deliver = deps.events.clone();
        deps.events = Arc::new(move |event| {
            if matches!(event, AppEvent::Answer { .. }) {
                engine.upgrade().unwrap().cancel().unwrap();
            }
            deliver(event);
        });
        VoiceEngine::new(h.deps.clone())
    });

    assert_eq!(engine.ask_typed("first").unwrap_err().code(), "E_STATE");
    let now = h.clock.now();
    let rows = h
        .store
        .usage_between(
            now - chrono::Duration::hours(1),
            now + chrono::Duration::hours(1),
        )
        .unwrap();
    assert_eq!(rows.len(), 1);
    let meta: serde_json::Value =
        serde_json::from_str(rows[0].meta_json.as_deref().unwrap()).unwrap();
    assert_eq!(meta["outcome"], "cancelled");
    assert_eq!(meta["input_tokens"], 800);
    assert_eq!(meta["output_tokens"], 90);
}

#[test]
fn a_press_during_playback_keeps_the_tokens_it_cost() {
    // The answer was generated and spoken before it was interrupted, so the provider
    // billed those tokens. The cancelled row has to carry the count or the cost vanishes.
    let h = harness(HarnessOpts {
        transcript: "第一问".into(),
        chat: vec![ScriptedChat::priced("第一答。", 800, 90)],
        ..Default::default()
    });
    let engine = std::sync::Arc::new(VoiceEngine::new(h.deps.clone()));
    let asking = {
        let engine = engine.clone();
        std::thread::spawn(move || {
            engine.on_hotkey_down().unwrap();
            engine.on_hotkey_up()
        })
    };
    h.speech.wait_until_speaking();
    engine.cancel().unwrap();
    let _ = asking.join();

    let rows = h
        .store
        .usage_between(
            chrono::Utc::now() - chrono::Duration::hours(1),
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .unwrap();
    let meta = rows[0].meta_json.as_deref().unwrap_or("{}");
    assert!(meta.contains("cancelled"), "it says what happened: {meta}");
    assert!(
        meta.contains("\"input_tokens\":800"),
        "and what it cost: {meta}"
    );
    assert!(
        meta.contains("\"output_tokens\":90"),
        "and what it cost: {meta}"
    );
}

#[test]
fn cancelling_silences_the_answer_that_is_still_speaking() {
    // The quit path calls this before exiting, because `app.exit` skips destructors: the
    // `Drop` that kills `say` never runs, so the cancel has to happen here.
    let h = harness(HarnessOpts {
        transcript: "第一问".into(),
        chat: vec![ScriptedChat::text("第一答。")],
        ..Default::default()
    });
    let engine = std::sync::Arc::new(VoiceEngine::new(h.deps.clone()));
    let asking = {
        let engine = engine.clone();
        std::thread::spawn(move || {
            engine.on_hotkey_down().unwrap();
            engine.on_hotkey_up()
        })
    };
    let mut waited = 0;
    while h.speech.said().is_empty() && waited < 200 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        waited += 1;
    }
    engine.cancel().unwrap();
    assert_eq!(h.speech.cancels(), 1, "cancel silences the utterance");
    let _ = asking.join();
}

#[test]
fn pressing_the_key_during_speech_stops_the_audio_first() {
    // The recording is what the next turn transcribes. If the answer is still being
    // spoken when the microphone opens, the model hears itself and answers its own
    // question.
    let h = harness(HarnessOpts {
        transcript: "第一问".into(),
        chat: vec![ScriptedChat::text("第一答。")],
        ..Default::default()
    });
    let engine = std::sync::Arc::new(VoiceEngine::new(h.deps.clone()));

    // The first turn runs on its own thread: the fake `say` blocks in `wait` the way a
    // real one does, so the press below lands while the answer is still playing.
    let asking = {
        let engine = engine.clone();
        std::thread::spawn(move || {
            engine.on_hotkey_down().unwrap();
            engine.on_hotkey_up()
        })
    };
    h.speech.wait_until_speaking();
    assert_eq!(h.speech.said().len(), 1, "the answer was spoken");

    engine.on_hotkey_down().unwrap();
    assert_eq!(
        h.speech.cancels(),
        1,
        "the press has to stop the audio before it starts listening"
    );
    let _ = asking.join();
}

#[test]
fn a_follow_up_shares_the_session_and_sees_the_earlier_turn() {
    let h = harness(HarnessOpts {
        transcript: "把那个框做大一点".into(),
        chat: vec![
            ScriptedChat::text("好了。"),
            ScriptedChat::text("再大一点也可以。"),
        ],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());

    engine.on_hotkey_down().unwrap();
    let first = engine.on_hotkey_up().unwrap();
    engine.on_hotkey_down().unwrap();
    let second = engine.on_hotkey_up().unwrap();

    assert_eq!(
        first.session_id, second.session_id,
        "a second question within the window must continue the same conversation"
    );

    let rows = h.store.recent_messages(&second.session_id, 10).unwrap();
    assert!(
        rows.len() >= 3,
        "the second turn should carry the transcript, the answer and the new question, got {}",
        rows.len()
    );
    let last = h.chat.last_request().expect("a second request");
    assert!(
        last.messages.len() >= 3,
        "the second request must include the earlier turn, got {}",
        last.messages.len()
    );
}

#[test]
fn a_long_gap_starts_a_new_conversation() {
    let h = harness(HarnessOpts {
        transcript: "现在几点了".into(),
        chat: vec![
            ScriptedChat::text("三点。"),
            ScriptedChat::text("还是三点。"),
        ],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());

    engine.on_hotkey_down().unwrap();
    let first = engine.on_hotkey_up().unwrap();

    h.clock.advance(chrono::Duration::hours(2));

    engine.on_hotkey_down().unwrap();
    let second = engine.on_hotkey_up().unwrap();

    assert_ne!(
        first.session_id, second.session_id,
        "two hours later is a different conversation, not a follow-up"
    );
}

#[test]
fn a_typed_question_retires_the_pointer_of_the_speech_it_stopped() {
    let h = harness(HarnessOpts {
        chat: vec![
            ScriptedChat::text("Here.[POINT:100,100:left:0]"),
            ScriptedChat::text("No pointer needed."),
        ],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    std::thread::scope(|scope| {
        let speaking = scope.spawn(|| engine.on_hotkey_up());
        h.speech.wait_until_speaking();
        assert_eq!(h.overlay.shown.lock().unwrap().len(), 1);
        assert_eq!(*h.overlay.clears.lock().unwrap(), 0);
        let answer = engine.ask_typed("another question").unwrap();
        assert_eq!(answer.answer_text, "No pointer needed.");
        assert!(speaking.join().unwrap().is_err());
    });
    assert_eq!(h.speech.cancels(), 1);
    assert_eq!(h.overlay.shown.lock().unwrap().len(), 1);
    assert_eq!(*h.overlay.clears.lock().unwrap(), 1);
    assert_eq!(engine.state(), State::Idle);
}

#[test]
fn a_spoken_answer_clears_the_pointer_when_the_speech_ends() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("在左边。[POINT:100,100:left:0]")],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up().unwrap();

    assert_eq!(
        *h.overlay.clears.lock().unwrap(),
        1,
        "the pointer's life was the utterance, and the utterance is over"
    );
    assert!(
        h.overlay.delayed().is_empty(),
        "nothing was scheduled, because the speech is what ended it"
    );
}

#[test]
fn a_silent_answer_gives_the_pointer_a_life_instead_of_erasing_it() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("在左边。[POINT:100,100:left:0]")],
        tts_fail: true,
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up().unwrap();

    assert!(
        !h.overlay.shown.lock().unwrap().is_empty(),
        "the pointer still has to be drawn, or there is nothing to keep"
    );
    assert_eq!(
        *h.overlay.clears.lock().unwrap(),
        0,
        "there was no speech for the pointer to outlive, so the turn must not erase it"
    );
    let delayed = h.overlay.delayed();
    assert_eq!(
        delayed.len(),
        1,
        "exactly one timer, or the pointer either never goes or goes twice: {delayed:?}"
    );
    assert!(
        delayed[0] >= 1000,
        "a life the eye can see, not the few milliseconds this bug gave it: {delayed:?}"
    );
}

#[test]
fn a_pointer_with_no_strokes_gets_the_same_life() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("看这里 [DRAW:0:text(20,30,hello)]")],
        tts_fail: true,
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.on_hotkey_down().unwrap();
    engine.on_hotkey_up().unwrap();

    assert_eq!(*h.overlay.clears.lock().unwrap(), 0);
    assert_eq!(
        h.overlay.delayed().len(),
        1,
        "a text-only plan is not a special case"
    );
}

#[test]
fn a_typed_answer_ends_the_pointer_on_its_own() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("在左边。[POINT:100,100:left:0]")],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    engine.ask_typed("这个东西在哪").unwrap();

    assert!(
        !h.overlay.shown.lock().unwrap().is_empty(),
        "a typed answer still points"
    );
    let delayed = h.overlay.delayed();
    assert_eq!(
        delayed.len(),
        1,
        "nothing is spoken here and no turn end clears it, so the plan has to carry its own end: {delayed:?}"
    );
    assert!(delayed[0] >= 1000, "{delayed:?}");
}
