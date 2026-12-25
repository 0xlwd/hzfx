//! Station selector (Off, FM, AM, Vintage): the lit scale of a tuner, with a needle that
//! slides from one station to the next. On "Off", the light goes out.

use super::*;

/// Rounded rectangle going from `top` to `bottom`.
fn shaded(p: &egui::Painter, rect: Rect, radius: f32, top: Color32, bottom: Color32) {
    gradient_fill(p, rect, radius, rect, Relief::of(Material::Flat), |_, v| mix(top, bottom, v));
}

/// Lit surface: `top` to `bottom`, with the light of a lamp at the bottom, `x` across.
/// Part of the fill, so it follows the rounded corners.
#[allow(clippy::too_many_arguments)]
fn lit_glass(p: &egui::Painter, rect: Rect, radius: f32, top: Color32, bottom: Color32, x: f32, reach: f32, light: Color32, strength: f32) {
    gradient_fill(p, rect, radius, rect, Relief { metal: 1.0, ice: 0.0 }, |t, v| {
        let (dx, dy) = ((rect.left() + t * rect.width() - x) / reach, (1.0 - v) * 0.9);
        mix(mix(top, bottom, v), light, strength * (-(dx * dx * 2.6 + dy * dy * 1.3)).exp())
    });
}

/// Height below which the scale is smaller (compact mode).
const COMPACT_H: f32 = 32.0;

/// The first label is "Off". Returns the label that was clicked.
pub(super) fn station_selector(ui: &mut egui::Ui, id: Id, size: Vec2, labels: &[&str], selected: usize) -> Option<usize> {
    let (rect, response) = alloc(ui, size, id, Sense::click_and_drag());
    let ctx = ui.ctx().clone();
    let seg_w = size.x / labels.len() as f32;
    let at = |x: f32| (((x - rect.left()) / seg_w).max(0.0) as usize).min(labels.len() - 1);
    let center = |i: f32| rect.left() + seg_w * (i + 0.5);
    let hovered = response.hover_pos().map(|h| at(h.x));
    let press = ctx.animate_bool_with_time(id.with("press"), response.is_pointer_button_down_on(), 0.07);
    // Displayed position, in labels. `on`: 0 on "Off", 1 on a station.
    let pos = animate_eased(&ctx, id.with("pos"), selected as f32, 0.32);
    let on = pos.clamp(0.0, 1.0);
    let small = size.y < COMPACT_H;
    let p = ui.painter_at(rect.expand(1.0));

    // Glass, sunken like the spectrum.
    shaded(&p, rect, 10.0, rgb(0x050607), rgb(0x2c3138));
    let glass = rect.shrink(1.0);
    let clip = p.with_clip_rect(glass);
    let x = center(pos);
    let t = (x - rect.left()) / rect.width();
    let light = mix(accent(), mark_at(t), gradient_amount());
    lit_glass(&p, glass, 9.0, rgb(0x08090b), rgb(0x101216), x, seg_w.min(69.0) * 0.8, light, 0.5 * on);

    // Scale: one long mark per station, nothing under "Off".
    let base = rect.bottom() - if small { 3.0 } else { 5.0 };
    let per_label = if small { 6 } else { 10 };
    for k in per_label / 2.. {
        let mx = center(k as f32 / per_label as f32);
        if mx > rect.right() - 7.0 {
            break;
        }
        let station = k % per_label == 0;
        let near = (-((mx - x) / 16.0).powi(2)).exp() * on;
        let len = if station { 8.0 } else { 4.5 } * if small { 0.6 } else { 1.0 };
        let color = mix(rgb(if station { 0x7b828c } else { 0x3f454d }), mix(light, Color32::WHITE, 0.35), near);
        p.line_segment([Pos2::new(mx, base), Pos2::new(mx, base - len)], Stroke::new(1.0, color));
    }
    for (i, label) in labels.iter().enumerate() {
        let idle = if hovered == Some(i) { VALUE } else { MUTED };
        let under = (1.0 - (pos - i as f32).abs()).clamp(0.0, 1.0);
        let y = rect.top() + rect.height() * 0.37;
        text(&p, Pos2::new(center(i as f32), y), Align2::CENTER_CENTER, label, if small { SMALL } else { BODY }, mix(idle, TEXT, under));
    }
    // Needle: at rest and unlit on "Off".
    let half = 1.0 + 0.4 * press;
    let needle = Rect::from_min_max(Pos2::new(x - half, base - if small { 6.0 } else { 12.0 }), Pos2::new(x + half, rect.bottom() - 2.0));
    let spill = egui::Shadow { offset: [0, 0], blur: 8, spread: 0, color: light.gamma_multiply(0.9 * on) };
    clip.add(spill.as_shape(needle, CornerRadius::same(1)));
    p.rect_filled(needle, CornerRadius::same(1), mix(MUTED, mix(light, Color32::WHITE, 0.12), on));
    // Reflection on the glass.
    p.line_segment([glass.left_top() + Vec2::new(9.0, 1.0), glass.right_top() + Vec2::new(-9.0, 1.0)], Stroke::new(1.0, Color32::from_white_alpha(9)));

    if response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if activated(&response) { response.interact_pointer_pos().map(|q| at(q.x)) } else { None }
}
