//! The overlay's two reports: a target on another screen, and a window the system moved.

use tauri::State as TauriState;

use crate::{note_overlay_origin_problem, AppState};
use openclicky_core::write_or_recover;

/// A stroke in the plan belongs to a display this overlay does not cover.
///
/// Nothing is drawn for it, which without a word looks like the app ignored the
/// question. The overlay has no surface of its own, so the line goes to the banner
/// the main window polls.
#[tauri::command]
pub(crate) fn overlay_target_elsewhere(state: TauriState<'_, AppState>) -> bool {
    note_overlay_origin_problem(
        &mut write_or_recover(&state.issues),
        "目标在另一块屏幕上，这块屏上没有画",
    )
}

/// `resize` fires on every window change, so this has to stay idempotent or the
/// banner grows a copy per event.
#[tauri::command]
pub(crate) fn overlay_origin_unavailable(state: TauriState<'_, AppState>, reason: String) -> bool {
    let mut issues = write_or_recover(&state.issues);
    note_overlay_origin_problem(&mut issues, &reason)
}
