//! The presets: one tile each, with what it does in three words and a small waveform.
//! The more a preset compresses, the taller and more even its bars.

use super::*;
use crate::params::Tone;

const TILE_H: f32 = 96.0;
const BARS: usize = 22;

/// What each preset does, in the order of `PRESETS`, then the custom settings.
const HINTS: [&str; 5] = ["A light touch", "Classic radio sound", "Big bass, very loud", "Clear at low volume", "Your own settings"];

/// Bar heights (0 to 1) of the same excerpt, run through this setting.
fn waveform(tone: &Tone) -> [f32; BARS] {
    // Made-up excerpt: strong beats, dips, a quieter end.
    const SOURCE: [f32; BARS] = [
        0.22, 0.46, 0.95, 0.58, 0.34, 0.62, 0.28, 0.80, 0.50, 0.24, 0.40, 1.0, 0.66, 0.36, 0.20, 0.54, 0.86, 0.44, 0.26, 0.38, 0.18, 0.12,
    ];
    let drive = 10f32.powf(tone.drive_db / 40.0);
    SOURCE.map(|v| (v * drive).min(1.0).powf(1.0 - 0.85 * tone.compression) * (0.72 + 0.28 * tone.compression))
}

impl RadioApp<'_> {
    pub(super) fn draw_presets(&mut self, ui: &mut egui::Ui) {
        let rect = card(ui, 158.0, Some("Presets"));

        // Kind of radio, at the top right.
        let station_w = 216.0;
        let mut corner = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(Pos2::new(rect.right() - PAD - station_w, rect.top() + 8.0), Vec2::new(station_w, 30.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        let labels = Station::ALL.map(Station::label);
        if let Some(i) = segmented(&mut corner, Id::NULL.with("station"), Vec2::new(station_w, 30.0), &labels, Some(self.core.settings.station.index())) {
            let mut s = self.core.settings;
            s.station = Station::from_index(i);
            self.core.set_settings(s);
        }

        let current = self.core.settings.matching_preset().unwrap_or(PRESETS.len());
        let n = PRESETS.len() + 1;
        let gap = 8.0;
        let w = (rect.width() - 2.0 * PAD - gap * (n - 1) as f32) / n as f32;
        for (i, hint) in HINTS.iter().enumerate().take(n) {
            // The last tile: the custom settings, empty until something is changed.
            let tone = PRESETS.get(i).map(|p| p.tone).or(self.core.custom_tone);
            let name = PRESETS.get(i).map_or("Custom", |p| p.name);
            let tile = Rect::from_min_size(Pos2::new(rect.left() + PAD + i as f32 * (w + gap), rect.bottom() - 14.0 - TILE_H), Vec2::new(w, TILE_H));
            if self.preset_tile(ui, tile, name, hint, tone.as_ref(), i == current) && let Some(t) = tone {
                let s = self.core.settings.with_tone(t);
                self.core.set_settings(s);
            }
        }
    }

    fn preset_tile(&self, ui: &egui::Ui, rect: Rect, name: &str, hint: &str, tone: Option<&Tone>, selected: bool) -> bool {
        let id = Id::NULL.with(("preset", name));
        let sense = if tone.is_some() { Sense::click() } else { Sense::hover() };
        let response = ui.interact(rect, id, sense);
        let ctx = ui.ctx();
        let on = ctx.animate_bool_with_time(id.with("on"), selected, 0.2);
        let hover = ctx.animate_bool_with_time(id.with("hover"), response.hovered() && tone.is_some(), 0.12);
        if response.hovered() && tone.is_some() {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let press = press_feedback(ui, &response, accent());
        let rect = pressed_rect(rect, press, 0.04);
        let fade = if tone.is_some() { 1.0 } else { 0.45 };

        let p = ui.painter_at(rect.expand(2.0));
        let r = CornerRadius::same(10);
        p.rect_filled(rect, r, mix(mix(SURFACE, TRACK, 0.5 * hover), mix(CARD, accent(), 0.13), on).gamma_multiply(fade));
        p.rect_stroke(rect, r, Stroke::new(1.0 + 0.5 * on, mix(mix(CARD_BORDER, CARD_BORDER_HOVER, hover), accent(), on).gamma_multiply(fade)), StrokeKind::Inside);

        let x = rect.left() + 11.0;
        text(&p, Pos2::new(x, rect.top() + 9.0), Align2::LEFT_TOP, name, 14.0, mix(mix(VALUE, TEXT, hover), TEXT, on).gamma_multiply(fade));
        text_ellipsis(&p, Pos2::new(x, rect.top() + 28.0), hint, 10.5, mix(MUTED, VALUE, on * 0.6).gamma_multiply(fade), rect.width() - 16.0);

        // Waveform.
        let heights = tone.map_or([0.08; BARS], waveform);
        let step = (rect.width() - 22.0) / BARS as f32;
        let mid = rect.bottom() - 25.0;
        for (k, h) in heights.iter().enumerate() {
            let bar = Rect::from_center_size(Pos2::new(x + (k as f32 + 0.5) * step, mid), Vec2::new((step * 0.55).max(1.5), (32.0 * h).max(2.0)));
            let color = mark_at(k as f32 / (BARS as f32 - 1.0));
            p.rect_filled(bar, CornerRadius::same(1), mix(MUTED.gamma_multiply(0.45 + 0.25 * hover), color, on).gamma_multiply(fade));
        }
        response.clicked()
    }
}
