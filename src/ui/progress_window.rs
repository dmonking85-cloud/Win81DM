use crate::ui::theme::Palette;
use egui::{Color32, Pos2, Rect, Rounding, Sense, Stroke, Vec2};
use win81dm_core::model::{format_bytes, format_duration, format_speed, DownloadItem, DownloadStatus, SegmentState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressAction {
    None,
    Pause,
    Resume,
    OpenFile,
    OpenFolder,
    ApplySpeedLimit(u64),
    Close,
}

pub fn draw_progress_window(
    ctx: &egui::Context,
    item: &DownloadItem,
    pal: &Palette,
    speed_input_kbps: &mut String,
) -> ProgressAction {
    let mut action = ProgressAction::None;
    let mut open = true;

    let pct_str = item
        .progress()
        .map(|p| format!("{:.1}%", p * 100.0))
        .unwrap_or_else(|| "—".to_string());
    let title = format!("{} — {}", pct_str, item.file_name);

    egui::Window::new(title)
        .id(egui::Id::new(("progress_win", item.id)))
        .open(&mut open)
        .resizable(true)
        .default_size(Vec2::new(620.0, 440.0))
        .min_size(Vec2::new(480.0, 340.0))
        .show(ctx, |ui| {
            // Header info grid
            egui::Grid::new(("prog_grid", item.id))
                .num_columns(2)
                .spacing([14.0, 5.0])
                .show(ui, |ui| {
                    ui.strong("URL:");
                    ui.add(egui::Label::new(&item.url).truncate(true));
                    ui.end_row();

                    ui.strong("Status:");
                    let status_color = match item.status {
                        DownloadStatus::Completed => pal.success,
                        DownloadStatus::Downloading | DownloadStatus::Connecting | DownloadStatus::Merging => pal.accent,
                        DownloadStatus::Paused => pal.warning,
                        DownloadStatus::Error => pal.danger,
                        DownloadStatus::Queued => pal.muted,
                    };
                    ui.colored_label(status_color, item.status.label());
                    ui.end_row();

                    ui.strong("File Size:");
                    let sz_text = match item.total_size {
                        Some(t) => format!("{} ({} downloaded)", format_bytes(t), format_bytes(item.downloaded)),
                        None => format!("{} downloaded (unknown total)", format_bytes(item.downloaded)),
                    };
                    ui.label(sz_text);
                    ui.end_row();

                    ui.strong("Transfer Rate:");
                    ui.label(format_speed(item.speed_bps));
                    ui.end_row();

                    ui.strong("Time Left:");
                    let eta_text = item
                        .eta_seconds()
                        .map(format_duration)
                        .unwrap_or_else(|| "—".to_string());
                    ui.label(eta_text);
                    ui.end_row();

                    ui.strong("Resume Support:");
                    ui.label(if item.supports_ranges {
                        "Yes (Multi-segment HTTP Range)"
                    } else {
                        "No (Single stream)"
                    });
                    ui.end_row();
                });

            if let Some(ref err) = item.error_message {
                ui.add_space(4.0);
                ui.colored_label(pal.danger, format!("Error: {}", err));
            }

            ui.add_space(8.0);

            // Overall progress bar
            let prog = item.progress().unwrap_or(0.0);
            ui.add(
                egui::ProgressBar::new(prog)
                    .show_percentage()
                    .animate(item.status == DownloadStatus::Downloading || item.status == DownloadStatus::Connecting),
            );

            ui.add_space(8.0);

            // Iconic IDM/MDM segmented progress bar
            ui.label(egui::RichText::new("Download Segments").small().strong());
            draw_segmented_bar(ui, item, pal, 24.0);

            ui.add_space(8.0);

            // Live speed graph
            ui.label(egui::RichText::new("Speed History").small().strong());
            draw_speed_sparkline(ui, &item.speed_history, pal, 64.0);

            ui.add_space(8.0);

            // Speed limit & action buttons
            ui.horizontal(|ui| {
                ui.label("Speed Limit (KB/s):");
                ui.add(egui::TextEdit::singleline(speed_input_kbps).desired_width(72.0));
                if ui.button("Apply").clicked() {
                    let kbps = speed_input_kbps.trim().parse::<u64>().unwrap_or(0);
                    action = ProgressAction::ApplySpeedLimit(kbps.saturating_mul(1024));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if item.status == DownloadStatus::Completed {
                        if ui.button("Open File").clicked() {
                            action = ProgressAction::OpenFile;
                        }
                        if ui.button("Open Folder").clicked() {
                            action = ProgressAction::OpenFolder;
                        }
                    } else if item.status.is_active() {
                        if ui.button("Pause").clicked() {
                            action = ProgressAction::Pause;
                        }
                    } else if ui.button("Resume").clicked() {
                        action = ProgressAction::Resume;
                    }
                });
            });

            ui.separator();

            // Per-connection segment table
            egui::ScrollArea::vertical()
                .max_height(130.0)
                .show(ui, |ui| {
                    egui::Grid::new(("seg_table", item.id))
                        .num_columns(5)
                        .striped(true)
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            ui.strong("#");
                            ui.strong("Downloaded");
                            ui.strong("Total");
                            ui.strong("Speed");
                            ui.strong("Status");
                            ui.end_row();

                            for seg in &item.segments {
                                ui.label(format!("{}", seg.index + 1));
                                ui.label(format_bytes(seg.downloaded));
                                ui.label(if seg.total_len() > 0 {
                                    format_bytes(seg.total_len())
                                } else {
                                    "—".to_string()
                                });
                                ui.label(format_speed(seg.speed_bps));
                                let (st_txt, st_col) = match seg.state.0 {
                                    SegmentState::Completed => ("Complete", pal.success),
                                    SegmentState::Downloading => ("Receiving...", pal.accent),
                                    SegmentState::Connecting => ("Connecting...", pal.accent),
                                    SegmentState::Paused => ("Paused", pal.warning),
                                    SegmentState::Error => ("Error", pal.danger),
                                    SegmentState::Pending => ("Waiting", pal.muted),
                                };
                                ui.colored_label(st_col, st_txt);
                                ui.end_row();
                            }
                        });
                });
        });

    if !open {
        return ProgressAction::Close;
    }
    action
}

pub fn draw_segmented_bar(ui: &mut egui::Ui, item: &DownloadItem, pal: &Palette, height: f32) {
    let desired = Vec2::new(ui.available_width().max(120.0), height);
    let (rect, _resp) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, Rounding::same(3.0), pal.seg_bg);

    if item.segments.is_empty() || item.total_size.unwrap_or(0) == 0 {
        let p = item.progress().unwrap_or(0.0);
        if p > 0.0 {
            let fill = Rect::from_min_size(rect.min, Vec2::new(rect.width() * p, rect.height()));
            let col = if item.status == DownloadStatus::Completed {
                pal.seg_done
            } else {
                pal.seg_active
            };
            painter.rect_filled(fill, Rounding::same(3.0), col);
        }
        painter.rect_stroke(rect, Rounding::same(3.0), Stroke::new(1.0, pal.muted));
        return;
    }

    let total = item.total_size.unwrap() as f32;
    for seg in &item.segments {
        let x0 = rect.left() + (seg.start as f32 / total) * rect.width();
        let seg_w = ((seg.total_len() as f32 / total) * rect.width()).max(1.0);
        let filled_w = seg_w * seg.progress();

        let seg_col = match seg.state.0 {
            SegmentState::Completed => pal.seg_done,
            SegmentState::Downloading | SegmentState::Connecting => pal.seg_active,
            SegmentState::Paused => pal.seg_paused,
            SegmentState::Error => pal.seg_error,
            SegmentState::Pending => pal.seg_active,
        };
        let fill_rect = Rect::from_min_size(Pos2::new(x0, rect.top()), Vec2::new(filled_w, rect.height()));
        if filled_w > 0.5 {
            painter.rect_filled(fill_rect, Rounding::ZERO, seg_col);
        }
        // Divider line between segments
        if seg.index > 0 {
            painter.line_segment(
                [Pos2::new(x0, rect.top()), Pos2::new(x0, rect.bottom())],
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(0, 0, 0, 80)),
            );
        }
    }

    painter.rect_stroke(rect, Rounding::same(3.0), Stroke::new(1.0, pal.muted));
}

fn draw_speed_sparkline(ui: &mut egui::Ui, history: &[f32], pal: &Palette, height: f32) {
    let desired = Vec2::new(ui.available_width().max(120.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, Rounding::same(4.0), pal.seg_bg);
    painter.rect_stroke(rect, Rounding::same(4.0), Stroke::new(1.0, Color32::from_rgba_unmultiplied(128, 128, 128, 60)));

    if history.len() < 2 {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Waiting for speed samples...",
            egui::FontId::proportional(11.0),
            pal.muted,
        );
        return;
    }

    let max_val = history
        .iter()
        .copied()
        .fold(1024.0_f32, |a, b| a.max(b))
        * 1.15;

    let step = rect.width() / (history.len() - 1) as f32;
    let pts: Vec<Pos2> = history
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = rect.left() + i as f32 * step;
            let norm = (v / max_val).clamp(0.0, 1.0);
            let y = rect.bottom() - 4.0 - norm * (rect.height() - 10.0);
            Pos2::new(x, y)
        })
        .collect();

    painter.add(egui::Shape::line(pts, Stroke::new(2.0, pal.accent)));
    painter.text(
        rect.left_top() + Vec2::new(6.0, 3.0),
        egui::Align2::LEFT_TOP,
        format!("Peak: {}", format_speed(max_val as u64)),
        egui::FontId::proportional(10.0),
        pal.muted,
    );
}
