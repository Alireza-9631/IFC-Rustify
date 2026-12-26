//! How the window looks: colours for the dark and the light window, letters and distances.

use super::*;
use egui::{Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Theme};

const LIGHT_WINDOW: &str = "light window";
const DARK_WINDOW: &str = "dark window";

/// The colour of what is switched on, and of the second lines of icons.
pub fn accent(dark: bool) -> Color32 {
    match dark {
        true => Color32::from_rgb(92, 168, 255),
        false => Color32::from_rgb(0, 98, 190),
    }
}

/// For what takes something away.
pub fn red(ui: &egui::Ui) -> Color32 {
    ui.visuals().error_fg_color
}

/// Behind the row of buttons at the top.
pub fn raised(ui: &egui::Ui) -> Color32 {
    match ui.visuals().dark_mode {
        true => Color32::from_rgb(43, 47, 54),
        false => Color32::WHITE,
    }
}

/// Letters that stand out.
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

fn colours(v: &mut egui::Visuals, dark: bool) {
    let rgb = Color32::from_rgb;
    let accent = accent(dark);
    let (panel, window, field, line, text, strong) = match dark {
        true => (
            rgb(32, 35, 40),
            rgb(38, 42, 48),
            rgb(22, 24, 28),
            rgb(60, 65, 74),
            rgb(208, 212, 218),
            rgb(245, 247, 250),
        ),
        false => (
            rgb(243, 245, 248),
            rgb(252, 252, 253),
            rgb(255, 255, 255),
            rgb(208, 213, 221),
            rgb(48, 54, 64),
            rgb(16, 20, 28),
        ),
    };
    v.panel_fill = panel;
    v.window_fill = window;
    v.extreme_bg_color = field;
    v.window_stroke = Stroke::new(1.0, line);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.hyperlink_color = accent;
    v.slider_trailing_fill = true;
    v.weak_text_alpha = 0.72;
    (v.warn_fg_color, v.error_fg_color) = match dark {
        true => (rgb(255, 176, 66), rgb(255, 122, 112)),
        false => (rgb(168, 88, 0), rgb(196, 32, 28)),
    };
    v.selection.bg_fill = match dark {
        true => rgb(28, 84, 146),
        false => rgb(200, 224, 252),
    };
    v.selection.stroke = Stroke::new(
        1.0,
        match dark {
            true => Color32::WHITE,
            false => rgb(0, 62, 124),
        },
    );
    let w = &mut v.widgets;
    let (rest, over, press) = match dark {
        true => (rgb(54, 59, 68), rgb(68, 75, 87), rgb(80, 89, 104)),
        false => (rgb(226, 230, 236), rgb(212, 220, 231), rgb(196, 208, 224)),
    };
    for (s, fill, letters) in [
        (&mut w.noninteractive, panel, text),
        (&mut w.inactive, rest, text),
        (&mut w.hovered, over, strong),
        (&mut w.active, press, strong),
        (&mut w.open, over, strong),
    ] {
        s.corner_radius = CornerRadius::same(5);
        s.weak_bg_fill = fill;
        s.bg_fill = fill;
        s.fg_stroke = Stroke::new(1.0, letters);
        s.bg_stroke = Stroke::NONE;
        s.expansion = 0.0;
    }
    // Boxes to tick, and the lines of sliders.
    w.inactive.bg_fill = match dark {
        true => rgb(82, 90, 104),
        false => rgb(192, 200, 212),
    };
    w.noninteractive.bg_stroke = Stroke::new(1.0, line);
    w.hovered.bg_stroke = Stroke::new(1.0, accent.gamma_multiply(0.6));
    w.active.fg_stroke.width = 1.5;
}

/// The letters of Windows if they are there, else those that come with the app.
pub fn letters() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let mut usual = fonts.families[&FontFamily::Proportional].clone();
    let mut heavy = usual.clone();
    #[cfg(windows)]
    {
        let dir = std::env::var_os("WINDIR").map_or(PathBuf::from("C:\\Windows"), PathBuf::from);
        for (name, list) in [("segoeui.ttf", &mut usual), ("seguisb.ttf", &mut heavy)] {
            if let Ok(data) = std::fs::read(dir.join("Fonts").join(name)) {
                let data = egui::FontData::from_owned(data);
                fonts.font_data.insert(name.into(), Arc::new(data));
                list.insert(0, name.into());
            }
        }
    }
    fonts.families.insert(FontFamily::Proportional, usual);
    let bold = FontFamily::Name("bold".into());
    fonts.families.insert(bold, std::mem::take(&mut heavy));
    fonts
}

pub fn set_up(ctx: &egui::Context) {
    ctx.set_fonts(letters());
    for theme in [Theme::Dark, Theme::Light] {
        ctx.style_mut_of(theme, |s| {
            colours(&mut s.visuals, theme == Theme::Dark);
            for (style, size) in [
                (TextStyle::Body, 14.0),
                (TextStyle::Button, 14.0),
                (TextStyle::Small, 11.5),
            ] {
                s.text_styles.insert(style, FontId::proportional(size));
            }
            s.text_styles.insert(TextStyle::Heading, bold(18.0));
            s.spacing.item_spacing = egui::vec2(8.0, 5.0);
            s.spacing.button_padding = egui::vec2(8.0, 3.0);
            s.spacing.interact_size.y = 22.0;
        });
    }
    if setting(LIGHT_WINDOW) {
        ctx.set_theme(Theme::Light);
    } else if setting(DARK_WINDOW) {
        ctx.set_theme(Theme::Dark);
    }
}

/// Windows only takes the colour of its title bar over once the window can be seen.
pub fn settle(ctx: &egui::Context) {
    let n = ctx.cumulative_frame_nr();
    if n < 4 {
        ctx.request_repaint();
    }
    let bar = match ctx.options(|o| o.theme_preference) {
        egui::ThemePreference::Light => egui::SystemTheme::Light,
        egui::ThemePreference::Dark => egui::SystemTheme::Dark,
        egui::ThemePreference::System => return,
    };
    if n == 3 {
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(bar));
    }
}

/// Else the window follows the setting of the computer.
pub fn set_light(ctx: &egui::Context, light: bool) {
    ctx.set_theme(if light { Theme::Light } else { Theme::Dark });
    save_setting(LIGHT_WINDOW, light);
    save_setting(DARK_WINDOW, !light);
}
