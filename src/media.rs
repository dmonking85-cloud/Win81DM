//! Non-DRM online media grabber powered by user-installed `yt-dlp` (and optional `ffmpeg`).
//!
//! Strictly refuses DRM-protected / encrypted copyrighted streams (Widevine, PlayReady,
//! FairPlay, etc.). Always passes `--no-allow-unplayable-formats` and never attempts
//! copy-protection circumvention or decryption key extraction.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaFormat {
    pub format_id: String,
    pub ext: String,
    pub resolution: String,
    pub note: String,
    pub filesize: Option<u64>,
    pub has_video: bool,
    pub has_audio: bool,
    pub display_label: String,
}

#[derive(Debug, Clone)]
pub struct MediaInfo {
    pub url: String,
    pub title: String,
    pub uploader: String,
    pub duration_secs: Option<u64>,
    pub extractor: String,
    pub formats: Vec<MediaFormat>,
}

#[derive(Debug, Clone)]
pub enum MediaEvent {
    Progress {
        percent: f32,
        speed: String,
        eta: String,
        line: String,
    },
    Log(String),
    Finished {
        output_path: Option<PathBuf>,
    },
    Failed(String),
}

/// How to invoke `yt-dlp` on Windows 8.1 (standalone exe or Python 3.11/3.12 module).
#[derive(Debug, Clone)]
pub struct YtDlpCommand {
    pub program: String,
    pub prefix_args: Vec<String>,
}

impl YtDlpCommand {
    pub fn describe(&self) -> String {
        if self.prefix_args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.prefix_args.join(" "))
        }
    }
}

/// Auto-detects `yt-dlp` on Windows 8.1, prioritizing explicit user path first,
/// then Python 3.11 (the final Python release supporting Windows 8.1), so an old
/// Python 3.8 `yt-dlp.exe` on PATH does not shadow a fresh Python 3.11 install.
pub fn detect_yt_dlp(custom_path: &str) -> Option<YtDlpCommand> {
    let trimmed = custom_path.trim();
    if !trimmed.is_empty() && Path::new(trimmed).exists() {
        return Some(YtDlpCommand {
            program: trimmed.to_string(),
            prefix_args: Vec::new(),
        });
    }

    // 1. Prefer Python 3.11 (best & final officially supported Python on Windows 8.1)
    let mut py311_scripts: Vec<PathBuf> = Vec::new();
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        py311_scripts.push(
            PathBuf::from(&local_app)
                .join("Programs")
                .join("Python")
                .join("Python311")
                .join("Scripts")
                .join("yt-dlp.exe"),
        );
    }
    if let Ok(app_data) = std::env::var("APPDATA") {
        py311_scripts.push(
            PathBuf::from(&app_data)
                .join("Python")
                .join("Python311")
                .join("Scripts")
                .join("yt-dlp.exe"),
        );
    }
    for cand in py311_scripts {
        if cand.exists() {
            return Some(YtDlpCommand {
                program: cand.to_string_lossy().into_owned(),
                prefix_args: Vec::new(),
            });
        }
    }
    if command_exists("py", &["-3.11", "-m", "yt_dlp", "--version"]) {
        return Some(YtDlpCommand {
            program: "py".to_string(),
            prefix_args: vec!["-3.11".to_string(), "-m".to_string(), "yt_dlp".to_string()],
        });
    }
    let mut py311_exes: Vec<PathBuf> = Vec::new();
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        py311_exes.push(
            PathBuf::from(&local_app)
                .join("Programs")
                .join("Python")
                .join("Python311")
                .join("python.exe"),
        );
    }
    py311_exes.push(PathBuf::from(r"C:\Python311\python.exe"));
    for exe in py311_exes {
        if exe.exists() {
            let exe_s = exe.to_string_lossy().into_owned();
            if command_exists(&exe_s, &["-m", "yt_dlp", "--version"]) {
                return Some(YtDlpCommand {
                    program: exe_s,
                    prefix_args: vec!["-m".to_string(), "yt_dlp".to_string()],
                });
            }
        }
    }

    // 2. Check next to Win81DM.exe
    if let Ok(exe_dir) = std::env::current_exe().map(|p| p.parent().map(|d| d.to_path_buf())) {
        if let Some(dir) = exe_dir {
            for name in ["yt-dlp.exe", "yt-dlp_x86.exe"] {
                let cand = dir.join(name);
                if cand.exists() {
                    return Some(YtDlpCommand {
                        program: cand.to_string_lossy().into_owned(),
                        prefix_args: Vec::new(),
                    });
                }
            }
        }
    }

    // 3. Check yt-dlp on PATH
    if command_exists("yt-dlp", &["--version"]) {
        return Some(YtDlpCommand {
            program: "yt-dlp".to_string(),
            prefix_args: Vec::new(),
        });
    }

    // 4. Other Python user-script installs (3.12 / 3.10)
    let mut script_candidates: Vec<PathBuf> = Vec::new();
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        for ver in ["Python312", "Python310"] {
            script_candidates.push(
                PathBuf::from(&local_app)
                    .join("Programs")
                    .join("Python")
                    .join(ver)
                    .join("Scripts")
                    .join("yt-dlp.exe"),
            );
        }
    }
    if let Ok(app_data) = std::env::var("APPDATA") {
        for ver in ["Python312", "Python310"] {
            script_candidates.push(
                PathBuf::from(&app_data)
                    .join("Python")
                    .join(ver)
                    .join("Scripts")
                    .join("yt-dlp.exe"),
            );
        }
    }
    for cand in script_candidates {
        if cand.exists() {
            return Some(YtDlpCommand {
                program: cand.to_string_lossy().into_owned(),
                prefix_args: Vec::new(),
            });
        }
    }

    // 5. Fallback python / py launchers
    let py_probes: &[(&str, &[&str])] = &[
        ("python", &["-m", "yt_dlp"]),
        ("py", &["-3.12", "-m", "yt_dlp"]),
        ("py", &["-3", "-m", "yt_dlp"]),
        ("py", &["-m", "yt_dlp"]),
    ];
    for (prog, prefix) in py_probes {
        let mut check_args: Vec<&str> = prefix.to_vec();
        check_args.push("--version");
        if command_exists(prog, &check_args) {
            return Some(YtDlpCommand {
                program: (*prog).to_string(),
                prefix_args: prefix.iter().map(|s| (*s).to_string()).collect(),
            });
        }
    }

    // 6. Explicit Windows Python 3.12 / 3.10 directories
    let mut py_exes: Vec<PathBuf> = Vec::new();
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        for ver in ["Python312", "Python310"] {
            py_exes.push(
                PathBuf::from(&local_app)
                    .join("Programs")
                    .join("Python")
                    .join(ver)
                    .join("python.exe"),
            );
        }
    }
    for ver in ["Python312", "Python310"] {
        py_exes.push(PathBuf::from(format!("C:\\{}\\python.exe", ver)));
    }
    for exe in py_exes {
        if exe.exists() {
            let exe_s = exe.to_string_lossy().into_owned();
            if command_exists(&exe_s, &["-m", "yt_dlp", "--version"]) {
                return Some(YtDlpCommand {
                    program: exe_s,
                    prefix_args: vec!["-m".to_string(), "yt_dlp".to_string()],
                });
            }
        }
    }

    None
}

/// Returns the version string printed by `yt-dlp --version`, if runnable.
pub fn yt_dlp_version(yt: &YtDlpCommand) -> Option<String> {
    let mut cmd = std::process::Command::new(&yt.program);
    cmd.args(&yt.prefix_args)
        .arg("--version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if v.is_empty() { None } else { Some(v) }
}

/// Detects an external JS runtime (Deno or Node.js) required by modern yt-dlp for YouTube formats.
pub fn detect_js_runtime() -> Option<(String, String)> {
    // Check next to Win81DM.exe first
    if let Ok(exe_dir) = std::env::current_exe().map(|p| p.parent().map(|d| d.to_path_buf())) {
        if let Some(dir) = exe_dir {
            let deno = dir.join("deno.exe");
            if deno.exists() {
                return Some(("deno".to_string(), deno.to_string_lossy().into_owned()));
            }
            let node = dir.join("node.exe");
            if node.exists() {
                return Some(("node".to_string(), node.to_string_lossy().into_owned()));
            }
        }
    }
    if command_exists("deno", &["--version"]) {
        return Some(("deno".to_string(), "deno".to_string()));
    }
    if command_exists("node", &["--version"]) {
        return Some(("node".to_string(), "node".to_string()));
    }
    None
}

/// Appends compatible JS runtime flags when Deno or Node.js is available.
fn apply_js_runtime_args(cmd: &mut Command) {
    if let Some((kind, path)) = detect_js_runtime() {
        let spec = if path == kind {
            kind
        } else {
            format!("{}:{}", kind, path)
        };
        cmd.args(["--js-runtimes", &spec, "--remote-components", "ejs:github"]);
    }
}

/// Produces a friendly, actionable Windows 8.1 fix hint for common YouTube/yt-dlp errors.
pub fn explain_yt_dlp_error(raw_err: &str) -> String {
    if is_drm_error(raw_err) {
        return DRM_REFUSAL_MESSAGE.to_string();
    }
    let lower = raw_err.to_ascii_lowercase();
    // Check outdated yt-dlp / Python 3.8 deprecation BEFORE "requested format is not available",
    // because an outdated client makes YouTube return only images/thumbnails (400 Precondition failed).
    if lower.contains("support for python version 3.8")
        || lower.contains("python version 3.8 has been deprecated")
        || lower.contains("precondition check failed")
        || lower.contains("signature extraction failed")
        || lower.contains("only images are available")
    {
        return format!(
            "{}\n\nFix on Windows 8.1: Your yt-dlp is outdated (or running on Python 3.8). \
             Install Python 3.11.9 (64-bit) from python.org, then run:\n\
             py -3.11 -m pip install -U \"yt-dlp[default]\"\n\
             Win81DM will automatically prefer Python 3.11 (or pick it in Options).",
            raw_err.trim()
        );
    }
    if lower.contains("no supported javascript runtime")
        || lower.contains("js runtime")
        || lower.contains("ejs")
    {
        return format!(
            "{}\n\nFix on Windows 8.1: Place `node.exe` or `deno.exe` next to Win81DM.exe (or add to PATH), then update yt-dlp (`py -3.11 -m pip install -U \"yt-dlp[default]\"`).",
            raw_err.trim()
        );
    }
    if lower.contains("requested format is not available") || lower.contains("ffmpeg is not installed") || lower.contains("merging") {
        return format!(
            "{}\n\nFix: Choose \"Best Single-File MP4 (no ffmpeg required)\" in Quality, or place `ffmpeg.exe` in the same folder as Win81DM.exe.",
            raw_err.trim()
        );
    }
    if lower.contains("sign in to confirm") || lower.contains("not a bot") {
        return format!(
            "{}\n\nTip: YouTube requested verification for this video. Try updating yt-dlp (`py -3.11 -m pip install -U \"yt-dlp[default]\"`) or trying a different network.",
            raw_err.trim()
        );
    }
    if lower.contains("unable to extract") || lower.contains("signature") || lower.contains("nsig") {
        return format!(
            "{}\n\nFix: Your yt-dlp version is likely outdated for YouTube. Run: py -3.11 -m pip install -U \"yt-dlp[default]\"",
            raw_err.trim()
        );
    }
    raw_err.trim().to_string()
}

/// Adjusts the format selector automatically when ffmpeg is missing so single-file MP4 succeeds.
pub fn effective_format_selector(requested: &str, has_ffmpeg: bool) -> String {
    if !has_ffmpeg && requested == "bestvideo+bestaudio/best" {
        "best[ext=mp4]/best".to_string()
    } else if !has_ffmpeg && requested.contains('+') {
        "best[ext=mp4]/best".to_string()
    } else {
        requested.to_string()
    }
}

pub fn detect_ffmpeg(custom_path: &str) -> Option<PathBuf> {
    let trimmed = custom_path.trim();
    if !trimmed.is_empty() && Path::new(trimmed).exists() {
        return Some(PathBuf::from(trimmed));
    }
    if let Ok(exe_dir) = std::env::current_exe().map(|p| p.parent().map(|d| d.to_path_buf())) {
        if let Some(dir) = exe_dir {
            let cand = dir.join("ffmpeg.exe");
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    if command_exists("ffmpeg", &["-version"]) {
        return Some(PathBuf::from("ffmpeg"));
    }
    None
}

fn command_exists(program: &str, args: &[&str]) -> bool {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

/// Checks whether a `yt-dlp` error line indicates DRM / copy-protection refusal.
pub fn is_drm_error(stderr_text: &str) -> bool {
    let lower = stderr_text.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "drm",
        "widevine",
        "playready",
        "fairplay",
        "is encrypted",
        "protected content",
        "copyright protection",
        "content is protected",
        "no non-drm",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

pub const DRM_REFUSAL_MESSAGE: &str =
    "This media is DRM-protected or encrypted. Win81DM strictly refuses to bypass DRM, \
     paywalls, or copy protection on copyrighted content.";

/// Probes available non-DRM formats for a video/audio page URL via `yt-dlp --dump-json`.
pub async fn probe_media(yt_dlp: &YtDlpCommand, url: &str) -> Result<MediaInfo, String> {
    if !crate::model::is_http_url(url) {
        return Err("Only HTTP/HTTPS URLs are supported.".to_string());
    }

    let mut cmd = Command::new(&yt_dlp.program);
    cmd.args(&yt_dlp.prefix_args)
        .args([
            "--dump-json",
            "--no-playlist",
            "--no-warnings",
            "--no-allow-unplayable-formats",
        ]);
    apply_js_runtime_args(&mut cmd);
    cmd.arg(url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("Failed to run yt-dlp ({}): {}", yt_dlp.describe(), e))?;

    if !output.status.success() {
        let stderr_txt = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout_txt = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let err_txt = if !stderr_txt.is_empty() { stderr_txt } else { stdout_txt };
        return Err(if err_txt.is_empty() {
            format!("yt-dlp exited with status {}", output.status)
        } else {
            explain_yt_dlp_error(&err_txt)
        });
    }

    let json_raw = String::from_utf8_lossy(&output.stdout);
    parse_yt_dlp_json(url, &json_raw)
}

pub fn parse_yt_dlp_json(url: &str, raw: &str) -> Result<MediaInfo, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid yt-dlp metadata JSON: {}", e))?;

    let title = val["title"].as_str().unwrap_or("Untitled Media").to_string();
    let uploader = val["uploader"]
        .as_str()
        .or_else(|| val["channel"].as_str())
        .unwrap_or("")
        .to_string();
    let duration_secs = val["duration"].as_f64().map(|d| d.max(0.0) as u64);
    let extractor = val["extractor_key"]
        .as_str()
        .or_else(|| val["extractor"].as_str())
        .unwrap_or("generic")
        .to_string();

    let mut formats = Vec::new();
    let mut saw_drm = false;

    if let Some(arr) = val["formats"].as_array() {
        for f in arr {
            // Skip any format explicitly marked DRM-protected
            if f["has_drm"].as_bool().unwrap_or(false)
                || f["drm"].as_bool().unwrap_or(false)
                || f["format_note"]
                    .as_str()
                    .map(|s| s.to_ascii_lowercase().contains("drm"))
                    .unwrap_or(false)
            {
                saw_drm = true;
                continue;
            }
            let format_id = match f["format_id"].as_str() {
                Some(id) if !id.is_empty() => id.to_string(),
                _ => continue,
            };
            let ext = f["ext"].as_str().unwrap_or("mp4").to_string();
            let vcodec = f["vcodec"].as_str().unwrap_or("none");
            let acodec = f["acodec"].as_str().unwrap_or("none");
            let has_video = vcodec != "none";
            let has_audio = acodec != "none";
            if !has_video && !has_audio {
                continue;
            }
            let height = f["height"].as_u64();
            let resolution = if let Some(h) = height {
                format!("{}p", h)
            } else if has_video {
                f["resolution"].as_str().unwrap_or("video").to_string()
            } else {
                "audio".to_string()
            };
            let note = f["format_note"].as_str().unwrap_or("").to_string();
            let filesize = f["filesize"]
                .as_u64()
                .or_else(|| f["filesize_approx"].as_u64());
            let sz_txt = filesize
                .map(crate::model::format_bytes)
                .unwrap_or_else(|| "?".to_string());
            let kind = match (has_video, has_audio) {
                (true, true) => "video+audio",
                (true, false) => "video only",
                (false, true) => "audio only",
                _ => "other",
            };
            let display_label = format!(
                "{} • {} • {} ({}) [id: {}]",
                resolution, ext, kind, sz_txt, format_id
            );

            formats.push(MediaFormat {
                format_id,
                ext,
                resolution,
                note,
                filesize,
                has_video,
                has_audio,
                display_label,
            });
        }
    }

    if formats.is_empty() && saw_drm {
        return Err(DRM_REFUSAL_MESSAGE.to_string());
    }

    // Reverse so highest quality appears near the top
    formats.reverse();

    Ok(MediaInfo {
        url: url.to_string(),
        title,
        uploader,
        duration_secs,
        extractor,
        formats,
    })
}

/// Runs a non-DRM `yt-dlp` download and streams live progress lines into `events_tx`.
pub async fn download_media(
    yt_dlp: YtDlpCommand,
    ffmpeg_path: Option<PathBuf>,
    url: String,
    format_selector: String,
    output_dir: PathBuf,
    referer: Option<String>,
    audio_only_mp3: bool,
    events_tx: tokio::sync::mpsc::UnboundedSender<MediaEvent>,
    cancel_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    if let Err(e) = tokio::fs::create_dir_all(&output_dir).await {
        let _ = events_tx.send(MediaEvent::Failed(format!("Cannot create folder: {}", e)));
        return;
    }

    let has_ffmpeg = ffmpeg_path.is_some();
    if audio_only_mp3 && !has_ffmpeg {
        let _ = events_tx.send(MediaEvent::Failed(
            "MP3 extraction requires ffmpeg.exe. Uncheck 'Extract audio as MP3' or place ffmpeg.exe next to Win81DM.exe.".to_string(),
        ));
        return;
    }

    let chosen_fmt = effective_format_selector(&format_selector, has_ffmpeg);
    if chosen_fmt != format_selector {
        let _ = events_tx.send(MediaEvent::Log(
            "Note: ffmpeg.exe not found — switching automatically to single-file MP4 (`best[ext=mp4]/best`).".to_string(),
        ));
    }

    let output_tmpl = output_dir.join("%(title)s [%(id)s].%(ext)s");
    let mut cmd = Command::new(&yt_dlp.program);
    cmd.args(&yt_dlp.prefix_args)
        .args([
            "--newline",
            "--no-playlist",
            "--windows-filenames",
            "--trim-filenames",
            "120",
            "--no-allow-unplayable-formats",
            "-f",
            &chosen_fmt,
            "-o",
            &output_tmpl.to_string_lossy(),
        ]);
    apply_js_runtime_args(&mut cmd);

    if let Some(ff) = ffmpeg_path {
        cmd.arg("--ffmpeg-location").arg(ff);
    }
    if audio_only_mp3 {
        cmd.args(["-x", "--audio-format", "mp3"]);
    }
    if let Some(ref r) = referer {
        if !r.trim().is_empty() {
            cmd.arg("--referer").arg(r.trim());
        }
    }
    cmd.arg(&url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = events_tx.send(MediaEvent::Failed(format!("Failed to launch yt-dlp: {}", e)));
            return;
        }
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let tx_err = events_tx.clone();
    let err_buf = std::sync::Arc::new(tokio::sync::Mutex::new(String::new()));
    let err_buf_clone = err_buf.clone();

    let stderr_task = tokio::spawn(async move {
        if let Some(se) = stderr {
            let mut lines = BufReader::new(se).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut g = err_buf_clone.lock().await;
                if g.len() < 4096 {
                    g.push_str(&line);
                    g.push('\n');
                }
                let _ = tx_err.send(MediaEvent::Log(line));
            }
        }
    });

    let mut last_file: Option<PathBuf> = None;
    if let Some(so) = stdout {
        let mut lines = BufReader::new(so).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = child.kill().await;
                let _ = events_tx.send(MediaEvent::Failed("Cancelled by user.".to_string()));
                return;
            }
            if let Some((pct, speed, eta)) = parse_yt_dlp_progress(&line) {
                let _ = events_tx.send(MediaEvent::Progress {
                    percent: pct,
                    speed,
                    eta,
                    line,
                });
            } else {
                if let Some(dest) = parse_destination_line(&line) {
                    last_file = Some(PathBuf::from(dest));
                }
                let _ = events_tx.send(MediaEvent::Log(line));
            }
        }
    }

    let status = child.wait().await;
    let _ = stderr_task.await;

    match status {
        Ok(s) if s.success() => {
            let _ = events_tx.send(MediaEvent::Finished {
                output_path: last_file,
            });
        }
        Ok(s) => {
            let err_txt = err_buf.lock().await.clone();
            let msg = if err_txt.trim().is_empty() {
                format!("yt-dlp exited with code {:?}", s.code())
            } else {
                explain_yt_dlp_error(&err_txt)
            };
            let _ = events_tx.send(MediaEvent::Failed(msg));
        }
        Err(e) => {
            let _ = events_tx.send(MediaEvent::Failed(format!("Process wait error: {}", e)));
        }
    }
}

/// Parses `[download]  42.3% of 15.20MiB at 2.10MiB/s ETA 00:04`.
pub fn parse_yt_dlp_progress(line: &str) -> Option<(f32, String, String)> {
    let rest = line.trim().strip_prefix("[download]")?.trim();
    let pct_pos = rest.find('%')?;
    let pct: f32 = rest[..pct_pos].trim().parse().ok()?;
    let speed = if let Some(idx) = rest.find(" at ") {
        rest[idx + 4..]
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    let eta = if let Some(idx) = rest.find(" ETA ") {
        rest[idx + 5..]
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    Some((pct.clamp(0.0, 100.0), speed, eta))
}

fn parse_destination_line(line: &str) -> Option<String> {
    let t = line.trim();
    if let Some(p) = t.strip_prefix("[download] Destination:") {
        return Some(p.trim().to_string());
    }
    if let Some(p) = t.strip_prefix("[Merger] Merging formats into \"") {
        return Some(p.trim_end_matches('"').to_string());
    }
    if let Some(p) = t.strip_prefix("[ExtractAudio] Destination:") {
        return Some(p.trim().to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_progress_lines() {
        let line = "[download]  42.3% of 15.20MiB at 2.10MiB/s ETA 00:04";
        let (pct, speed, eta) = parse_yt_dlp_progress(line).unwrap();
        assert!((pct - 42.3).abs() < 0.01);
        assert_eq!(speed, "2.10MiB/s");
        assert_eq!(eta, "00:04");
    }

    #[test]
    fn detects_and_refuses_drm_errors_and_formats() {
        assert!(is_drm_error("ERROR: This video is DRM protected"));
        assert!(is_drm_error("Widevine license required"));
        assert!(!is_drm_error("ERROR: HTTP Error 404: Not Found"));

        let drm_json = r#"{
            "title": "Protected Movie",
            "formats": [
                {"format_id": "1", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "has_drm": true}
            ]
        }"#;
        let err = parse_yt_dlp_json("https://example.com/v", drm_json).unwrap_err();
        assert!(err.contains("DRM-protected"));
    }

    #[test]
    fn parses_valid_non_drm_formats() {
        let json = r#"{
            "title": "Sample Video",
            "uploader": "Creator",
            "duration": 95.0,
            "extractor_key": "Youtube",
            "formats": [
                {"format_id": "18", "ext": "mp4", "height": 360, "vcodec": "avc1", "acodec": "mp4a", "filesize": 5000000},
                {"format_id": "22", "ext": "mp4", "height": 720, "vcodec": "avc1", "acodec": "mp4a", "has_drm": false},
                {"format_id": "drm99", "ext": "mp4", "height": 1080, "vcodec": "avc1", "acodec": "mp4a", "has_drm": true}
            ]
        }"#;
        let info = parse_yt_dlp_json("https://youtube.com/watch?v=abc", json).unwrap();
        assert_eq!(info.title, "Sample Video");
        assert_eq!(info.formats.len(), 2);
        assert_eq!(info.formats[0].format_id, "22");
    }

    #[test]
    fn falls_back_without_ffmpeg_and_explains_js_error() {
        assert_eq!(
            effective_format_selector("bestvideo+bestaudio/best", false),
            "best[ext=mp4]/best"
        );
        assert_eq!(
            effective_format_selector("bestvideo+bestaudio/best", true),
            "bestvideo+bestaudio/best"
        );
        let hint = explain_yt_dlp_error("WARNING: [youtube] No supported JavaScript runtime could be found");
        assert!(hint.contains("deno.exe") || hint.contains("node.exe"));

        // Ensure outdated Python 3.8 / Precondition check failed error does NOT show misleading ffmpeg hint
        let py38_err = "\
Deprecated Feature: Support for Python version 3.8 has been deprecated. Please update to Python 3.9 or above
WARNING: [youtube] YouTube said: ERROR - Precondition check failed.
WARNING: [youtube] fxo6KVNJeT4: Signature extraction failed: Some formats may be missing
WARNING: Only images are available for download. use --list-formats to see them
ERROR: [youtube] fxo6KVNJeT4: Requested format is not available.";
        let py38_hint = explain_yt_dlp_error(py38_err);
        assert!(py38_hint.contains("Python 3.11.9"));
        assert!(!py38_hint.contains("Best Single-File MP4"));
    }
}
