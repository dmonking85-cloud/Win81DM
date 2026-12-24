use crate::model::{Category, DownloadItem};
use crate::scheduler::QueueDef;
use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

pub const DEFAULT_MONITORED_EXTENSIONS: &[&str] = &[
    "3gp", "7z", "aac", "ace", "aif", "apk", "arj", "asf", "avi", "bin", "bz2", "cab", "csv",
    "dmg", "doc", "docx", "epub", "exe", "flac", "flv", "gz", "img", "iso", "lzh", "m4a", "m4v",
    "mkv", "mov", "mp3", "mp4", "mpeg", "mpg", "msi", "msu", "ogg", "opus", "pdf", "ppt", "pptx",
    "qt", "r0*", "ra", "rar", "rm", "rmvb", "rpm", "sea", "sit", "sitx", "tar", "tgz", "tif",
    "tiff", "ts", "wav", "webm", "wma", "wmv", "xls", "xlsx", "xz", "z", "zip", "zst",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Dark,
    Light,
    ClassicBlue,
}

impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Dark => "Dark (MDM)",
            ThemeMode::Light => "Light",
            ThemeMode::ClassicBlue => "Classic Blue (IDM)",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub default_download_dir: PathBuf,
    pub default_connections: u8,
    pub global_speed_limit_kbps: u64, // 0 = unlimited
    pub clipboard_monitor: bool,
    pub monitored_extensions: Vec<String>,
    pub minimize_to_tray: bool,
    pub close_to_tray: bool,
    pub categorize_into_subfolders: bool,
    pub auto_start_downloads: bool,
    pub show_progress_window: bool,
    pub user_agent: String,
    pub retry_attempts: u8,
    pub retry_delay_secs: u64,
    pub theme: ThemeMode,
    #[serde(default)]
    pub chrome_extension_id: String,
    #[serde(default = "default_true")]
    pub browser_auto_start: bool,
    #[serde(default = "default_true")]
    pub confirm_before_download: bool,
    #[serde(default)]
    pub yt_dlp_path: String,
    #[serde(default)]
    pub ffmpeg_path: String,
}

fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        let dl_dir = UserDirs::new()
            .and_then(|u| u.download_dir().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("Downloads"));

        Self {
            default_download_dir: dl_dir,
            default_connections: 8,
            global_speed_limit_kbps: 0,
            clipboard_monitor: true,
            monitored_extensions: DEFAULT_MONITORED_EXTENSIONS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            minimize_to_tray: true,
            close_to_tray: true,
            categorize_into_subfolders: true,
            auto_start_downloads: true,
            show_progress_window: true,
            user_agent: "Win81DM/0.1 (Windows NT 6.3; Win64; x64)".to_string(),
            retry_attempts: 5,
            retry_delay_secs: 3,
            theme: ThemeMode::Dark,
            chrome_extension_id: String::new(),
            browser_auto_start: true,
            confirm_before_download: true,
            yt_dlp_path: String::new(),
            ffmpeg_path: String::new(),
        }
    }
}

impl AppConfig {
    pub fn save_dir_for_category(&self, cat: Category) -> PathBuf {
        if self.categorize_into_subfolders {
            let sub = cat.subfolder();
            if !sub.is_empty() {
                return self.default_download_dir.join(sub);
            }
        }
        self.default_download_dir.clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedState {
    pub config: AppConfig,
    pub queues: Vec<QueueDef>,
    pub downloads: Vec<DownloadItem>,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            config: AppConfig::default(),
            queues: vec![QueueDef::main_queue(), QueueDef::sync_queue()],
            downloads: Vec::new(),
        }
    }
}

impl PersistedState {
    pub fn main_queue_id(&self) -> Uuid {
        self.queues
            .first()
            .map(|q| q.id)
            .unwrap_or_else(QueueDef::main_queue_id)
    }

    pub fn data_dir() -> PathBuf {
        ProjectDirs::from("com", "Win81DM", "Win81DM")
            .map(|p| p.data_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from(".win81dm_data"))
    }

    pub fn state_file_path() -> PathBuf {
        Self::data_dir().join("state.json")
    }

    pub fn load() -> Self {
        let path = Self::state_file_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut state: Self = serde_json::from_str(&raw).unwrap_or_default();
        if state.queues.is_empty() {
            state.queues.push(QueueDef::main_queue());
        }
        // Any download that was mid-flight when app closed becomes Paused so user can resume cleanly
        for item in &mut state.downloads {
            if item.status.is_active() {
                item.status = crate::model::DownloadStatus::Paused;
            }
        }
        state
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = Self::data_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create data dir: {}", e))?;
        let path = dir.join("state.json");
        let tmp = dir.join("state.json.tmp");
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize state: {}", e))?;
        std::fs::write(&tmp, json).map_err(|e| format!("Failed to write state: {}", e))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("Failed to commit state: {}", e))?;
        Ok(())
    }
}
