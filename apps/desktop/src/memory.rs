//! The memory commands: what the app remembers, and editing it.

use std::sync::atomic::Ordering;

use tauri::State as TauriState;

use crate::view::{memory_view, remember_guard};
use crate::AppState;

#[tauri::command]
pub(crate) fn memory_report(state: TauriState<'_, AppState>) -> serde_json::Value {
    memory_view(state.memory.as_ref())
}

#[tauri::command]
pub(crate) fn remember(
    state: TauriState<'_, AppState>,
    text: String,
) -> Result<serde_json::Value, String> {
    if state.wiping.load(Ordering::SeqCst) {
        return Err("正在删除本机数据，等它结束再记".into());
    }
    let line = remember_guard(&text)?;
    state
        .memory
        .add_preference(&line)
        .map_err(|e| e.user_message())?;
    Ok(memory_view(state.memory.as_ref()))
}

#[tauri::command]
pub(crate) fn forget(
    state: TauriState<'_, AppState>,
    needle: String,
) -> Result<serde_json::Value, String> {
    if state.wiping.load(Ordering::SeqCst) {
        return Err("正在删除本机数据，等它结束再改".into());
    }
    let needle = remember_guard(&needle)?;
    state.memory.forget(&needle).map_err(|e| e.user_message())?;
    Ok(memory_view(state.memory.as_ref()))
}
