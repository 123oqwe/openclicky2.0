//! The voice commands: a typed question, a cancelled answer, a dictated task.

use std::sync::atomic::Ordering;

use tauri::State as TauriState;

use crate::view::{dictate_seconds, dictate_text};
use crate::AppState;

#[tauri::command]
pub(crate) fn ask_text(state: TauriState<'_, AppState>, text: String) -> Result<String, String> {
    state
        .engine
        .ask_typed(&text)
        .map(|o| o.answer_text)
        .map_err(|e| format!("{} ({})", e.user_message(), e.code()))
}

#[tauri::command]
pub(crate) fn cancel_voice(state: TauriState<'_, AppState>) -> Result<(), String> {
    state.engine.cancel().map_err(|e| e.user_message())
}

#[tauri::command]
pub(crate) async fn dictate(
    state: TauriState<'_, AppState>,
    seconds: u64,
) -> Result<serde_json::Value, String> {
    let seconds = dictate_seconds(seconds)?;
    if state.wiping.load(Ordering::SeqCst) {
        return Err("正在删除本机数据，等它结束再听写".into());
    }
    let dictation = state.dictation.clone();
    let text = tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        dictation.start().map_err(|e| e.user_message())?;
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        // `Caller`, not `finish()`: the transcript belongs in the goal box, and the
        // hotkey path would also type it into whatever has focus.
        let out = dictation
            .finish_with(openclicky_core::dictation::FinishTarget::Caller)
            .map_err(|e| e.user_message())?;
        dictate_text(&out.final_text)
    })
    .await
    .map_err(|e| format!("the dictation did not finish: {e}"))??;
    Ok(serde_json::json!({ "text": text }))
}
