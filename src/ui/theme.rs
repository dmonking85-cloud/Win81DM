use egui::{Color32, Rounding, Stroke, Visuals};
use win81dm_core::config::ThemeMode;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub accent: Color32,
    pub accent_soft: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub muted: Color32,
    pub panel_bg: Color32,
    pub row_alt: Color32,
    pub row_selected: Color32,
    pub seg_bg: Color32,
    pub seg_done: Color32,
    pub seg_active: Color32,
    pub seg_paused: Color32,
    pub seg_error: Color32,
}

pub fn palette(mode: ThemeMode) -> Palette {
    match mode {
        ThemeMode::Dark => Palette {
            accent: Color32::from_rgb(56, 152, 255),
            accent_soft: Color32::from_rgba_unmultiplied(56, 152, 255, 42),
            success: Color32::from_rgb(64, 201, 128),
            warning: Color32::from_rgb(245, 179, 53),
            danger: Color32::from_rgb(235, 87, 87),
            muted: Color32::from_rgb(148, 158, 176),
            panel_bg: Color32::from_rgb(24, 28, 36),
            row_alt: Color32::from_rgb(31, 36, 46),
            row_selected: Color32::from_rgb(39, 64, 102),
            seg_bg: Color32::from_rgb(44, 50, 62),
            seg_done: Color32::from_rgb(46, 196, 118),
            seg_active: Color32::from_rgb(56, 152, 255),
            seg_paused: Color32::from_rgb(219, 165, 52),
            seg_error: Color32::from_rgb(220, 76, 76),
        },
        ThemeMode::Light => Palette {
            accent: Color32::from_rgb(22, 115, 224),
            accent_soft: Color32::from_rgba_unmultiplied(22, 115, 224, 30),
            success: Color32::from_rgb(25, 148, 86),
            warning: Color32::from_rgb(198, 132, 10),
            danger: Color32::from_rgb(205, 52, 52),
            muted: Color32::from_rgb(102, 112, 128),
            panel_bg: Color32::from_rgb(242, 245, 250),
            row_alt: Color32::from_rgb(247, 249, 252),
            row_selected: Color32::from_rgb(214, 232, 255),
            seg_bg: Color32::from_rgb(222, 228, 238),
            seg_done: Color32::from_rgb(25, 158, 92),
            seg_active: Color32::from_rgb(22, 115, 224),
            seg_paused: Color32::from_rgb(214, 146, 20),
            seg_error: Color32::from_rgb(210, 60, 60),
        },
        ThemeMode::ClassicBlue => Palette {
            accent: Color32::from_rgb(0, 102, 204),
            accent_soft: Color32::from_rgba_unmultiplied(0, 102, 204, 35),
            success: Color32::from_rgb(0, 150, 70),
            warning: Color32::from_rgb(204, 132, 0),
            danger: Color32::from_rgb(196, 40, 40),
            muted: Color32::from_rgb(80, 96, 120),
            panel_bg: Color32::from_rgb(232, 240, 252),
            row_alt: Color32::from_rgb(244, 248, 255),
            row_selected: Color32::from_rgb(194, 220, 255),
            seg_bg: Color32::from_rgb(212, 224, 242),
            seg_done: Color32::from_rgb(0, 140, 210),
            seg_active: Color32::from_rgb(0, 88, 196),
            seg_paused: Color32::from_rgb(224, 158, 24),
            seg_error: Color32::from_rgb(200, 48, 48),
        },
    }
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let p = palette(mode);
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light | ThemeMode::ClassicBlue => Visuals::light(),
    };

    visuals.selection.bg_fill = p.accent;
    visuals.selection.stroke = Stroke::new(1.0, p.accent);
    visuals.hyperlink_color = p.accent;
    visuals.widgets.noninteractive.rounding = Rounding::same(4.0);
    visuals.widgets.inactive.rounding = Rounding::same(4.0);
    visuals.widgets.hovered.rounding = Rounding::same(4.0);
    visuals.widgets.active.rounding = Rounding::same(4.0);
    visuals.window_rounding = Rounding::same(6.0);
    visuals.panel_fill = match mode {
        ThemeMode::Dark => Color32::from_rgb(20, 23, 30),
        ThemeMode::Light => Color32::from_rgb(252, 253, 255),
        ThemeMode::ClassicBlue => Color32::from_rgb(240, 245, 253),
    };

    ctx.set_visuals(visuals);
}
