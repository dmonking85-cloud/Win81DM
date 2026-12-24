mod dialogs;
mod progress_window;
mod theme;

use crate::ui::dialogs::{
    draw_about_dialog, draw_add_url_dialog, draw_clipboard_prompt, draw_import_dialog,
    draw_media_grabber_dialog, draw_queues_dialog, draw_settings_dialog, format_opt_size,
    AddUrlDialog, AddUrlResult, ClipboardPromptAction, ImportDialog, MediaGrabberAction,
    MediaGrabberDialog, QueueDialogAction, SettingsAction,
};
use crate::ui::progress_window::{draw_progress_window, ProgressAction};
use crate::win32::{self, TrayCommand, TrayHandle};
use chrono::Utc;
use egui::{RichText, ViewportCommand};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{self as tokio_mpsc, UnboundedReceiver};
use uuid::Uuid;
use win81dm_core::config::PersistedState;
use win81dm_core::engine::{DownloadEngine, EngineEvent, ProbeResult};
use win81dm_core::ipc::BrowserRequest;
use win81dm_core::media::{self, MediaEvent, MediaInfo};
use win81dm_core::model::{
    format_duration, format_speed, infer_filename_from_url, is_clipboard_download_url,
    sanitize_filename, Category, DownloadItem, DownloadStatus, SegmentStateDefault, SidebarFilter,
};
use win81dm_core::os_guard::OsVersionInfo;
use win81dm_core::scheduler::{PostQueueAction, QueueDef};

pub struct Win81DmApp {
    state: PersistedState,
    engine: DownloadEngine,
    events_rx: UnboundedReceiver<EngineEvent>,
    ipc_rx: Option<UnboundedReceiver<BrowserRequest>>,
    tray: TrayHandle,
    os_info: OsVersionInfo,

    filter: SidebarFilter,
    selected_id: Option<Uuid>,
    search_query: String,

    add_dialog: Option<AddUrlDialog>,
    import_dialog: Option<ImportDialog>,
    media_dialog: Option<MediaGrabberDialog>,
    media_probe_tx: Sender<Result<MediaInfo, String>>,
    media_probe_rx: Receiver<Result<MediaInfo, String>>,
    media_events_rx: Option<UnboundedReceiver<MediaEvent>>,
    media_cancel: Option<Arc<AtomicBool>>,

    show_settings: bool,
    settings_ext_draft: String,
    chrome_registered: bool,
    chrome_status_msg: String,
    media_tools_status: String,

    show_queues: bool,
    selected_queue_idx: usize,
    new_queue_name: String,
    show_about: bool,

    open_progress_windows: HashSet<Uuid>,
    speed_input_drafts: HashMap<Uuid, String>,

    probe_tx: Sender<Result<ProbeResult, String>>,
    probe_rx: Receiver<Result<ProbeResult, String>>,

    last_clip_seq: u32,
    pending_clip_url: Option<String>,
    last_clip_url_seen: String,

    dirty_save: bool,
    last_save: Instant,
    last_scheduler_tick: Instant,
    last_clip_check: Instant,
    allow_close_exit: bool,
    toast_msg: Option<(String, Instant)>,
}

impl Win81DmApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        state: PersistedState,
        engine: DownloadEngine,
        events_rx: UnboundedReceiver<EngineEvent>,
        ipc_rx: Option<UnboundedReceiver<BrowserRequest>>,
        tray: TrayHandle,
        os_info: OsVersionInfo,
    ) -> Self {
        theme::apply_theme(&cc.egui_ctx, state.config.theme);
        let (probe_tx, probe_rx) = mpsc::channel();
        let (media_probe_tx, media_probe_rx) = mpsc::channel();
        let ext_draft = state.config.monitored_extensions.join(", ");
        let seq = win32::clipboard_sequence();
        let chrome_registered = win32::is_chrome_native_host_registered();

        Self {
            state,
            engine,
            events_rx,
            ipc_rx,
            tray,
            os_info,
            filter: SidebarFilter::All,
            selected_id: None,
            search_query: String::new(),
            add_dialog: None,
            import_dialog: None,
            media_dialog: None,
            media_probe_tx,
            media_probe_rx,
            media_events_rx: None,
            media_cancel: None,
            show_settings: false,
            settings_ext_draft: ext_draft,
            chrome_registered,
            chrome_status_msg: String::new(),
            media_tools_status: String::new(),
            show_queues: false,
            selected_queue_idx: 0,
            new_queue_name: String::new(),
            show_about: false,
            open_progress_windows: HashSet::new(),
            speed_input_drafts: HashMap::new(),
            probe_tx,
            probe_rx,
            last_clip_seq: seq,
            pending_clip_url: None,
            last_clip_url_seen: String::new(),
            dirty_save: false,
            last_save: Instant::now(),
            last_scheduler_tick: Instant::now(),
            last_clip_check: Instant::now(),
            allow_close_exit: false,
            toast_msg: None,
        }
    }

    fn notify(&mut self, msg: impl Into<String>) {
        self.toast_msg = Some((msg.into(), Instant::now()));
    }

    fn drain_engine_events(&mut self) {
        while let Ok(ev) = self.events_rx.try_recv() {
            match ev {
                EngineEvent::Probed {
                    id,
                    total_size,
                    supports_ranges,
                    file_name,
                    category,
                    etag,
                    last_modified,
                    content_type,
                    segments,
                } => {
                    if let Some(item) = self.state.downloads.iter_mut().find(|d| d.id == id) {
                        item.total_size = total_size;
                        item.supports_ranges = supports_ranges;
                        item.file_name = file_name;
                        item.category = category;
                        item.etag = etag;
                        item.last_modified = last_modified;
                        item.content_type = content_type;
                        item.segments = segments;
                        self.dirty_save = true;
                    }
                }
                EngineEvent::StatusChanged { id, status, error } => {
                    if let Some(item) = self.state.downloads.iter_mut().find(|d| d.id == id) {
                        item.status = status;
                        item.error_message = error;
                        if !status.is_active() {
                            item.speed_bps = 0;
                        }
                        self.dirty_save = true;
                    }
                }
                EngineEvent::Progress {
                    id,
                    downloaded,
                    speed_bps,
                    segments,
                } => {
                    if let Some(item) = self.state.downloads.iter_mut().find(|d| d.id == id) {
                        item.downloaded = downloaded;
                        item.push_speed_sample(speed_bps);
                        for sp in segments {
                            if let Some(seg) = item.segments.get_mut(sp.index) {
                                seg.downloaded = sp.downloaded;
                                seg.state = SegmentStateDefault(sp.state);
                                seg.speed_bps = sp.speed_bps;
                            }
                        }
                    }
                }
                EngineEvent::Completed {
                    id,
                    final_path,
                    total_bytes,
                } => {
                    let mut finished_name = String::new();
                    let mut finished_queue = None;
                    if let Some(item) = self.state.downloads.iter_mut().find(|d| d.id == id) {
                        item.status = DownloadStatus::Completed;
                        item.downloaded = total_bytes;
                        if item.total_size.is_none() {
                            item.total_size = Some(total_bytes);
                        }
                        item.speed_bps = 0;
                        item.completed_at = Some(Utc::now());
                        item.error_message = None;
                        if let Some(name) = final_path.file_name().and_then(|n| n.to_str()) {
                            item.file_name = name.to_string();
                        }
                        if let Some(parent) = final_path.parent() {
                            item.save_dir = parent.to_path_buf();
                        }
                        finished_name = item.file_name.clone();
                        finished_queue = Some(item.queue_id);
                        self.dirty_save = true;
                    }
                    if !finished_name.is_empty() {
                        win32::show_balloon("Download Complete", &finished_name);
                        self.notify(format!("Completed: {}", finished_name));
                    }
                    if let Some(qid) = finished_queue {
                        self.check_post_queue_action(qid);
                    }
                }
            }
        }
    }

    fn check_post_queue_action(&mut self, queue_id: Uuid) {
        let remaining = self
            .state
            .downloads
            .iter()
            .any(|d| d.queue_id == queue_id && matches!(d.status, DownloadStatus::Queued | DownloadStatus::Connecting | DownloadStatus::Downloading | DownloadStatus::Merging));
        if remaining {
            return;
        }
        let Some(q) = self.state.queues.iter_mut().find(|q| q.id == queue_id) else {
            return;
        };
        let action = q.post_action;
        let qname = q.name.clone();
        match action {
            PostQueueAction::None => {}
            PostQueueAction::Notify => {
                win32::show_balloon("Queue Finished", &format!("{} completed all downloads.", qname));
            }
            PostQueueAction::ExitApp => {
                let _ = self.state.save();
                win32::remove_tray_icon();
                std::process::exit(0);
            }
        }
    }

    fn drain_probe_results(&mut self) {
        while let Ok(res) = self.probe_rx.try_recv() {
            if let Some(dlg) = self.add_dialog.as_mut() {
                dlg.probing = false;
                match res {
                    Ok(info) => {
                        if let Some(ref name) = info.suggested_filename {
                            dlg.file_name = sanitize_filename(name);
                            dlg.category = Category::from_filename(&dlg.file_name);
                        }
                        let sz = info.total_size.map(win81dm_core::model::format_bytes).unwrap_or_else(|| "Unknown size".to_string());
                        let rng = if info.supports_ranges { "Resume supported" } else { "Single stream" };
                        dlg.probe_status = format!("OK — {} • {}", sz, rng);
                    }
                    Err(e) => {
                        dlg.probe_status = format!("Probe failed: {}", e);
                    }
                }
            }
        }
    }

    fn drain_ipc_requests(&mut self, ctx: &egui::Context) {
        let mut pending = Vec::new();
        if let Some(rx) = self.ipc_rx.as_mut() {
            while let Ok(req) = rx.try_recv() {
                pending.push(req);
            }
        }
        for req in pending {
            match req {
                BrowserRequest::Ping => {}
                BrowserRequest::AddDownload {
                    url,
                    file_name,
                    referer,
                    user_agent,
                    start_now,
                } => {
                    let fname = file_name
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| sanitize_filename(&s))
                        .unwrap_or_else(|| infer_filename_from_url(&url));

                    if self.state.config.confirm_before_download {
                        // Show IDM-style "Download File Info" confirmation menu and auto-probe headers!
                        let mut dlg = AddUrlDialog::new_with_source(
                            &self.state.config,
                            self.state.main_queue_id(),
                            url.clone(),
                            fname.clone(),
                            referer.unwrap_or_default(),
                            user_agent,
                            None,
                            "Download File Info",
                            "Captured from Chrome Browser — confirm before downloading",
                        );
                        dlg.probing = true;
                        dlg.probe_status = "Checking file size & resume support...".to_string();
                        let eng = self.engine.clone();
                        let tx = self.probe_tx.clone();
                        let r_c = dlg.referer.clone();
                        let ua_c = dlg.user_agent.clone();
                        let u_c = url.clone();
                        tokio::spawn(async move {
                            let res = eng
                                .probe_url(
                                    &u_c,
                                    if r_c.is_empty() { None } else { Some(r_c.as_str()) },
                                    None,
                                    if ua_c.is_empty() { None } else { Some(ua_c.as_str()) },
                                )
                                .await;
                            let _ = tx.send(res);
                        });
                        self.add_dialog = Some(dlg);
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(ViewportCommand::Focus);
                        win32::show_balloon("Confirm Download", &fname);
                        self.notify(format!("Confirm download: {}", fname));
                    } else {
                        let cat = Category::from_filename(&fname);
                        let dir = self.state.config.save_dir_for_category(cat);
                        let mut item = DownloadItem::new(
                            url,
                            fname.clone(),
                            dir,
                            self.state.main_queue_id(),
                            self.state.config.default_connections,
                        );
                        item.referer = referer;
                        item.user_agent = user_agent;
                        let should_start = start_now.unwrap_or(self.state.config.browser_auto_start);
                        self.add_item_and_optionally_start(item, should_start);
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                        win32::show_balloon("Captured from Chrome", &fname);
                        self.notify(format!("Captured from Chrome: {}", fname));
                    }
                }
                BrowserRequest::GrabMedia { url, title, referer } => {
                    let dir = self.state.config.save_dir_for_category(Category::Video);
                    self.media_dialog = Some(MediaGrabberDialog::new(
                        dir,
                        url,
                        referer.unwrap_or_default(),
                    ));
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                    if let Some(t) = title {
                        win32::show_balloon("Media Ready to Grab", &t);
                    }
                }
            }
        }
    }

    fn drain_media_events(&mut self) {
        while let Ok(res) = self.media_probe_rx.try_recv() {
            if let Some(dlg) = self.media_dialog.as_mut() {
                dlg.probing = false;
                match res {
                    Ok(info) => {
                        dlg.status_text = format!("Found {} non-DRM formats.", info.formats.len());
                        dlg.info = Some(info);
                    }
                    Err(e) => {
                        dlg.status_text = format!("Error: {}", e);
                    }
                }
            }
        }

        let mut done = false;
        let mut completed_media: Option<(String, PathBuf)> = None;
        if let Some(rx) = self.media_events_rx.as_mut() {
            while let Ok(ev) = rx.try_recv() {
                if let Some(dlg) = self.media_dialog.as_mut() {
                    match ev {
                        MediaEvent::Progress {
                            percent,
                            speed,
                            eta,
                            line: _,
                        } => {
                            dlg.progress_pct = percent;
                            dlg.speed_text = speed;
                            dlg.eta_text = eta;
                            dlg.status_text = format!("Downloading... {:.1}%", percent);
                        }
                        MediaEvent::Log(l) => {
                            dlg.log_lines.push(l);
                            if dlg.log_lines.len() > 200 {
                                dlg.log_lines.remove(0);
                            }
                        }
                        MediaEvent::Finished { output_path } => {
                            dlg.downloading = false;
                            dlg.progress_pct = 100.0;
                            dlg.status_text = "Download complete!".to_string();
                            dlg.last_output_path = output_path.clone();
                            if let Some(ref p) = output_path {
                                completed_media = Some((dlg.url.clone(), p.clone()));
                            }
                            win32::show_balloon("Media Download Complete", "Saved successfully.");
                            done = true;
                        }
                        MediaEvent::Failed(msg) => {
                            dlg.downloading = false;
                            dlg.status_text = format!("Error: {}", msg);
                            done = true;
                        }
                    }
                }
            }
        }
        if let Some((url, path)) = completed_media {
            let fname = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("video.mp4")
                .to_string();
            let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            let size = std::fs::metadata(&path).ok().map(|m| m.len());
            let mut item = DownloadItem::new(
                url,
                fname.clone(),
                dir,
                self.state.main_queue_id(),
                1,
            );
            item.category = Category::Video;
            item.status = DownloadStatus::Completed;
            item.total_size = size;
            item.downloaded = size.unwrap_or(0);
            item.completed_at = Some(Utc::now());
            self.state.downloads.insert(0, item);
            self.dirty_save = true;
            self.notify(format!("Saved video: {}", fname));
        }
        if done {
            self.media_events_rx = None;
            self.media_cancel = None;
        }
    }

    fn drain_tray_commands(&mut self, ctx: &egui::Context) {
        while let Ok(cmd) = self.tray.rx.try_recv() {
            match cmd {
                TrayCommand::ShowWindow => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                TrayCommand::AddUrl => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                    self.open_add_dialog(String::new());
                }
                TrayCommand::PauseAll => {
                    self.pause_all_downloads();
                }
                TrayCommand::ToggleClipboard => {
                    self.state.config.clipboard_monitor = !self.state.config.clipboard_monitor;
                    self.dirty_save = true;
                    let msg = if self.state.config.clipboard_monitor {
                        "Clipboard monitor enabled"
                    } else {
                        "Clipboard monitor disabled"
                    };
                    self.notify(msg);
                    win32::show_balloon("Win81DM", msg);
                }
                TrayCommand::ExitApp => {
                    self.allow_close_exit = true;
                    let _ = self.state.save();
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
    }

    fn tick_clipboard(&mut self) {
        if !self.state.config.clipboard_monitor
            || self.last_clip_check.elapsed() < Duration::from_millis(700)
        {
            return;
        }
        self.last_clip_check = Instant::now();
        let seq = win32::clipboard_sequence();
        if seq == self.last_clip_seq {
            return;
        }
        self.last_clip_seq = seq;

        let Some(text) = win32::read_clipboard_text() else { return };
        if let Some(url) = is_clipboard_download_url(&text, &self.state.config.monitored_extensions) {
            if url != self.last_clip_url_seen
                && !self.state.downloads.iter().any(|d| d.url == url)
            {
                self.last_clip_url_seen = url.clone();
                self.pending_clip_url = Some(url);
            }
        }
    }

    fn tick_scheduler(&mut self) {
        if self.last_scheduler_tick.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_scheduler_tick = Instant::now();

        let queues_snapshot: Vec<(Uuid, bool, u8)> = self
            .state
            .queues
            .iter_mut()
            .map(|q| {
                if q.schedule_enabled {
                    q.running = q.is_within_schedule_now();
                }
                (q.id, q.running, q.max_concurrent)
            })
            .collect();

        for (qid, is_running, max_conc) in queues_snapshot {
            if !is_running {
                continue;
            }
            let active_in_queue = self
                .state
                .downloads
                .iter()
                .filter(|d| d.queue_id == qid && d.status.is_active())
                .count();
            if active_in_queue >= max_conc as usize {
                continue;
            }
            let slots = (max_conc as usize) - active_in_queue;
            let to_start: Vec<Uuid> = self
                .state
                .downloads
                .iter()
                .filter(|d| d.queue_id == qid && d.status == DownloadStatus::Queued && !self.engine.is_active(d.id))
                .take(slots)
                .map(|d| d.id)
                .collect();
            for id in to_start {
                self.start_download_by_id(id);
            }
        }
    }

    fn open_add_dialog(&mut self, prefill: String) {
        let qid = match self.filter {
            SidebarFilter::Queue(q) => q,
            _ => self.state.main_queue_id(),
        };
        self.add_dialog = Some(AddUrlDialog::new(&self.state.config, qid, prefill));
    }

    fn open_confirm_dialog_with_probe(&mut self, url: String, source_label: &str) {
        let qid = match self.filter {
            SidebarFilter::Queue(q) => q,
            _ => self.state.main_queue_id(),
        };
        let mut dlg = AddUrlDialog::new_with_source(
            &self.state.config,
            qid,
            url.clone(),
            String::new(),
            String::new(),
            None,
            None,
            "Download File Info",
            source_label,
        );
        dlg.probing = true;
        dlg.probe_status = "Checking file size & resume support...".to_string();
        let eng = self.engine.clone();
        let tx = self.probe_tx.clone();
        tokio::spawn(async move {
            let res = eng.probe_url(&url, None, None, None).await;
            let _ = tx.send(res);
        });
        self.add_dialog = Some(dlg);
    }

    fn start_download_by_id(&mut self, id: Uuid) {
        if self.engine.is_active(id) {
            return;
        }
        let Some(item) = self.state.downloads.iter_mut().find(|d| d.id == id) else {
            return;
        };
        item.last_try_at = Some(Utc::now());
        item.error_message = None;
        item.status = DownloadStatus::Connecting;
        let cloned = item.clone();
        self.engine.start(cloned);
        self.dirty_save = true;
    }

    fn pause_download_by_id(&mut self, id: Uuid) {
        self.engine.pause(id);
        if let Some(item) = self.state.downloads.iter_mut().find(|d| d.id == id) {
            if item.status == DownloadStatus::Queued || item.status.is_active() {
                item.status = DownloadStatus::Paused;
                item.speed_bps = 0;
                self.dirty_save = true;
            }
        }
    }

    fn pause_all_downloads(&mut self) {
        self.engine.pause_all();
        for item in &mut self.state.downloads {
            if item.status.is_active() || item.status == DownloadStatus::Queued {
                item.status = DownloadStatus::Paused;
                item.speed_bps = 0;
            }
        }
        self.dirty_save = true;
        self.notify("Paused all active downloads");
    }

    fn delete_download(&mut self, id: Uuid, remove_file: bool) {
        self.engine.pause(id);
        if let Some(pos) = self.state.downloads.iter().position(|d| d.id == id) {
            let item = self.state.downloads.remove(pos);
            let _ = std::fs::remove_dir_all(item.temp_dir());
            if remove_file {
                let _ = std::fs::remove_file(item.full_path());
            }
            self.open_progress_windows.remove(&id);
            if self.selected_id == Some(id) {
                self.selected_id = None;
            }
            self.dirty_save = true;
        }
    }

    fn add_item_and_optionally_start(&mut self, mut item: DownloadItem, start_now: bool) {
        let id = item.id;
        if start_now {
            item.status = DownloadStatus::Connecting;
            item.last_try_at = Some(Utc::now());
            let cloned = item.clone();
            self.state.downloads.insert(0, item);
            self.selected_id = Some(id);
            if self.state.config.show_progress_window {
                self.open_progress_windows.insert(id);
            }
            self.engine.start(cloned);
        } else {
            item.status = DownloadStatus::Queued;
            self.state.downloads.insert(0, item);
            self.selected_id = Some(id);
        }
        self.dirty_save = true;
    }

    fn filtered_indices(&self) -> Vec<usize> {
        let query = self.search_query.trim().to_ascii_lowercase();
        self.state
            .downloads
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                let match_sidebar = match self.filter {
                    SidebarFilter::All => true,
                    SidebarFilter::Category(c) => d.category == c,
                    SidebarFilter::Unfinished => d.status != DownloadStatus::Completed,
                    SidebarFilter::Finished => d.status == DownloadStatus::Completed,
                    SidebarFilter::Queue(qid) => d.queue_id == qid,
                };
                if !match_sidebar {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                d.file_name.to_ascii_lowercase().contains(&query)
                    || d.url.to_ascii_lowercase().contains(&query)
                    || d.description.to_ascii_lowercase().contains(&query)
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn count_for_filter(&self, f: SidebarFilter) -> usize {
        self.state
            .downloads
            .iter()
            .filter(|d| match f {
                SidebarFilter::All => true,
                SidebarFilter::Category(c) => d.category == c,
                SidebarFilter::Unfinished => d.status != DownloadStatus::Completed,
                SidebarFilter::Finished => d.status == DownloadStatus::Completed,
                SidebarFilter::Queue(qid) => d.queue_id == qid,
            })
            .count()
    }
}

impl eframe::App for Win81DmApp {
    /// Ensures Ctrl+V and Shift+Insert always paste reliably on Windows 8.1
    /// via native Win32 clipboard APIs even if `arboard`/`egui-winit` misses an event.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let mut saw_paste_event = false;
        let mut saw_paste_shortcut = false;
        for ev in &raw_input.events {
            match ev {
                egui::Event::Paste(s) if !s.is_empty() => saw_paste_event = true,
                egui::Event::Key {
                    key: egui::Key::V,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.ctrl || modifiers.command => saw_paste_shortcut = true,
                egui::Event::Key {
                    key: egui::Key::Insert,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.shift => saw_paste_shortcut = true,
                _ => {}
            }
        }

        if saw_paste_shortcut && !saw_paste_event {
            if let Some(text) = win32::read_clipboard_text() {
                let text = text.trim_end_matches('\0').to_string();
                if !text.is_empty() {
                    if ctx.wants_keyboard_input() {
                        raw_input.events.push(egui::Event::Paste(text));
                    } else if win81dm_core::model::is_http_url(text.trim()) {
                        // Pressing Ctrl+V on the main window opens IDM-style confirmation dialog!
                        let url = text.trim().to_string();
                        self.open_confirm_dialog_with_probe(url, "Pasted URL — confirm before downloading");
                    }
                }
            }
        } else if saw_paste_shortcut && saw_paste_event && !ctx.wants_keyboard_input() {
            if let Some(text) = win32::read_clipboard_text() {
                if win81dm_core::model::is_http_url(text.trim()) {
                    self.open_confirm_dialog_with_probe(
                        text.trim().to_string(),
                        "Pasted URL — confirm before downloading",
                    );
                }
            }
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Intercept window close button if close-to-tray is active
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.state.config.close_to_tray && !self.allow_close_exit {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                win81dm_core::config::PersistedState::save(&self.state).ok();
                win32::show_balloon("Win81DM", "Minimized to system tray. Right-click icon to exit.");
            } else {
                let _ = self.state.save();
            }
        }

        // Poll background channels & periodic subsystems
        self.drain_engine_events();
        self.drain_probe_results();
        self.drain_ipc_requests(ctx);
        self.drain_media_events();
        self.drain_tray_commands(ctx);
        self.tick_clipboard();
        self.tick_scheduler();

        // Autosave periodically when dirty
        if self.dirty_save && self.last_save.elapsed() >= Duration::from_secs(2) {
            let _ = self.state.save();
            self.dirty_save = false;
            self.last_save = Instant::now();
        }

        // Keep smooth repaint while active downloads or media grabber run
        let active_count = self.engine.active_count();
        let media_busy = self
            .media_dialog
            .as_ref()
            .map(|d| d.downloading || d.probing)
            .unwrap_or(false);
        if active_count > 0 || media_busy {
            ctx.request_repaint_after(Duration::from_millis(120));
        } else {
            ctx.request_repaint_after(Duration::from_millis(600));
        }

        let pal = theme::palette(self.state.config.theme);

        // ── TOP TOOLBAR (MDM/IDM style) ──────────────────────────────────────
        egui::TopBottomPanel::top("toolbar")
            .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(10.0, 7.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("+ Add URL").strong()).clicked() {
                        self.open_add_dialog(String::new());
                    }

                    let sel_id = self.selected_id;
                    let sel_item = sel_id.and_then(|id| self.state.downloads.iter().find(|d| d.id == id));
                    let can_resume = sel_item
                        .map(|d| matches!(d.status, DownloadStatus::Paused | DownloadStatus::Error | DownloadStatus::Queued))
                        .unwrap_or(false);
                    let can_pause = sel_item
                        .map(|d| d.status.is_active() || d.status == DownloadStatus::Queued)
                        .unwrap_or(false);

                    ui.separator();

                    if ui.add_enabled(can_resume, egui::Button::new("Resume")).clicked() {
                        if let Some(id) = sel_id {
                            self.start_download_by_id(id);
                        }
                    }
                    if ui.add_enabled(can_pause, egui::Button::new("Pause")).clicked() {
                        if let Some(id) = sel_id {
                            self.pause_download_by_id(id);
                        }
                    }
                    if ui.add_enabled(active_count > 0, egui::Button::new("Pause All")).clicked() {
                        self.pause_all_downloads();
                    }
                    if ui.add_enabled(sel_id.is_some(), egui::Button::new("Delete")).clicked() {
                        if let Some(id) = sel_id {
                            self.delete_download(id, false);
                        }
                    }

                    ui.separator();

                    if ui.button("Grab Video").clicked() {
                        let dir = self.state.config.save_dir_for_category(Category::Video);
                        self.media_dialog = Some(MediaGrabberDialog::new(
                            dir,
                            String::new(),
                            String::new(),
                        ));
                    }
                    if ui.button("Import .ef2").clicked() {
                        self.import_dialog = Some(ImportDialog {
                            open: true,
                            text: String::new(),
                            queue_id: self.state.main_queue_id(),
                            start_now: true,
                            info: String::new(),
                        });
                    }
                    if ui.button("Queues & Scheduler").clicked() {
                        self.show_queues = true;
                    }
                    if ui.button("Options").clicked() {
                        self.settings_ext_draft = self.state.config.monitored_extensions.join(", ");
                        self.show_settings = true;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("About").clicked() {
                            self.show_about = true;
                        }
                        let lim_label = if self.state.config.global_speed_limit_kbps > 0 {
                            format!("Limit: {} KB/s", self.state.config.global_speed_limit_kbps)
                        } else {
                            "Speed: Max".to_string()
                        };
                        if ui.button(lim_label).clicked() {
                            self.settings_ext_draft = self.state.config.monitored_extensions.join(", ");
                            self.show_settings = true;
                        }
                    });
                });
            });

        // ── BOTTOM STATUS BAR ────────────────────────────────────────────────
        egui::TopBottomPanel::bottom("statusbar")
            .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(10.0, 4.0)))
            .show(ctx, |ui| {
                let total_speed: u64 = self.state.downloads.iter().map(|d| d.speed_bps).sum();
                ui.horizontal(|ui| {
                    ui.label(format!("Active: {}", active_count));
                    ui.separator();
                    ui.colored_label(
                        if total_speed > 0 { pal.accent } else { pal.muted },
                        format!("Total Speed: {}", format_speed(total_speed)),
                    );
                    ui.separator();
                    let clip_txt = if self.state.config.clipboard_monitor {
                        "Clipboard: ON"
                    } else {
                        "Clipboard: OFF"
                    };
                    if ui.small_button(clip_txt).clicked() {
                        self.state.config.clipboard_monitor = !self.state.config.clipboard_monitor;
                        self.dirty_save = true;
                    }

                    if let Some((ref msg, ts)) = self.toast_msg {
                        if ts.elapsed() < Duration::from_secs(4) {
                            ui.separator();
                            ui.colored_label(pal.success, msg);
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.colored_label(
                            pal.muted,
                            format!("OS: Windows 8.1 (build {})", self.os_info.build),
                        );
                    });
                });
            });

        // ── LEFT SIDEBAR (Categories / Status / Queues) ──────────────────────
        egui::SidePanel::left("sidebar")
            .resizable(true)
            .default_width(210.0)
            .min_width(170.0)
            .frame(egui::Frame::side_top_panel(&ctx.style()).fill(pal.panel_bg).inner_margin(egui::Margin::same(10.0)))
            .show(ctx, |ui| {
                ui.label(RichText::new("Win81DM").heading().color(pal.accent));
                ui.label(RichText::new("Windows 8.1 Edition").small().color(pal.muted));
                ui.add_space(10.0);

                ui.label(RichText::new("CATEGORIES").small().strong().color(pal.muted));
                let all_count = self.count_for_filter(SidebarFilter::All);
                if ui.selectable_label(self.filter == SidebarFilter::All, format!("All Downloads ({})", all_count)).clicked() {
                    self.filter = SidebarFilter::All;
                }
                for cat in Category::SIDEBAR_REAL {
                    let f = SidebarFilter::Category(cat);
                    let cnt = self.count_for_filter(f);
                    if ui.selectable_label(self.filter == f, format!("{} ({})", cat.label(), cnt)).clicked() {
                        self.filter = f;
                    }
                }

                ui.add_space(10.0);
                ui.label(RichText::new("STATUS").small().strong().color(pal.muted));
                let unf_cnt = self.count_for_filter(SidebarFilter::Unfinished);
                if ui.selectable_label(self.filter == SidebarFilter::Unfinished, format!("Unfinished ({})", unf_cnt)).clicked() {
                    self.filter = SidebarFilter::Unfinished;
                }
                let fin_cnt = self.count_for_filter(SidebarFilter::Finished);
                if ui.selectable_label(self.filter == SidebarFilter::Finished, format!("Finished ({})", fin_cnt)).clicked() {
                    self.filter = SidebarFilter::Finished;
                }

                ui.add_space(10.0);
                ui.label(RichText::new("QUEUES").small().strong().color(pal.muted));
                for q in &self.state.queues {
                    let f = SidebarFilter::Queue(q.id);
                    let cnt = self.count_for_filter(f);
                    let dot = if q.running { "● " } else { "○ " };
                    if ui.selectable_label(self.filter == f, format!("{}{} ({})", dot, q.name, cnt)).clicked() {
                        self.filter = f;
                    }
                }
            });

        // ── CENTRAL DOWNLOAD TABLE ───────────────────────────────────────────
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Search:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .desired_width(260.0)
                        .hint_text("Filter by filename, URL, description..."),
                );
                if !self.search_query.is_empty() && ui.small_button("Clear").clicked() {
                    self.search_query.clear();
                }
            });
            ui.add_space(6.0);

            let indices = self.filtered_indices();
            if indices.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(80.0);
                        ui.heading("No downloads here yet");
                        ui.label("Click '+ Add URL', import an IDM .ef2 list, or copy a file link to your clipboard.");
                        ui.add_space(12.0);
                        if ui.button("Add Your First Download").clicked() {
                            self.open_add_dialog(String::new());
                        }
                    });
                });
            } else {
                let mut ctx_action: Option<(Uuid, RowAction)> = None;
                egui::ScrollArea::both().show(ui, |ui| {
                    egui::Grid::new("downloads_table")
                        .num_columns(7)
                        .striped(true)
                        .spacing([14.0, 6.0])
                        .min_col_width(60.0)
                        .show(ui, |ui| {
                            ui.strong("File Name");
                            ui.strong("Size");
                            ui.strong("Progress");
                            ui.strong("Speed");
                            ui.strong("ETA");
                            ui.strong("Status");
                            ui.strong("Connections");
                            ui.end_row();

                            for idx in indices {
                                let item = &self.state.downloads[idx];
                                let is_sel = self.selected_id == Some(item.id);
                                let row_resp = ui.selectable_label(is_sel, &item.file_name);
                                if row_resp.clicked() {
                                    self.selected_id = Some(item.id);
                                }
                                if row_resp.double_clicked() {
                                    if item.status == DownloadStatus::Completed {
                                        ctx_action = Some((item.id, RowAction::OpenFile));
                                    } else {
                                        ctx_action = Some((item.id, RowAction::ShowProgress));
                                    }
                                }
                                row_resp.context_menu(|ui| {
                                    if item.status == DownloadStatus::Completed {
                                        if ui.button("Open File").clicked() {
                                            ctx_action = Some((item.id, RowAction::OpenFile));
                                            ui.close_menu();
                                        }
                                        if ui.button("Show in Explorer").clicked() {
                                            ctx_action = Some((item.id, RowAction::RevealFile));
                                            ui.close_menu();
                                        }
                                    } else if item.status.is_active() {
                                        if ui.button("Pause").clicked() {
                                            ctx_action = Some((item.id, RowAction::Pause));
                                            ui.close_menu();
                                        }
                                    } else if ui.button("Resume / Start").clicked() {
                                        ctx_action = Some((item.id, RowAction::Resume));
                                        ui.close_menu();
                                    }
                                    if ui.button("Progress & Segments...").clicked() {
                                        ctx_action = Some((item.id, RowAction::ShowProgress));
                                        ui.close_menu();
                                    }
                                    if ui.button("Copy URL").clicked() {
                                        ui.output_mut(|o| o.copied_text = item.url.clone());
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui.button("Remove from List").clicked() {
                                        ctx_action = Some((item.id, RowAction::DeleteEntry));
                                        ui.close_menu();
                                    }
                                    if ui.button("Delete Entry + File").clicked() {
                                        ctx_action = Some((item.id, RowAction::DeleteWithFile));
                                        ui.close_menu();
                                    }
                                });

                                ui.label(format_opt_size(item.total_size));

                                let prog = item.progress().unwrap_or(0.0);
                                ui.add(
                                    egui::ProgressBar::new(prog)
                                        .desired_width(130.0)
                                        .show_percentage(),
                                );

                                ui.label(format_speed(item.speed_bps));
                                ui.label(
                                    item.eta_seconds()
                                        .map(format_duration)
                                        .unwrap_or_else(|| "—".to_string()),
                                );

                                let st_col = match item.status {
                                    DownloadStatus::Completed => pal.success,
                                    DownloadStatus::Downloading | DownloadStatus::Connecting | DownloadStatus::Merging => pal.accent,
                                    DownloadStatus::Paused => pal.warning,
                                    DownloadStatus::Error => pal.danger,
                                    DownloadStatus::Queued => pal.muted,
                                };
                                ui.colored_label(st_col, item.status.label());

                                let active_segs = if item.segments.is_empty() {
                                    item.max_connections as usize
                                } else {
                                    item.segments.len()
                                };
                                ui.label(format!("{}x", active_segs));
                                ui.end_row();
                            }
                        });
                });

                if let Some((id, act)) = ctx_action {
                    match act {
                        RowAction::OpenFile => {
                            if let Some(item) = self.state.downloads.iter().find(|d| d.id == id) {
                                win32::open_file(&item.full_path());
                            }
                        }
                        RowAction::RevealFile => {
                            if let Some(item) = self.state.downloads.iter().find(|d| d.id == id) {
                                win32::reveal_in_explorer(&item.full_path());
                            }
                        }
                        RowAction::Pause => self.pause_download_by_id(id),
                        RowAction::Resume => self.start_download_by_id(id),
                        RowAction::ShowProgress => {
                            self.open_progress_windows.insert(id);
                        }
                        RowAction::DeleteEntry => self.delete_download(id, false),
                        RowAction::DeleteWithFile => self.delete_download(id, true),
                    }
                }
            }
        });

        // ── PER-DOWNLOAD PROGRESS WINDOWS ────────────────────────────────────
        let open_ids: Vec<Uuid> = self.open_progress_windows.iter().copied().collect();
        let mut to_close = Vec::new();
        let mut pending_prog_actions = Vec::new();
        for id in open_ids {
            if let Some(item) = self.state.downloads.iter().find(|d| d.id == id) {
                let draft = self
                    .speed_input_drafts
                    .entry(id)
                    .or_insert_with(|| (item.speed_limit_bps / 1024).to_string());
                let act = draw_progress_window(ctx, item, &pal, draft);
                if act == ProgressAction::Close {
                    to_close.push(id);
                } else if act != ProgressAction::None {
                    pending_prog_actions.push((id, act));
                }
            } else {
                to_close.push(id);
            }
        }
        for id in to_close {
            self.open_progress_windows.remove(&id);
        }
        for (id, act) in pending_prog_actions {
            match act {
                ProgressAction::Pause => self.pause_download_by_id(id),
                ProgressAction::Resume => self.start_download_by_id(id),
                ProgressAction::OpenFile => {
                    if let Some(item) = self.state.downloads.iter().find(|d| d.id == id) {
                        win32::open_file(&item.full_path());
                    }
                }
                ProgressAction::OpenFolder => {
                    if let Some(item) = self.state.downloads.iter().find(|d| d.id == id) {
                        win32::reveal_in_explorer(&item.full_path());
                    }
                }
                ProgressAction::ApplySpeedLimit(bps) => {
                    self.engine.set_item_speed_limit(id, bps);
                    if let Some(item) = self.state.downloads.iter_mut().find(|d| d.id == id) {
                        item.speed_limit_bps = bps;
                        self.dirty_save = true;
                    }
                }
                _ => {}
            }
        }

        // ── DIALOGS ──────────────────────────────────────────────────────────
        let mut add_submit = None;
        let mut add_probe = None;
        let mut close_add = false;
        if let Some(dlg) = self.add_dialog.as_mut() {
            match draw_add_url_dialog(ctx, dlg, &self.state.queues, &mut self.state.config, &pal) {
                AddUrlResult::None => {}
                AddUrlResult::ProbeRequested => {
                    dlg.probing = true;
                    dlg.probe_status = "Checking remote server headers...".to_string();
                    add_probe = Some((
                        dlg.url.trim().to_string(),
                        dlg.referer.trim().to_string(),
                        dlg.cookie.trim().to_string(),
                        dlg.user_agent.trim().to_string(),
                    ));
                }
                AddUrlResult::Submit {
                    url,
                    file_name,
                    save_dir,
                    category,
                    queue_id,
                    connections,
                    speed_limit_bps,
                    description,
                    referer,
                    cookie,
                    user_agent,
                    start_now,
                } => {
                    let mut item = DownloadItem::new(url, file_name, save_dir, queue_id, connections);
                    item.category = category;
                    item.speed_limit_bps = speed_limit_bps;
                    item.description = description;
                    item.referer = referer;
                    item.cookie = cookie;
                    item.user_agent = user_agent;
                    add_submit = Some((item, start_now));
                    close_add = true;
                }
                AddUrlResult::Cancel => close_add = true,
            }
        }
        if let Some((url, r, c, ua)) = add_probe {
            let eng = self.engine.clone();
            let tx = self.probe_tx.clone();
            tokio::spawn(async move {
                let res = eng
                    .probe_url(
                        &url,
                        if r.is_empty() { None } else { Some(r.as_str()) },
                        if c.is_empty() { None } else { Some(c.as_str()) },
                        if ua.is_empty() { None } else { Some(ua.as_str()) },
                    )
                    .await;
                let _ = tx.send(res);
            });
        }
        if let Some((item, start_now)) = add_submit {
            self.add_item_and_optionally_start(item, start_now);
        }
        if close_add {
            self.add_dialog = None;
        }

        // Import dialog
        let mut import_batch = None;
        if let Some(dlg) = self.import_dialog.as_mut() {
            import_batch = draw_import_dialog(ctx, dlg, &self.state.queues);
            if !dlg.open {
                self.import_dialog = None;
            }
        }
        if let Some((entries, qid, start_now)) = import_batch {
            let count = entries.len();
            for e in entries {
                let fname = infer_filename_from_url(&e.url);
                let cat = Category::from_filename(&fname);
                let dir = self.state.config.save_dir_for_category(cat);
                let mut item = DownloadItem::new(e.url, fname, dir, qid, self.state.config.default_connections);
                item.referer = e.referer;
                item.cookie = e.cookie;
                item.user_agent = e.user_agent;
                self.add_item_and_optionally_start(item, start_now);
            }
            self.notify(format!("Imported {} download(s)", count));
        }

        // Settings dialog
        if self.show_settings {
            let act = draw_settings_dialog(
                ctx,
                &mut self.show_settings,
                &mut self.state.config,
                &mut self.settings_ext_draft,
                self.chrome_registered,
                &self.chrome_status_msg,
                &self.media_tools_status,
            );
            match act {
                SettingsAction::None => {}
                SettingsAction::Save => {
                    self.engine.set_global_speed_limit(
                        self.state.config.global_speed_limit_kbps.saturating_mul(1024),
                    );
                    self.engine.set_retry_policy(
                        self.state.config.retry_attempts,
                        self.state.config.retry_delay_secs,
                    );
                    self.engine
                        .set_default_user_agent(self.state.config.user_agent.clone());
                    theme::apply_theme(ctx, self.state.config.theme);
                    let _ = self.state.save();
                    self.notify("Settings saved");
                    self.show_settings = false;
                }
                SettingsAction::RegisterChrome => {
                    match win32::register_chrome_native_host(&self.state.config.chrome_extension_id) {
                        Ok(path) => {
                            self.chrome_registered = true;
                            self.chrome_status_msg = format!("Registered: {}", path.display());
                            let _ = self.state.save();
                            self.notify("Chrome Native Host registered");
                        }
                        Err(e) => {
                            self.chrome_status_msg = format!("Error: {}", e);
                        }
                    }
                }
                SettingsAction::UnregisterChrome => {
                    let _ = win32::unregister_chrome_native_host();
                    self.chrome_registered = false;
                    self.chrome_status_msg = "Unregistered from Chrome.".to_string();
                }
                SettingsAction::DetectMediaTools => {
                    let yt = match media::detect_yt_dlp(&self.state.config.yt_dlp_path) {
                        Some(c) => {
                            let ver = media::yt_dlp_version(&c).unwrap_or_else(|| "?".to_string());
                            format!("{} (v{})", c.describe(), ver)
                        }
                        None => "NOT FOUND".to_string(),
                    };
                    let ff = media::detect_ffmpeg(&self.state.config.ffmpeg_path)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "not found (single-file MP4 mode)".to_string());
                    let js = media::detect_js_runtime()
                        .map(|(k, p)| format!("{} ({})", k, p))
                        .unwrap_or_else(|| "not found (optional for some YouTube formats)".to_string());
                    self.media_tools_status = format!("yt-dlp: {} | ffmpeg: {} | JS: {}", yt, ff, js);
                }
            }
        }

        // Online Media Grabber dialog
        let mut media_act = MediaGrabberAction::None;
        if let Some(dlg) = self.media_dialog.as_mut() {
            media_act = draw_media_grabber_dialog(ctx, dlg, &pal);
            if !dlg.open && !dlg.downloading {
                self.media_dialog = None;
            }
        }
        match media_act {
            MediaGrabberAction::None => {}
            MediaGrabberAction::FetchFormats => {
                if let Some(dlg) = self.media_dialog.as_mut() {
                    match media::detect_yt_dlp(&self.state.config.yt_dlp_path) {
                        Some(yt) => {
                            dlg.probing = true;
                            dlg.info = None;
                            dlg.status_text = format!("Probing via {}...", yt.describe());
                            let url = dlg.url.trim().to_string();
                            let tx = self.media_probe_tx.clone();
                            tokio::spawn(async move {
                                let res = media::probe_media(&yt, &url).await;
                                let _ = tx.send(res);
                            });
                        }
                        None => {
                            dlg.status_text = "Error: yt-dlp not found. Install Python 3.11 + `pip install yt-dlp` or set path in Options.".to_string();
                        }
                    }
                }
            }
            MediaGrabberAction::StartDownload => {
                if let Some(dlg) = self.media_dialog.as_mut() {
                    match media::detect_yt_dlp(&self.state.config.yt_dlp_path) {
                        Some(yt) => {
                            let ff = media::detect_ffmpeg(&self.state.config.ffmpeg_path);
                            let (tx, rx) = tokio_mpsc::unbounded_channel();
                            let cancel = Arc::new(AtomicBool::new(false));
                            self.media_events_rx = Some(rx);
                            self.media_cancel = Some(cancel.clone());

                            dlg.downloading = true;
                            dlg.progress_pct = 0.0;
                            dlg.log_lines.clear();
                            dlg.last_output_path = None;
                            dlg.status_text = "Starting yt-dlp...".to_string();

                            let url = dlg.url.trim().to_string();
                            let fmt = dlg.selected_format.clone();
                            let out_dir = PathBuf::from(dlg.save_dir.trim());
                            let referer = if dlg.referer.trim().is_empty() {
                                None
                            } else {
                                Some(dlg.referer.trim().to_string())
                            };
                            let mp3 = dlg.audio_only_mp3;

                            tokio::spawn(async move {
                                media::download_media(
                                    yt, ff, url, fmt, out_dir, referer, mp3, tx, cancel,
                                )
                                .await;
                            });
                        }
                        None => {
                            dlg.status_text = "Error: yt-dlp not found. Set path in Options or install via Python 3.11 (`pip install yt-dlp`).".to_string();
                        }
                    }
                }
            }
            MediaGrabberAction::CancelDownload => {
                if let Some(flag) = self.media_cancel.as_ref() {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            MediaGrabberAction::OpenOutputFile(p) => {
                win32::open_file(&p);
            }
        }

        // Queues & Scheduler dialog
        if self.show_queues {
            let act = draw_queues_dialog(
                ctx,
                &mut self.show_queues,
                &mut self.state.queues,
                &mut self.selected_queue_idx,
                &mut self.new_queue_name,
            );
            match act {
                QueueDialogAction::None => {}
                QueueDialogAction::StartQueue(qid) => {
                    if let Some(q) = self.state.queues.iter_mut().find(|q| q.id == qid) {
                        q.running = true;
                        q.schedule_enabled = false;
                        self.dirty_save = true;
                    }
                }
                QueueDialogAction::StopQueue(qid) => {
                    if let Some(q) = self.state.queues.iter_mut().find(|q| q.id == qid) {
                        q.running = false;
                        q.schedule_enabled = false;
                    }
                    let ids: Vec<Uuid> = self
                        .state
                        .downloads
                        .iter()
                        .filter(|d| d.queue_id == qid && d.status.is_active())
                        .map(|d| d.id)
                        .collect();
                    for id in ids {
                        self.pause_download_by_id(id);
                    }
                    self.dirty_save = true;
                }
                QueueDialogAction::CreateQueue(name) => {
                    self.state.queues.push(QueueDef::new_custom(name));
                    self.selected_queue_idx = self.state.queues.len() - 1;
                    self.dirty_save = true;
                }
                QueueDialogAction::DeleteQueue(qid) => {
                    let main_id = self.state.main_queue_id();
                    if qid != main_id {
                        for d in &mut self.state.downloads {
                            if d.queue_id == qid {
                                d.queue_id = main_id;
                            }
                        }
                        self.state.queues.retain(|q| q.id != qid);
                        self.selected_queue_idx = 0;
                        self.dirty_save = true;
                    }
                }
            }
        }

        // About dialog
        if self.show_about {
            draw_about_dialog(ctx, &mut self.show_about, self.os_info);
        }

        // Clipboard URL detection toast
        if let Some(url) = self.pending_clip_url.clone() {
            match draw_clipboard_prompt(ctx, &url) {
                ClipboardPromptAction::None => {}
                ClipboardPromptAction::DownloadNow => {
                    if self.state.config.confirm_before_download {
                        self.open_confirm_dialog_with_probe(
                            url,
                            "Detected in Clipboard — confirm before downloading",
                        );
                    } else {
                        let fname = infer_filename_from_url(&url);
                        let cat = Category::from_filename(&fname);
                        let dir = self.state.config.save_dir_for_category(cat);
                        let item = DownloadItem::new(
                            url,
                            fname,
                            dir,
                            self.state.main_queue_id(),
                            self.state.config.default_connections,
                        );
                        self.add_item_and_optionally_start(item, true);
                    }
                    self.pending_clip_url = None;
                }
                ClipboardPromptAction::OpenAddDialog => {
                    self.open_confirm_dialog_with_probe(
                        url,
                        "Detected in Clipboard — confirm before downloading",
                    );
                    self.pending_clip_url = None;
                }
                ClipboardPromptAction::Ignore => {
                    self.pending_clip_url = None;
                }
            }
        }
    }
}

enum RowAction {
    OpenFile,
    RevealFile,
    Pause,
    Resume,
    ShowProgress,
    DeleteEntry,
    DeleteWithFile,
}
