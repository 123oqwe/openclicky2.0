//! The four commands about the app's own life: is it healthy, can it capture,
//! wipe everything, and accept a key on disk when the keychain will not.

use std::sync::atomic::Ordering;

use std::sync::Arc;

use openclicky_core::agent::runner::CancelToken;
use openclicky_core::ports::ScreenSource;
use openclicky_core::privacy::CaptureReason;
use openclicky_core::providers;
use openclicky_platform::capture::XcapScreen;
use openclicky_platform::permissions as platform_permissions;
use tauri::State as TauriState;

use crate::view::health_view;
use crate::{wipe_guard, wipe_report_view, AppState, WipingGuard};

#[tauri::command]
pub(crate) async fn health(state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    let permissions = platform_permissions::probe();
    let key = state
        .secrets
        .get(providers::KEY_NAME)
        .map_err(|e| e.user_message())?;
    let config = state
        .config
        .read()
        .map_err(|_| "配置被污染".to_string())?
        .clone();
    let model = config.provider.chat_model.clone();
    let probe = (key.clone(), model.clone(), state.http.clone(), config);
    let listing = tauri::async_runtime::spawn_blocking(move || {
        let (key, model, http, config) = probe;
        match key {
            Some(secret) if !model.trim().is_empty() => {
                match providers::check_save(&config, http, Some(&secret), &model) {
                    Ok(_) => openclicky_core::health::Listing::Accepted,
                    Err(e) => openclicky_core::health::Listing::Refused(e.user_message()),
                }
            }
            _ => openclicky_core::health::Listing::NotChecked,
        }
    })
    .await
    .map_err(|e| format!("the check did not finish: {e}"))?;

    let report = openclicky_core::health::report(&openclicky_core::health::Probe {
        screen_recording: permissions.screen_recording,
        accessibility: permissions.accessibility,
        mic: match permissions.microphone {
            platform_permissions::MicrophoneAccess::Granted => {
                openclicky_core::health::MicState::Granted
            }
            platform_permissions::MicrophoneAccess::NotDetermined => {
                openclicky_core::health::MicState::NotAsked
            }
            platform_permissions::MicrophoneAccess::Denied => {
                openclicky_core::health::MicState::Denied
            }
        },
        has_key: key.is_some(),
        model,
        listing,
    });
    Ok(health_view(&report))
}

#[tauri::command]
pub(crate) fn selftest(_state: TauriState<'_, AppState>) -> Result<serde_json::Value, String> {
    let gate = openclicky_core::privacy::CaptureGate::default();
    let guard = gate.authorize(CaptureReason::Calibration);
    let shots = XcapScreen
        .capture_all(&guard)
        .map_err(|e| e.user_message())?;
    Ok(serde_json::json!(shots
        .iter()
        .map(|s| serde_json::json!({
            "screen": s.display.index, "width": s.width_px, "height": s.height_px,
            "scale": s.display.scale, "bytes": s.png.len()
        }))
        .collect::<Vec<_>>()))
}

#[tauri::command]
pub(crate) async fn wipe_all_data(
    state: TauriState<'_, AppState>,
    confirmed: bool,
) -> Result<serde_json::Value, String> {
    wipe_guard(confirmed)?;
    if state
        .wiping
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("a wipe is already running".into());
    }
    let _guard = WipingGuard(state.wiping.clone());

    let tokens: Vec<Arc<CancelToken>> = state
        .cancels
        .lock()
        .map_err(|_| "the task registry is poisoned".to_string())?
        .values()
        .cloned()
        .collect();
    for token in &tokens {
        token.cancel();
    }
    // Bounded: a tool that ignores its token must not turn the wipe into a hang.
    // The report says what remained either way, so waiting forever buys nothing.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let live = state
            .cancels
            .lock()
            .map_err(|_| "the task registry is poisoned".to_string())?
            .len();
        if live == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    let paths = openclicky_core::deletion::DeletionPaths {
        memory_dir: state.paths.memory_dir(),
        workspace_dir: state.paths.workspace_dir(),
        log_dir: state.paths.data_dir.join("logs"),
        db_file: state.paths.db_file(),
        marker_file: state.paths.data_dir.join("delete-in-progress.json"),
    };
    let store = state.store.clone();
    let secrets = state.secrets.clone();
    let db_file = state.paths.db_file();
    // The gate lives inside the blocking closure: a `MutexGuard` held across `.await`
    // makes the command's future non-`Send`, and the point is that nothing writes a
    // routine between the flag going up and the database being removed.
    let wipe_lock = state.wipe_lock.clone();
    let mut report = tauri::async_runtime::spawn_blocking(move || {
        let _wipe = wipe_lock.lock();
        openclicky_core::deletion::execute(&paths, &store, secrets.as_ref())
    })
    .await
    .map_err(|e| format!("the wipe did not finish: {e}"))?;

    if let Err(e) = state.store.reopen(&db_file) {
        report
            .remaining
            .push(format!("database: {}", e.user_message()));
    }
    // The shell kept the same buffer the prompt reads, and the wipe just deleted the
    // directory under it. Without this the card showed lines the prompt could never
    // load again, and the next remember failed to persist.
    if let Err(e) = state.memory.clear() {
        report
            .remaining
            .push(format!("memory: {}", e.user_message()));
    }
    Ok(wipe_report_view(&report))
}

#[tauri::command]
pub(crate) fn allow_file_store(state: TauriState<'_, AppState>) -> Result<(), String> {
    state
        .secrets
        .allow_file_store()
        .map_err(|e| e.user_message())
}
