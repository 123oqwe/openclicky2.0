//! What the window reads: its state, its labels, its spend, its next-step chips.

use tauri::State as TauriState;

use crate::view::suggestion_view;
use crate::{app_state_view, has_key, AppState};

#[tauri::command]
pub(crate) fn ui_strings() -> std::collections::BTreeMap<&'static str, &'static str> {
    openclicky_core::ui::table(openclicky_core::error::Lang::from_env())
        .into_iter()
        .collect()
}

#[tauri::command]
pub(crate) fn app_state(state: TauriState<'_, AppState>) -> serde_json::Value {
    let config = state.config.read().unwrap();
    let issues = state.issues.read().unwrap();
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
    let (input_tokens, output_tokens) = state
        .store
        .usage_between(from, to)
        .map(|rows| openclicky_core::usage::token_totals(&rows))
        // The count is a courtesy: a ledger that cannot be read must not break the panel.
        .unwrap_or((0, 0));
    Ok(serde_json::json!({
        "daily_used": s.daily_used, "daily_limit": s.daily_limit,
        "percent": s.percent, "blocked": s.blocked,
        "about_questions": remaining.floor(),
        "input_tokens": input_tokens, "output_tokens": output_tokens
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
