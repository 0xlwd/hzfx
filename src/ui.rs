//! Interface : thème sombre, cartes arrondies, potards en anneau, accent vert citron.
//!
//! Animations : apparition en cascade des cartes, sélecteurs à curseur glissant,
//! potards qui glissent vers un preset, halo qui pulse au rythme de la musique,
//! logo et spectre réactifs, transitions de couleur au survol.

use std::f32::consts::PI;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, Vec2,
};

use crate::dsp::dynamics::lin_to_db;
use crate::params::{Settings, COMP_BANDS, PRESETS, SPECTRUM_BANDS};
use crate::platform::{self, PlatformEvent};
use crate::state::Core;

// --- Palette -----------------------------------------------------------------

const BG: Color32 = Color32::from_rgb(0x0b, 0x0c, 0x0e);
const CARD: Color32 = Color32::from_rgb(0x15, 0x17, 0x1a);
const CARD_BORDER: Color32 = Color32::from_rgb(0x23, 0x26, 0x2b);
const CARD_BORDER_HOVER: Color32 = Color32::from_rgb(0x34, 0x39, 0x40);
const SURFACE: Color32 = Color32::from_rgb(0x1f, 0x22, 0x26);
const TRACK: Color32 = Color32::from_rgb(0x2a, 0x2e, 0x34);
const TEXT: Color32 = Color32::from_rgb(0xec, 0xee, 0xf1);
const MUTED: Color32 = Color32::from_rgb(0x84, 0x8b, 0x95);
const ACCENT: Color32 = Color32::from_rgb(0xbf, 0xf2, 0x3a);
const ACCENT_DEEP: Color32 = Color32::from_rgb(0x3f, 0x66, 0x0c);
const ON_ACCENT: Color32 = Color32::from_rgb(0x12, 0x16, 0x08);
const WARM: Color32 = Color32::from_rgb(0xff, 0xa9, 0x3d);
const HOT: Color32 = Color32::from_rgb(0xff, 0x55, 0x4a);

const RADIUS: u8 = 14;
const PAD: f32 = 16.0;

// --- Petits outils ----------------------------------------------------------------

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Rapproche `current` de `target` de façon fluide, indépendamment du framerate.
fn approach(current: f32, target: f32, speed: f32, dt: f32) -> f32 {
    target + (current - target) * (-speed * dt).exp()
}

fn text(p: &egui::Painter, pos: Pos2, align: Align2, s: &str, size: f32, color: Color32) {
    p.text(pos, align, s, FontId::proportional(size), color);
}

fn mono(p: &egui::Painter, pos: Pos2, align: Align2, s: &str, size: f32, color: Color32) {
    p.text(pos, align, s, FontId::monospace(size), color);
}

/// Dégradé vertical dans un rectangle (sans arrondi).
fn vgradient(p: &egui::Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    p.add(Shape::mesh(mesh));
}

/// Halo doux : dégradé radial (maillage en éventail, couleur qui s'efface vers le bord).
fn glow(p: &egui::Painter, center: Pos2, radius: f32, color: Color32, strength: f32) {
    let alpha = (strength * 0.35).clamp(0.0, 1.0);
    if alpha <= 0.002 {
        return;
    }
    // Trois anneaux : centre, mi-chemin, bord transparent, pour une chute douce.
    let rings = [(0.0, alpha), (0.45, alpha * 0.4), (1.0, 0.0)];
    let segments = 48;
    let mut mesh = egui::Mesh::default();
    for (ring, &(r, a)) in rings.iter().enumerate() {
        let c = color.gamma_multiply(a);
        let count = if ring == 0 { 1 } else { segments };
        for k in 0..count {
            let t = k as f32 / segments as f32 * 2.0 * PI;
            mesh.colored_vertex(center + Vec2::new(t.cos(), t.sin()) * radius * r, c);
        }
    }
    let ring_start = |ring: u32| if ring == 0 { 0 } else { 1 + (ring - 1) * segments };
    for k in 0..segments {
        let next = (k + 1) % segments;
        // Éventail central.
        mesh.add_triangle(0, ring_start(1) + k, ring_start(1) + next);
        // Couronne extérieure.
        let (a0, a1, b0, b1) = (ring_start(1) + k, ring_start(1) + next, ring_start(2) + k, ring_start(2) + next);
        mesh.add_triangle(a0, b0, b1);
        mesh.add_triangle(a0, b1, a1);
    }
    p.add(Shape::mesh(mesh));
}

/// Réserve une carte et dessine son fond. La bordure s'éclaircit au survol.
fn card(ui: &mut egui::Ui, height: f32, title: Option<&str>) -> Rect {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let hover = ui.ctx().animate_bool_with_time(response.id.with("hover"), response.contains_pointer(), 0.2);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(RADIUS), CARD);
    p.rect_stroke(
        rect,
        CornerRadius::same(RADIUS),
        Stroke::new(1.0, mix(CARD_BORDER, CARD_BORDER_HOVER, hover)),
        StrokeKind::Inside,
    );
    if let Some(t) = title {
        text(p, rect.left_top() + Vec2::new(PAD, 15.0), Align2::LEFT_TOP, t, 13.0, MUTED);
    }
    rect
}

/// Arc de cercle (angles en radians, 0 = midi, sens horaire) avec bouts arrondis.
/// La couleur passe de `from_color` à `to_color` le long de l'arc.
#[allow(clippy::too_many_arguments)]
fn arc(p: &egui::Painter, center: Pos2, radius: f32, from: f32, to: f32, width: f32, from_color: Color32, to_color: Color32) {
    let steps = ((((to - from).abs()) / (PI / 40.0)).ceil() as usize).max(2);
    let point = |t: f32| center + Vec2::new(t.sin(), -t.cos()) * radius;
    for i in 0..steps {
        let (t0, t1) = (i as f32 / steps as f32, (i + 1) as f32 / steps as f32);
        let color = mix(from_color, to_color, t1);
        p.line_segment([point(lerp(from, to, t0)), point(lerp(from, to, t1))], Stroke::new(width, color));
    }
    p.circle_filled(point(from), width / 2.0, from_color);
    p.circle_filled(point(to), width / 2.0, to_color);
}

/// Barre horizontale arrondie remplie à `frac`.
fn hbar(p: &egui::Painter, rect: Rect, frac: f32, color: Color32) {
    let r = CornerRadius::same((rect.height() / 2.0) as u8);
    p.rect_filled(rect, r, TRACK);
    let frac = frac.clamp(0.0, 1.0);
    if frac > 0.005 {
        let w = (rect.width() * frac).max(rect.height());
        p.rect_filled(Rect::from_min_size(rect.min, Vec2::new(w, rect.height())), r, color);
    }
}

fn db_frac(db: f32, range_db: f32) -> f32 {
    ((db + range_db) / range_db).clamp(0.0, 1.0)
}

/// Vumètre de sortie : vert jusqu'à −6 dBFS, orange jusqu'à −1, rouge au-delà.
fn level_meter(p: &egui::Painter, rect: Rect, db: f32, range_db: f32) {
    hbar(p, rect, 0.0, TRACK);
    let zones = [(-range_db, -6.0, ACCENT), (-6.0, -1.0, WARM), (-1.0, 0.0, HOT)];
    // Du plus chaud au plus froid : chaque zone recouvre le début de la suivante.
    for (from, to, color) in zones.iter().rev() {
        if db > *from {
            let end = db_frac(db.min(*to), range_db);
            hbar(p, Rect::from_min_size(rect.min, Vec2::new(rect.width() * end, rect.height())), 1.0, *color);
        }
    }
}

// --- Widgets ------------------------------------------------------------------------

/// Sélecteur à plusieurs positions avec curseur glissant.
/// `selected` = None : aucun choix actif (le curseur s'efface).
fn segmented(ui: &mut egui::Ui, id: Id, size: Vec2, labels: &[&str], selected: Option<usize>) -> Option<usize> {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let ctx = ui.ctx().clone();
    let p = ui.painter_at(rect);
    let n = labels.len() as f32;
    let seg_w = size.x / n;
    p.rect_filled(rect, CornerRadius::same((size.y / 2.0) as u8), SURFACE);

    let pos = ctx.animate_value_with_time(id.with("pos"), selected.unwrap_or(0) as f32, 0.22);
    let visible = ctx.animate_bool_with_time(id.with("vis"), selected.is_some(), 0.2);
    if visible > 0.0 {
        let thumb = Rect::from_min_size(rect.min + Vec2::new(pos * seg_w, 0.0), Vec2::new(seg_w, size.y)).shrink(3.0);
        let r = CornerRadius::same(((size.y - 6.0) / 2.0) as u8);
        p.rect_filled(thumb, r, ACCENT.gamma_multiply(visible));
    }

    let hovered = response.hover_pos().map(|h| ((h.x - rect.left()) / seg_w).floor() as usize);
    for (i, label) in labels.iter().enumerate() {
        // Le texte passe en sombre quand le curseur est dessous.
        let under = (1.0 - (pos - i as f32).abs()).clamp(0.0, 1.0) * visible;
        let base = if hovered == Some(i) { TEXT } else { MUTED };
        let c = Pos2::new(rect.left() + seg_w * (i as f32 + 0.5), rect.center().y);
        text(&p, c, Align2::CENTER_CENTER, label, 13.5, mix(base, ON_ACCENT, under));
    }
    if response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        let x = response.interact_pointer_pos()?.x;
        return Some((((x - rect.left()) / seg_w) as usize).min(labels.len() - 1));
    }
    None
}

/// Bouton en forme de pilule, avec transition de couleur au survol.
fn pill_button(ui: &mut egui::Ui, label: &str, width: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(response.id, response.hovered(), 0.15);
    let press = if response.is_pointer_button_down_on() { 1.0 } else { 0.0 };
    let p = ui.painter_at(rect);
    p.rect_filled(rect.shrink(press), CornerRadius::same(16), mix(SURFACE, TRACK, hover));
    text(&p, rect.center(), Align2::CENTER_CENTER, label, 13.0, TEXT);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// Interrupteur animé. Renvoie true s'il a été basculé.
fn toggle(ui: &mut egui::Ui, on: &mut bool) -> bool {
    let size = Vec2::new(40.0, 22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    let t = ease_out_cubic(ui.ctx().animate_bool_with_time(response.id, *on, 0.18));
    let p = ui.painter_at(rect.expand(2.0));
    p.rect_filled(rect, CornerRadius::same(11), mix(TRACK, ACCENT, t));
    let x = lerp(rect.left() + 11.0, rect.right() - 11.0, t);
    p.circle_filled(Pos2::new(x, rect.center().y), 8.0, mix(MUTED, ON_ACCENT, t));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

/// Bouton marche / arrêt rond, avec un halo qui pulse au niveau de sortie.
fn power_button(ui: &mut egui::Ui, on: bool, level: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::click());
    let ctx = ui.ctx().clone();
    let t = ease_out_cubic(ctx.animate_bool_with_time(response.id, on, 0.3));
    let hover = ctx.animate_bool_with_time(response.id.with("h"), response.hovered(), 0.15);
    let p = ui.painter_at(rect.expand(18.0));
    let c = rect.center();
    if t > 0.0 {
        glow(&p, c, 34.0 + 10.0 * level, ACCENT, t * (0.6 + 1.4 * level));
    }
    p.circle_filled(c, 19.0 + hover, mix(SURFACE, ACCENT, t));
    let ink = mix(MUTED, ON_ACCENT, t);
    // Pictogramme « power » : arc ouvert en haut + trait vertical.
    arc(&p, c, 8.0, 0.75, 2.0 * PI - 0.75, 2.2, ink, ink);
    p.line_segment([c - Vec2::new(0.0, 10.0), c - Vec2::new(0.0, 2.0)], Stroke::new(2.2, ink));
    if response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// Bouton de barre de titre (réduire / fermer), dessiné à la main.
fn window_button(ui: &mut egui::Ui, close: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(response.id, response.hovered(), 0.12);
    let p = ui.painter_at(rect);
    let fill = if close { HOT } else { TRACK };
    p.rect_filled(rect, CornerRadius::same(8), fill.gamma_multiply(hover));
    let ink = mix(MUTED, if close { Color32::WHITE } else { TEXT }, hover);
    let c = rect.center();
    let stroke = Stroke::new(1.6, ink);
    if close {
        let d = 4.5;
        p.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], stroke);
        p.line_segment([c + Vec2::new(-d, d), c + Vec2::new(d, -d)], stroke);
    } else {
        p.line_segment([c + Vec2::new(-5.0, 0.0), c + Vec2::new(5.0, 0.0)], stroke);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

// --- Potard en anneau --------------------------------------------------------------

struct KnobSpec {
    label: &'static str,
    min: f32,
    max: f32,
    /// Valeur à partir de laquelle l'arc est tracé (0 pour un réglage ±, min sinon).
    origin: f32,
    format: fn(f32) -> String,
    field: fn(&mut Settings) -> &mut f32,
}

const KNOBS: [KnobSpec; 7] = [
    KnobSpec { label: "Drive", min: -12.0, max: 12.0, origin: 0.0, format: |v| format!("{v:+.1} dB"), field: |s| &mut s.drive_db },
    KnobSpec { label: "Graves", min: -6.0, max: 12.0, origin: 0.0, format: |v| format!("{v:+.1} dB"), field: |s| &mut s.bass_db },
    KnobSpec { label: "Aigus", min: -6.0, max: 12.0, origin: 0.0, format: |v| format!("{v:+.1} dB"), field: |s| &mut s.treble_db },
    KnobSpec { label: "Compression", min: 0.0, max: 1.0, origin: 0.0, format: |v| format!("{:.0} %", v * 100.0), field: |s| &mut s.compression },
    KnobSpec { label: "Clipper", min: 0.0, max: 1.0, origin: 0.0, format: |v| format!("{:.0} %", v * 100.0), field: |s| &mut s.clip },
    KnobSpec { label: "Stéréo", min: 0.0, max: 1.6, origin: 1.0, format: |v| format!("{:.0} %", v * 100.0), field: |s| &mut s.width },
    KnobSpec { label: "Volume", min: -18.0, max: 0.0, origin: -18.0, format: |v| format!("{v:.1} dB"), field: |s| &mut s.out_db },
];

const KNOB_SIZE: Vec2 = Vec2::new(84.0, 112.0);

/// Glisser verticalement pour régler, Maj pour le réglage fin, double-clic pour
/// revenir à la valeur du preset. `shown` est la valeur affichée (animée).
fn knob(ui: &mut egui::Ui, value: &mut f32, shown: &mut f32, default: f32, spec: &KnobSpec, dt: f32) -> bool {
    let (rect, response) = ui.allocate_exact_size(KNOB_SIZE, Sense::click_and_drag());
    let ctx = ui.ctx().clone();
    let mut changed = false;
    if response.dragged() {
        let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
        let span = spec.max - spec.min;
        *value = (*value - response.drag_delta().y * span / 200.0 * fine).clamp(spec.min, spec.max);
        changed = true;
    }
    if response.double_clicked() {
        *value = default;
        changed = true;
    }
    // Suit la souris instantanément, glisse en douceur sinon (changement de preset).
    *shown = if response.dragged() { *value } else { approach(*shown, *value, 14.0, dt) };

    let active = response.hovered() || response.dragged();
    let hover = ctx.animate_bool_with_time(response.id, active, 0.15);
    if active {
        ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }

    let p = ui.painter_at(rect.expand(8.0));
    let center = Pos2::new(rect.center().x, rect.top() + 38.0);
    let angle = |v: f32| (-135.0 + 270.0 * (v - spec.min) / (spec.max - spec.min)) * PI / 180.0;
    let radius = 31.0;

    arc(&p, center, radius, angle(spec.min), angle(spec.max), 5.0, TRACK, TRACK);
    let (a, b) = (angle(spec.origin), angle(*shown));
    if (a - b).abs() > 0.01 {
        let width = 5.0 + hover;
        arc(&p, center, radius, a, b, width + 7.0, ACCENT.gamma_multiply(0.06 + 0.06 * hover), ACCENT.gamma_multiply(0.1 + 0.1 * hover));
        arc(&p, center, radius, a, b, width, ACCENT_DEEP, ACCENT);
    }

    // Disque central et repère.
    let disc = 23.0 + hover;
    p.circle_filled(center + Vec2::new(0.0, 2.0), disc, Color32::from_black_alpha(90));
    p.circle_filled(center, disc, mix(SURFACE, TRACK, hover));
    p.circle_stroke(center, disc, Stroke::new(1.0, CARD_BORDER_HOVER));
    let dir = Vec2::new(b.sin(), -b.cos());
    p.line_segment([center + dir * (disc - 10.0), center + dir * (disc - 4.0)], Stroke::new(2.5, mix(TEXT, ACCENT, hover)));

    text(&p, Pos2::new(rect.center().x, rect.top() + 80.0), Align2::CENTER_TOP, spec.label, 12.5, TEXT);
    mono(&p, Pos2::new(rect.center().x, rect.top() + 97.0), Align2::CENTER_TOP, &(spec.format)(*shown), 10.5, mix(MUTED, ACCENT, hover));
    changed
}

// --- Application ------------------------------------------------------------------

pub struct RadioApp<'a> {
    core: &'a mut Core,
    // Vumètres affichés (avec retombée).
    out_db: [f32; 2],
    gr_db: [f32; COMP_BANDS + 1],
    agc_db: f32,
    spectrum: [f32; SPECTRUM_BANDS],
    peak_hold: [f32; SPECTRUM_BANDS],
    /// Énergie des graves, lissée : fait respirer le halo d'ambiance.
    bass_energy: f32,
    /// Valeurs affichées des potards (animées vers les vraies valeurs).
    knob_shown: [f32; KNOBS.len()],
    time: f32,
    demo: bool,
}

impl<'a> RadioApp<'a> {
    pub fn new(cc: &eframe::CreationContext<'_>, core: &'a mut Core) -> Self {
        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = BG;
        style.visuals.selection.bg_fill = ACCENT_DEEP;
        style.visuals.widgets.inactive.bg_fill = SURFACE;
        style.visuals.widgets.inactive.weak_bg_fill = SURFACE;
        style.visuals.widgets.hovered.weak_bg_fill = TRACK;
        for w in [&mut style.visuals.widgets.inactive, &mut style.visuals.widgets.hovered, &mut style.visuals.widgets.active] {
            w.corner_radius = CornerRadius::same(8);
        }
        style.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        cc.egui_ctx.set_global_style(style);

        let mut s = core.settings;
        let knob_shown = std::array::from_fn(|i| *(KNOBS[i].field)(&mut s));
        Self {
            core,
            out_db: [-60.0; 2],
            gr_db: [0.0; COMP_BANDS + 1],
            agc_db: 0.0,
            spectrum: [0.0; SPECTRUM_BANDS],
            peak_hold: [0.0; SPECTRUM_BANDS],
            bass_energy: 0.0,
            knob_shown,
            time: 0.0,
            demo: std::env::var_os("RADIO_FX_DEMO").is_some(),
        }
    }

    /// Mode démo (RADIO_FX_DEMO) : anime les vumètres sans audio.
    fn feed_demo_meters(&self) {
        let m = &self.core.meters;
        let t = self.time;
        let beat = (1.0 - (t * 2.1).fract()).powi(3);
        m.out_peak_l.set(0.5 + 0.4 * beat);
        m.out_peak_r.set(0.45 + 0.42 * beat);
        for (i, g) in m.gr.iter().enumerate() {
            g.set([6.0 * beat + 2.0, 4.0 + beat, 3.5, 4.5 + (t * 3.0).sin(), 2.5, 1.2 * beat][i]);
        }
        m.agc_gain_db.set(3.2 + 0.3 * (t * 0.5).sin());
        for (i, s) in m.spectrum.iter().enumerate() {
            let f = i as f32 / SPECTRUM_BANDS as f32;
            let wobble = 0.5 + 0.5 * (t * 3.0 + i as f32 * 1.3).sin();
            let slope = 0.25 * (1.0 - f * 0.9) * (0.5 + 0.5 * wobble);
            s.set(slope * if i < 4 { 0.5 + 0.8 * beat } else { 1.0 });
        }
    }

    fn update_meters(&mut self, dt: f32) {
        if self.demo && !self.core.running() {
            self.feed_demo_meters();
        }
        let m = self.core.meters.clone();
        let fall = 30.0 * dt; // dB par seconde de retombée
        for (shown, p) in self.out_db.iter_mut().zip([m.out_peak_l.take(), m.out_peak_r.take()]) {
            *shown = lin_to_db(p).max(*shown - fall).max(-60.0);
        }
        for (shown, g) in self.gr_db.iter_mut().zip(&m.gr) {
            *shown = g.take().max(*shown - fall * 0.6).max(0.0);
        }
        self.agc_db = approach(self.agc_db, m.agc_gain_db.get(), 6.0, dt);
        for i in 0..SPECTRUM_BANDS {
            let v = db_frac(lin_to_db(m.spectrum[i].take()), 48.0);
            self.spectrum[i] = v.max(self.spectrum[i] - 1.6 * dt);
            self.peak_hold[i] = self.spectrum[i].max(self.peak_hold[i] - 0.35 * dt);
        }
        let bass = self.spectrum[..4].iter().sum::<f32>() / 4.0;
        self.bass_energy = approach(self.bass_energy, bass, if bass > self.bass_energy { 30.0 } else { 4.0 }, dt);
    }

    fn handle_platform_events(&mut self, ctx: &egui::Context) {
        loop {
            let Some(event) = self.core.platform.as_ref().and_then(|p| p.poll()) else { return };
            match event {
                PlatformEvent::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                PlatformEvent::ToggleRadio => self.core.toggle_radio(),
                PlatformEvent::Quit => {
                    self.core.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    /// Opacité d'apparition d'une section : les cartes arrivent l'une après l'autre.
    fn reveal(&self, index: usize) -> f32 {
        ease_out_cubic((self.time - 0.05 - index as f32 * 0.07) / 0.35)
    }

    fn output_level(&self) -> f32 {
        db_frac(self.out_db[0].max(self.out_db[1]), 36.0)
    }

    // --- Sections ---------------------------------------------------------------

    fn draw_header(&mut self, ui: &mut egui::Ui) {
        // Toute la barre sert à déplacer la fenêtre (les boutons dessinés ensuite
        // passent devant et gardent leurs clics).
        let (rect, drag) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::click_and_drag());
        if drag.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let p = ui.painter();

        // Logo : petite forme d'onde qui danse avec le spectre.
        let live = self.core.running() || self.demo;
        let base = Pos2::new(rect.left() + 2.0, rect.center().y);
        for i in 0..6 {
            let idle = [0.35, 0.65, 1.0, 0.5, 0.75, 0.25][i];
            let h = 26.0 * if live { self.spectrum[i * 3].max(0.15) } else { idle };
            p.rect_filled(
                Rect::from_center_size(Pos2::new(base.x + 1.5 + i as f32 * 5.0, base.y), Vec2::new(3.0, h.max(4.0))),
                CornerRadius::same(2),
                ACCENT,
            );
        }
        p.text(Pos2::new(rect.left() + 40.0, rect.center().y), Align2::LEFT_CENTER, "radio fx", FontId::proportional(22.0), TEXT);

        // Pastille d'état.
        let running = self.core.running();
        let (label, color) = match (&self.core.engine, self.core.settings.radio_on) {
            (None, _) => ("Arrêté".to_string(), MUTED),
            (Some(e), true) if e.in_rate != e.out_rate => (
                format!("En direct · {:.1} → {:.1} kHz", e.in_rate as f32 / 1000.0, e.out_rate as f32 / 1000.0),
                ACCENT,
            ),
            (Some(e), true) => (format!("En direct · {:.1} kHz", e.in_rate as f32 / 1000.0), ACCENT),
            (Some(_), false) => ("Son original".to_string(), WARM),
        };
        let galley = p.layout_no_wrap(label, FontId::proportional(12.5), TEXT);
        let pill = Rect::from_min_size(
            Pos2::new(rect.left() + 150.0, rect.center().y - 13.0),
            Vec2::new(galley.size().x + 40.0, 26.0),
        );
        p.rect_filled(pill, CornerRadius::same(13), SURFACE);
        let dot = pill.left_center() + Vec2::new(14.0, 0.0);
        if running {
            // Onde qui s'étend depuis le point, comme un signal radio.
            let wave = (self.time * 0.8).fract();
            p.circle_stroke(dot, 4.0 + 8.0 * wave, Stroke::new(1.5, color.gamma_multiply(1.0 - wave)));
        }
        p.circle_filled(dot, 4.0, color);
        p.galley(pill.left_center() + Vec2::new(26.0, -galley.size().y / 2.0), galley, TEXT);

        // À droite : marche / arrêt, puis réduire et fermer.
        let mut right = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(Pos2::new(rect.right() - 120.0, rect.top()), rect.right_bottom()))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        right.spacing_mut().item_spacing.x = 6.0;
        let level = self.output_level();
        if power_button(&mut right, running, level)
            .on_hover_text(if running { "Arrêter" } else { "Démarrer" })
            .clicked()
        {
            if running {
                self.core.stop();
            } else {
                self.core.start();
            }
        }
        right.add_space(8.0);
        if window_button(&mut right, false).on_hover_text("Réduire").clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        let close_hint = if platform::SUPPORTS_TRAY && self.core.platform.is_some() {
            "Fermer (Radio FX reste actif dans la zone de notification)"
        } else {
            "Fermer"
        };
        if window_button(&mut right, true).on_hover_text(close_hint).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn draw_monitor(&mut self, ui: &mut egui::Ui) {
        let rect = card(ui, 214.0, None);
        let inner = rect.shrink(PAD);
        let ctx = ui.ctx().clone();
        let radio = ease_out_cubic(ctx.animate_bool_with_time(Id::NULL.with("radio_anim"), self.core.settings.radio_on, 0.35));

        // Sélecteur original / radio.
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(inner.min, Vec2::new(220.0, 40.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        let current = Some(self.core.settings.radio_on as usize);
        if let Some(i) = segmented(&mut child, Id::NULL.with("mode"), Vec2::new(220.0, 40.0), &["Original", "Radio"], current) {
            let mut s = self.core.settings;
            s.radio_on = i == 1;
            self.core.set_settings(s);
        }

        let p = ui.painter();

        // Message d'état ou chemin audio.
        let (msg, color) = if !self.core.status.is_empty() {
            (self.core.status.clone(), WARM)
        } else {
            let src = self.core.sel_in.map_or("—", |i| self.core.inputs[i].name.as_str());
            let dst = self.core.sel_out.map_or("—", |i| self.core.outputs[i].name.as_str());
            (format!("{src}  →  {dst}"), MUTED)
        };
        let galley = p.layout(msg, FontId::proportional(12.0), color, 220.0);
        p.galley(inner.min + Vec2::new(0.0, 54.0), galley, color);

        // Niveaux de sortie L / R.
        text(p, Pos2::new(inner.left(), inner.bottom() - 54.0), Align2::LEFT_CENTER, "Niveau de sortie", 12.0, MUTED);
        for (i, ch) in ["L", "R"].iter().enumerate() {
            let y = inner.bottom() - 30.0 + i as f32 * 20.0;
            text(p, Pos2::new(inner.left(), y), Align2::LEFT_CENTER, ch, 12.0, MUTED);
            let bar = Rect::from_min_size(Pos2::new(inner.left() + 16.0, y - 3.0), Vec2::new(150.0, 6.0));
            level_meter(p, bar, self.out_db[i], 48.0);
            let v = if self.out_db[i] <= -59.0 { "−∞".to_string() } else { format!("{:.1}", self.out_db[i]) };
            mono(p, Pos2::new(inner.left() + 220.0, y), Align2::RIGHT_CENTER, &v, 11.0, MUTED);
        }

        // Analyseur de spectre, avec reflet sous la ligne de base.
        let spec = Rect::from_min_max(Pos2::new(inner.left() + 250.0, inner.top()), inner.right_bottom());
        p.rect_filled(spec, CornerRadius::same(10), BG);
        let spec_p = p.with_clip_rect(spec.shrink(1.0));
        // Halo d'ambiance qui respire avec les graves.
        glow(&spec_p, Pos2::new(spec.center().x, spec.bottom() - 40.0), spec.width() * 0.55, ACCENT, radio * self.bass_energy * 1.6);

        let area = Rect::from_min_max(spec.min + Vec2::new(12.0, 12.0), Pos2::new(spec.right() - 12.0, spec.bottom() - 46.0));
        let gap = 4.0;
        let bw = (area.width() - gap * (SPECTRUM_BANDS as f32 - 1.0)) / SPECTRUM_BANDS as f32;
        let top = mix(MUTED, ACCENT, radio);
        let bottom = mix(TRACK, ACCENT_DEEP, radio);
        for i in 0..SPECTRUM_BANDS {
            let x = area.left() + i as f32 * (bw + gap);
            let h = (area.height() * self.spectrum[i]).max(3.0);
            let bar = Rect::from_min_max(Pos2::new(x, area.bottom() - h), Pos2::new(x + bw, area.bottom()));
            vgradient(&spec_p, bar, top, bottom);
            // Reflet : même barre, retournée et très atténuée.
            let refl = Rect::from_min_size(Pos2::new(x, area.bottom() + 2.0), Vec2::new(bw, (h * 0.35).min(26.0)));
            vgradient(&spec_p, refl, bottom.gamma_multiply(0.35), Color32::TRANSPARENT);
            if self.peak_hold[i] > 0.05 {
                let hold_y = area.bottom() - area.height() * self.peak_hold[i];
                spec_p.rect_filled(
                    Rect::from_min_size(Pos2::new(x, hold_y - 3.0), Vec2::new(bw, 2.0)),
                    CornerRadius::same(1),
                    TEXT.gamma_multiply(0.8),
                );
            }
        }
        // Repères de fréquence (bandes espacées en log de 40 Hz à 16 kHz).
        for (label, hz) in [("60", 60.0f32), ("250", 250.0), ("1k", 1000.0), ("4k", 4000.0), ("16k", 16000.0)] {
            let f = (hz / 40.0).ln() / (16000.0f32 / 40.0).ln();
            let x = area.left() + bw / 2.0 + (area.width() - bw) * f;
            mono(&spec_p, Pos2::new(x, spec.bottom() - 6.0), Align2::CENTER_BOTTOM, label, 9.5, MUTED);
        }
    }

    fn draw_knobs(&mut self, ui: &mut egui::Ui, dt: f32) {
        let rect = card(ui, 176.0, Some("Traitement"));

        // Presets, en haut à droite de la carte.
        let preset_w = 270.0;
        let mut corner = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(Pos2::new(rect.right() - PAD - preset_w, rect.top() + 9.0), Vec2::new(preset_w, 30.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        let names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
        let current = self.core.settings.matching_preset();
        if let Some(i) = segmented(&mut corner, Id::NULL.with("preset"), Vec2::new(preset_w, 30.0), &names, current) {
            let s = self.core.settings.with_preset(&PRESETS[i]);
            self.core.set_settings(s);
        }
        if current.is_none() {
            text(ui.painter(), Pos2::new(rect.right() - PAD - preset_w - 12.0, rect.top() + 24.0), Align2::RIGHT_CENTER, "Perso", 12.0, MUTED);
        }

        let area = Rect::from_min_max(rect.left_top() + Vec2::new(PAD, 50.0), rect.right_bottom() - Vec2::new(PAD, 8.0));
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(area)
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        row.spacing_mut().item_spacing.x = ((area.width() - KNOB_SIZE.x * KNOBS.len() as f32) / (KNOBS.len() - 1) as f32).max(0.0);

        // Double-clic : valeur du preset actif (ou du preset par défaut).
        let reference = self.core.settings.with_preset(&PRESETS[current.unwrap_or(crate::params::DEFAULT_PRESET)]);
        let mut s = self.core.settings;
        let mut changed = false;
        for (i, spec) in KNOBS.iter().enumerate() {
            let mut r = reference;
            let default = if spec.label == "Volume" { 0.0 } else { *(spec.field)(&mut r) };
            changed |= knob(&mut row, (spec.field)(&mut s), &mut self.knob_shown[i], default, spec, dt);
        }
        if changed {
            self.core.set_settings(s);
        }
    }

    fn draw_dynamics(&mut self, ui: &mut egui::Ui) {
        let rect = card(ui, 144.0, Some("Réduction de gain"));

        // AGC : interrupteur + gain actuel, en haut à droite.
        let mut corner = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(Pos2::new(rect.right() - PAD - 40.0, rect.top() + 12.0), Vec2::new(40.0, 22.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        let mut agc = self.core.settings.agc;
        if toggle(&mut corner, &mut agc) {
            let mut s = self.core.settings;
            s.agc = agc;
            self.core.set_settings(s);
        }
        let p = ui.painter();
        let agc_label = if agc { format!("Volume auto  {:+.1} dB", self.agc_db) } else { "Volume auto".to_string() };
        text(p, Pos2::new(rect.right() - PAD - 52.0, rect.top() + 23.0), Align2::RIGHT_CENTER, &agc_label, 12.5, if agc { TEXT } else { MUTED });

        let labels = ["Graves", "Bas-médiums", "Médiums", "Présence", "Aigus", "Limiteur"];
        let area = Rect::from_min_max(rect.left_top() + Vec2::new(PAD, 50.0), rect.right_bottom() - Vec2::new(PAD, 12.0));
        let col_gap = 28.0;
        let col_w = (area.width() - col_gap) / 2.0;
        for (i, label) in labels.iter().enumerate() {
            let x = area.left() + (i / 3) as f32 * (col_w + col_gap);
            let y = area.top() + (i % 3) as f32 * 28.0 + 6.0;
            let color = if i == COMP_BANDS { HOT } else { WARM };
            text(p, Pos2::new(x, y), Align2::LEFT_CENTER, label, 12.5, TEXT);
            let bar = Rect::from_min_size(Pos2::new(x + 92.0, y - 3.0), Vec2::new(col_w - 92.0 - 62.0, 6.0));
            hbar(p, bar, self.gr_db[i] / 12.0, color);
            mono(p, Pos2::new(x + col_w, y), Align2::RIGHT_CENTER, &format!("−{:.1} dB", self.gr_db[i]), 11.0, MUTED);
        }
    }

    fn draw_settings(&mut self, ui: &mut egui::Ui) {
        let id = Id::NULL.with("settings_panel");
        let open_by_default = self.core.sel_in.is_none();
        let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, open_by_default);
        let label = if state.is_open() { "Masquer les réglages" } else { "Réglages" };
        if pill_button(ui, label, 170.0).clicked() {
            state.toggle(ui);
        }
        state.show_body_unindented(ui, |ui| {
            let mut restart = false;
            egui::Frame::new()
                .fill(CARD)
                .stroke(Stroke::new(1.0, CARD_BORDER))
                .corner_radius(CornerRadius::same(RADIUS))
                .inner_margin(PAD)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 10.0;
                    egui::Grid::new("devices").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                        let core = &mut *self.core;
                        ui.label(egui::RichText::new("Entrée").color(MUTED));
                        let current = core.sel_in.map_or_else(|| "—".into(), |i| core.inputs[i].name.clone());
                        egui::ComboBox::from_id_salt("input").width(400.0).selected_text(current).show_ui(ui, |ui| {
                            for (i, d) in core.inputs.iter().enumerate() {
                                restart |= ui.selectable_value(&mut core.sel_in, Some(i), &d.name).changed();
                            }
                        });
                        ui.end_row();

                        ui.label(egui::RichText::new("Sortie").color(MUTED));
                        let current = core.sel_out.map_or_else(|| "—".into(), |i| core.outputs[i].name.clone());
                        egui::ComboBox::from_id_salt("output").width(400.0).selected_text(current).show_ui(ui, |ui| {
                            for (i, d) in core.outputs.iter().enumerate() {
                                restart |= ui.selectable_value(&mut core.sel_out, Some(i), &d.name).changed();
                            }
                        });
                        ui.end_row();
                    });
                    if pill_button(ui, "Actualiser la liste", 160.0).clicked() {
                        self.core.refresh_devices();
                        restart = true;
                    }

                    if platform::SUPPORTS_TRAY {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let mut on = self.core.autostart;
                            if toggle(ui, &mut on) {
                                self.core.set_autostart(on);
                            }
                            ui.label(egui::RichText::new("Lancer avec Windows (dans la zone de notification)").color(TEXT));
                        });
                        ui.label(
                            egui::RichText::new(format!(
                                "{} bascule entre Original et Radio, même fenêtre fermée. Fermer la fenêtre laisse \
                                 Radio FX actif dans la zone de notification.",
                                platform::HOTKEY_LABEL
                            ))
                            .color(MUTED)
                            .size(12.0),
                        );
                        if pill_button(ui, "Quitter Radio FX", 160.0).clicked() {
                            self.core.quit = true;
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                });
            if restart {
                self.core.start();
            }
        });
    }
}

impl eframe::App for RadioApp<'_> {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        self.time += dt;
        self.handle_platform_events(&ctx);
        self.core.check_engine();
        self.core.save_if_due();
        self.update_meters(dt);
        // 60 images/s quand le son tourne, 30 sinon.
        let live = self.core.running() || self.demo;
        ctx.request_repaint_after(Duration::from_millis(if live { 16 } else { 33 }));

        let full = ui.max_rect();
        let window_radius = CornerRadius::same(12);
        ui.painter().rect_filled(full, window_radius, BG);
        ui.painter().rect_stroke(full, window_radius, Stroke::new(1.0, CARD_BORDER), StrokeKind::Inside);

        // En-tête fixe : il sert aussi de barre de titre, il ne doit pas défiler.
        let header_opacity = self.reveal(0);
        egui::Frame::NONE.inner_margin(egui::Margin { left: 20, right: 14, top: 12, bottom: 0 }).show(ui, |ui| {
            ui.multiply_opacity(header_opacity);
            self.draw_header(ui);
        });

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::NONE.inner_margin(egui::Margin { left: 20, right: 20, top: 8, bottom: 20 }).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;
                let sections: [fn(&mut Self, &mut egui::Ui, f32); 4] = [
                    |a, ui, _| a.draw_monitor(ui),
                    |a, ui, dt| a.draw_knobs(ui, dt),
                    |a, ui, _| a.draw_dynamics(ui),
                    |a, ui, _| a.draw_settings(ui),
                ];
                for (i, section) in sections.iter().enumerate() {
                    let opacity = self.reveal(i + 1);
                    ui.scope(|ui| {
                        ui.multiply_opacity(opacity);
                        section(self, ui, dt);
                    });
                }
            });
        });

        // Redimensionnement : bord du bas et coin bas-droit (plus de bordure système).
        let grip = Rect::from_min_max(full.right_bottom() - Vec2::splat(18.0), full.right_bottom());
        let bottom = Rect::from_min_max(Pos2::new(full.left() + 12.0, full.bottom() - 5.0), Pos2::new(grip.left(), full.bottom()));
        for (zone, dir, cursor, name) in [
            (grip, egui::ResizeDirection::SouthEast, egui::CursorIcon::ResizeSouthEast, "resize_se"),
            (bottom, egui::ResizeDirection::South, egui::CursorIcon::ResizeVertical, "resize_s"),
        ] {
            let r = ui.interact(zone, Id::NULL.with(name), Sense::drag());
            if r.hovered() || r.dragged() {
                ctx.set_cursor_icon(cursor);
            }
            if r.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
        // Trois points discrets dans le coin.
        for (dx, dy) in [(6.0, 12.0), (12.0, 6.0), (12.0, 12.0)] {
            ui.painter().circle_filled(grip.left_top() + Vec2::new(dx - 3.0, dy - 3.0), 1.2, MUTED.gamma_multiply(0.6));
        }
    }
}
