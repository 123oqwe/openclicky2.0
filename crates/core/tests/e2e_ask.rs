//! L3: the whole ask pipeline with fakes. Proves capture gating, tag stripping,
//! coordinate conversion, usage metering and persistence in one pass.

mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use openclicky_core::ports::{AudioSource, TargetInfo, TextInjector};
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
fn capture_happens_exactly_once_per_question() {
    let h = harness(HarnessOpts::default());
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
fn typed_question_captures_once_and_can_point() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text("在左边。[POINT:100,100:left:0]")],
        ..Default::default()
    });
    let engine = VoiceEngine::new(h.deps.clone());
    let outcome = engine.ask_typed("这个东西在哪").unwrap();
    assert_eq!(outcome.answer_text, "在左边。");
    // A typed question still goes through the gate, once (SRC-PRD C4).
    assert_eq!(h.screen.capture_count(), 1);
    assert!(
        !h.overlay.shown.lock().unwrap().is_empty(),
        "a typed answer with a POINT tag must draw"
    );
    assert!(!h.audio.is_recording());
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
    engine.on_hotkey_up_with_trail(Some(trail)).unwrap();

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
fn cancelling_a_typed_answer_stops_the_stream_and_charges_nothing() {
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
    assert!(rows.is_empty(), "a canceled answer costs nothing");
}

#[test]
fn a_second_press_keeps_listening_when_the_old_stream_cancels() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text(
            "第一段内容在这里，第二段内容在后面，第三段也要被丢掉。",
        )],
        ..Default::default()
    });
    let engine = Arc::new(VoiceEngine::new(h.deps.clone()));
    let pressed = Arc::new(AtomicBool::new(false));
    let engine_for_hook = engine.clone();
    let pressed_for_hook = pressed.clone();
    *h.chat.on_delta.lock().unwrap() = Some(Arc::new(move |_d: &str| {
        // The next token is when a live stream notices the press. Do it on the
        // first chunk, which is the line the transport is about to stop on.
        if !pressed_for_hook.swap(true, Ordering::SeqCst) {
            engine_for_hook.on_hotkey_down().unwrap();
        }
    }));

    engine.on_hotkey_down().unwrap();
    let err = engine.on_hotkey_up().unwrap_err();

    assert_eq!(
        engine.state(),
        State::Listening,
        "the press already opened the next session"
    );
    assert!(
        h.audio.is_recording(),
        "the mic opened for that session is still open"
    );
    assert_eq!(
        err.code(),
        "E_CANCELLED",
        "the discarded turn must not come back as an internal failure, got {err:?}"
    );
    let events = h.events.lock().unwrap();
    let listening_at = events
        .iter()
        .rposition(|e| matches!(e, AppEvent::State(State::Listening)))
        .expect("the second press publishes Listening");
    assert!(
        !events[listening_at + 1..]
            .iter()
            .any(|e| matches!(e, AppEvent::State(State::Idle))),
        "the cancelled stream must not publish Idle over the new session: {events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(e, AppEvent::Answer { .. })),
        "a superseded turn is discarded"
    );
    drop(events);
    let now = chrono::Utc::now();
    let rows = h
        .store
        .usage_between(
            now - chrono::Duration::hours(1),
            now + chrono::Duration::hours(1),
        )
        .unwrap();
    assert!(rows.is_empty(), "a discarded turn costs nothing");
}

#[test]
fn a_second_press_during_a_typed_answer_keeps_listening() {
    let h = harness(HarnessOpts {
        chat: vec![ScriptedChat::text(
            "第一段内容在这里，第二段内容在后面，第三段也要被丢掉。",
        )],
        ..Default::default()
    });
    let engine = Arc::new(VoiceEngine::new(h.deps.clone()));
    let pressed = Arc::new(AtomicBool::new(false));
    let engine_for_hook = engine.clone();
    let pressed_for_hook = pressed.clone();
    *h.chat.on_delta.lock().unwrap() = Some(Arc::new(move |_d: &str| {
        if !pressed_for_hook.swap(true, Ordering::SeqCst) {
            engine_for_hook.on_hotkey_down().unwrap();
        }
    }));

    let err = engine.ask_typed("怎么打开设置").unwrap_err();
    assert_eq!(engine.state(), State::Listening);
    assert!(h.audio.is_recording(), "the mic stays open");
    assert_eq!(err.code(), "E_CANCELLED", "got {err:?}");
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
