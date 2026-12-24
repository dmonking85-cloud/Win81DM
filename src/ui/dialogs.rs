use crate::ui::theme::Palette;
use egui::{Vec2, Window};
use std::path::PathBuf;
use uuid::Uuid;
use win81dm_core::config::{AppConfig, ThemeMode};
use win81dm_core::media::MediaInfo;
use win81dm_core::model::{format_bytes, format_duration, infer_filename_from_url, parse_ef2, Category, ImportEntry};
use win81dm_core::os_guard::OsVersionInfo;
use win81dm_core::scheduler::{PostQueueAction, QueueDef};

pub struct AddUrlDialog {
    pub open: bool,
    pub dialog_title: String,
    pub source_label: String,
    pub url: String,
    pub file_name: String,
    pub save_dir: String,
    pub category: Category,
    pub queue_id: Uuid,
    pub connections: u8,
    pub speed_limit_kbps: String,
    pub description: String,
    pub referer: String,
    pub cookie: String,
    pub user_agent: String,
    pub show_advanced: bool,
    pub probe_status: String,
    pub probing: bool,
    pub remember_confirm: bool,
}

impl AddUrlDialog {
    pub fn new(cfg: &AppConfig, queue_id: Uuid, prefill_url: String) -> Self {
        Self::new_with_source(cfg, queue_id, prefill_url, String::new(), String::new(), None, None, "Download File Info", "New Download")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_source(
        cfg: &AppConfig,
        queue_id: Uuid,
        prefill_url: String,
        file_name_override: String,
        referer: String,
        user_agent: Option<String>,
        description: Option<String>,
        dialog_title: &str,
        source_label: &str,
    ) -> Self {
        let inferred = if !file_name_override.trim().is_empty() {
            file_name_override.trim().to_string()
        } else if prefill_url.trim().is_empty() {
            String::new()
        } else {
            infer_filename_from_url(&prefill_url)
        };
        let cat = Category::from_filename(&inferred);
        let dir = cfg.save_dir_for_category(cat).to_string_lossy().into_owned();
        Self {
            open: true,
            dialog_title: dialog_title.to_string(),
            source_label: source_label.to_string(),
            url: prefill_url,
            file_name: inferred,
            save_dir: dir,
            category: cat,
            queue_id,
            connections: cfg.default_connections,
            speed_limit_kbps: "0".to_string(),
            description: description.unwrap_or_default(),
            referer,
            cookie: String::new(),
            user_agent: user_agent.unwrap_or_default(),
            show_advanced: false,
            probe_status: String::new(),
            probing: false,
            remember_confirm: cfg.confirm_before_download,
        }
    }
}

pub enum AddUrlResult {
    None,
    ProbeRequested,
    Submit {
        url: String,
        file_name: String,
        save_dir: PathBuf,
        category: Category,
        queue_id: Uuid,
        connections: u8,
        speed_limit_bps: u64,
        description: String,
        referer: Option<String>,
        cookie: Option<String>,
        user_agent: Option<String>,
        start_now: bool,
    },
    Cancel,
}

pub fn draw_add_url_dialog(
    ctx: &egui::Context,
    dlg: &mut AddUrlDialog,
    queues: &[QueueDef],
    cfg: &mut AppConfig,
    pal: &Palette,
) -> AddUrlResult {
    let mut res = AddUrlResult::None;
    let mut open = dlg.open;

    Window::new(&dlg.dialog_title)
        .id(egui::Id::new("download_file_info_dialog"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size(Vec2::new(600.0, 360.0))
        .show(ctx, |ui| {
            if !dlg.source_label.is_empty() {
                ui.colored_label(pal.accent, egui::RichText::new(&dlg.source_label).small().strong());
                ui.add_space(2.0);
            }

            egui::Grid::new("add_url_grid")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.strong("URL:");
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut dlg.url)
                                .desired_width(310.0)
                                .hint_text("https://example.com/file.zip"),
                        );
                        if ui.button("Paste").clicked() {
                            if let Some(clip) = crate::win32::read_clipboard_text() {
                                let t = clip.trim().to_string();
                                if !t.is_empty() {
                                    dlg.url = t;
                                    let guessed = infer_filename_from_url(&dlg.url);
                                    if guessed != "download.bin" {
                                        dlg.file_name = guessed;
                                        dlg.category = Category::from_filename(&dlg.file_name);
                                        dlg.save_dir = cfg
                                            .save_dir_for_category(dlg.category)
                                            .to_string_lossy()
                                            .into_owned();
                                    }
                                    res = AddUrlResult::ProbeRequested;
                                }
                            }
                        }
                        if resp.changed() {
                            let guessed = infer_filename_from_url(&dlg.url);
                            if guessed != "download.bin" {
                                dlg.file_name = guessed;
                                dlg.category = Category::from_filename(&dlg.file_name);
                                dlg.save_dir = cfg
                                    .save_dir_for_category(dlg.category)
                                    .to_string_lossy()
                                    .into_owned();
                            }
                        }
                        if ui.add_enabled(!dlg.probing && !dlg.url.trim().is_empty(), egui::Button::new("Check")).clicked() {
                            res = AddUrlResult::ProbeRequested;
                        }
                    });
                    ui.end_row();

                    if !dlg.probe_status.is_empty() {
                        ui.label("File Info:");
                        let col = if dlg.probe_status.starts_with("Probe failed") {
                            pal.warning
                        } else {
                            pal.success
                        };
                        ui.colored_label(col, &dlg.probe_status);
                        ui.end_row();
                    }

                    ui.strong("File Name:");
                    ui.add(egui::TextEdit::singleline(&mut dlg.file_name).desired_width(430.0));
                    ui.end_row();

                    ui.strong("Category:");
                    egui::ComboBox::from_id_source("add_cat_combo")
                        .selected_text(dlg.category.label())
                        .show_ui(ui, |ui| {
                            for c in Category::SIDEBAR_REAL {
                                if ui.selectable_value(&mut dlg.category, c, c.label()).clicked() {
                                    dlg.save_dir = cfg
                                        .save_dir_for_category(c)
                                        .to_string_lossy()
                                        .into_owned();
                                }
                            }
                        });
                    ui.end_row();

                    ui.strong("Save As:");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut dlg.save_dir).desired_width(350.0));
                        if ui.button("Browse...").clicked() {
                            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                                dlg.save_dir = folder.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.end_row();

                    ui.strong("Queue:");
                    let qname = queues
                        .iter()
                        .find(|q| q.id == dlg.queue_id)
                        .map(|q| q.name.as_str())
                        .unwrap_or("Main Download Queue");
                    egui::ComboBox::from_id_source("add_queue_combo")
                        .selected_text(qname)
                        .show_ui(ui, |ui| {
                            for q in queues {
                                ui.selectable_value(&mut dlg.queue_id, q.id, &q.name);
                            }
                        });
                    ui.end_row();

                    ui.strong("Connections:");
                    ui.horizontal(|ui| {
                        ui.add(egui::Slider::new(&mut dlg.connections, 1..=32));
                        ui.label("Speed Limit (KB/s, 0=max):");
                        ui.add(egui::TextEdit::singleline(&mut dlg.speed_limit_kbps).desired_width(60.0));
                    });
                    ui.end_row();

                    ui.strong("Description:");
                    ui.add(egui::TextEdit::singleline(&mut dlg.description).desired_width(430.0));
                    ui.end_row();
                });

            ui.add_space(4.0);
            ui.checkbox(&mut dlg.show_advanced, "Advanced HTTP headers (Referer, Cookie, User-Agent)");
            if dlg.show_advanced {
                egui::Grid::new("add_adv_grid")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Referer:");
                        ui.add(egui::TextEdit::singleline(&mut dlg.referer).desired_width(420.0));
                        ui.end_row();
                        ui.label("Cookie:");
                        ui.add(egui::TextEdit::singleline(&mut dlg.cookie).desired_width(420.0));
                        ui.end_row();
                        ui.label("User-Agent:");
                        ui.add(egui::TextEdit::singleline(&mut dlg.user_agent).desired_width(420.0));
                        ui.end_row();
                    });
            }

            ui.checkbox(
                &mut dlg.remember_confirm,
                "Always show this confirmation dialog before downloading",
            );
            cfg.confirm_before_download = dlg.remember_confirm;

            ui.separator();
            // Classic IDM 3-button confirmation bar: Start Download | Download Later | Cancel
            let valid = !dlg.url.trim().is_empty();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        res = AddUrlResult::Cancel;
                    }
                    if ui.add_enabled(valid, egui::Button::new("Download Later")).clicked() {
                        res = build_submit_result(dlg, false);
                    }
                    let start_btn = egui::Button::new(
                        egui::RichText::new("  Start Download  ").strong().color(egui::Color32::WHITE),
                    )
                    .fill(pal.accent);
                    if ui.add_enabled(valid, start_btn).clicked() {
                        res = build_submit_result(dlg, true);
                    }
                });
            });
        });

    dlg.open = open;
    if !open && matches!(res, AddUrlResult::None) {
        return AddUrlResult::Cancel;
    }
    res
}

fn build_submit_result(dlg: &AddUrlDialog, start_now: bool) -> AddUrlResult {
    let fname = if dlg.file_name.trim().is_empty() {
        infer_filename_from_url(&dlg.url)
    } else {
        dlg.file_name.trim().to_string()
    };
    let kbps = dlg.speed_limit_kbps.trim().parse::<u64>().unwrap_or(0);
    AddUrlResult::Submit {
        url: dlg.url.trim().to_string(),
        file_name: fname,
        save_dir: PathBuf::from(dlg.save_dir.trim()),
        category: dlg.category,
        queue_id: dlg.queue_id,
        connections: dlg.connections,
        speed_limit_bps: kbps.saturating_mul(1024),
        description: dlg.description.trim().to_string(),
        referer: opt_non_empty(&dlg.referer),
        cookie: opt_non_empty(&dlg.cookie),
        user_agent: opt_non_empty(&dlg.user_agent),
        start_now,
    }
}

fn opt_non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() { None } else { Some(t.to_string()) }
}

pub struct ImportDialog {
    pub open: bool,
    pub text: String,
    pub queue_id: Uuid,
    pub start_now: bool,
    pub info: String,
}

pub fn draw_import_dialog(
    ctx: &egui::Context,
    dlg: &mut ImportDialog,
    queues: &[QueueDef],
) -> Option<(Vec<ImportEntry>, Uuid, bool)> {
    let mut result = None;
    let mut open = dlg.open;

    Window::new("Import Download List / IDM .ef2")
        .open(&mut open)
        .default_size(Vec2::new(540.0, 360.0))
        .show(ctx, |ui| {
            ui.label("Paste HTTP/HTTPS URLs (one per line) or load an IDM .ef2 export file:");
            ui.horizontal(|ui| {
                if ui.button("Paste from Clipboard").clicked() {
                    if let Some(clip) = crate::win32::read_clipboard_text() {
                        if !dlg.text.is_empty() && !dlg.text.ends_with('\n') {
                            dlg.text.push('\n');
                        }
                        dlg.text.push_str(clip.trim());
                        dlg.info = "Pasted from Windows clipboard.".to_string();
                    } else {
                        dlg.info = "Clipboard is empty or busy.".to_string();
                    }
                }
                if ui.button("Open .ef2 / .txt File...").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Download Lists", &["ef2", "txt"])
                        .pick_file()
                    {
                        match std::fs::read_to_string(&path) {
                            Ok(content) => {
                                let count = parse_ef2(&content).len();
                                dlg.info = format!("Loaded {} URL(s) from {}", count, path.display());
                                dlg.text = content;
                            }
                            Err(e) => dlg.info = format!("Failed to read file: {}", e),
                        }
                    }
                }
                let qname = queues
                    .iter()
                    .find(|q| q.id == dlg.queue_id)
                    .map(|q| q.name.as_str())
                    .unwrap_or("Main Download Queue");
                ui.label("Queue:");
                egui::ComboBox::from_id_source("import_q_combo")
                    .selected_text(qname)
                    .show_ui(ui, |ui| {
                        for q in queues {
                            ui.selectable_value(&mut dlg.queue_id, q.id, &q.name);
                        }
                    });
            });

            if !dlg.info.is_empty() {
                ui.label(&dlg.info);
            }

            egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut dlg.text)
                        .desired_width(f32::INFINITY)
                        .desired_rows(10)
                        .hint_text("https://example.com/archive.zip\nhttps://example.com/setup.exe"),
                );
            });

            ui.separator();
            ui.horizontal(|ui| {
                ui.checkbox(&mut dlg.start_now, "Queue and start immediately");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        dlg.open = false;
                    }
                    if ui.button("Import URLs").clicked() {
                        let entries = parse_ef2(&dlg.text);
                        if !entries.is_empty() {
                            result = Some((entries, dlg.queue_id, dlg.start_now));
                            dlg.open = false;
                        } else {
                            dlg.info = "No valid HTTP/HTTPS URLs found.".to_string();
                        }
                    }
                });
            });
        });

    if !open {
        dlg.open = false;
    }
    result
}

pub enum SettingsAction {
    None,
    Save,
    RegisterChrome,
    UnregisterChrome,
    DetectMediaTools,
}

pub fn draw_settings_dialog(
    ctx: &egui::Context,
    open: &mut bool,
    cfg: &mut AppConfig,
    ext_draft: &mut String,
    chrome_registered: bool,
    chrome_status_msg: &str,
    media_tools_status: &str,
) -> SettingsAction {
    let mut act = SettingsAction::None;
    let mut is_open = *open;

    Window::new("Win81DM Options & Settings")
        .open(&mut is_open)
        .default_size(Vec2::new(600.0, 520.0))
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("General");
                egui::Grid::new("settings_gen")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Default Save Folder:");
                        ui.horizontal(|ui| {
                            let mut dir_s = cfg.default_download_dir.to_string_lossy().into_owned();
                            if ui.add(egui::TextEdit::singleline(&mut dir_s).desired_width(270.0)).changed() {
                                cfg.default_download_dir = PathBuf::from(dir_s);
                            }
                            if ui.button("Browse...").clicked() {
                                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                    cfg.default_download_dir = p;
                                }
                            }
                        });
                        ui.end_row();

                        ui.label("Theme:");
                        egui::ComboBox::from_id_source("theme_combo")
                            .selected_text(cfg.theme.label())
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut cfg.theme, ThemeMode::Dark, ThemeMode::Dark.label());
                                ui.selectable_value(&mut cfg.theme, ThemeMode::Light, ThemeMode::Light.label());
                                ui.selectable_value(
                                    &mut cfg.theme,
                                    ThemeMode::ClassicBlue,
                                    ThemeMode::ClassicBlue.label(),
                                );
                            });
                        ui.end_row();
                    });

                ui.checkbox(&mut cfg.categorize_into_subfolders, "Save downloads into category subfolders (Compressed, Video, etc.)");
                ui.checkbox(&mut cfg.confirm_before_download, "Show IDM-style confirmation dialog (Download File Info) before downloading");
                ui.checkbox(&mut cfg.auto_start_downloads, "Start new downloads immediately by default");
                ui.checkbox(&mut cfg.show_progress_window, "Open progress window automatically when starting a download");
                ui.checkbox(&mut cfg.minimize_to_tray, "Minimize to system tray");
                ui.checkbox(&mut cfg.close_to_tray, "Keep running in system tray when closing window");

                ui.separator();
                ui.heading("Connections & Speed");
                egui::Grid::new("settings_conn")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Default connections/file:");
                        ui.add(egui::Slider::new(&mut cfg.default_connections, 1..=32));
                        ui.end_row();

                        ui.label("Global speed limit (KB/s):");
                        ui.add(egui::DragValue::new(&mut cfg.global_speed_limit_kbps).clamp_range(0..=1_000_000).suffix(" KB/s (0 = unlimited)"));
                        ui.end_row();

                        ui.label("Retry attempts:");
                        ui.add(egui::Slider::new(&mut cfg.retry_attempts, 0..=20));
                        ui.end_row();

                        ui.label("Retry delay (seconds):");
                        ui.add(egui::Slider::new(&mut cfg.retry_delay_secs, 1..=60));
                        ui.end_row();

                        ui.label("Default User-Agent:");
                        ui.add(egui::TextEdit::singleline(&mut cfg.user_agent).desired_width(320.0));
                        ui.end_row();
                    });

                ui.separator();
                ui.heading("Chrome Browser Integration (Windows 8.1 / Chrome 109+)");
                ui.label(if chrome_registered {
                    "Status: Registered in HKCU NativeMessagingHosts"
                } else {
                    "Status: Not registered yet"
                });
                egui::Grid::new("settings_chrome")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Chrome Extension ID:");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut cfg.chrome_extension_id)
                                    .desired_width(270.0)
                                    .hint_text("32-letter ID from chrome://extensions"),
                            );
                            if ui.button("Paste").clicked() {
                                if let Some(clip) = crate::win32::read_clipboard_text() {
                                    cfg.chrome_extension_id = clip.trim().to_string();
                                }
                            }
                        });
                        ui.end_row();
                    });
                ui.checkbox(&mut cfg.browser_auto_start, "Auto-start downloads captured from Chrome");
                ui.horizontal(|ui| {
                    if ui.button("Register Chrome Host").clicked() {
                        act = SettingsAction::RegisterChrome;
                    }
                    if ui.button("Unregister").clicked() {
                        act = SettingsAction::UnregisterChrome;
                    }
                });
                if !chrome_status_msg.is_empty() {
                    ui.small(chrome_status_msg);
                }

                ui.separator();
                ui.heading("Online Video Grabber (Non-DRM via yt-dlp)");
                ui.small("On Windows 8.1, install Python 3.11 + `pip install yt-dlp`, or pick a compatible yt-dlp.exe path. DRM-protected content is strictly refused.");
                egui::Grid::new("settings_media")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("yt-dlp path (blank = auto):");
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut cfg.yt_dlp_path).desired_width(270.0));
                            if ui.button("Browse...").clicked() {
                                if let Some(p) = rfd::FileDialog::new().add_filter("Executable", &["exe"]).pick_file() {
                                    cfg.yt_dlp_path = p.to_string_lossy().into_owned();
                                }
                            }
                        });
                        ui.end_row();
                        ui.label("ffmpeg path (blank = auto):");
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut cfg.ffmpeg_path).desired_width(270.0));
                            if ui.button("Browse...").clicked() {
                                if let Some(p) = rfd::FileDialog::new().add_filter("Executable", &["exe"]).pick_file() {
                                    cfg.ffmpeg_path = p.to_string_lossy().into_owned();
                                }
                            }
                        });
                        ui.end_row();
                    });
                ui.horizontal(|ui| {
                    if ui.button("Detect Tools").clicked() {
                        act = SettingsAction::DetectMediaTools;
                    }
                    if !media_tools_status.is_empty() {
                        ui.small(media_tools_status);
                    }
                });

                ui.separator();
                ui.heading("Clipboard Monitor");
                ui.checkbox(&mut cfg.clipboard_monitor, "Watch clipboard for downloadable file URLs");
                ui.label("Monitored file extensions (comma-separated):");
                ui.add(
                    egui::TextEdit::multiline(ext_draft)
                        .desired_width(f32::INFINITY)
                        .desired_rows(3),
                );
            });

            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        *open = false;
                    }
                    if ui.button("Save & Apply").clicked() {
                        cfg.monitored_extensions = ext_draft
                            .split(|c: char| c == ',' || c.is_whitespace())
                            .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                            .filter(|s| !s.is_empty())
                            .collect();
                        act = SettingsAction::Save;
                    }
                });
            });
        });

    if !is_open {
        *open = false;
    }
    act
}

pub enum QueueDialogAction {
    None,
    StartQueue(Uuid),
    StopQueue(Uuid),
    CreateQueue(String),
    DeleteQueue(Uuid),
}

pub fn draw_queues_dialog(
    ctx: &egui::Context,
    open: &mut bool,
    queues: &mut [QueueDef],
    selected_idx: &mut usize,
    new_queue_name: &mut String,
) -> QueueDialogAction {
    let mut act = QueueDialogAction::None;
    let mut is_open = *open;

    Window::new("Queues & Scheduler")
        .open(&mut is_open)
        .default_size(Vec2::new(620.0, 400.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                // Left list of queues
                ui.vertical(|ui| {
                    ui.set_min_width(180.0);
                    ui.strong("Queues");
                    ui.separator();
                    for (i, q) in queues.iter().enumerate() {
                        let prefix = if q.running { "● " } else { "○ " };
                        if ui.selectable_label(*selected_idx == i, format!("{}{}", prefix, q.name)).clicked() {
                            *selected_idx = i;
                        }
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(new_queue_name).desired_width(110.0).hint_text("New queue"));
                        if ui.button("+").clicked() && !new_queue_name.trim().is_empty() {
                            act = QueueDialogAction::CreateQueue(new_queue_name.trim().to_string());
                            new_queue_name.clear();
                        }
                    });
                });

                ui.separator();

                // Right settings panel for selected queue
                if *selected_idx >= queues.len() {
                    *selected_idx = 0;
                }
                if let Some(q) = queues.get_mut(*selected_idx) {
                    let is_main = q.id == QueueDef::main_queue_id();
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.heading(&q.name);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if !is_main && ui.button("Delete Queue").clicked() {
                                    act = QueueDialogAction::DeleteQueue(q.id);
                                }
                                if q.running {
                                    if ui.button("Stop Queue").clicked() {
                                        act = QueueDialogAction::StopQueue(q.id);
                                    }
                                } else if ui.button("Start Queue").clicked() {
                                    act = QueueDialogAction::StartQueue(q.id);
                                }
                            });
                        });

                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label("Max concurrent downloads:");
                            ui.add(egui::Slider::new(&mut q.max_concurrent, 1..=16));
                        });

                        ui.add_space(8.0);
                        ui.checkbox(&mut q.schedule_enabled, "Enable automatic time schedule");
                        ui.add_enabled_ui(q.schedule_enabled, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("Start at:");
                                ui.add(egui::DragValue::new(&mut q.start_hour).clamp_range(0..=23).prefix("H:"));
                                ui.add(egui::DragValue::new(&mut q.start_minute).clamp_range(0..=59).prefix("M:"));
                                ui.add_space(16.0);
                                ui.label("Stop at:");
                                ui.add(egui::DragValue::new(&mut q.stop_hour).clamp_range(0..=23).prefix("H:"));
                                ui.add(egui::DragValue::new(&mut q.stop_minute).clamp_range(0..=59).prefix("M:"));
                            });

                            ui.horizontal(|ui| {
                                let days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
                                for (idx, d) in days.iter().enumerate() {
                                    ui.checkbox(&mut q.active_days[idx], *d);
                                }
                            });
                        });

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.label("When queue finishes:");
                            egui::ComboBox::from_id_source("post_queue_action")
                                .selected_text(q.post_action.label())
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut q.post_action, PostQueueAction::None, PostQueueAction::None.label());
                                    ui.selectable_value(&mut q.post_action, PostQueueAction::Notify, PostQueueAction::Notify.label());
                                    ui.selectable_value(&mut q.post_action, PostQueueAction::ExitApp, PostQueueAction::ExitApp.label());
                                });
                        });
                    });
                }
            });
        });

    if !is_open {
        *open = false;
    }
    act
}

pub fn draw_about_dialog(ctx: &egui::Context, open: &mut bool, os_info: OsVersionInfo) {
    let mut is_open = *open;
    Window::new("About Win81DM")
        .open(&mut is_open)
        .resizable(false)
        .default_size(Vec2::new(420.0, 230.0))
        .show(ctx, |ui| {
            ui.heading("Win81DM v0.3.1");
            ui.label("A fast, multi-threaded Internet Download Manager built in Rust exclusively for Windows 8.1.");
            ui.separator();
            ui.label(format!("Verified OS: {}", os_info.friendly_name()));
            ui.label("Target Architecture: x86_64-pc-windows-msvc (PE Subsystem 6.03)");
            ui.label("TLS Stack: Rustls + bundled Mozilla WebPKI roots (TLS 1.2 / 1.3)");
            ui.label("Toolchain: Rust 1.77.2 (final release supporting Windows 8.1)");
            ui.label("Inspired by: Mister Download Manager (MDM) & IDM");
            ui.separator();
            ui.hyperlink_to("GitHub Repository", "https://github.com/dmonking85-cloud/Win81DM");
            ui.label("License: GPL-3.0-or-later");
        });
    if !is_open {
        *open = false;
    }
}

pub enum ClipboardPromptAction {
    None,
    DownloadNow,
    OpenAddDialog,
    Ignore,
}

pub fn draw_clipboard_prompt(ctx: &egui::Context, url: &str) -> ClipboardPromptAction {
    let mut act = ClipboardPromptAction::None;
    Window::new("Download URL Detected in Clipboard")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -40.0))
        .default_size(Vec2::new(380.0, 120.0))
        .show(ctx, |ui| {
            ui.label("Win81DM detected a downloadable link:");
            ui.add(egui::Label::new(egui::RichText::new(url).small().strong()).truncate(true));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Download Now").clicked() {
                    act = ClipboardPromptAction::DownloadNow;
                }
                if ui.button("Customize...").clicked() {
                    act = ClipboardPromptAction::OpenAddDialog;
                }
                if ui.button("Ignore").clicked() {
                    act = ClipboardPromptAction::Ignore;
                }
            });
        });
    act
}

pub fn format_opt_size(size: Option<u64>) -> String {
    size.map(format_bytes).unwrap_or_else(|| "Unknown".to_string())
}

pub struct MediaGrabberDialog {
    pub open: bool,
    pub url: String,
    pub referer: String,
    pub save_dir: String,
    pub selected_format: String,
    pub audio_only_mp3: bool,
    pub probing: bool,
    pub downloading: bool,
    pub progress_pct: f32,
    pub speed_text: String,
    pub eta_text: String,
    pub status_text: String,
    pub info: Option<MediaInfo>,
    pub log_lines: Vec<String>,
    pub last_output_path: Option<PathBuf>,
}

impl MediaGrabberDialog {
    pub fn new(save_dir: PathBuf, prefill_url: String, referer: String) -> Self {
        Self {
            open: true,
            url: prefill_url,
            referer,
            save_dir: save_dir.to_string_lossy().into_owned(),
            selected_format: "bestvideo+bestaudio/best".to_string(),
            audio_only_mp3: false,
            probing: false,
            downloading: false,
            progress_pct: 0.0,
            speed_text: String::new(),
            eta_text: String::new(),
            status_text: String::new(),
            info: None,
            log_lines: Vec::new(),
            last_output_path: None,
        }
    }
}

pub enum MediaGrabberAction {
    None,
    FetchFormats,
    StartDownload,
    CancelDownload,
    OpenOutputFile(PathBuf),
}

pub fn draw_media_grabber_dialog(
    ctx: &egui::Context,
    dlg: &mut MediaGrabberDialog,
    pal: &Palette,
) -> MediaGrabberAction {
    let mut act = MediaGrabberAction::None;
    let mut open = dlg.open;

    Window::new("Online Video & Audio Grabber (Non-DRM)")
        .open(&mut open)
        .default_size(Vec2::new(620.0, 440.0))
        .show(ctx, |ui| {
            ui.colored_label(
                pal.muted,
                "Supports YouTube and non-DRM web video players via yt-dlp. DRM-protected / encrypted copyrighted streams are strictly refused.",
            );
            ui.add_space(4.0);

            egui::Grid::new("media_grab_grid")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.strong("Page URL:");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut dlg.url)
                                .desired_width(310.0)
                                .hint_text("https://www.youtube.com/watch?v=..."),
                        );
                        if ui.button("Paste").clicked() {
                            if let Some(clip) = crate::win32::read_clipboard_text() {
                                let t = clip.trim().to_string();
                                if !t.is_empty() {
                                    dlg.url = t;
                                }
                            }
                        }
                        let can_fetch = !dlg.probing && !dlg.downloading && !dlg.url.trim().is_empty();
                        if ui.add_enabled(can_fetch, egui::Button::new("Fetch Formats")).clicked() {
                            act = MediaGrabberAction::FetchFormats;
                        }
                    });
                    ui.end_row();

                    ui.strong("Save To:");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut dlg.save_dir).desired_width(360.0));
                        if ui.button("Browse...").clicked() {
                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                dlg.save_dir = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.end_row();

                    ui.strong("Quality:");
                    egui::ComboBox::from_id_source("media_fmt_combo")
                        .width(420.0)
                        .selected_text(format_selection_label(&dlg.selected_format, dlg.info.as_ref()))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut dlg.selected_format,
                                "bestvideo+bestaudio/best".to_string(),
                                "Best Video + Audio (auto-merge with ffmpeg)",
                            );
                            ui.selectable_value(
                                &mut dlg.selected_format,
                                "best[ext=mp4]/best".to_string(),
                                "Best Single-File MP4 (no ffmpeg required)",
                            );
                            ui.selectable_value(
                                &mut dlg.selected_format,
                                "best[height<=720]/bestvideo[height<=720]+bestaudio/best".to_string(),
                                "720p HD",
                            );
                            ui.selectable_value(
                                &mut dlg.selected_format,
                                "best[height<=480]/bestvideo[height<=480]+bestaudio/best".to_string(),
                                "480p SD",
                            );
                            ui.selectable_value(
                                &mut dlg.selected_format,
                                "bestaudio/best".to_string(),
                                "Best Audio Only",
                            );
                            if let Some(info) = dlg.info.as_ref() {
                                ui.separator();
                                for f in &info.formats {
                                    ui.selectable_value(
                                        &mut dlg.selected_format,
                                        f.format_id.clone(),
                                        &f.display_label,
                                    );
                                }
                            }
                        });
                    ui.end_row();
                });

            ui.checkbox(&mut dlg.audio_only_mp3, "Extract audio as MP3 (requires ffmpeg)");

            if let Some(info) = dlg.info.as_ref() {
                ui.add_space(4.0);
                ui.group(|ui| {
                    ui.strong(&info.title);
                    let dur = info
                        .duration_secs
                        .map(format_duration)
                        .unwrap_or_else(|| "—".to_string());
                    ui.label(format!(
                        "Source: {} • Uploader: {} • Duration: {} • {} non-DRM formats",
                        info.extractor,
                        if info.uploader.is_empty() { "—" } else { &info.uploader },
                        dur,
                        info.formats.len()
                    ));
                });
            }

            if !dlg.status_text.is_empty() {
                ui.add_space(4.0);
                let is_err = dlg.status_text.contains("DRM") || dlg.status_text.starts_with("Error");
                let col = if is_err { pal.danger } else { pal.accent };
                ui.label(egui::RichText::new(&dlg.status_text).color(col));
                if is_err && (dlg.status_text.contains("yt-dlp") || dlg.status_text.contains("pip install") || dlg.status_text.contains("Python 3.")) {
                    if ui.small_button("Copy Setup Command: py -3.11 -m pip install -U \"yt-dlp[default]\"").clicked() {
                        crate::win32::write_clipboard_text("py -3.11 -m pip install -U \"yt-dlp[default]\"");
                    }
                }
            }

            if dlg.downloading || dlg.progress_pct > 0.0 {
                ui.add_space(4.0);
                ui.add(
                    egui::ProgressBar::new((dlg.progress_pct / 100.0).clamp(0.0, 1.0))
                        .show_percentage()
                        .animate(dlg.downloading),
                );
                if !dlg.speed_text.is_empty() || !dlg.eta_text.is_empty() {
                    ui.label(format!("Speed: {} • ETA: {}", dlg.speed_text, dlg.eta_text));
                }
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if dlg.downloading {
                    if ui.button("Cancel Download").clicked() {
                        act = MediaGrabberAction::CancelDownload;
                    }
                } else {
                    let can_start = !dlg.probing && !dlg.url.trim().is_empty();
                    if ui.add_enabled(can_start, egui::Button::new("Download Media")).clicked() {
                        act = MediaGrabberAction::StartDownload;
                    }
                }
                if let Some(ref p) = dlg.last_output_path {
                    if !dlg.downloading && p.exists() && ui.button("Open Downloaded File").clicked() {
                        act = MediaGrabberAction::OpenOutputFile(p.clone());
                    }
                }
            });

            if !dlg.log_lines.is_empty() {
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(110.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &dlg.log_lines {
                            ui.small(line);
                        }
                    });
            }
        });

    dlg.open = open;
    act
}

fn format_selection_label(sel: &str, info: Option<&MediaInfo>) -> String {
    match sel {
        "bestvideo+bestaudio/best" => "Best Video + Audio (auto-merge)".to_string(),
        "best[ext=mp4]/best" => "Best Single-File MP4".to_string(),
        "best[height<=720]/bestvideo[height<=720]+bestaudio/best" => "720p HD".to_string(),
        "best[height<=480]/bestvideo[height<=480]+bestaudio/best" => "480p SD".to_string(),
        "bestaudio/best" => "Best Audio Only".to_string(),
        id => info
            .and_then(|i| i.formats.iter().find(|f| f.format_id == id))
            .map(|f| f.display_label.clone())
            .unwrap_or_else(|| format!("Format ID: {}", id)),
    }
}
