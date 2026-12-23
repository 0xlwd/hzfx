//! Form fields in the style of the app: drop-down list, text field, values and slider.

use super::*;

/// Height of a field, the same as the buttons, and of the ones in a table.
pub(super) const FIELD_H: f32 = 32.0;
pub(super) const SMALL_FIELD_H: f32 = 26.0;

/// Background of a field: lighter on hover, with the accent around it while in use.
fn field_frame(p: &egui::Painter, rect: Rect, hover: f32, active: f32) {
    let r = CornerRadius::same((rect.height() / 2.0) as u8);
    p.rect_filled(rect, r, mix(SURFACE, TRACK, hover));
    p.rect_stroke(rect, r, Stroke::new(1.5, accent().gamma_multiply(0.9 * active)), StrokeKind::Inside);
}

/// Drop-down list. Returns the item picked, if any (even the current one).
pub(super) fn dropdown(ui: &mut egui::Ui, id: Id, size: Vec2, shown: &str, items: &[String], selected: Option<usize>) -> Option<usize> {
    let (rect, mut response) = alloc(ui, size, id, Sense::click_and_drag());
    if activated(&response) && !response.clicked() {
        response.flags.insert(egui::response::Flags::CLICKED);
    }
    let popup_id = id.with("list");
    let ctx = ui.ctx().clone();
    let open = ctx.animate_bool_with_time(id.with("open"), egui::Popup::is_id_open(&ctx, popup_id), 0.15);
    let hover = ctx.animate_bool_with_time(id, response.hovered(), 0.15);
    let p = ui.painter();
    field_frame(p, rect, hover.max(open), open);
    let font = if size.y < FIELD_H { SMALL } else { BODY };
    text_ellipsis(p, Pos2::new(rect.left() + 13.0, rect.center().y - font * 0.62), shown, font, TEXT, rect.width() - 42.0);
    // Chevron, which turns over when the list is open.
    let c = Pos2::new(rect.right() - 16.0, rect.center().y);
    let dy = lerp(2.2, -2.2, open);
    let points = [(-4.0, -dy), (0.0, dy), (4.0, -dy)].map(|(x, y)| c + Vec2::new(x, y));
    p.add(Shape::line(points.to_vec(), Stroke::new(1.8, mix(MUTED, TEXT, hover.max(open)))));
    if response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let frame = egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, CARD_BORDER_HOVER))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(5))
        .shadow(egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(120) });
    let mut picked = None;
    egui::Popup::from_toggle_button_response(&response).id(popup_id).gap(6.0).width(rect.width() - 12.0).frame(frame).show(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
            for (i, item) in items.iter().enumerate() {
                if option(ui, popup_id.with(i), rect.width() - 12.0, item, font, selected == Some(i)) {
                    picked = Some(i);
                }
            }
        });
    });
    picked
}

/// Row of a drop-down list: true when clicked.
fn option(ui: &mut egui::Ui, id: Id, width: f32, label: &str, font: f32, selected: bool) -> bool {
    let (rect, response) = alloc(ui, Vec2::new(width, font + 17.0), id, Sense::click());
    let hover = ui.ctx().animate_bool_with_time(id, response.hovered(), 0.1);
    let p = ui.painter();
    let fill = if selected { mix(SURFACE, accent(), 0.22 + 0.08 * hover) } else { mix(SURFACE, CARD_BORDER_HOVER, hover) };
    p.rect_filled(rect, CornerRadius::same(10), fill);
    let ink = if selected { TEXT } else { mix(VALUE, TEXT, hover) };
    text_ellipsis(p, Pos2::new(rect.left() + 9.0, rect.center().y - font * 0.62), label, font, ink, rect.width() - 38.0);
    if selected {
        let c = Pos2::new(rect.right() - 15.0, rect.center().y);
        let check = [(-4.5, 0.2), (-1.3, 3.4), (4.8, -3.6)].map(|(x, y)| c + Vec2::new(x, y));
        p.add(Shape::line(check.to_vec(), Stroke::new(2.0, TEXT)));
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

/// Text field on one line.
pub(super) fn text_field(ui: &mut egui::Ui, id: Id, value: &mut String, hint: &str, width: f32) -> egui::Response {
    ui.scope(|ui| {
        accent_selection(ui);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, FIELD_H), Sense::hover());
        let focus = ui.ctx().animate_bool_with_time(id.with("focus"), ui.memory(|m| m.has_focus(id)), 0.15);
        let hover = ui.ctx().animate_bool_with_time(id.with("hover"), ui.rect_contains_pointer(rect), 0.15);
        field_frame(ui.painter(), rect, hover.max(focus), focus);
        let edit = egui::TextEdit::singleline(value)
            .id(id)
            .frame(egui::Frame::NONE)
            .font(FontId::proportional(BODY))
            .text_color(TEXT)
            .hint_text(egui::RichText::new(hint).color(MUTED))
            .align(Align2::LEFT_CENTER)
            .margin(egui::Margin::ZERO)
            .desired_width(f32::INFINITY);
        ui.put(rect.shrink2(Vec2::new(14.0, 0.0)), edit)
    })
    .inner
}

/// Number to drag sideways, or to click and type.
pub(super) fn value_field(ui: &mut egui::Ui, width: f32, enabled: bool, value: egui::DragValue<'_>) -> egui::Response {
    ui.scope(|ui| {
        accent_selection(ui);
        ui.spacing_mut().interact_size = Vec2::new(width, SMALL_FIELD_H);
        ui.spacing_mut().button_padding = Vec2::new(10.0, 4.0);
        ui.style_mut().override_font_id = Some(FontId::proportional(SMALL));
        let v = ui.visuals_mut();
        v.extreme_bg_color = TRACK;
        for (w, fill) in [(&mut v.widgets.inactive, SURFACE), (&mut v.widgets.hovered, TRACK), (&mut v.widgets.active, CARD_BORDER_HOVER)] {
            w.corner_radius = CornerRadius::same((SMALL_FIELD_H / 2.0) as u8);
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::NONE;
            w.fg_stroke.color = TEXT;
            w.expansion = 0.0;
        }
        ui.add_enabled(enabled, value)
    })
    .inner
}

/// Selected text and cursor in the accent color.
fn accent_selection(ui: &mut egui::Ui) {
    let v = ui.visuals_mut();
    v.selection.bg_fill = accent().gamma_multiply(0.45);
    v.selection.stroke = Stroke::new(1.5, TEXT);
    v.text_cursor.stroke = Stroke::new(2.0, TEXT);
}

/// Slider like the one of the volume. A double-click goes back to `default`.
pub(super) fn slider(ui: &mut egui::Ui, id: Id, width: f32, value: &mut f32, range: std::ops::RangeInclusive<f32>, step: f32, default: f32) -> bool {
    let (rect, response) = alloc(ui, Vec2::new(width, 20.0), id, Sense::click_and_drag());
    let (min, max) = range.into_inner();
    let mut to = None;
    let track = rect.shrink2(Vec2::new(6.0, 0.0));
    if let Some(pos) = response.interact_pointer_pos().filter(|_| response.dragged() || response.clicked()) {
        let v = lerp(min, max, ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0));
        to = Some((v / step).round() * step);
    }
    if response.double_clicked() {
        to = Some(default);
    }
    let changed = to.is_some_and(|v| v != *value);
    *value = to.unwrap_or(*value);
    let shown = animate_eased(ui.ctx(), id.with("shown"), *value, 0.12);
    let hover = ui.ctx().animate_bool_with_time(id, response.hovered() || response.dragged(), 0.15);
    slider_track(ui.painter(), rect, (shown - min) / (max - min), hover);
    response.on_hover_cursor(egui::CursorIcon::PointingHand);
    changed
}

/// Track filled up to `frac`, and its thumb.
pub(super) fn slider_track(p: &egui::Painter, rect: Rect, frac: f32, hover: f32) {
    let track = rect.shrink2(Vec2::new(6.0, 0.0));
    let x = lerp(track.left(), track.right(), frac);
    let bar = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 6.0));
    p.rect_filled(bar, CornerRadius::same(3), TRACK);
    accent_fill(p, Rect::from_min_max(bar.min, Pos2::new(x, bar.bottom())), 3.0, bar, |c| c);
    metal_thumb(p, Pos2::new(x, rect.center().y), 8.0 + 0.8 * hover, hover);
}
