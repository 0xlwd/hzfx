//! Graphe de réponse en fréquence : grille, spectre en fond, courbes, et points
//! d'égaliseur déplaçables à la souris.

use super::*;
use crate::dsp::filters::response_db;
use crate::params::{EqBand, FilterKind, FilterSet};

const F_MIN: f32 = 20.0;
const F_MAX: f32 = 20_000.0;
/// Fréquence d'échantillonnage de référence pour tracer les courbes.
const SR: f32 = 48_000.0;

pub(super) struct Axes {
    pub rect: Rect,
    /// Demi-amplitude verticale, en dB.
    pub range_db: f32,
}

impl Axes {
    pub fn x(&self, f: f32) -> f32 {
        self.rect.left() + self.rect.width() * (f / F_MIN).ln() / (F_MAX / F_MIN).ln()
    }
    pub fn f(&self, x: f32) -> f32 {
        F_MIN * (F_MAX / F_MIN).powf(((x - self.rect.left()) / self.rect.width()).clamp(0.0, 1.0))
    }
    pub fn y(&self, db: f32) -> f32 {
        self.rect.center().y - db / self.range_db * self.rect.height() / 2.0
    }
    pub fn db(&self, y: f32) -> f32 {
        (self.rect.center().y - y) / (self.rect.height() / 2.0) * self.range_db
    }
}

pub(super) fn format_freq(f: f32) -> String {
    if f >= 1_000.0 {
        format!("{:.1} kHz", f / 1_000.0).replace(".0 ", " ")
    } else {
        format!("{f:.0} Hz")
    }
}

pub(super) fn kind_label(k: FilterKind) -> &'static str {
    match k {
        FilterKind::Peak => "Cloche",
        FilterKind::LowShelf => "Plateau bas",
        FilterKind::HighShelf => "Plateau haut",
        FilterKind::LowPass => "Passe-bas",
        FilterKind::HighPass => "Passe-haut",
    }
}

fn has_gain(k: FilterKind) -> bool {
    !matches!(k, FilterKind::LowPass | FilterKind::HighPass)
}

/// Fond, grille, spectre en direct et courbes de réponse.
pub(super) fn draw_graph(p: &egui::Painter, axes: &Axes, spectrum: Option<&[f32]>, curves: &[(&FilterSet, Color32)]) {
    let rect = axes.rect;
    p.rect_filled(rect.expand(6.0), CornerRadius::same(10), inset_fill());
    let clip = p.with_clip_rect(rect.expand(1.0));

    // Grille : décades et lignes de gain.
    for f in [50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0] {
        let x = axes.x(f);
        clip.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0, CARD));
        let label = if f >= 1_000.0 { format!("{}k", f / 1_000.0) } else { format!("{f}") };
        mono(&clip, Pos2::new(x + 3.0, rect.bottom() - 3.0), Align2::LEFT_BOTTOM, &label, 9.0, MUTED.gamma_multiply(0.7));
    }
    let step = if axes.range_db > 12.0 { 6.0 } else { 3.0 };
    let mut db = -axes.range_db + step;
    while db < axes.range_db {
        let y = axes.y(db);
        let zero = db.abs() < 0.01;
        clip.line_segment(
            [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
            Stroke::new(1.0, if zero { CARD_BORDER_HOVER } else { CARD }),
        );
        if !zero {
            mono(&clip, Pos2::new(rect.left() + 3.0, y - 2.0), Align2::LEFT_BOTTOM, &format!("{db:+.0}"), 9.0, MUTED.gamma_multiply(0.6));
        }
        db += step;
    }

    // Spectre en direct, en aplat dégradé sous une ligne.
    if let Some(levels) = spectrum {
        let n = levels.len();
        let (lo, hi) = (40f32, 16_000f32);
        let pts: Vec<Pos2> = levels
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let f = lo * (hi / lo).powf(i as f32 / (n - 1) as f32);
                Pos2::new(axes.x(f), rect.bottom() - v * rect.height() * 0.9)
            })
            .collect();
        let mut mesh = egui::Mesh::default();
        let top = accent().gamma_multiply(0.22);
        for (i, pt) in pts.iter().enumerate() {
            mesh.colored_vertex(*pt, top);
            mesh.colored_vertex(Pos2::new(pt.x, rect.bottom()), Color32::TRANSPARENT);
            if i > 0 {
                let k = (i * 2) as u32;
                mesh.add_triangle(k - 2, k - 1, k);
                mesh.add_triangle(k - 1, k, k + 1);
            }
        }
        clip.add(Shape::mesh(mesh));
        clip.add(Shape::line(pts, Stroke::new(1.0, accent().gamma_multiply(0.35))));
    }

    // Courbes de réponse : aplat vers 0 dB puis trait.
    for (set, color) in curves {
        let steps = 160;
        let pts: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let f = F_MIN * (F_MAX / F_MIN).powf(i as f32 / steps as f32);
                let db = if set.enabled { response_db(set, SR, f) } else { 0.0 };
                Pos2::new(axes.x(f), axes.y(db.clamp(-axes.range_db * 1.2, axes.range_db * 1.2)))
            })
            .collect();
        let zero = axes.y(0.0);
        let mut mesh = egui::Mesh::default();
        for (i, pt) in pts.iter().enumerate() {
            mesh.colored_vertex(*pt, color.gamma_multiply(0.18));
            mesh.colored_vertex(Pos2::new(pt.x, zero), color.gamma_multiply(0.02));
            if i > 0 {
                let k = (i * 2) as u32;
                mesh.add_triangle(k - 2, k - 1, k);
                mesh.add_triangle(k - 1, k, k + 1);
            }
        }
        clip.add(Shape::mesh(mesh));
        clip.add(Shape::line(pts, Stroke::new(2.2, *color)));
    }
}

/// Graphe éditable : points déplaçables (fréquence, gain), molette pour le Q,
/// double-clic pour remettre le gain à 0. Renvoie true si l'EQ a changé.
pub(super) fn eq_editor(ui: &mut egui::Ui, rect: Rect, eq: &mut FilterSet, spectrum: &[f32], id: Id) -> bool {
    let axes = Axes { rect, range_db: 15.0 };
    let p = ui.painter().clone();
    let curve_color = if eq.enabled { accent() } else { MUTED };
    draw_graph(&p, &axes, Some(spectrum), &[(&*eq, curve_color)]);

    let mut changed = false;
    let mut label: Option<(Pos2, String)> = None;
    for (i, band) in eq.bands.iter_mut().enumerate() {
        let gain = if has_gain(band.kind) { band.gain_db } else { 0.0 };
        let pos = Pos2::new(axes.x(band.freq), axes.y(gain));
        let response = ui.interact(Rect::from_center_size(pos, Vec2::splat(24.0)), id.with(i), Sense::click_and_drag());
        if response.dragged() {
            if let Some(ptr) = response.interact_pointer_pos() {
                band.freq = axes.f(ptr.x).clamp(F_MIN, F_MAX).round();
                if has_gain(band.kind) {
                    band.gain_db = (axes.db(ptr.y).clamp(-15.0, 15.0) * 10.0).round() / 10.0;
                }
                changed = true;
            }
        }
        if response.hovered() {
            let scroll = ui.input(|inp| inp.smooth_scroll_delta.y);
            if scroll != 0.0 {
                band.q = (band.q * (scroll * 0.004).exp()).clamp(0.1, 12.0);
                changed = true;
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if response.double_clicked() {
            band.gain_db = 0.0;
            changed = true;
        }
        let active = response.hovered() || response.dragged();
        let grow = ui.ctx().animate_bool_with_time(response.id, active, 0.12);
        let c = if eq.enabled { accent() } else { MUTED };
        if grow > 0.0 {
            glow(&p, pos, 26.0, c, grow * 1.5);
        }
        let r = 8.0 + 2.5 * grow;
        p.circle_filled(pos, r, mix(CARD, c, 0.25 + 0.75 * grow));
        p.circle_stroke(pos, r, Stroke::new(2.0, c));
        text(&p, pos, Align2::CENTER_CENTER, &(i + 1).to_string(), 10.0, mix(TEXT, ON_ACCENT, grow));
        if active {
            let detail = if has_gain(band.kind) {
                format!("{} · {:+.1} dB · Q {:.2}", format_freq(band.freq), band.gain_db, band.q)
            } else {
                format!("{} · Q {:.2}", format_freq(band.freq), band.q)
            };
            label = Some((pos, detail));
        }
    }
    if let Some((pos, detail)) = label {
        let galley = p.layout_no_wrap(detail, FontId::proportional(11.5), TEXT);
        let size = galley.size() + Vec2::new(16.0, 8.0);
        let mut at = Pos2::new(pos.x - size.x / 2.0, pos.y - 22.0 - size.y);
        at.x = at.x.clamp(rect.left(), rect.right() - size.x);
        if at.y < rect.top() {
            at.y = pos.y + 20.0;
        }
        let bubble = Rect::from_min_size(at, size);
        p.rect_filled(bubble, CornerRadius::same(6), SURFACE);
        p.rect_stroke(bubble, CornerRadius::same(6), Stroke::new(1.0, CARD_BORDER_HOVER), StrokeKind::Inside);
        p.galley(bubble.min + Vec2::new(8.0, 4.0), galley, TEXT);
    }
    changed
}

/// Lignes de réglage précis sous le graphe : type, fréquence, gain, Q.
pub(super) fn band_rows(ui: &mut egui::Ui, eq: &mut FilterSet) -> bool {
    let mut changed = false;
    let kinds = [FilterKind::Peak, FilterKind::LowShelf, FilterKind::HighShelf, FilterKind::LowPass, FilterKind::HighPass];
    egui::Grid::new("eq_rows").num_columns(5).spacing([8.0, 6.0]).show(ui, |ui| {
        for (i, band) in eq.bands.iter_mut().enumerate() {
            let EqBand { kind, freq, gain_db, q } = band;
            ui.label(egui::RichText::new(format!("{}", i + 1)).color(accent()).strong());
            egui::ComboBox::from_id_salt(("eq_kind", i)).width(104.0).selected_text(kind_label(*kind)).show_ui(ui, |ui| {
                for k in kinds {
                    changed |= ui.selectable_value(kind, k, kind_label(k)).changed();
                }
            });
            let speed = *freq * 0.005;
            changed |= ui
                .add(egui::DragValue::new(freq).range(F_MIN..=F_MAX).speed(speed).max_decimals(0).suffix(" Hz"))
                .changed();
            let has_gain = has_gain(*kind);
            changed |= ui
                .add_enabled(has_gain, egui::DragValue::new(gain_db).range(-15.0..=15.0).speed(0.05).max_decimals(1).suffix(" dB"))
                .changed();
            changed |= ui
                .add(egui::DragValue::new(q).range(0.1..=12.0).speed(0.01).max_decimals(2).prefix("Q "))
                .changed();
            ui.end_row();
        }
    });
    changed
}
