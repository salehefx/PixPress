use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, Rounding, Stroke};

pub const ACCENT: Color32 = Color32::from_rgb(255, 142, 84);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(255, 176, 132);
pub const OK: Color32 = Color32::from_rgb(88, 196, 140);
pub const DANGER: Color32 = Color32::from_rgb(240, 104, 104);

/// Use the system UI font on Windows when available, falling back to egui's bundled fonts.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_owned());
    if let Ok(bytes) = std::fs::read(format!("{windir}\\Fonts\\segoeui.ttf")) {
        fonts
            .font_data
            .insert("segoe-ui".to_owned(), FontData::from_owned(bytes));
        if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, "segoe-ui".to_owned());
        }
    }
    ctx.set_fonts(fonts);
}

pub fn apply(ctx: &egui::Context, dark: bool) {
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    if dark {
        visuals.panel_fill = Color32::from_rgb(20, 22, 27);
        visuals.window_fill = Color32::from_rgb(27, 30, 37);
        visuals.extreme_bg_color = Color32::from_rgb(15, 17, 21);
        visuals.faint_bg_color = Color32::from_rgb(31, 35, 42);
        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(27, 30, 37);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(38, 43, 52);
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(38, 43, 52);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(50, 56, 67);
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(50, 56, 67);
        visuals.widgets.active.bg_fill = Color32::from_rgb(60, 67, 80);
        visuals.widgets.active.weak_bg_fill = Color32::from_rgb(60, 67, 80);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(222, 226, 232));
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
        visuals.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(48, 54, 65));
        visuals.window_rounding = Rounding::same(12.0);
        visuals.menu_rounding = Rounding::same(10.0);
    } else {
        visuals.panel_fill = Color32::from_rgb(246, 244, 240);
        visuals.window_fill = Color32::WHITE;
        visuals.extreme_bg_color = Color32::from_rgb(236, 233, 227);
        visuals.faint_bg_color = Color32::from_rgb(238, 235, 229);
        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(250, 249, 246);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(232, 228, 221);
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(232, 228, 221);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(223, 218, 210);
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(223, 218, 210);
        visuals.widgets.active.bg_fill = Color32::from_rgb(213, 207, 198);
        visuals.widgets.active.weak_bg_fill = Color32::from_rgb(213, 207, 198);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(48, 46, 43));
        visuals.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(222, 217, 208));
        visuals.window_rounding = Rounding::same(12.0);
        visuals.menu_rounding = Rounding::same(10.0);
    }

    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.32);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.hyperlink_color = ACCENT;
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
        &mut visuals.widgets.noninteractive,
    ] {
        widget.rounding = Rounding::same(8.0);
    }

    let mut style = (*ctx.style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.slider_width = 150.0;
    style.spacing.interact_size.y = 30.0;
    // Solid, reserved scroll bars so they never float over controls or make the
    // panel content shift sideways when they appear.
    let mut scroll = egui::style::ScrollStyle::solid();
    scroll.bar_width = 8.0;
    scroll.bar_inner_margin = 2.0;
    scroll.bar_outer_margin = 2.0;
    scroll.handle_min_length = 24.0;
    style.spacing.scroll = scroll;
    style.text_styles.insert(
        egui::TextStyle::Heading,
        FontId::proportional(22.0),
    );
    style
        .text_styles
        .insert(egui::TextStyle::Body, FontId::proportional(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, FontId::proportional(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Small, FontId::proportional(11.5));
    ctx.set_style(style);
}

pub fn muted(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(150, 157, 170)
    } else {
        Color32::from_rgb(110, 106, 99)
    }
}

pub fn app_bg(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(15, 17, 21)
    } else {
        Color32::from_rgb(240, 237, 232)
    }
}

pub fn panel_bg(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(21, 24, 29)
    } else {
        Color32::from_rgb(250, 248, 244)
    }
}

pub fn card_bg(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(30, 34, 41)
    } else {
        Color32::WHITE
    }
}

pub fn card_hover(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(38, 43, 52)
    } else {
        Color32::from_rgb(255, 252, 247)
    }
}

pub fn border(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(45, 51, 62)
    } else {
        Color32::from_rgb(224, 219, 211)
    }
}

pub fn thumb_bg(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(12, 14, 18)
    } else {
        Color32::from_rgb(235, 232, 226)
    }
}

pub fn text(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(233, 235, 239)
    } else {
        Color32::from_rgb(34, 32, 30)
    }
}
