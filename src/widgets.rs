//! Controls of the library window. egui pins one color per widget, so states are painted here.
use crate::theme::{CONTROL_H, CONTROL_W, WHITE, bold_font, display_font, pal, text_font};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Frame, Galley, Layout, Margin, Painter, Pos2, Rect,
    RichText, Sense, Stroke, Vec2, pos2,
};
use std::sync::Arc;

const SCRIM: Color32 = Color32::from_rgba_unmultiplied_const(30, 8, 14, 205);

pub fn field(text: &mut String, width: f32) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .background_color(pal().field)
        .margin(Margin::symmetric(14, 9))
        .desired_width(width)
        .min_size(Vec2::new(width, CONTROL_H))
        .align(Align2::LEFT_CENTER)
}

/// Heading in the display face.
pub fn title(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text)
        .font(display_font(size))
        .color(pal().text)
}

pub fn note(text: impl Into<String>) -> RichText {
    RichText::new(text).size(13.0).color(pal().dim)
}

/// Animates 0 to 1. Instant when Windows animations are off.
pub fn ease(ui: &egui::Ui, id: egui::Id, on: bool) -> f32 {
    let t = ui.ctx().animate_bool(id, on);
    1.0 - (1.0 - t) * (1.0 - t)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Primary,
    Quiet,
    Danger,
    /// Soft blush, for use on the red picture.
    OnRed,
}

pub fn button(
    ui: &mut egui::Ui,
    label: &str,
    kind: Kind,
    width: Option<f32>,
    enabled: bool,
) -> egui::Response {
    button_sized(ui, label, kind, width, CONTROL_H, enabled)
}

/// Rounded button with hover, pressed, focus and disabled states.
pub fn button_sized(
    ui: &mut egui::Ui,
    label: &str,
    kind: Kind,
    width: Option<f32>,
    height: f32,
    enabled: bool,
) -> egui::Response {
    let big = height > CONTROL_H;
    let font = match kind {
        _ if big => bold_font(16.0),
        Kind::Primary => bold_font(14.0),
        _ => text_font(14.0),
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
    let pad = if big { 60.0 } else { 36.0 };
    let size = Vec2::new(width.unwrap_or(galley.size().x + pad), height);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let down = enabled && resp.is_pointer_button_down_on();
    let hot = ease(ui, resp.id.with("hot"), enabled && resp.hovered());
    let p = pal();
    let (rest, hover, press, text) = match kind {
        Kind::Primary => (p.red, p.red_hot, p.red_down, WHITE),
        Kind::Quiet => (p.control, p.control_hot, p.control_down, p.text),
        Kind::Danger => (Color32::TRANSPARENT, p.danger_hot, p.danger_hot, p.danger),
        Kind::OnRed => (
            Color32::from_rgb(236, 220, 216),
            Color32::from_rgb(222, 200, 195),
            Color32::from_rgb(206, 180, 175),
            Color32::from_rgb(84, 30, 38),
        ),
    };
    let (fill, text) = match (enabled, kind) {
        (false, Kind::OnRed) => (rest.gamma_multiply(0.75), text),
        (false, _) => (p.control.gamma_multiply(0.6), p.off),
        _ if down => (press, text),
        _ => (rest.lerp_to_gamma(hover, hot), text),
    };
    // Pressing gives way a little.
    let shape = if down { rect.shrink(1.0) } else { rect };
    let radius = CornerRadius::same((height / 2.0) as u8);
    ui.painter().rect_filled(shape, radius, fill);
    focus_ring(ui, &resp, rect, radius);
    let pos = rect.center() - galley.size() / 2.0;
    ui.painter().galley(pos, galley, text);
    resp
}

/// Round button with a painted symbol.
pub fn icon_button(
    ui: &mut egui::Ui,
    name: &str,
    paint: fn(&Painter, Pos2, Color32),
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(CONTROL_H), Sense::click());
    let p = pal();
    let hot = ease(ui, resp.id.with("hot"), resp.hovered());
    let fill = if resp.is_pointer_button_down_on() {
        p.control_down
    } else {
        p.control.lerp_to_gamma(p.control_hot, hot)
    };
    let radius = CornerRadius::same((CONTROL_H / 2.0) as u8);
    ui.painter().rect_filled(rect, radius, fill);
    paint(ui.painter(), rect.center(), p.text);
    focus_ring(ui, &resp, rect, radius);
    resp.on_hover_text(name)
}

fn arc(center: Pos2, r: f32, from: f32, to: f32) -> Vec<Pos2> {
    (0..=24)
        .map(|i| center + r * Vec2::angled(egui::lerp(from..=to, i as f32 / 24.0)))
        .collect()
}

pub fn paint_refresh(painter: &Painter, c: Pos2, color: Color32) {
    const END: f32 = 5.0;
    let end = c + 6.6 * Vec2::angled(END);
    let ahead = Vec2::angled(END + std::f32::consts::FRAC_PI_2);
    painter.line(arc(c, 6.6, 0.1, END), Stroke::new(1.8, color));
    painter.add(egui::Shape::convex_polygon(
        vec![
            end + ahead * 5.2,
            end + ahead.rot90() * 3.8 - ahead * 0.6,
            end - ahead.rot90() * 3.8 - ahead * 0.6,
        ],
        color,
        Stroke::NONE,
    ));
}

pub fn paint_folder(painter: &Painter, c: Pos2, color: Color32) {
    let tab = Rect::from_min_max(c + Vec2::new(-8.0, -6.5), c + Vec2::new(-0.5, 0.0));
    let body = Rect::from_min_max(c + Vec2::new(-8.0, -4.0), c + Vec2::new(8.0, 6.5));
    painter.rect_filled(tab, CornerRadius::same(2), color);
    painter.rect_filled(body, CornerRadius::same(2), color);
}

pub fn paint_sun(painter: &Painter, c: Pos2, color: Color32) {
    painter.circle_filled(c, 4.0, color);
    for i in 0..8 {
        let dir = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
        painter.line_segment([c + dir * 6.6, c + dir * 9.0], Stroke::new(1.8, color));
    }
}

pub fn paint_moon(painter: &Painter, c: Pos2, color: Color32) {
    // A disc of 7.6 minus one of 6.2, whose center sits 4.6 to the upper right.
    // Both edges run from one tip to the other, joined by thin slices.
    let toward = -std::f32::consts::FRAC_PI_4;
    let edge = |center, r, tip: f32| {
        let (from, to) = (toward + tip, toward + std::f32::consts::TAU - tip);
        arc(center, r, from, to)
    };
    let outer = edge(c, 7.6, 0.953);
    let inner = edge(c + 4.6 * Vec2::angled(toward), 6.2, 1.603);
    let mut mesh = egui::Mesh::default();
    for (o, i) in outer.iter().zip(&inner) {
        mesh.colored_vertex(*o, color);
        mesh.colored_vertex(*i, color);
    }
    for i in 0..(outer.len() as u32 - 1) * 2 {
        mesh.add_triangle(i, i + 1, i + 2);
    }
    painter.add(mesh);
    // Meshes have hard edges, so smooth them with a hairline.
    for line in [outer, inner] {
        painter.line(line, Stroke::new(0.8, color));
    }
}

pub fn focus_ring(ui: &egui::Ui, resp: &egui::Response, rect: Rect, radius: CornerRadius) {
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(2.0, pal().text),
            egui::StrokeKind::Inside,
        );
    }
}

/// One track with several options, exactly one of which can be active.
/// `labels` are pairs of a name and an optional small detail behind it.
pub fn tabs(
    ui: &mut egui::Ui,
    labels: &[(&str, &str)],
    selected: Option<usize>,
    width: Option<f32>,
    height: f32,
) -> Option<usize> {
    const GAP: f32 = 7.0;
    let p = pal();
    let (pad, size) = if height > CONTROL_H {
        (36.0, 15.0)
    } else {
        (26.0, 13.5)
    };
    let text = |s: &str, size| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), text_font(size), Color32::PLACEHOLDER)
    };
    let parts: Vec<(Arc<Galley>, Arc<Galley>, f32)> = labels
        .iter()
        .map(|(name, detail)| {
            let (a, b) = (text(name, size), text(detail, size - 1.5));
            let gap = if detail.is_empty() { 0.0 } else { GAP };
            let w = a.size().x + gap + b.size().x;
            (a, b, w)
        })
        .collect();
    let natural: f32 = parts.iter().map(|(_, _, w)| w + pad).sum::<f32>() + 8.0;
    let total = width.unwrap_or(natural);
    let extra = (total - natural) / labels.len() as f32;
    let (track, base) = ui.allocate_exact_size(Vec2::new(total, height), Sense::hover());
    let round = CornerRadius::same((height / 2.0) as u8);
    ui.painter().rect_filled(track, round, p.control);

    let mut x = track.left() + 4.0;
    let spots: Vec<Rect> = parts
        .iter()
        .map(|(_, _, w)| {
            let size = Vec2::new(w + pad + extra, height - 8.0);
            let spot = Rect::from_min_size(pos2(x, track.top() + 4.0), size);
            x += size.x;
            spot
        })
        .collect();
    let radius = CornerRadius::same(((height - 8.0) / 2.0) as u8);
    if let Some(on) = selected.and_then(|i| spots.get(i)) {
        // The mark slides to the new choice. Kept relative, so it does not lag when the
        // window changes size.
        let time = ui.style().animation_time;
        let slide = |key: &str, x: f32| {
            let id = base.id.with(key);
            let rel = x - track.left();
            track.left() + ui.ctx().animate_value_with_time(id, rel, time)
        };
        let across = slide("left", on.left())..=slide("right", on.right());
        let mark = Rect::from_x_y_ranges(across, on.y_range());
        ui.painter().rect_filled(mark, radius, p.pick);
    }
    let mut picked = None;
    for (i, ((name, detail, w), rect)) in parts.into_iter().zip(spots).enumerate() {
        let resp = ui.interact(rect, base.id.with(i), Sense::click());
        let active = selected == Some(i);
        let on = ease(ui, resp.id.with("on"), active);
        let hot = ease(ui, resp.id.with("hot"), resp.hovered() && !active);
        if hot > 0.0 {
            ui.painter()
                .rect_filled(rect, radius, p.control.gamma_multiply(hot));
        }
        focus_ring(ui, &resp, rect, radius);
        let color = p.muted.lerp_to_gamma(p.pick_text, on);
        let (left, right) = (rect.center().x - w / 2.0, rect.center().x + w / 2.0);
        for (x, galley) in [(left, name), (right - detail.size().x, detail)] {
            let y = rect.center().y - galley.size().y / 2.0;
            ui.painter().galley(pos2(x, y), galley, color);
        }
        if resp.clicked() {
            picked = Some(i);
        }
    }
    picked
}

pub fn segmented(
    ui: &mut egui::Ui,
    labels: &[&str],
    selected: Option<usize>,
    width: Option<f32>,
) -> Option<usize> {
    let labels: Vec<_> = labels.iter().map(|l| (*l, "")).collect();
    tabs(ui, &labels, selected, width, CONTROL_H)
}

pub fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(56.0, 32.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let p = pal();
    let t = ease(ui, resp.id, *on);
    let radius = CornerRadius::same(16);
    let (off_fill, on_fill) = if resp.hovered() {
        (p.dim, p.red_hot)
    } else {
        (p.field_line, p.red)
    };
    ui.painter()
        .rect_filled(rect, radius, off_fill.lerp_to_gamma(on_fill, t));
    let x = egui::lerp((rect.left() + 16.0)..=(rect.right() - 16.0), t);
    ui.painter()
        .circle_filled(pos2(x, rect.center().y), 12.0, WHITE);
    focus_ring(ui, &resp, rect, radius);
    resp
}

/// Slider over the remaining width, with a red rail and a white knob. True when moved.
pub fn slider(ui: &mut egui::Ui, value: &mut u32, range: std::ops::RangeInclusive<u32>) -> bool {
    let red = pal().red;
    let (min, max) = (*range.start(), *range.end());
    ui.scope(|ui| {
        let width = ui.available_width() - 4.0;
        let style = ui.style_mut();
        style.spacing.slider_width = width;
        style.spacing.interact_size.y = 28.0;
        style.visuals.selection.bg_fill = red;
        let slider = egui::Slider::new(value, range)
            .step_by(5.0)
            .show_value(false);
        let resp = ui.add(slider);
        // egui gives rail and knob the same fill, so the white knob goes on top.
        let r = resp.rect.height() / 2.5;
        let t = value.saturating_sub(min) as f32 / (max - min) as f32;
        let x = egui::lerp((resp.rect.left() + r)..=(resp.rect.right() - r), t);
        let hot = resp.hovered() || resp.dragged() || resp.has_focus();
        let line = Stroke::new(if hot { 5.0 } else { 3.5 }, red);
        ui.painter()
            .circle(pos2(x, resp.rect.center().y), r, WHITE, line);
        resp.changed()
    })
    .inner
}

/// Splits "ctrl+shift+KeyS" into the names on the keys.
fn key_names(hotkey: &str) -> Vec<String> {
    hotkey
        .split('+')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(|k| {
            let short = k.strip_prefix("Key").or_else(|| k.strip_prefix("Digit"));
            let k = short.filter(|s| s.len() == 1).unwrap_or(k);
            let mut chars = k.chars();
            let first = chars.next().map(|c| c.to_ascii_uppercase());
            first.into_iter().chain(chars).collect()
        })
        .collect()
}

/// The keys of a shortcut, drawn like real ones with a solid lower edge.
pub struct Keycaps {
    galleys: Vec<Arc<Galley>>,
    height: f32,
}

impl Keycaps {
    const GAP: f32 = 6.0;

    pub fn new(ui: &egui::Ui, hotkey: &str, height: f32) -> Self {
        let font = display_font(height * 0.42);
        let one = |k| {
            ui.painter()
                .layout_no_wrap(k, font.clone(), Color32::PLACEHOLDER)
        };
        Keycaps {
            galleys: key_names(hotkey).into_iter().map(one).collect(),
            height,
        }
    }

    fn cap_width(&self, g: &Galley) -> f32 {
        (g.size().x + self.height * 0.6).max(self.height)
    }

    pub fn width(&self) -> f32 {
        let caps: f32 = self.galleys.iter().map(|g| self.cap_width(g)).sum();
        caps + Self::GAP * self.galleys.len().saturating_sub(1) as f32
    }

    pub fn paint(&self, painter: &Painter, min: Pos2, face: Color32, side: Color32, text: Color32) {
        let mut x = min.x;
        let depth = (self.height * 0.08).round();
        let radius = CornerRadius::same((self.height * 0.28) as u8);
        for g in &self.galleys {
            let size = Vec2::new(self.cap_width(g), self.height - depth);
            let rect = Rect::from_min_size(pos2(x, min.y), size);
            painter.rect_filled(rect.translate(Vec2::new(0.0, depth)), radius, side);
            painter.rect_filled(rect, radius, face);
            painter.galley(rect.center() - g.size() / 2.0, g.clone(), text);
            x += size.x + Self::GAP;
        }
    }
}

/// Texture region that fills `rect` without distorting the picture.
fn cover_uv(tex: Vec2, rect: Vec2) -> Rect {
    let (tex_ratio, rect_ratio) = (tex.x / tex.y.max(1.0), rect.x / rect.y.max(1.0));
    let size = if tex_ratio > rect_ratio {
        Vec2::new(rect_ratio / tex_ratio, 1.0)
    } else {
        Vec2::new(1.0, tex_ratio / rect_ratio)
    };
    Rect::from_center_size(pos2(0.5, 0.5), size)
}

pub fn paint_picture(ui: &egui::Ui, rect: Rect, tex: &egui::TextureHandle, radius: u8) {
    egui::Image::new(tex)
        .uv(cover_uv(tex.resolution_vec2(), rect.size()))
        .corner_radius(radius)
        .paint_at(ui, rect);
}

pub fn paint_thumb(ui: &egui::Ui, rect: Rect, thumb: Option<&egui::TextureHandle>, radius: u8) {
    if let Some(tex) = thumb {
        paint_picture(ui, rect, tex, radius);
        return;
    }
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(radius), pal().control);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        "No preview",
        text_font(13.0),
        pal().dim,
    );
}

/// `t` fades the button in, `hot` turns it red.
pub fn paint_play_icon(ui: &egui::Ui, center: Pos2, radius: f32, t: f32, hot: bool) {
    let fill = if hot { pal().red } else { SCRIM };
    let radius = radius * (0.85 + 0.15 * t);
    ui.painter()
        .circle_filled(center, radius, fill.gamma_multiply(t));
    let r = radius * 0.36;
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            center + Vec2::new(-r * 0.7, -r),
            center + Vec2::new(-r * 0.7, r),
            center + Vec2::new(r * 1.1, 0.0),
        ],
        WHITE.gamma_multiply(t),
        Stroke::NONE,
    ));
}

pub fn half_width(ui: &egui::Ui) -> f32 {
    ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).max(0.0)
}

/// Center children on one midline without consuming leftover panel height.
/// egui's `horizontal_centered` allocates the full remaining height.
pub fn center_row<R>(
    ui: &mut egui::Ui,
    height: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), height),
        Layout::left_to_right(Align::Center),
        add_contents,
    )
    .inner
}

pub fn paint_badge(ui: &egui::Ui, pos: Pos2, align: Align2, text: &str) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), text_font(12.5), WHITE);
    let pad = Vec2::new(10.0, 4.0);
    let rect = align.anchor_size(pos, galley.size() + pad * 2.0);
    let radius = CornerRadius::same((rect.height() / 2.0) as u8);
    ui.painter().rect_filled(rect, radius, SCRIM);
    ui.painter().galley(rect.min + pad, galley, WHITE);
}

/// Label on the left, value on the right.
pub fn fact(ui: &mut egui::Ui, label: &str, value: &str) {
    center_row(ui, 21.0, |ui| {
        ui.label(RichText::new(label).size(13.5).color(pal().dim));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(value).size(13.5).color(pal().text));
        });
    });
}

pub fn group(ui: &mut egui::Ui, name: &str, rows: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(12.0);
    let margin = Margin {
        left: 28,
        right: 28,
        top: 22,
        bottom: 16,
    };
    Frame::new()
        .fill(pal().panel)
        .corner_radius(28)
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(title(name, 21.0));
            ui.add_space(6.0);
            rows(ui);
        });
}

/// Text on the left, one control column on the right. All controls share the same edges.
pub fn setting_row(ui: &mut egui::Ui, name: &str, desc: &str, control: impl FnOnce(&mut egui::Ui)) {
    let p = pal();
    let text_w = (ui.available_width() - CONTROL_W - 24.0).max(120.0);
    let wrapped = |text: &str, size, color| {
        egui::WidgetText::from(RichText::new(text).color(color)).into_galley(
            ui,
            Some(egui::TextWrapMode::Wrap),
            text_w,
            text_font(size),
        )
    };
    let name = wrapped(name, 15.0, p.text);
    let desc = (!desc.is_empty()).then(|| wrapped(desc, 13.0, p.dim));
    let text_h = name.size().y + desc.as_ref().map_or(0.0, |d| d.size().y + 3.0);
    let height = (text_h + 20.0).max(CONTROL_H + 16.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let mut pos = pos2(rect.left(), rect.center().y - text_h / 2.0);
    let name_h = name.size().y;
    ui.painter().galley(pos, name, p.text);
    pos.y += name_h + 3.0;
    if let Some(desc) = desc {
        ui.painter().galley(pos, desc, p.dim);
    }
    let right = Rect::from_min_max(pos2(rect.right() - CONTROL_W, rect.top()), rect.max);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(right)
            .layout(Layout::right_to_left(Align::Center)),
        control,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_cover_without_distortion() {
        let full = cover_uv(Vec2::new(640.0, 360.0), Vec2::new(320.0, 180.0));
        assert!((full.width() - 1.0).abs() < 1e-3 && (full.height() - 1.0).abs() < 1e-3);
        let ultrawide = cover_uv(Vec2::new(640.0, 268.0), Vec2::new(320.0, 180.0));
        assert!(ultrawide.width() < 0.8 && ultrawide.height() == 1.0);
    }

    #[test]
    fn hotkeys_read_like_the_keyboard() {
        assert_eq!(key_names("F8"), ["F8"]);
        assert_eq!(key_names("ctrl+shift+KeyS"), ["Ctrl", "Shift", "S"]);
        assert_eq!(key_names("Alt+Digit1"), ["Alt", "1"]);
    }
}
