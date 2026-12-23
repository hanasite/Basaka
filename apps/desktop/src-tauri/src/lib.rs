//! Thin Tauri 2 shell for Basaka.
//!
//! IPC scope: the desktop shell only supplies connection discovery
//! (`engine_connection`) and the native folder picker (`pick_repo_directory`).
//! All engine data plane traffic (JSON-RPC and the `/ws` stream) stays on the
//! loopback HTTP/WebSocket endpoint, exactly like the browser build.

use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

const DEFAULT_ENGINE_ADDR: &str = "127.0.0.1:19876";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineConnection {
    pub base_url: String,
    pub token: String,
}

fn home_dir() -> Result<std::path::PathBuf, String> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .map(std::path::PathBuf::from)
        .ok_or_else(|| "cannot determine home directory".to_string())
}

fn read_token_file() -> Result<String, String> {
    let path = home_dir()?.join(".basaka").join("engine.token");
    let text = std::fs::read_to_string(&path)
        .map_err(|err| format!("cannot read engine token {}: {err}", path.display()))?;
    let token = text.trim().to_string();
    if token.is_empty() {
        return Err(format!("engine token file is empty: {}", path.display()));
    }
    Ok(token)
}

/// Resolve the engine loopback address and bearer token for the frontend.
///
/// Address: `BASAKA_ENGINE_ADDR` (e.g. `127.0.0.1:3000`) else
/// `127.0.0.1:19876`. Token: `BASAKA_ENGINE_TOKEN` else `~/.basaka/engine.token`.
#[tauri::command]
fn engine_connection() -> Result<EngineConnection, String> {
    let addr = std::env::var("BASAKA_ENGINE_ADDR")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_ENGINE_ADDR.to_string());
    let token = match std::env::var("BASAKA_ENGINE_TOKEN") {
        Ok(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => read_token_file()?,
    };
    Ok(EngineConnection {
        base_url: format!("http://{addr}"),
        token,
    })
}

/// Open the native folder picker and return the selected path, if any.
#[tauri::command]
async fn pick_repo_directory(app: AppHandle) -> Result<Option<String>, String> {
    let picked = app.dialog().file().blocking_pick_folder();
    match picked {
        Some(folder) => {
            let path = folder
                .into_path()
                .map_err(|err| format!("invalid folder path: {err}"))?;
            Ok(Some(path.to_string_lossy().into_owned()))
        }
        None => Ok(None),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![engine_connection, pick_repo_directory])
        .run(tauri::generate_context!())
        .expect("error while running Basaka");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_connection_serializes_camel_case() {
        let connection = EngineConnection {
            base_url: "http://127.0.0.1:19876".to_string(),
            token: "t".to_string(),
        };
        let json = serde_json::to_string(&connection).unwrap();
        assert_eq!(json, r#"{"baseUrl":"http://127.0.0.1:19876","token":"t"}"#);
    }
}
