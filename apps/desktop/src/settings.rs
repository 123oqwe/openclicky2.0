//! The settings commands: reload the file, list the models, save the provider.

use openclicky_core::providers;
use openclicky_core::{lock_or_recover, read_or_recover, write_or_recover};
use tauri::State as TauriState;

use crate::AppState;
use crate::{
    provider_draft, refresh_issues, reload_from_disk, reregister_dictation, reregister_talk,
};

#[tauri::command]
pub(crate) fn reload_config(state: TauriState<'_, AppState>) {
    let mut next = read_or_recover(&state.config).clone();
    // `reload_from_disk` is the parse failure's door; a file that parsed goes through
    // `refresh_issues` so the notices the app raised itself are not erased by a reload.
    let parse_issues = reload_from_disk(&state.paths.config_file(), &mut next);
    *write_or_recover(&state.config) = next;
    if parse_issues.is_empty() {
        let config = read_or_recover(&state.config);
        let mut issues = write_or_recover(&state.issues);
        let mut previous = lock_or_recover(&state.config_issues);
        refresh_issues(
            &mut issues,
            &mut previous,
            &state.paths.config_file(),
            &config,
        );
    } else {
        let mut issues = write_or_recover(&state.issues);
        let mut previous = lock_or_recover(&state.config_issues);
        issues.retain(|line| !previous.contains(line));
        issues.extend(parse_issues.iter().cloned());
        *previous = parse_issues;
    }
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
    let lock = state.paths.lock_provider().map_err(|e| e.user_message())?;
    let loaded = read_or_recover(&state.config).provider.clone();
    let (cfg, candidate) = provider_draft(
        &state.paths.config_file(),
        &loaded,
        base_url.as_deref(),
        key.as_deref(),
    )?;
    let target = providers::describe_target(&cfg);
    // Trying a key is not the same as keeping it. Storing it here meant a key the
    // keychain accepts on write but cannot read back left `has_key` true, the
    // onboarding card gone, and the save path that checks durability never
    // reached. `build_with_key` exercises the key without writing anything.
    let provider = match candidate {
        Some(k) => providers::build_with_key(&cfg, state.http.clone(), &k),
        None => providers::build(&cfg, state.http.clone(), state.secrets.clone()),
    };
    drop(lock);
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
    let _write = state.paths.lock_provider().map_err(|e| e.user_message())?;
    let loaded = read_or_recover(&state.config).provider.clone();
    let path = state.paths.config_file();
    let (mut cfg, candidate) = provider_draft(&path, &loaded, base_url.as_deref(), key.as_deref())?;
    // After the address has been applied: a refusal has to name the endpoint that
    // refused, not the one that was in the file before.
    let target = providers::describe_target(&cfg);
    providers::save_provider(
        &mut cfg,
        &path,
        state.http.clone(),
        state.secrets.as_ref(),
        candidate.as_ref(),
        &model,
    )
    .map_err(|e| format!("{} ({}) — {}", e.user_message(), e.code(), target))?;
    *write_or_recover(&state.config) = cfg;
    // The banner was computed from the config this save just replaced. `config.read()`
    // first, the order `app_state` takes them in.
    {
        let config = read_or_recover(&state.config);
        let mut issues = write_or_recover(&state.issues);
        let mut previous = lock_or_recover(&state.config_issues);
        refresh_issues(&mut issues, &mut previous, &path, &config);
    }
    reregister_dictation(&state, &model);
    reregister_talk(&state);
    Ok(())
}
