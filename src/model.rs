use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Category {
    All,
    Compressed,
    Documents,
    Music,
    Programs,
    Video,
    Other,
}

impl Category {
    pub const SIDEBAR_REAL: [Category; 6] = [
        Category::Compressed,
        Category::Documents,
        Category::Music,
        Category::Programs,
        Category::Video,
        Category::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::All => "All Downloads",
            Category::Compressed => "Compressed",
            Category::Documents => "Documents",
            Category::Music => "Music",
            Category::Programs => "Programs",
            Category::Video => "Video",
            Category::Other => "General",
        }
    }

    pub fn subfolder(self) -> &'static str {
        match self {
            Category::All | Category::Other => "",
            Category::Compressed => "Compressed",
            Category::Documents => "Documents",
            Category::Music => "Music",
            Category::Programs => "Programs",
            Category::Video => "Video",
        }
    }

    pub fn from_filename(name: &str) -> Self {
        let ext = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        match ext.as_str() {
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "cab" | "iso" | "tgz" => {
                Category::Compressed
            }
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "rtf" | "epub"
            | "csv" | "md" | "odt" => Category::Documents,
            "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "mid" => {
                Category::Music
            }
            "exe" | "msi" | "msu" | "bat" | "cmd" | "ps1" | "apk" | "dmg" | "deb" | "rpm"
            | "appimage" => Category::Programs,
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpg" | "mpeg"
            | "ts" => Category::Video,
            _ => Category::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SidebarFilter {
    All,
    Category(Category),
    Unfinished,
    Finished,
    Queue(Uuid),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStatus {
    Queued,
    Connecting,
    Downloading,
    Merging,
    Paused,
    Completed,
    Error,
}

impl DownloadStatus {
    pub fn label(self) -> &'static str {
        match self {
            DownloadStatus::Queued => "Queued",
            DownloadStatus::Connecting => "Connecting...",
            DownloadStatus::Downloading => "Downloading",
            DownloadStatus::Merging => "Assembling...",
            DownloadStatus::Paused => "Paused",
            DownloadStatus::Completed => "Complete",
            DownloadStatus::Error => "Error",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            DownloadStatus::Connecting | DownloadStatus::Downloading | DownloadStatus::Merging
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SegmentState {
    Pending,
    Connecting,
    Downloading,
    Completed,
    Paused,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Segment {
    pub index: usize,
    pub start: u64,
    pub end: u64, // inclusive byte offset
    pub downloaded: u64,
    #[serde(skip)]
    pub state: SegmentStateDefault,
    #[serde(skip)]
    pub speed_bps: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentStateDefault(pub SegmentState);

impl Default for SegmentStateDefault {
    fn default() -> Self {
        Self(SegmentState::Pending)
    }
}

impl Segment {
    pub fn total_len(&self) -> u64 {
        if self.end >= self.start {
            self.end - self.start + 1
        } else {
            0
        }
    }

    pub fn current_offset(&self) -> u64 {
        self.start + self.downloaded
    }

    pub fn remaining(&self) -> u64 {
        self.total_len().saturating_sub(self.downloaded)
    }

    pub fn is_complete(&self) -> bool {
        self.downloaded >= self.total_len()
    }

    pub fn progress(&self) -> f32 {
        let len = self.total_len();
        if len == 0 {
            0.0
        } else {
            (self.downloaded as f64 / len as f64).clamp(0.0, 1.0) as f32
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadItem {
    pub id: Uuid,
    pub url: String,
    pub file_name: String,
    pub save_dir: PathBuf,
    pub category: Category,
    pub queue_id: Uuid,
    pub total_size: Option<u64>,
    pub downloaded: u64,
    pub supports_ranges: bool,
    pub max_connections: u8,
    pub speed_limit_bps: u64, // 0 = unlimited
    pub status: DownloadStatus,
    pub error_message: Option<String>,
    pub description: String,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub cookie: Option<String>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_type: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_try_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub segments: Vec<Segment>,

    // Runtime-only telemetry
    #[serde(skip)]
    pub speed_bps: u64,
    #[serde(skip)]
    pub speed_history: Vec<f32>,
}

impl DownloadItem {
    pub fn new(
        url: String,
        file_name: String,
        save_dir: PathBuf,
        queue_id: Uuid,
        max_connections: u8,
    ) -> Self {
        let category = Category::from_filename(&file_name);
        Self {
            id: Uuid::new_v4(),
            url,
            file_name,
            save_dir,
            category,
            queue_id,
            total_size: None,
            downloaded: 0,
            supports_ranges: false,
            max_connections: max_connections.clamp(1, 32),
            speed_limit_bps: 0,
            status: DownloadStatus::Queued,
            error_message: None,
            description: String::new(),
            referer: None,
            user_agent: None,
            cookie: None,
            etag: None,
            last_modified: None,
            content_type: None,
            created_at: Utc::now(),
            last_try_at: None,
            completed_at: None,
            segments: Vec::new(),
            speed_bps: 0,
            speed_history: Vec::new(),
        }
    }

    pub fn full_path(&self) -> PathBuf {
        self.save_dir.join(&self.file_name)
    }

    pub fn temp_dir(&self) -> PathBuf {
        self.save_dir.join(format!(".win81dm_{}", self.id.simple()))
    }

    pub fn progress(&self) -> Option<f32> {
        match self.total_size {
            Some(total) if total > 0 => Some((self.downloaded as f64 / total as f64).clamp(0.0, 1.0) as f32),
            _ if self.status == DownloadStatus::Completed => Some(1.0),
            _ => None,
        }
    }

    pub fn eta_seconds(&self) -> Option<u64> {
        if self.status != DownloadStatus::Downloading || self.speed_bps == 0 {
            return None;
        }
        let total = self.total_size?;
        if self.downloaded >= total {
            return Some(0);
        }
        Some((total - self.downloaded) / self.speed_bps)
    }

    pub fn push_speed_sample(&mut self, bps: u64) {
        self.speed_bps = bps;
        self.speed_history.push(bps as f32);
        const MAX_SAMPLES: usize = 120;
        if self.speed_history.len() > MAX_SAMPLES {
            let overflow = self.speed_history.len() - MAX_SAMPLES;
            self.speed_history.drain(0..overflow);
        }
    }
}

/// Extract a safe Windows filename from a URL or Content-Disposition header.
pub fn sanitize_filename(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    let cleaned: String = trimmed
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0'..='\x1f' => '_',
            _ => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches('.').to_string();
    if cleaned.is_empty() {
        "download.bin".to_string()
    } else {
        cleaned
    }
}

pub fn infer_filename_from_url(url_str: &str) -> String {
    if let Ok(parsed) = url::Url::parse(url_str) {
        if let Some(seg) = parsed.path_segments().and_then(|s| s.last()) {
            let decoded = percent_decode(seg);
            let s = sanitize_filename(&decoded);
            if !s.is_empty() && s != "download.bin" {
                return s;
            }
        }
    }
    "download.bin".to_string()
}

pub fn parse_content_disposition_filename(header_val: &str) -> Option<String> {
    // Support RFC 5987 filename*=UTF-8''... and classic filename="..."
    for part in header_val.split(';') {
        let p = part.trim();
        let lower = p.to_ascii_lowercase();
        if lower.starts_with("filename*=") {
            let val = p[10..].trim();
            if let Some(idx) = val.find("''") {
                let encoded = &val[idx + 2..];
                let decoded = percent_decode(encoded);
                let name = sanitize_filename(&decoded);
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    for part in header_val.split(';') {
        let p = part.trim();
        let lower = p.to_ascii_lowercase();
        if lower.starts_with("filename=") {
            let val = p[9..].trim().trim_matches('"');
            let name = sanitize_filename(val);
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

pub fn format_speed(bps: u64) -> String {
    if bps == 0 {
        "—".to_string()
    } else {
        format!("{}/s", format_bytes(bps))
    }
}

pub fn format_duration(seconds: u64) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{}h {:02}m {:02}s", h, m, s)
    } else if m > 0 {
        format!("{}m {:02}s", m, s)
    } else {
        format!("{}s", s)
    }
}

/// Entry parsed from an IDM `.ef2` export file or plain URL list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportEntry {
    pub url: String,
    pub referer: Option<String>,
    pub cookie: Option<String>,
    pub user_agent: Option<String>,
}

/// Parse an IDM `.ef2` file (`<` ... `>` blocks) into import entries.
pub fn parse_ef2(content: &str) -> Vec<ImportEntry> {
    let mut entries = Vec::new();
    let mut in_block = false;
    let mut current: Option<ImportEntry> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line == "<" {
            in_block = true;
            current = None;
            continue;
        }
        if line == ">" {
            if let Some(e) = current.take() {
                if !e.url.is_empty() {
                    entries.push(e);
                }
            }
            in_block = false;
            continue;
        }
        if !in_block || line.is_empty() {
            continue;
        }
        if current.is_none() {
            if is_http_url(line) {
                current = Some(ImportEntry {
                    url: line.to_string(),
                    referer: None,
                    cookie: None,
                    user_agent: None,
                });
            }
        } else if let Some(entry) = current.as_mut() {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("referer:") {
                entry.referer = Some(line[8..].trim().to_string());
            } else if lower.starts_with("cookie:") {
                entry.cookie = Some(line[7..].trim().to_string());
            } else if lower.starts_with("user-agent:") {
                entry.user_agent = Some(line[11..].trim().to_string());
            }
        }
    }

    // Fallback: if no `<` ... `>` blocks were found, treat as plain URL list
    if entries.is_empty() {
        return parse_url_list(content);
    }
    entries
}

pub fn parse_url_list(content: &str) -> Vec<ImportEntry> {
    content
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#') && is_http_url(l))
        .map(|u| ImportEntry {
            url: u.to_string(),
            referer: None,
            cookie: None,
            user_agent: None,
        })
        .collect()
}

pub fn is_http_url(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && url::Url::parse(s.trim()).is_ok()
}

/// Checks if a clipboard string looks like a downloadable direct file URL.
pub fn is_clipboard_download_url(text: &str, extensions: &[String]) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.contains('\n') || trimmed.contains(' ') || !is_http_url(trimmed) {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    let last_seg = parsed.path_segments()?.last()?;
    let ext = Path::new(last_seg)
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    if extensions.iter().any(|e| e.eq_ignore_ascii_case(&ext)) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categorizes_extensions() {
        assert_eq!(Category::from_filename("archive.7z"), Category::Compressed);
        assert_eq!(Category::from_filename("report.PDF"), Category::Documents);
        assert_eq!(Category::from_filename("track.flac"), Category::Music);
        assert_eq!(Category::from_filename("installer.msi"), Category::Programs);
        assert_eq!(Category::from_filename("movie.mkv"), Category::Video);
        assert_eq!(Category::from_filename("data.unknown"), Category::Other);
    }

    #[test]
    fn parses_content_disposition() {
        let h1 = "attachment; filename=\"hello world.zip\"";
        assert_eq!(parse_content_disposition_filename(h1).as_deref(), Some("hello world.zip"));
        let h2 = "attachment; filename*=UTF-8''my%20file%20v1.exe";
        assert_eq!(parse_content_disposition_filename(h2).as_deref(), Some("my file v1.exe"));
    }

    #[test]
    fn parses_ef2_and_plain_lists() {
        let ef2 = "\
<
https://example.com/file1.zip
referer: https://example.com/
user-agent: CustomUA/1.0
>
<
https://example.org/app.exe
cookie: sid=123
>
";
        let entries = parse_ef2(ef2);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].referer.as_deref(), Some("https://example.com/"));
        assert_eq!(entries[0].user_agent.as_deref(), Some("CustomUA/1.0"));
        assert_eq!(entries[1].cookie.as_deref(), Some("sid=123"));

        let plain = "# comment\nhttps://example.com/a.iso\nnot-a-url\nhttp://example.com/b.mp4\n";
        assert_eq!(parse_ef2(plain).len(), 2);
    }

    #[test]
    fn clipboard_url_detection() {
        let exts = vec!["zip".to_string(), "exe".to_string()];
        assert!(is_clipboard_download_url("https://example.com/setup.exe?v=2", &exts).is_some());
        assert!(is_clipboard_download_url("https://example.com/page.html", &exts).is_none());
        assert!(is_clipboard_download_url("not a url", &exts).is_none());
    }
}
