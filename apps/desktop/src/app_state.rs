//! What the window reads: its state, its labels, its spend, its next-step chips.

use tauri::State as TauriState;

use crate::view::suggestion_view;
use crate::{app_state_view, has_key, AppState};
use openclicky_core::read_or_recover;

#[tauri::command]
pub(crate) fn ui_strings() -> std::collections::BTreeMap<&'static str, &'static str> {
    openclicky_core::ui::table(openclicky_core::error::Lang::from_env())
        .into_iter()
        .collect()
}

#[tauri::command]
pub(crate) fn app_state(state: TauriState<'_, AppState>) -> serde_json::Value {
    let config = read_or_recover(&state.config);
    let issues = read_or_recover(&state.issues);
    app_state_view(
        state.engine.state().as_str(),
        &config,
        &issues,
        has_key(&state),
        &state.paths,
    )
}

#[tauri::command]
pub(crate) fn usage(state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    // One reading of the clock: two would straddle local midnight and put yesterday budget
    // beside today tokens.
    let now = chrono::Utc::now();
    let s = state
        .engine
        .usage_meter()
        .state(now)
        .map_err(|e| e.user_message())?;
    let remaining = (s.daily_limit - s.daily_used).max(0.0);
    let (from, to) = openclicky_core::usage::day_bounds(now);
    let tokens = state
        .store
        .usage_between(from, to)
        .ok()
        .and_then(|rows| openclicky_core::usage::token_report(&rows));
    // The count is a courtesy: a ledger that cannot be read must not break the panel.
    Ok(serde_json::json!({
        "daily_used": s.daily_used, "daily_limit": s.daily_limit,
        "percent": s.percent, "blocked": s.blocked,
        "about_questions": remaining.floor(),
        "input_tokens": tokens.map(|t| t.0), "output_tokens": tokens.map(|t| t.1)
    }))
}

#[tauri::command]
pub(crate) fn suggestions(state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    let rows = state.store.list_tasks(None).map_err(|e| e.user_message())?;
    let refs: Vec<&openclicky_core::store::TaskRow> = rows.iter().collect();
    Ok(suggestion_view(
        &openclicky_core::suggest::SuggestBudget::default(),
        chrono::Utc::now(),
        &refs,
    ))
}
