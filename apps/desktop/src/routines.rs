//! The routine commands: a schedule the person edits from the window.

use std::sync::atomic::Ordering;

use tauri::State as TauriState;

use crate::view::routine_view;
use crate::AppState;

#[tauri::command]
pub(crate) fn routines(state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    let rows = state.store.routines().map_err(|e| e.user_message())?;
    Ok(routine_view(&rows))
}

#[tauri::command]
pub(crate) fn add_routine(
    state: TauriState<'_, AppState>,
    spec: String,
    goal: String,
    name: Option<String>,
) -> Result<serde_json::Value, String> {
    // The lock, not the flag: a flag checked here can go up while the row is being
    // written, and the upsert would then land in the database the wipe had just
    // emptied and reopened.
    {
        let _gate = state
            .wipe_lock
            .lock()
            .map_err(|_| "the wipe gate is poisoned".to_string())?;
        if state.wiping.load(Ordering::SeqCst) {
            return Err("正在删除本机数据，等它结束再加".into());
        }
        // The same door the CLI uses, so an empty goal or an unparseable schedule is
        // refused identically on both surfaces.
        let row =
            openclicky_core::routines::draft(&spec, &goal, name.as_deref(), chrono::Local::now())
                .map_err(|e| e.user_message())?;
        state
            .store
            .upsert_routine(&row)
            .map_err(|e| e.user_message())?;
    }
    routines(state)
}

#[tauri::command]
pub(crate) fn set_routine_enabled(
    state: TauriState<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<serde_json::Value, String> {
    {
        let _gate = state
            .wipe_lock
            .lock()
            .map_err(|_| "the wipe gate is poisoned".to_string())?;
        state
            .store
            .set_routine_enabled(&id, enabled)
            .map_err(|e| e.user_message())?;
        // Three failures leave `enabled` alone and pause the schedule instead, so the
        // switch on its own would leave the routine idle while the card says it is on.
        // Turning it back on is the moment the streak is meant to be forgiven.
        if enabled {
            openclicky_core::routines::resume(&state.store, &id).map_err(|e| e.user_message())?;
        }
    }
    routines(state)
}

#[tauri::command]
pub(crate) fn delete_routine(
    state: TauriState<'_, AppState>,
    id: String,
) -> Result<serde_json::Value, String> {
    state
        .store
        .delete_routine(&id)
        .map_err(|e| e.user_message())?;
    routines(state)
}
