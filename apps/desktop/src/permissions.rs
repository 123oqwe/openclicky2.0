//! The permission commands: what is granted, and asking for it.

use openclicky_platform::audio::CpalAudio;
use openclicky_platform::permissions as platform_permissions;

use crate::permission_snapshot;

#[tauri::command]
pub(crate) fn permissions() -> serde_json::Value {
    permission_snapshot()
}

/// Asking can block for a few hundred milliseconds while an input stream opens,
/// and a synchronous command runs on the window thread, so this one is async.
/// What it returns is an outcome, not a state: a system prompt is answered
/// later, and a probe taken while it is still on screen reports the old answer.
#[tauri::command]
pub(crate) async fn request_permission(kind: String) -> Result<serde_json::Value, String> {
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        platform_permissions::request(&kind, &CpalAudio::new())
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "outcome": outcome.as_str(),
        "permissions": permission_snapshot(),
    }))
}
