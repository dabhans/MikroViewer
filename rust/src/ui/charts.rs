// Line chart with grid, y-axis labels and a hover readout; the Logs timeline (histogram with
// drag-to-zoom).

use egui::{pos2, vec2, Align2, Color32, Rect, Sense, Shape, Stroke, Ui};

use super::theme::{bold, regular, Palette};
use crate::format::{format_number, format_time};
use crate::types::{LogHistogram, Millis};

pub struct Series<'a> {
    pub label: &'a str,
    pub color: Color32,
    pub values: Vec<f64>,
}

/// Rounds the chart ceiling up to a nice number (1, 2, 2.5, 5 × 10^n).
fn nice_ceil(v: f64) -> f64 {
    if v <= 0.0 {
        return 1000.0;
    }
    let exp = 10f64.powf(v.log10().floor());
    for m in [1.0, 2.0, 2.5, 5.0, 10.0] {
        if m * exp >= v {
            return m * exp;
        }
    }
    10.0 * exp
}

const AXIS_W: f32 = 58.0;
const X_LABEL_H: f32 = 18.0;

fn tooltip_box(ui: &Ui, p: &Palette, anchor: egui::Pos2, right_side: bool, lines: &[(Option<Color32>, String, String)], title: &str) {
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("chart-tip")));
    let font = regular(12.0);
    let mut galleys = Vec::new();
    let title_g = painter.layout_no_wrap(title.to_string(), font.clone(), p.muted);
    let mut w = title_g.size().x;
    let mut h = title_g.size().y;
    for (_, label, value) in lines {
        let a = painter.layout_no_wrap(format!("{label}: "), font.clone(), p.text);
        let b = painter.layout_no_wrap(value.clone(), bold(12.0), p.text);
        w = w.max(14.0 + a.size().x + b.size().x);
        h += a.size().y + 2.0;
        galleys.push((a, b));
    }
    let size = vec2(w + 16.0, h + 12.0);
    let min = if right_side { pos2(anchor.x - size.x - 10.0, anchor.y) } else { pos2(anchor.x + 10.0, anchor.y) };
    let r = Rect::from_min_size(min, size);
    painter.rect_filled(r.translate(vec2(0.0, 2.0)), 2.0, Color32::from_black_alpha(30));
    painter.rect_filled(r, 2.0, p.popup_bg);
    painter.rect_stroke(r, 2.0, Stroke::new(1.0, p.popup_border), egui::StrokeKind::Inside);
    let mut y = r.top() + 6.0;
    painter.galley(pos2(r.left() + 8.0, y), title_g.clone(), p.muted);
    y += title_g.size().y + 2.0;
    for ((color, _, _), (a, b)) in lines.iter().zip(galleys) {
        let mut x = r.left() + 8.0;
        if let Some(c) = color {
            painter.rect_filled(Rect::from_min_size(pos2(x, y + a.size().y / 2.0 - 4.0), vec2(8.0, 8.0)), 0.0, *c);
            x += 14.0;
        }
        let ah = a.size().y;
        painter.galley(pos2(x, y), a.clone(), p.text);
        painter.galley(pos2(x + a.size().x, y), b, p.text);
        y += ah + 2.0;
    }
}

/// Line chart; the first series is filled. `y_max`: fixed ceiling (100 for %), else scaled to the data.
pub fn line_chart(ui: &mut Ui, p: &Palette, id: &str, times: &[Millis], series: &[Series<'_>], format: &dyn Fn(f64) -> String, y_max: Option<f64>, height: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let _ = id;
    let painter = ui.painter_at(rect);
    let plot_h = height - X_LABEL_H;
    let max = y_max.unwrap_or_else(|| nice_ceil(series.iter().flat_map(|s| s.values.iter().copied()).fold(0.0, f64::max) * 1.1));
    let plot = Rect::from_min_size(pos2(rect.left() + AXIS_W, rect.top()), vec2(rect.width() - AXIS_W, plot_h));
    for f in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
        let y = rect.top() + (1.0 - f) * plot_h;
        let y = y.clamp(rect.top() + 0.5, rect.top() + plot_h - 0.5);
        painter.hline(plot.x_range(), y, Stroke::new(1.0, p.grid));
        let ly = (y).clamp(rect.top() + 6.0, rect.top() + plot_h - 6.0);
        painter.text(pos2(rect.left() + AXIS_W - 8.0, ly), Align2::RIGHT_CENTER, format(max * f as f64), regular(11.0), p.muted);
    }
    let n = times.len();
    if n < 2 {
        painter.text(plot.center(), Align2::CENTER_CENTER, "Collecting data…", regular(12.0), p.muted);
    } else {
        let step = plot.width() / (n - 1) as f32;
        let to_y = |v: f64| plot.bottom() - (v.min(max) / max) as f32 * plot.height();
        for (i, s) in series.iter().enumerate() {
            let pts: Vec<egui::Pos2> = s.values.iter().enumerate().map(|(k, v)| pos2(plot.left() + k as f32 * step, to_y(*v))).collect();
            if i == 0 {
                // Area under the first line, as vertical strips (the shape isn't convex).
                let fill = s.color.gamma_multiply(0.12);
                let mut mesh = egui::Mesh::default();
                for (k, pt) in pts.iter().enumerate() {
                    mesh.colored_vertex(*pt, fill);
                    mesh.colored_vertex(pos2(pt.x, plot.bottom()), fill);
                    if k > 0 {
                        let b = (k as u32) * 2;
                        mesh.add_triangle(b - 2, b - 1, b);
                        mesh.add_triangle(b - 1, b + 1, b);
                    }
                }
                painter.add(Shape::mesh(mesh));
            }
            painter.add(Shape::line(pts, Stroke::new(1.5, s.color)));
        }
    }
    let span_sec = if n > 1 { ((times[n - 1] - times[0]) as f64 / 1000.0).round() } else { 0.0 };
    let ly = rect.top() + plot_h + X_LABEL_H / 2.0;
    if span_sec > 0.0 {
        painter.text(pos2(plot.left(), ly), Align2::LEFT_CENTER, format!("-{} min", (span_sec / 60.0).round().max(1.0)), regular(11.0), p.muted);
    }
    painter.text(pos2(plot.right(), ly), Align2::RIGHT_CENTER, "now", regular(11.0), p.muted);

    if let Some(pos) = resp.hover_pos() {
        if n > 1 && pos.x >= plot.left() {
            let i = (((pos.x - plot.left()) / plot.width()) * (n - 1) as f32).round().clamp(0.0, (n - 1) as f32) as usize;
            let pct = i as f32 / (n - 1) as f32;
            let x = plot.left() + pct * plot.width();
            painter.vline(x, plot.y_range(), Stroke::new(1.0, p.hover_line));
            let lines: Vec<(Option<Color32>, String, String)> = series.iter().map(|s| (Some(s.color), s.label.to_string(), format(s.values.get(i).copied().unwrap_or(0.0)))).collect();
            tooltip_box(ui, p, pos2(x, rect.top() + 8.0), pct > 0.6, &lines, &format_time(times[i]));
        }
    }
}

fn pad2(n: u32) -> String {
    format!("{n:02}")
}

fn tl_label(t: Millis, span_ms: i64) -> String {
    use chrono::{Datelike, Timelike};
    let d = crate::format::local(t);
    let time = format!("{}:{}", pad2(d.hour()), pad2(d.minute()));
    if span_ms <= 24 * 3_600_000 { time } else { format!("{}/{} {time}", pad2(d.day()), pad2(d.month())) }
}

#[derive(Default)]
pub struct TimelineState {
    drag: Option<(usize, usize)>,
}

/// The histogram above the Logs table. Returns a time span when the user dragged across bars.
pub fn timeline(ui: &mut Ui, p: &Palette, state: &mut TimelineState, h: &LogHistogram) -> Option<(Millis, Millis)> {
    let height = 74.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, p.panel);
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, p.border), egui::StrokeKind::Inside);
    let n = h.counts.len();
    let max = h.counts.iter().copied().max().unwrap_or(0).max(1);
    let span = n as i64 * h.bucket_ms;
    let bars = Rect::from_min_max(pos2(rect.left() + 46.0, rect.top() + 6.0), pos2(rect.right() - 8.0, rect.bottom() - 20.0));
    painter.text(pos2(bars.left() - 6.0, bars.top() + 4.0), Align2::RIGHT_CENTER, format_number(max as f64), regular(10.5), p.muted);
    painter.text(pos2(bars.left() - 6.0, bars.bottom() - 4.0), Align2::RIGHT_CENTER, "0", regular(10.5), p.muted);
    painter.hline(bars.x_range(), bars.bottom() + 0.5, Stroke::new(1.0, p.grid));
    let bucket_at = |x: f32| -> usize {
        if n == 0 {
            return 0;
        }
        (((x - bars.left()) / bars.width()) * n as f32).floor().clamp(0.0, (n - 1) as f32) as usize
    };
    if n > 0 {
        let bw = bars.width() / n as f32;
        let gap = if bw > 3.0 { 1.0 } else { 0.0 };
        for i in 0..n {
            let c = h.counts[i];
            if c == 0 {
                continue;
            }
            let b = h.blocked.get(i).copied().unwrap_or(0);
            let x0 = bars.left() + i as f32 * bw;
            let total_h = c as f32 / max as f32 * bars.height();
            let blocked_h = b as f32 / max as f32 * bars.height();
            let r_block = Rect::from_min_max(pos2(x0 + gap / 2.0, bars.bottom() - blocked_h), pos2(x0 + bw - gap / 2.0, bars.bottom()));
            let r_allow = Rect::from_min_max(pos2(x0 + gap / 2.0, bars.bottom() - total_h), pos2(x0 + bw - gap / 2.0, bars.bottom() - blocked_h));
            painter.rect_filled(r_allow, 0.0, p.accent.gamma_multiply(0.75));
            if b > 0 {
                painter.rect_filled(r_block, 0.0, p.err.gamma_multiply(0.85));
            }
        }
        for (k, f) in [0.0f32, 0.25, 0.5, 0.75, 1.0].iter().enumerate() {
            let x = bars.left() + f * bars.width();
            let align = if k == 0 { Align2::LEFT_CENTER } else if k == 4 { Align2::RIGHT_CENTER } else { Align2::CENTER_CENTER };
            painter.text(pos2(x, rect.bottom() - 10.0), align, tl_label(h.from + (*f as f64 * span as f64) as i64, span), regular(10.5), p.muted);
        }
    }
    let mut out = None;
    if n > 0 {
        if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(pos) = resp.interact_pointer_pos() {
                let i = bucket_at(pos.x);
                state.drag = Some((i, i));
            }
        }
        if let (Some((a, _)), Some(pos)) = (state.drag, ui.ctx().pointer_latest_pos()) {
            state.drag = Some((a, bucket_at(pos.x)));
        }
        let finish = |a: usize, b: usize| {
            let (lo, hi) = (a.min(b), a.max(b));
            (h.from + lo as i64 * h.bucket_ms, h.from + (hi as i64 + 1) * h.bucket_ms)
        };
        if resp.drag_stopped() {
            if let Some((a, b)) = state.drag.take() {
                out = Some(finish(a, b));
            }
        } else if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let i = bucket_at(pos.x);
                out = Some(finish(i, i));
            }
        }
        if let Some((a, b)) = state.drag {
            let bw = bars.width() / n as f32;
            let sel = Rect::from_min_max(pos2(bars.left() + a.min(b) as f32 * bw, bars.top()), pos2(bars.left() + (a.max(b) + 1) as f32 * bw, bars.bottom()));
            painter.rect_filled(sel, 0.0, p.accent.gamma_multiply(0.18));
            painter.rect_stroke(sel, 0.0, Stroke::new(1.0, p.accent), egui::StrokeKind::Inside);
        } else if let Some(pos) = resp.hover_pos() {
            if bars.x_range().contains(pos.x) {
                let i = bucket_at(pos.x);
                let blocked = h.blocked.get(i).copied().unwrap_or(0);
                let mut value = format!("{} records", format_number(h.counts[i] as f64));
                if blocked > 0 {
                    value.push_str(&format!(" · {} blocked", format_number(blocked as f64)));
                }
                let title = format!("{} – {}", tl_label(h.from + i as i64 * h.bucket_ms, span), tl_label(h.from + (i as i64 + 1) * h.bucket_ms, span));
                let painter_tip = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("tl-tip")));
                let g1 = painter_tip.layout_no_wrap(title, regular(12.0), p.muted);
                let g2 = painter_tip.layout_no_wrap(value, bold(12.0), if blocked > 0 { p.err } else { p.text });
                let size = vec2(g1.size().x.max(g2.size().x) + 16.0, g1.size().y + g2.size().y + 14.0);
                let left = i as f32 / n as f32 <= 0.6;
                let x = bars.left() + (i as f32 + 0.5) * bars.width() / n as f32;
                let r = Rect::from_min_size(pos2(if left { x + 10.0 } else { x - 10.0 - size.x }, rect.top() + 6.0), size);
                painter_tip.rect_filled(r, 2.0, p.popup_bg);
                painter_tip.rect_stroke(r, 2.0, Stroke::new(1.0, p.popup_border), egui::StrokeKind::Inside);
                let y2 = r.top() + 6.0 + g1.size().y + 2.0;
                painter_tip.galley(pos2(r.left() + 8.0, r.top() + 6.0), g1, p.muted);
                painter_tip.galley(pos2(r.left() + 8.0, y2), g2, p.text);
            }
        }
        resp.on_hover_text_at_pointer("Drag to zoom in");
    }
    out
}

/// A usage bar (Resources panel).
pub fn usage_bar(ui: &mut Ui, p: &Palette, fraction: f64, warn_at: f64) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().min(260.0), 10.0), Sense::hover());
    ui.painter().rect_filled(rect, 1.0, p.bar_bg);
    ui.painter().rect_stroke(rect, 1.0, Stroke::new(1.0, p.border), egui::StrokeKind::Inside);
    let f = fraction.clamp(0.0, 1.0) as f32;
    let color = if fraction >= 0.9 { p.err } else if fraction >= warn_at { p.warn } else { p.accent };
    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rect.width() * f, rect.height())), 1.0, color);
}
