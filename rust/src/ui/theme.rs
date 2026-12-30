// Plain admin-console look: dark navigation, dense grid tables. Light and dark theme, with the
// colours of the Electron version's styles.css.

use egui::{Color32, CornerRadius, FontData, FontTweak, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Visuals};

use crate::types::Theme;

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub nav: Color32,
    pub nav_text: Color32,
    pub nav_muted: Color32,
    pub nav_hover: Color32,
    pub nav_active: Color32,
    pub nav_disabled: Color32,
    pub bg: Color32,
    pub panel: Color32,
    pub panel_head: Color32,
    pub border: Color32,
    pub grid: Color32,
    pub row: Color32,
    pub row_alt: Color32,
    pub row_hover: Color32,
    pub row_selected: Color32,
    pub th_hover: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_border: Color32,
    pub accent_hover: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub err: Color32,
    pub rx: Color32,
    pub tx: Color32,
    pub btn_bg: Color32,
    pub btn_border: Color32,
    pub btn_hover: Color32,
    pub btn_active: Color32,
    pub btn_disabled: Color32,
    pub btn_on_bg: Color32,
    pub btn_on_border: Color32,
    pub input_bg: Color32,
    pub input_border: Color32,
    pub placeholder: Color32,
    pub notice_bg: Color32,
    pub notice_border: Color32,
    pub notice_err_bg: Color32,
    pub notice_err_border: Color32,
    pub bar_bg: Color32,
    pub popup_bg: Color32,
    pub popup_border: Color32,
    pub backdrop: Color32,
    pub hover_line: Color32,
    pub code_bg: Color32,
}

pub const LIGHT: Palette = Palette {
    dark: false,
    nav: hex(0x26303d),
    nav_text: hex(0xc3ccd7),
    nav_muted: hex(0x8592a1),
    nav_hover: hex(0x303c4b),
    nav_active: hex(0x2f6db5),
    nav_disabled: hex(0x66727f),
    bg: hex(0xeceff2),
    panel: hex(0xffffff),
    panel_head: hex(0xf4f6f8),
    border: hex(0xd3d8de),
    grid: hex(0xe4e7eb),
    row: hex(0xffffff),
    row_alt: hex(0xf8f9fa),
    row_hover: hex(0xe8f1fb),
    row_selected: hex(0xcfe0f5),
    th_hover: hex(0xe9edf1),
    text: hex(0x1e2730),
    text2: hex(0x4b5864),
    muted: hex(0x7c8794),
    accent: hex(0x2f6db5),
    accent_border: hex(0x265c9b),
    accent_hover: hex(0x2862a6),
    ok: hex(0x2a9147),
    warn: hex(0xc7820a),
    err: hex(0xcc3434),
    rx: hex(0x2f6db5),
    tx: hex(0xe07a1f),
    btn_bg: hex(0xf8f9fa),
    btn_border: hex(0xb9c1ca),
    btn_hover: hex(0xe9edf1),
    btn_active: hex(0xdfe4e9),
    btn_disabled: hex(0x9aa3ad),
    btn_on_bg: hex(0xdce6f2),
    btn_on_border: hex(0x8fa9c8),
    input_bg: hex(0xffffff),
    input_border: hex(0xb9c1ca),
    placeholder: hex(0x9aa3ad),
    notice_bg: hex(0xfff8e1),
    notice_border: hex(0xe6cf8f),
    notice_err_bg: hex(0xfdeeee),
    notice_err_border: hex(0xeab3b3),
    bar_bg: hex(0xedf0f3),
    popup_bg: hex(0xffffff),
    popup_border: hex(0x9aa5b1),
    backdrop: Color32::from_rgba_premultiplied(7, 10, 13, 89),
    hover_line: hex(0x9aa3ad),
    code_bg: hex(0xf1f3f5),
};

pub const DARK: Palette = Palette {
    dark: true,
    nav: hex(0x151e29),
    nav_text: hex(0xbfc9d5),
    nav_muted: hex(0x75839a),
    nav_hover: hex(0x1e2a38),
    nav_active: hex(0x2f6db5),
    nav_disabled: hex(0x4f5c6c),
    bg: hex(0x131b25),
    panel: hex(0x19232f),
    panel_head: hex(0x1f2a38),
    border: hex(0x2b3747),
    grid: hex(0x233040),
    row: hex(0x19232f),
    row_alt: hex(0x1c2734),
    row_hover: hex(0x223249),
    row_selected: hex(0x24456f),
    th_hover: hex(0x263343),
    text: hex(0xd6dee8),
    text2: hex(0xa2aebd),
    muted: hex(0x74839a),
    accent: hex(0x3b82d6),
    accent_border: hex(0x2f6db5),
    accent_hover: hex(0x4a8fe0),
    ok: hex(0x45b866),
    warn: hex(0xe3a32b),
    err: hex(0xe65b52),
    rx: hex(0x4a90e2),
    tx: hex(0xf08a3c),
    btn_bg: hex(0x1f2a38),
    btn_border: hex(0x354357),
    btn_hover: hex(0x273548),
    btn_active: hex(0x2e3e54),
    btn_disabled: hex(0x5d6a7b),
    btn_on_bg: hex(0x1f4372),
    btn_on_border: hex(0x3c6aa3),
    input_bg: hex(0x111922),
    input_border: hex(0x354357),
    placeholder: hex(0x627084),
    notice_bg: hex(0x33290f),
    notice_border: hex(0x6a531c),
    notice_err_bg: hex(0x3a1c1f),
    notice_err_border: hex(0x7b3338),
    bar_bg: hex(0x111922),
    popup_bg: hex(0x1f2a38),
    popup_border: hex(0x3a4859),
    backdrop: Color32::from_rgba_premultiplied(0, 0, 0, 140),
    hover_line: hex(0x6d7a8a),
    code_bg: hex(0x111922),
};

pub fn palette(theme: Theme) -> &'static Palette {
    match theme {
        Theme::Light => &LIGHT,
        Theme::Dark => &DARK,
    }
}

/// Protocol tag colours (the same in both themes).
pub fn protocol_color(p: &str) -> Color32 {
    match p {
        "tcp" => hex(0x2f6db5),
        "udp" => hex(0x7a4fc4),
        "icmp" => hex(0xc27a0e),
        _ => hex(0x6b7785),
    }
}

pub const FONT_SIZE: f32 = 12.5;
pub const BOLD: &str = "bold";

/// Segoe UI from Windows (with its semibold for headings), Consolas for code; egui's own fonts as fallback.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into()).join("Fonts");
    let mut load = |name: &str, file: &str, down: f32| -> bool {
        match std::fs::read(dir.join(file)) {
            Ok(bytes) => {
                fonts.font_data.insert(name.to_string(), std::sync::Arc::new(FontData::from_owned(bytes).tweak(FontTweak { y_offset_factor: down, ..Default::default() })));
                true
            }
            Err(_) => false,
        }
    };
    let ui = load("segoe", "segoeui.ttf", 0.0);
    let semi = load("segoe-semibold", "seguisb.ttf", 0.0);
    // Consolas' letters sit above the middle of its line.
    let mono = load("consolas", "consola.ttf", 0.16);
    let symbols = load("segoe-symbol", "seguisym.ttf", 0.0);
    let fallback: Vec<String> = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut prop = Vec::new();
    if ui {
        prop.push("segoe".to_string());
    }
    if symbols {
        prop.push("segoe-symbol".to_string());
    }
    prop.extend(fallback.iter().cloned());
    fonts.families.insert(FontFamily::Proportional, prop.clone());
    let mut bold = Vec::new();
    if semi {
        bold.push("segoe-semibold".to_string());
    }
    bold.extend(prop);
    fonts.families.insert(FontFamily::Name(BOLD.into()), bold);
    if mono {
        let mut m = vec!["consolas".to_string()];
        m.extend(fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default());
        fonts.families.insert(FontFamily::Monospace, m);
    }
    ctx.set_fonts(fonts);
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn apply(ctx: &egui::Context, theme: Theme) {
    let p = palette(theme);
    let mut v = if p.dark { Visuals::dark() } else { Visuals::light() };
    v.override_text_color = Some(p.text);
    v.panel_fill = p.bg;
    v.window_fill = p.panel;
    v.window_stroke = Stroke::new(1.0, p.popup_border);
    v.window_corner_radius = CornerRadius::same(2);
    v.menu_corner_radius = CornerRadius::same(2);
    v.extreme_bg_color = p.input_bg;
    v.text_edit_bg_color = Some(p.input_bg);
    v.faint_bg_color = p.row_alt;
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = if p.dark { hex(0x2f5d94) } else { hex(0xb9d3f2) };
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.error_fg_color = p.err;
    v.warn_fg_color = p.warn;
    let radius = CornerRadius::same(1);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.panel;
    w.noninteractive.weak_bg_fill = p.panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = radius;
    for (state, fill, stroke) in [(&mut w.inactive, p.btn_bg, p.btn_border), (&mut w.hovered, p.btn_hover, p.btn_border), (&mut w.active, p.btn_active, p.accent)] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, stroke);
        state.fg_stroke = Stroke::new(1.0, p.text);
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
    w.open.bg_fill = p.btn_active;
    w.open.weak_bg_fill = p.btn_active;
    w.open.bg_stroke = Stroke::new(1.0, p.accent);
    w.open.fg_stroke = Stroke::new(1.0, p.text);
    w.open.corner_radius = radius;
    v.popup_shadow = egui::Shadow { offset: [0, 2], blur: 8, spread: 0, color: Color32::from_black_alpha(if p.dark { 110 } else { 45 }) };
    v.window_shadow = egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(if p.dark { 120 } else { 50 }) };
    ctx.set_visuals_of(if p.dark { egui::Theme::Dark } else { egui::Theme::Light }, v);
    ctx.set_theme(if p.dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Body, FontId::proportional(FONT_SIZE)),
            (TextStyle::Button, FontId::proportional(FONT_SIZE)),
            (TextStyle::Heading, bold(14.5)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(6.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        s.spacing.interact_size = egui::vec2(24.0, 26.0);
        s.spacing.combo_height = 300.0;
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        s.spacing.scroll.bar_width = 8.0;
        s.interaction.tooltip_delay = 0.4;
        s.url_in_tooltip = false;
    });
}
