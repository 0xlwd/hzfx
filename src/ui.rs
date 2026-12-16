//! Interface : thème sombre, cartes arrondies, potards en anneau, accent vert citron.

use std::f32::consts::PI;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
    Vec2,
};

use crate::audio::{self, DeviceEntry, Engine};
use crate::dsp::dynamics::lin_to_db;
use crate::params::{Meters, Params, SPECTRUM_BANDS};

// --- Palette -----------------------------------------------------------------

const BG: Color32 = Color32::from_rgb(0x0d, 0x0e, 0x10);
const CARD: Color32 = Color32::from_rgb(0x16, 0x18, 0x1b);
const CARD_BORDER: Color32 = Color32::from_rgb(0x24, 0x27, 0x2c);
const SURFACE: Color32 = Color32::from_rgb(0x1f, 0x22, 0x26);
const TRACK: Color32 = Color32::from_rgb(0x2a, 0x2e, 0x34);
const TEXT: Color32 = Color32::from_rgb(0xec, 0xee, 0xf1);
const MUTED: Color32 = Color32::from_rgb(0x84, 0x8b, 0x95);
const ACCENT: Color32 = Color32::from_rgb(0xbf, 0xf2, 0x3a);
const ACCENT_DEEP: Color32 = Color32::from_rgb(0x4e, 0x7a, 0x12);
const ON_ACCENT: Color32 = Color32::from_rgb(0x12, 0x16, 0x08);
const WARM: Color32 = Color32::from_rgb(0xff, 0xa9, 0x3d);
const HOT: Color32 = Color32::from_rgb(0xff, 0x55, 0x4a);

const RADIUS: u8 = 14;
const PAD: f32 = 16.0;

// --- Outils de dessin ------------------------------------------------------------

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

/// Réserve une carte de la hauteur donnée et dessine son fond.
fn card(ui: &mut egui::Ui, height: f32, title: Option<&str>) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(RADIUS), CARD);
    p.rect_stroke(rect, CornerRadius::same(RADIUS), Stroke::new(1.0, CARD_BORDER), StrokeKind::Inside);
    if let Some(t) = title {
        text(p, rect.left_top() + Vec2::new(PAD, 14.0), Align2::LEFT_TOP, t, 13.0, MUTED);
    }
    rect
}

/// Arc de cercle (angles en radians, 0 = midi, sens horaire) avec bouts arrondis.
fn arc(p: &egui::Painter, center: Pos2, radius: f32, from: f32, to: f32, width: f32, color: Color32) {
    let (a, b) = if from <= to { (from, to) } else { (to, from) };
    let steps = (((b - a) / (PI / 48.0)).ceil() as usize).max(2);
    let point = |t: f32| center + Vec2::new(t.sin(), -t.cos()) * radius;
    let points: Vec<Pos2> = (0..=steps).map(|i| point(a + (b - a) * i as f32 / steps as f32)).collect();
    p.add(Shape::line(points, Stroke::new(width, color)));
    p.circle_filled(point(a), width / 2.0, color);
    p.circle_filled(point(b), width / 2.0, color);
}

/// Barre horizontale arrondie remplie à `frac`.
fn hbar(p: &egui::Painter, rect: Rect, frac: f32, color: Color32) {
    let r = CornerRadius::same((rect.height() / 2.0) as u8);
    p.rect_filled(rect, r, TRACK);
    let frac = frac.clamp(0.0, 1.0);
    if frac > 0.0 {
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
    // On dessine du plus chaud au plus froid, chaque zone recouvrant le début de la suivante.
    for (from, to, color) in zones.iter().rev() {
        if db > *from {
            let end = db_frac(db.min(*to), range_db);
            hbar(p, Rect::from_min_size(rect.min, Vec2::new(rect.width() * end, rect.height())), 1.0, *color);
        }
    }
}

// --- Potard en anneau --------------------------------------------------------------

struct KnobSpec {
    label: &'static str,
    min: f32,
    max: f32,
    default: f32,
    /// Valeur à partir de laquelle l'arc est tracé (0 pour un réglage ±, min sinon).
    origin: f32,
    format: fn(f32) -> String,
}

const KNOB_SIZE: Vec2 = Vec2::new(96.0, 118.0);

/// Glisser verticalement pour régler, Maj pour le réglage fin, double-clic pour réinitialiser.
fn knob(ui: &mut egui::Ui, value: &mut f32, spec: &KnobSpec) -> bool {
    let (rect, response) = ui.allocate_exact_size(KNOB_SIZE, Sense::click_and_drag());
    let mut changed = false;
    if response.dragged() {
        let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
        let span = spec.max - spec.min;
        *value = (*value - response.drag_delta().y * span / 200.0 * fine).clamp(spec.min, spec.max);
        changed = true;
    }
    if response.double_clicked() {
        *value = spec.default;
        changed = true;
    }
    let active = response.hovered() || response.dragged();
    if active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }

    let p = ui.painter_at(rect.expand(4.0));
    let center = Pos2::new(rect.center().x, rect.top() + 42.0);
    let angle = |v: f32| (-135.0 + 270.0 * (v - spec.min) / (spec.max - spec.min)) * PI / 180.0;
    let radius = 36.0;

    arc(&p, center, radius, angle(spec.min), angle(spec.max), 6.0, TRACK);
    let (a, b) = (angle(spec.origin), angle(*value));
    if (a - b).abs() > 0.01 {
        // Halo léger sous l'arc actif.
        arc(&p, center, radius, a, b, 12.0, ACCENT.gamma_multiply(0.12));
        arc(&p, center, radius, a, b, 6.0, ACCENT);
    }

    // Disque central et repère.
    p.circle_filled(center, 27.0, if active { TRACK } else { SURFACE });
    p.circle_stroke(center, 27.0, Stroke::new(1.0, CARD_BORDER));
    let dir = Vec2::new(b.sin(), -b.cos());
    p.line_segment([center + dir * 15.0, center + dir * 23.0], Stroke::new(2.5, TEXT));

    text(&p, Pos2::new(rect.center().x, rect.top() + 88.0), Align2::CENTER_TOP, spec.label, 13.0, TEXT);
    mono(&p, Pos2::new(rect.center().x, rect.top() + 105.0), Align2::CENTER_TOP, &(spec.format)(*value), 11.0, MUTED);
    changed
}

// --- Contrôles ----------------------------------------------------------------------

/// Sélecteur à deux positions. Renvoie Some(true) si la 2e option vient d'être choisie.
fn segmented(ui: &mut egui::Ui, size: Vec2, left: &str, right: &str, right_on: bool) -> Option<bool> {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter_at(rect);
    let r = CornerRadius::same((size.y / 2.0) as u8);
    p.rect_filled(rect, r, SURFACE);
    let half = Vec2::new(size.x / 2.0, size.y);
    let thumb = if right_on {
        Rect::from_min_size(rect.center_top(), half)
    } else {
        Rect::from_min_size(rect.min, half)
    }
    .shrink(3.0);
    p.rect_filled(thumb, CornerRadius::same(((size.y - 6.0) / 2.0) as u8), ACCENT);
    for (i, label) in [left, right].iter().enumerate() {
        let on = (i == 1) == right_on;
        let c = Pos2::new(rect.left() + half.x * (i as f32 + 0.5), rect.center().y);
        text(&p, c, Align2::CENTER_CENTER, label, 14.0, if on { ON_ACCENT } else { MUTED });
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        let pos = response.interact_pointer_pos()?;
        return Some(pos.x > rect.center().x);
    }
    None
}

/// Bouton discret en forme de pilule.
fn pill_button(ui: &mut egui::Ui, label: &str, width: f32, filled: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::click());
    let p = ui.painter_at(rect);
    let fill = match (filled, response.hovered()) {
        (true, _) => ACCENT,
        (false, true) => TRACK,
        (false, false) => SURFACE,
    };
    p.rect_filled(rect, CornerRadius::same(16), fill);
    text(&p, rect.center(), Align2::CENTER_CENTER, label, 13.0, if filled { ON_ACCENT } else { TEXT });
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// Bouton marche / arrêt rond.
fn power_button(ui: &mut egui::Ui, on: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::click());
    let p = ui.painter_at(rect.expand(6.0));
    let c = rect.center();
    if on {
        p.circle_filled(c, 23.0, ACCENT.gamma_multiply(0.15));
    }
    p.circle_filled(c, 19.0, if on { ACCENT } else { SURFACE });
    let ink = if on { ON_ACCENT } else { MUTED };
    // Pictogramme « power » : arc ouvert en haut + trait vertical.
    arc(&p, c, 8.0, 0.75, 2.0 * PI - 0.75, 2.2, ink);
    p.line_segment([c - Vec2::new(0.0, 10.0), c - Vec2::new(0.0, 2.0)], Stroke::new(2.2, ink));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

// --- Application ------------------------------------------------------------------

pub struct RadioApp {
    params: Arc<Params>,
    meters: Arc<Meters>,
    inputs: Vec<DeviceEntry>,
    outputs: Vec<DeviceEntry>,
    sel_in: Option<usize>,
    sel_out: Option<usize>,
    engine: Option<Engine>,
    status: String,
    show_source: bool,
    // Valeurs affichées des vumètres (avec retombée).
    out_db: [f32; 2],
    gr_db: [f32; 4],
    spectrum: [f32; SPECTRUM_BANDS],
    peak_hold: [f32; SPECTRUM_BANDS],
    time: f32,
    // Valeurs locales des potards (recopiées dans les atomics).
    drive: f32,
    bass: f32,
    treble: f32,
    compression: f32,
    width: f32,
}

impl RadioApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = BG;
        style.visuals.selection.bg_fill = ACCENT_DEEP;
        style.visuals.widgets.inactive.bg_fill = SURFACE;
        style.visuals.widgets.inactive.weak_bg_fill = SURFACE;
        style.visuals.widgets.hovered.weak_bg_fill = TRACK;
        style.visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
        style.visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
        style.visuals.widgets.active.corner_radius = CornerRadius::same(8);
        style.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        cc.egui_ctx.set_global_style(style);

        let params = Arc::new(Params::default());
        let mut app = Self {
            drive: params.drive_db.get(),
            bass: params.bass_db.get(),
            treble: params.treble_db.get(),
            compression: params.compression.get(),
            width: params.width.get(),
            params,
            meters: Arc::new(Meters::default()),
            inputs: Vec::new(),
            outputs: Vec::new(),
            sel_in: None,
            sel_out: None,
            engine: None,
            status: String::new(),
            show_source: false,
            out_db: [-60.0; 2],
            gr_db: [0.0; 4],
            spectrum: [0.0; SPECTRUM_BANDS],
            peak_hold: [0.0; SPECTRUM_BANDS],
            time: 0.0,
        };
        app.refresh_devices();
        if app.sel_in.is_some() && app.sel_out.is_some() {
            app.start();
        } else {
            app.show_source = true;
        }
        app
    }

    fn refresh_devices(&mut self) {
        self.engine = None;
        self.inputs = audio::list_inputs();
        self.outputs = audio::list_outputs();
        let is_cable = |n: &str| n.to_lowercase().contains("cable");

        self.sel_in = self
            .inputs
            .iter()
            .position(|d| d.name.to_lowercase().contains("cable output"))
            .or_else(|| self.inputs.iter().position(|d| is_cable(&d.name)));

        let default_out = audio::default_output_name();
        self.sel_out = default_out
            .filter(|n| !is_cable(n))
            .and_then(|n| self.outputs.iter().position(|d| d.name == n))
            .or_else(|| self.outputs.iter().position(|d| !is_cable(&d.name)));

        self.status = if self.sel_in.is_none() {
            "Câble virtuel introuvable. Installe VB-CABLE (voir le README).".into()
        } else {
            String::new()
        };
    }

    fn start(&mut self) {
        self.engine = None;
        let (Some(i), Some(o)) = (self.sel_in, self.sel_out) else {
            self.status = "Choisis une entrée et une sortie.".into();
            self.show_source = true;
            return;
        };
        match audio::start(
            &self.inputs[i].device,
            &self.outputs[o].device,
            self.params.clone(),
            self.meters.clone(),
        ) {
            Ok(engine) => {
                self.status = String::new();
                self.engine = Some(engine);
            }
            Err(e) => self.status = e,
        }
    }

    fn push_params(&self) {
        self.params.drive_db.set(self.drive);
        self.params.bass_db.set(self.bass);
        self.params.treble_db.set(self.treble);
        self.params.compression.set(self.compression);
        self.params.width.set(self.width);
    }

    fn reset_params(&mut self) {
        self.params.reset();
        self.drive = self.params.drive_db.get();
        self.bass = self.params.bass_db.get();
        self.treble = self.params.treble_db.get();
        self.compression = self.params.compression.get();
        self.width = self.params.width.get();
    }

    /// Mode démo (variable d'environnement RADIO_FX_DEMO) : anime les vumètres
    /// sans audio, pratique pour travailler l'interface.
    fn feed_demo_meters(&self) {
        let t = self.time;
        let beat = (1.0 - (t * 2.1).fract()).powi(3);
        self.meters.out_peak_l.set(0.5 + 0.4 * beat);
        self.meters.out_peak_r.set(0.45 + 0.42 * beat);
        for (i, m) in self.meters.gr.iter().enumerate() {
            m.set([6.0 * beat + 2.0, 3.5, 4.5 + (t * 3.0).sin(), 1.2 * beat][i]);
        }
        for (i, m) in self.meters.spectrum.iter().enumerate() {
            let f = i as f32 / SPECTRUM_BANDS as f32;
            let wobble = 0.5 + 0.5 * (t * 3.0 + i as f32 * 1.3).sin();
            let slope = 0.25 * (1.0 - f * 0.9) * (0.5 + 0.5 * wobble);
            m.set(slope * if i < 4 { 0.5 + 0.8 * beat } else { 1.0 });
        }
    }

    fn update_meters(&mut self, dt: f32) {
        if self.engine.is_none() && std::env::var_os("RADIO_FX_DEMO").is_some() {
            self.feed_demo_meters();
        }
        let fall = 30.0 * dt; // dB par seconde de retombée
        let peaks = [self.meters.out_peak_l.take(), self.meters.out_peak_r.take()];
        for (shown, p) in self.out_db.iter_mut().zip(peaks) {
            *shown = lin_to_db(p).max(*shown - fall).max(-60.0);
        }
        for (shown, m) in self.gr_db.iter_mut().zip(&self.meters.gr) {
            *shown = m.take().max(*shown - fall * 0.6).max(0.0);
        }
        for i in 0..SPECTRUM_BANDS {
            let v = db_frac(lin_to_db(self.meters.spectrum[i].take()), 48.0);
            self.spectrum[i] = v.max(self.spectrum[i] - 1.6 * dt);
            self.peak_hold[i] = self.spectrum[i].max(self.peak_hold[i] - 0.35 * dt);
        }
    }

    fn running(&self) -> bool {
        self.engine.is_some()
    }

    fn radio_on(&self) -> bool {
        self.params.radio_on.load(Ordering::Relaxed)
    }

    // --- Sections ---------------------------------------------------------------

    fn draw_header(&mut self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::hover());
        let p = ui.painter();

        // Logo : petite forme d'onde.
        let base = Pos2::new(rect.left() + 2.0, rect.center().y);
        for (i, h) in [8.0, 16.0, 24.0, 12.0, 18.0, 6.0].iter().enumerate() {
            let x = base.x + i as f32 * 5.0;
            p.rect_filled(
                Rect::from_center_size(Pos2::new(x + 1.5, base.y), Vec2::new(3.0, *h)),
                CornerRadius::same(2),
                ACCENT,
            );
        }
        let title_pos = Pos2::new(rect.left() + 40.0, rect.center().y);
        p.text(title_pos, Align2::LEFT_CENTER, "radio fx", FontId::proportional(22.0), TEXT);

        // Pastille d'état.
        let (label, color) = match (self.running(), self.radio_on()) {
            (false, _) => ("Arrêté".to_string(), MUTED),
            (true, true) => (
                format!(
                    "En direct · {:.1} kHz",
                    self.engine.as_ref().map_or(0, |e| e.sample_rate) as f32 / 1000.0
                ),
                ACCENT,
            ),
            (true, false) => ("Son original".to_string(), WARM),
        };
        let pill = Rect::from_min_size(Pos2::new(rect.left() + 150.0, rect.center().y - 13.0), Vec2::new(170.0, 26.0));
        p.rect_filled(pill, CornerRadius::same(13), SURFACE);
        let pulse = if self.running() { 0.55 + 0.45 * (self.time * 3.0).sin().abs() } else { 1.0 };
        p.circle_filled(pill.left_center() + Vec2::new(14.0, 0.0), 4.0, color.gamma_multiply(pulse));
        text(p, pill.left_center() + Vec2::new(26.0, 0.0), Align2::LEFT_CENTER, &label, 12.5, TEXT);

        // Bouton marche / arrêt à droite.
        let mut right = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(Pos2::new(rect.right() - 40.0, rect.top()), rect.right_bottom()))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let running = self.running();
        if power_button(&mut right, running)
            .on_hover_text(if running { "Arrêter" } else { "Démarrer" })
            .clicked()
        {
            if running {
                self.engine = None;
            } else {
                self.start();
            }
        }
    }

    fn draw_monitor(&mut self, ui: &mut egui::Ui) {
        let rect = card(ui, 210.0, None);
        let inner = rect.shrink(PAD);

        // Sélecteur original / radio.
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(inner.min, Vec2::new(220.0, 40.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        if let Some(radio) = segmented(&mut child, Vec2::new(220.0, 40.0), "Original", "Radio", self.radio_on()) {
            self.params.radio_on.store(radio, Ordering::Relaxed);
        }

        let p = ui.painter();

        // Message d'état ou chemin audio, sous le sélecteur.
        let (msg, color) = if !self.status.is_empty() {
            (self.status.clone(), WARM)
        } else {
            let src = self.sel_in.map_or("—", |i| self.inputs[i].name.as_str());
            let dst = self.sel_out.map_or("—", |i| self.outputs[i].name.as_str());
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
            let v = if self.out_db[i] <= -59.0 {
                "−∞".to_string()
            } else {
                format!("{:.1}", self.out_db[i])
            };
            mono(p, Pos2::new(inner.left() + 220.0, y), Align2::RIGHT_CENTER, &v, 11.0, MUTED);
        }

        // Analyseur de spectre.
        let spec = Rect::from_min_max(Pos2::new(inner.left() + 250.0, inner.top()), inner.right_bottom());
        p.rect_filled(spec, CornerRadius::same(10), BG);
        let area = spec.shrink2(Vec2::new(12.0, 12.0)).with_max_y(spec.bottom() - 22.0);
        let gap = 4.0;
        let bw = (area.width() - gap * (SPECTRUM_BANDS as f32 - 1.0)) / SPECTRUM_BANDS as f32;
        let dimmed = !self.radio_on();
        for i in 0..SPECTRUM_BANDS {
            let x = area.left() + i as f32 * (bw + gap);
            let h = (area.height() * self.spectrum[i]).max(3.0);
            let bar = Rect::from_min_max(Pos2::new(x, area.bottom() - h), Pos2::new(x + bw, area.bottom()));
            let (top, bottom) = if dimmed { (MUTED, TRACK) } else { (ACCENT, ACCENT_DEEP) };
            vgradient(p, bar, top, bottom);
            if self.peak_hold[i] > 0.05 {
                let hold_y = area.bottom() - area.height() * self.peak_hold[i];
                p.rect_filled(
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
            mono(p, Pos2::new(x, spec.bottom() - 6.0), Align2::CENTER_BOTTOM, label, 9.5, MUTED);
        }
    }

    fn draw_knobs(&mut self, ui: &mut egui::Ui) {
        let rect = card(ui, 176.0, Some("Traitement"));

        // Réinitialiser, en haut à droite de la carte.
        let mut corner = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    Pos2::new(rect.right() - PAD - 120.0, rect.top() + 8.0),
                    Vec2::new(120.0, 32.0),
                ))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        if pill_button(&mut corner, "Réinitialiser", 120.0, false).clicked() {
            self.reset_params();
        }

        let specs = [
            KnobSpec { label: "Drive", min: -12.0, max: 12.0, default: 0.0, origin: 0.0, format: |v| format!("{v:+.1} dB") },
            KnobSpec { label: "Graves", min: -6.0, max: 12.0, default: 4.0, origin: 0.0, format: |v| format!("{v:+.1} dB") },
            KnobSpec { label: "Aigus", min: -6.0, max: 12.0, default: 3.0, origin: 0.0, format: |v| format!("{v:+.1} dB") },
            KnobSpec { label: "Compression", min: 0.0, max: 1.0, default: 0.6, origin: 0.0, format: |v| format!("{:.0} %", v * 100.0) },
            KnobSpec { label: "Stéréo", min: 0.0, max: 1.6, default: 1.15, origin: 1.0, format: |v| format!("{:.0} %", v * 100.0) },
        ];
        let area = Rect::from_min_max(
            rect.left_top() + Vec2::new(PAD, 44.0),
            rect.right_bottom() - Vec2::new(PAD, 10.0),
        );
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(area)
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        row.spacing_mut().item_spacing.x = (area.width() - KNOB_SIZE.x * 5.0) / 4.0;
        let values = [&mut self.drive, &mut self.bass, &mut self.treble, &mut self.compression, &mut self.width];
        let mut changed = false;
        for (spec, value) in specs.iter().zip(values) {
            changed |= knob(&mut row, value, spec);
        }
        if changed {
            self.push_params();
        }
    }

    fn draw_gain_reduction(&self, ui: &mut egui::Ui) {
        let rect = card(ui, 112.0, Some("Réduction de gain"));
        let p = ui.painter();
        let labels = ["Graves", "Médiums", "Aigus", "Limiteur"];
        let area = Rect::from_min_max(
            rect.left_top() + Vec2::new(PAD, 42.0),
            rect.right_bottom() - Vec2::new(PAD, 12.0),
        );
        let col_gap = 24.0;
        let col_w = (area.width() - col_gap) / 2.0;
        for (i, label) in labels.iter().enumerate() {
            let x = area.left() + (i % 2) as f32 * (col_w + col_gap);
            let y = area.top() + (i / 2) as f32 * 30.0 + 8.0;
            text(p, Pos2::new(x, y), Align2::LEFT_CENTER, label, 12.5, TEXT);
            let bar = Rect::from_min_size(Pos2::new(x + 74.0, y - 3.0), Vec2::new(col_w - 74.0 - 64.0, 6.0));
            hbar(p, bar, self.gr_db[i] / 12.0, WARM);
            mono(p, Pos2::new(x + col_w, y), Align2::RIGHT_CENTER, &format!("−{:.1} dB", self.gr_db[i]), 11.0, MUTED);
        }
    }

    fn draw_source(&mut self, ui: &mut egui::Ui) {
        let label = if self.show_source { "Masquer la source" } else { "Source audio" };
        if pill_button(ui, label, 150.0, false).clicked() {
            self.show_source = !self.show_source;
        }
        if !self.show_source {
            return;
        }
        let mut restart = false;
        egui::Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, CARD_BORDER))
            .corner_radius(CornerRadius::same(RADIUS))
            .inner_margin(PAD)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 8.0;
                egui::Grid::new("source").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                    ui.label(egui::RichText::new("Entrée").color(MUTED));
                    let current = self.sel_in.map_or_else(|| "—".into(), |i| self.inputs[i].name.clone());
                    egui::ComboBox::from_id_salt("input")
                        .width(360.0)
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            for (i, d) in self.inputs.iter().enumerate() {
                                restart |= ui.selectable_value(&mut self.sel_in, Some(i), &d.name).changed();
                            }
                        });
                    ui.end_row();

                    ui.label(egui::RichText::new("Sortie").color(MUTED));
                    let current = self.sel_out.map_or_else(|| "—".into(), |i| self.outputs[i].name.clone());
                    egui::ComboBox::from_id_salt("output")
                        .width(360.0)
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            for (i, d) in self.outputs.iter().enumerate() {
                                restart |= ui.selectable_value(&mut self.sel_out, Some(i), &d.name).changed();
                            }
                        });
                    ui.end_row();
                });
                ui.add_space(4.0);
                if pill_button(ui, "Actualiser la liste", 150.0, false).clicked() {
                    self.refresh_devices();
                }
            });
        if restart {
            self.start();
        }
    }
}

impl eframe::App for RadioApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        self.time += dt;
        if self.engine.as_ref().is_some_and(|e| e.failed.load(Ordering::Relaxed)) {
            self.engine = None;
            self.status = "Périphérique perdu. Relance avec le bouton marche.".into();
        }
        self.update_meters(dt);
        ui.ctx().request_repaint_after(Duration::from_millis(33));

        let full = ui.max_rect();
        ui.painter().rect_filled(full, CornerRadius::ZERO, BG);

        egui::Frame::NONE.inner_margin(20.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 14.0;
            self.draw_header(ui);
            self.draw_monitor(ui);
            self.draw_knobs(ui);
            self.draw_gain_reduction(ui);
            self.draw_source(ui);
        });
    }
}
