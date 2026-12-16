//! The task commands: hand a job over, answer it, stop it.

use std::sync::atomic::Ordering;

use openclicky_core::agent::runner::{self, TaskInput, WaitingResponse};
use openclicky_core::lock_or_recover;
use tauri::State as TauriState;

use crate::{spawn_run, task_view, AppState};

#[tauri::command]
pub(crate) fn tasks(state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    let rows = state.store.list_tasks(None).map_err(|e| e.user_message())?;
    Ok(serde_json::json!(rows
        .iter()
        .map(|row| task_view(row, &state.tools))
        .collect::<Vec<_>>()))
}

#[tauri::command]
pub(crate) fn task_detail(
    state: TauriState<'_, AppState>,
    id: String,
) -> Result<serde_json::Value, String> {
    let task = state.runner.get(&id).map_err(|e| e.user_message())?;
    let row = runner::to_row(&task).map_err(|e| e.user_message())?;
    Ok(serde_json::json!(task_view(&row, &state.tools)))
}

#[tauri::command]
pub(crate) fn create_task(state: TauriState<'_, AppState>, goal: String) -> Result<String, String> {
    // A task started mid-wipe writes into a directory the report is about to call
    // deleted, so it is refused rather than queued.
    if state.wiping.load(Ordering::SeqCst) {
        return Err("正在删除本机数据，等它结束再交办".into());
    }
    let task = state.runner.create(&goal).map_err(|e| e.user_message())?;
    spawn_run(&state, task.id.clone(), TaskInput::Manual);
    Ok(task.id)
}

#[tauri::command]
pub(crate) fn approve_task(
    state: TauriState<'_, AppState>,
    id: String,
    step: i64,
) -> Result<(), String> {
    state
        .runner
        .respond(&id, step, WaitingResponse::Approve)
        .map_err(|e| e.user_message())?;
    spawn_run(&state, id, TaskInput::NoScreen);
    Ok(())
}

#[tauri::command]
pub(crate) fn deny_task(
    state: TauriState<'_, AppState>,
    id: String,
    step: i64,
) -> Result<(), String> {
    state
        .runner
        .respond(&id, step, WaitingResponse::Deny)
        .map_err(|e| e.user_message())
}

#[tauri::command]
pub(crate) fn answer_question(
    state: TauriState<'_, AppState>,
    id: String,
    step: i64,
    answer: String,
) -> Result<(), String> {
    state
        .runner
        .respond(&id, step, WaitingResponse::Answer(&answer))
        .map_err(|e| e.user_message())?;
    spawn_run(&state, id, TaskInput::NoScreen);
    Ok(())
}

#[tauri::command]
pub(crate) fn cancel_task(state: TauriState<'_, AppState>, id: String) -> Result<(), String> {
    // Signal the loop first, then forget the token: `run` exits on the flag and
    // must not be able to miss it between these two steps.
    let mut cancels = lock_or_recover(&state.cancels);
    if let Some(token) = cancels.get(&id) {
        token.cancel();
    }
    cancels.remove(&id);
    drop(cancels);
    state.runner.cancel(&id).map_err(|e| e.user_message())
}
