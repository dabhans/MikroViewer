// Small building blocks in the app's style: buttons, button groups, search box, panels, notices.

use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, Response, RichText, Sense, Stroke, Ui, Vec2};

use super::theme::{bold, Palette};

pub const BTN_H: f32 = 26.0;

fn base_button(ui: &mut Ui, text: RichText, fill: Option<Color32>, stroke: Option<Color32>, height: f32, enabled: bool) -> Response {
    let mut b = egui::Button::new(text).min_size(Vec2::new(0.0, height)).corner_radius(CornerRadius::same(1));
    if let Some(f) = fill {
        b = b.fill(f);
    }
    if let Some(s) = stroke {
        b = b.stroke(Stroke::new(1.0, s));
    }
    ui.add_enabled(enabled, b)
}

pub fn button(ui: &mut Ui, text: &str) -> Response {
    base_button(ui, RichText::new(text), None, None, BTN_H, true)
}

pub fn button_enabled(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    base_button(ui, RichText::new(text), None, None, BTN_H, enabled)
}

pub fn small_button(ui: &mut Ui, text: &str) -> Response {
    let r = ui.scope(|ui| {
        ui.spacing_mut().button_padding = egui::vec2(8.0, 2.0);
        base_button(ui, RichText::new(text), None, None, 22.0, true)
    });
    r.inner
}

pub fn primary(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> Response {
    let fill = if ui.rect_contains_pointer(ui.available_rect_before_wrap()) { p.accent } else { p.accent };
    base_button(ui, RichText::new(text).color(Color32::WHITE), Some(fill), Some(p.accent_border), BTN_H, enabled)
}

pub fn danger(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> Response {
    base_button(ui, RichText::new(text).color(if enabled { p.err } else { p.btn_disabled }), None, None, BTN_H, enabled)
}

/// A button that stays pressed (Live, Pause, the query help).
pub fn toggle(ui: &mut Ui, p: &Palette, text: &str, on: bool, enabled: bool) -> Response {
    if on {
        base_button(ui, RichText::new(text), Some(p.btn_on_bg), Some(p.btn_on_border), BTN_H, enabled)
    } else {
        base_button(ui, RichText::new(text), None, None, BTN_H, enabled)
    }
}

/// "● Live" with a dot that is green while live.
pub fn live_button(ui: &mut Ui, p: &Palette, on: bool, enabled: bool) -> Response {
    let r = toggle(ui, p, "     Live", on, enabled);
    let c = egui::pos2(r.rect.left() + 14.0, r.rect.center().y);
    ui.painter().circle_filled(c, 3.5, if on { p.ok } else { p.muted });
    r
}

/// Joined buttons where one is chosen (All / TCP / UDP …). Returns true when the choice changed.
pub fn button_group<T: PartialEq + Copy>(ui: &mut Ui, p: &Palette, value: &mut T, options: &[(T, &str)]) -> bool {
    let mut changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (v, label) in options {
            let on = *value == *v;
            if toggle(ui, p, label, on, true).clicked() && !on {
                *value = *v;
                changed = true;
            }
        }
    });
    changed
}

pub fn search_box(ui: &mut Ui, p: &Palette, text: &mut String, width: f32) -> Response {
    input(ui, p, text, "Search", width, false)
}

fn input_frame(ui: &Ui, p: &Palette, invalid: bool) -> Frame {
    // A line lower than the field needs a larger margin: egui puts spare height below the text.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let font = ui.style().override_font_id.clone().unwrap_or(font);
    let line = ui.ctx().fonts_mut(|f| f.row_height(&font));
    let margin = ((ui.spacing().interact_size.y - line) / 2.0 - 1.0).round().max(4.0);
    Frame::new()
        .fill(p.input_bg)
        .stroke(Stroke::new(1.0, if invalid { p.err } else { p.input_border }))
        .inner_margin(Margin::symmetric(6, margin as i8))
        .corner_radius(CornerRadius::same(1))
}

pub fn input(ui: &mut Ui, p: &Palette, text: &mut String, hint: &str, width: f32, invalid: bool) -> Response {
    let frame = input_frame(ui, p, invalid);
    ui.add(egui::TextEdit::singleline(text).hint_text(RichText::new(hint).color(p.placeholder)).desired_width(width).frame(frame))
}

pub fn password_input(ui: &mut Ui, p: &Palette, text: &mut String, hint: &str, width: f32) -> Response {
    let frame = input_frame(ui, p, false);
    ui.add(egui::TextEdit::singleline(text).password(true).hint_text(RichText::new(hint).color(p.placeholder)).desired_width(width).frame(frame))
}

/// A drop-down list. Returns the chosen value when it changed.
pub fn select<T: PartialEq + Clone>(ui: &mut Ui, id: &str, current: &T, options: &[(T, String)], width: f32) -> Option<T> {
    let label = options.iter().find(|o| o.0 == *current).map(|o| o.1.clone()).unwrap_or_default();
    select_labeled(ui, id, &label, current, options, width)
}

pub fn select_labeled<T: PartialEq + Clone>(ui: &mut Ui, id: &str, label: &str, current: &T, options: &[(T, String)], width: f32) -> Option<T> {
    let mut chosen = None;
    egui::ComboBox::from_id_salt(id).selected_text(label).width(width).show_ui(ui, |ui| {
        for (v, l) in options {
            if ui.selectable_label(*v == *current, l).clicked() {
                chosen = Some(v.clone());
            }
        }
    });
    chosen.filter(|c| c != current)
}

pub fn page_title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(bold(14.5)));
    ui.add_space(4.0);
}

/// The muted count at the right end of a toolbar.
pub fn right_aligned(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.with_layout(Layout::right_to_left(Align::Center), add);
}

pub fn muted(p: &Palette, text: impl Into<String>) -> RichText {
    RichText::new(text.into()).color(p.muted)
}

#[derive(Clone, Copy, PartialEq)]
pub enum NoticeKind {
    Info,
    Error,
}

pub fn notice<R>(ui: &mut Ui, p: &Palette, kind: NoticeKind, add: impl FnOnce(&mut Ui) -> R) -> R {
    let (bg, border) = match kind {
        NoticeKind::Info => (p.notice_bg, p.notice_border),
        NoticeKind::Error => (p.notice_err_bg, p.notice_err_border),
    };
    Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(add).inner
        })
        .inner
}

pub fn notice_text(ui: &mut Ui, p: &Palette, kind: NoticeKind, text: &str) {
    notice(ui, p, kind, |ui| {
        ui.label(text);
    });
}

/// A bordered panel with a title bar (System Information, Resources …).
pub fn panel<R>(ui: &mut Ui, p: &Palette, title: &str, aside: impl FnOnce(&mut Ui), body: impl FnOnce(&mut Ui) -> R) -> R {
    panel_sized(ui, p, title, 0.0, aside, body).0
}

/// A panel at least `min_h` high; also returns the height it took (to line up panels in a row).
pub fn panel_sized<R>(ui: &mut Ui, p: &Palette, title: &str, min_h: f32, aside: impl FnOnce(&mut Ui), body: impl FnOnce(&mut Ui) -> R) -> (R, f32) {
    let r = Frame::new().fill(p.panel).stroke(Stroke::new(1.0, p.border)).show(ui, |ui| {
        ui.set_min_height((min_h - 2.0).max(0.0));
        ui.spacing_mut().item_spacing.y = 0.0;
        let w = ui.available_width();
        let (head, _) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::hover());
        ui.painter().rect_filled(head, 0.0, p.panel_head);
        ui.painter().hline(head.x_range(), head.bottom() - 0.5, Stroke::new(1.0, p.grid));
        ui.painter().text(egui::pos2(head.left() + 10.0, head.center().y), egui::Align2::LEFT_CENTER, title, bold(12.5), p.text);
        let mut aside_ui = ui.new_child(egui::UiBuilder::new().max_rect(head.shrink2(egui::vec2(8.0, 2.0))).layout(Layout::right_to_left(Align::Center)));
        aside(&mut aside_ui);
        Frame::new()
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.set_width(ui.available_width());
                body(ui)
            })
            .inner
    });
    let h = r.response.rect.height();
    (r.inner, h)
}

/// Label/value rows (System Information, Status).
pub fn props(ui: &mut Ui, p: &Palette, id: &str, rows: impl FnOnce(&mut PropRows)) {
    egui::Grid::new(id).num_columns(2).spacing([16.0, 5.0]).min_col_width(110.0).show(ui, |ui| {
        let mut pr = PropRows { ui, p };
        rows(&mut pr);
    });
}

pub struct PropRows<'a, 'b> {
    pub ui: &'a mut Ui,
    pub p: &'b Palette,
}

impl PropRows<'_, '_> {
    pub fn row(&mut self, label: &str, value: impl Into<RichText>) {
        self.ui.label(RichText::new(label).color(self.p.text2));
        self.ui.add(egui::Label::new(value.into()).truncate());
        self.ui.end_row();
    }
    pub fn row_with(&mut self, label: &str, add: impl FnOnce(&mut Ui)) {
        self.ui.label(RichText::new(label).color(self.p.text2));
        add(self.ui);
        self.ui.end_row();
    }
}

/// A text link (the counts on Overview, the connections column in DHCP Leases).
pub fn link(ui: &mut Ui, p: &Palette, text: &str) -> Response {
    let r = ui.add(egui::Label::new(RichText::new(text).color(p.accent)).sense(Sense::click()));
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    r
}

/// Search like the toolbar search boxes: every word must appear; an IPv4 address must match a field exactly.
pub fn matches_search(query: &str, fields: &[Option<&str>]) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    let values: Vec<String> = fields.iter().flatten().filter(|f| !f.is_empty()).map(|f| f.to_lowercase()).collect();
    let hay = values.join(" ");
    query.to_lowercase().split_whitespace().all(|t| {
        let is_ip = t.split('.').count() == 4 && t.split('.').all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()));
        if is_ip { values.iter().any(|v| v == t) } else { hay.contains(t) }
    })
}

/// The close button (×) of dialogs and the Logs details.
pub fn close_button(ui: &mut Ui, p: &Palette) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    if r.hovered() {
        ui.painter().rect_filled(rect, 1.0, p.btn_hover);
    }
    let c = rect.center();
    let s = Stroke::new(1.5, p.text2);
    ui.painter().line_segment([c + egui::vec2(-4.5, -4.5), c + egui::vec2(4.5, 4.5)], s);
    ui.painter().line_segment([c + egui::vec2(4.5, -4.5), c + egui::vec2(-4.5, 4.5)], s);
    r.on_hover_text("Close")
}

/// Copies text to the clipboard.
pub fn copy(ui: &Ui, text: impl Into<String>) {
    ui.ctx().copy_text(text.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How far the middle of the capitals is above (-) or below (+) the middle of the field.
    fn offset(mono: bool, value: &str, hint: &str) -> f32 {
        let ctx = egui::Context::default();
        super::super::theme::install_fonts(&ctx);
        super::super::theme::apply(&ctx, crate::types::Theme::Light);
        let mut field = egui::Rect::NOTHING;
        let mut text = value.to_string();
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                if mono {
                    ui.style_mut().override_font_id = Some(egui::FontId::monospace(12.0));
                }
                let p = super::super::theme::palette(crate::types::Theme::Light);
                field = input(ui, p, &mut text, hint, 300.0, false).rect;
            });
            shapes = out.shapes;
        }
        fn find(s: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match s {
                egui::Shape::Text(t) if !t.galley.text().is_empty() => out.push(t.galley.mesh_bounds.translate(t.pos.to_vec2())),
                egui::Shape::Vec(v) => v.iter().for_each(|s| find(s, out)),
                _ => {}
            }
        }
        let mut ink = Vec::new();
        shapes.iter().for_each(|s| find(&s.shape, &mut ink));
        ink[0].center().y - field.center().y
    }

    #[test]
    fn text_is_centered() {
        for mono in [false, true] {
            for (v, h) in [("HHH", ""), ("", "HHH")] {
                let off = offset(mono, v, h);
                println!("mono {mono}, value {v:?}, hint {h:?}: {off}");
                assert!(off.abs() <= 1.0, "text is {off} from the middle (monospace {mono}, value {v:?}, hint {h:?})");
            }
        }
    }
}
