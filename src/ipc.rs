//! Local loopback IPC bridge between `win81dm-nmh.exe` (Chrome Native Messaging Host)
//! and the running `Win81DM.exe` desktop application.
//!
//! Uses an ephemeral localhost port (`127.0.0.1:0`) and a random per-session token stored
//! in `%APPDATA%\Win81DM\ipc.json` so no external machine or untrusted process can inject jobs.

use crate::config::PersistedState;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use uuid::Uuid;

pub const NATIVE_HOST_NAME: &str = "com.win81dm.bridge";
pub const MAX_NATIVE_MESSAGE_BYTES: usize = 1024 * 1024; // 1 MiB Chrome cap

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcEndpoint {
    pub port: u16,
    pub token: String,
}

impl IpcEndpoint {
    pub fn file_path() -> PathBuf {
        PersistedState::data_dir().join("ipc.json")
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = PersistedState::data_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create IPC dir: {}", e))?;
        let path = Self::file_path();
        let tmp = dir.join("ipc.json.tmp");
        let data = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load() -> Result<Self, String> {
        let raw = std::fs::read_to_string(Self::file_path())
            .map_err(|_| "Win81DM is not currently running.".to_string())?;
        serde_json::from_str(&raw).map_err(|e| format!("Invalid IPC endpoint file: {}", e))
    }

    pub fn remove() {
        let _ = std::fs::remove_file(Self::file_path());
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BrowserRequest {
    Ping,
    AddDownload {
        url: String,
        #[serde(default)]
        file_name: Option<String>,
        #[serde(default)]
        referer: Option<String>,
        #[serde(default)]
        user_agent: Option<String>,
        #[serde(default)]
        start_now: Option<bool>,
    },
    GrabMedia {
        url: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        referer: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcEnvelope {
    pub token: String,
    pub request: BrowserRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl IpcResponse {
    pub fn ok(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            version: None,
        }
    }
}

/// Validates a Chrome extension ID (exactly 32 lowercase characters in 'a'..='p').
pub fn validate_chrome_extension_id(id: &str) -> Result<String, String> {
    let trimmed = id.trim();
    if trimmed.len() != 32 {
        return Err("Chrome Extension ID must be exactly 32 characters (e.g. from chrome://extensions).".to_string());
    }
    if !trimmed.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
        return Err("Chrome Extension ID must contain only lowercase letters 'a' through 'p'.".to_string());
    }
    Ok(trimmed.to_string())
}

/// Builds the Chrome Native Messaging host manifest JSON content.
pub fn build_native_host_manifest(nmh_exe_path: &std::path::Path, extension_id: &str) -> Result<String, String> {
    let ext_id = validate_chrome_extension_id(extension_id)?;
    let manifest = serde_json::json!({
        "name": NATIVE_HOST_NAME,
        "description": "Win81DM Chrome Native Messaging Bridge (Windows 8.1)",
        "path": nmh_exe_path.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": [
            format!("chrome-extension://{}/", ext_id)
        ]
    });
    serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())
}

/// Spawns the loopback IPC listener inside `Win81DM.exe` and returns a receiver for incoming requests.
pub fn spawn_ipc_server() -> Result<(mpsc::UnboundedReceiver<BrowserRequest>, IpcEndpoint), String> {
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Failed to bind local IPC listener: {}", e))?;
    std_listener
        .set_nonblocking(true)
        .map_err(|e| format!("Failed to configure IPC listener: {}", e))?;
    let port = std_listener
        .local_addr()
        .map_err(|e| format!("Failed to read IPC port: {}", e))?
        .port();

    let endpoint = IpcEndpoint {
        port,
        token: token.clone(),
    };
    endpoint.save()?;

    let (tx, rx) = mpsc::unbounded_channel();
    let expected_token = token;

    tokio::spawn(async move {
        let Ok(listener) = TcpListener::from_std(std_listener) else {
            return;
        };
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let tx_c = tx.clone();
            let tok = expected_token.clone();
            tokio::spawn(async move {
                let (reader, mut writer) = stream.into_split();
                let mut buf_reader = BufReader::new(reader);
                let mut line = String::new();
                if buf_reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let resp = match serde_json::from_str::<IpcEnvelope>(&line) {
                    Ok(env) if constant_time_eq(env.token.as_bytes(), tok.as_bytes()) => {
                        match &env.request {
                            BrowserRequest::Ping => IpcResponse::ok("Win81DM is running"),
                            BrowserRequest::AddDownload { url, .. } => {
                                if !crate::model::is_http_url(url) {
                                    IpcResponse::err("Only HTTP/HTTPS URLs are accepted.")
                                } else if tx_c.send(env.request).is_ok() {
                                    IpcResponse::ok("Download sent to Win81DM")
                                } else {
                                    IpcResponse::err("Win81DM UI channel closed")
                                }
                            }
                            BrowserRequest::GrabMedia { url, .. } => {
                                if !crate::model::is_http_url(url) {
                                    IpcResponse::err("Only HTTP/HTTPS URLs are accepted.")
                                } else if tx_c.send(env.request).is_ok() {
                                    IpcResponse::ok("Media URL sent to Win81DM Media Grabber")
                                } else {
                                    IpcResponse::err("Win81DM UI channel closed")
                                }
                            }
                        }
                    }
                    Ok(_) => IpcResponse::err("Unauthorized IPC token"),
                    Err(e) => IpcResponse::err(format!("Malformed IPC request: {}", e)),
                };
                if let Ok(mut json) = serde_json::to_string(&resp) {
                    json.push('\n');
                    let _ = writer.write_all(json.as_bytes()).await;
                    let _ = writer.flush().await;
                }
            });
        }
    });

    Ok((rx, endpoint))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_chrome_extension_id() {
        assert!(validate_chrome_extension_id("abcdefghijklmnopabcdefghijklmnop").is_ok());
        assert!(validate_chrome_extension_id("short").is_err());
        assert!(validate_chrome_extension_id("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz").is_err());
        assert!(validate_chrome_extension_id("ABCDEFGHIJKLMNOPABCDEFGHIJKLMNOP").is_err());
    }

    #[test]
    fn builds_valid_host_manifest() {
        let p = std::path::Path::new(r"C:\Program Files\Win81DM\win81dm-nmh.exe");
        let raw = build_native_host_manifest(p, "abcdefghijklmnopabcdefghijklmnop").unwrap();
        let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(val["name"], NATIVE_HOST_NAME);
        assert_eq!(val["type"], "stdio");
        assert_eq!(
            val["allowed_origins"][0],
            "chrome-extension://abcdefghijklmnopabcdefghijklmnop/"
        );
    }

    #[test]
    fn parses_browser_requests() {
        let add: BrowserRequest = serde_json::from_str(
            r#"{"type":"add_download","url":"https://example.com/file.zip","file_name":"file.zip"}"#,
        )
        .unwrap();
        assert!(matches!(add, BrowserRequest::AddDownload { .. }));

        let grab: BrowserRequest = serde_json::from_str(
            r#"{"type":"grab_media","url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ"}"#,
        )
        .unwrap();
        assert!(matches!(grab, BrowserRequest::GrabMedia { .. }));
    }
}
