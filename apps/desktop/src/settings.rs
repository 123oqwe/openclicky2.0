//! The settings commands: reload the file, list the models, save the provider.

use openclicky_core::providers;
use tauri::State as TauriState;

use crate::AppState;
use crate::{apply_provider_target, reload_from_disk, reregister_dictation, reregister_talk};

#[tauri::command]
pub(crate) fn reload_config(state: TauriState<'_, AppState>) {
    let mut next = state.config.read().unwrap().clone();
    let issues = reload_from_disk(&state.paths.config_file(), &mut next);
    *state.config.write().unwrap() = next;
    *state.issues.write().unwrap() = issues;
    // The file is the source of truth for shortcuts whichever way it changed: an edit
    // picked up by a reload has to reach the keyboard just like a save does.
    reregister_dictation(&state, "");
    reregister_talk(&state);
}

#[tauri::command]
pub(crate) fn list_models(
    state: TauriState<'_, AppState>,
    key: Option<String>,
    base_url: Option<String>,
) -> Result<Vec<String>, String> {
    let mut cfg = state.config.read().unwrap().clone();
    apply_provider_target(&mut cfg, base_url.as_deref());
    let target = providers::describe_target(&cfg);
    // Trying a key is not the same as keeping it. Storing it here meant a key the
    // keychain accepts on write but cannot read back left `has_key` true, the
    // onboarding card gone, and the save path that checks durability never
    // reached. `build_with_key` exercises the key without writing anything.
    let provider = match key.filter(|k| !k.trim().is_empty()) {
        Some(k) => providers::build_with_key(&cfg, state.http.clone(), &k.as_str().into()),
        None => providers::build(&cfg, state.http.clone(), state.secrets.clone()),
    };
    provider
        .and_then(|p| p.list_models())
        .map_err(|e| format!("{} ({}) — {}", e.user_message(), e.code(), target))
}

#[tauri::command]
pub(crate) fn save_provider(
    state: TauriState<'_, AppState>,
    key: Option<String>,
    model: String,
    base_url: Option<String>,
) -> Result<(), String> {
    let candidate = key
        .filter(|k| !k.trim().is_empty())
        .map(|k| k.as_str().into());
    let mut cfg = state.config.read().unwrap().clone();
    apply_provider_target(&mut cfg, base_url.as_deref());
    // After the address has been applied: a refusal has to name the endpoint that
    // refused, not the one that was in the file before.
    let target = providers::describe_target(&cfg);
    providers::save_provider(
        &mut cfg,
        &state.paths.config_file(),
        state.http.clone(),
        state.secrets.as_ref(),
        candidate.as_ref(),
        &model,
    )
    .map_err(|e| format!("{} ({}) — {}", e.user_message(), e.code(), target))?;
    *state.config.write().unwrap() = cfg;
    reregister_dictation(&state, &model);
    reregister_talk(&state);
    Ok(())
}
