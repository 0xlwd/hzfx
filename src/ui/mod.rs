//! Interface : thème sombre, cartes arrondies, potards en anneau, couleur d'accent au choix.
//!
//! Animations : apparition en cascade des cartes, sélecteurs à curseur glissant,
//! potards qui glissent vers un preset, halo qui pulse au rythme de la musique et
//! prend la couleur de la pochette, logo et spectre réactifs, transitions au survol.

mod eq_graph;
mod panel;
mod vinyl;
mod visualizer;

use std::f32::consts::PI;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, TextureHandle, Vec2,
};

use crate::dsp::dynamics::lin_to_db;
use crate::media::MediaCommand;
use crate::params::{Settings, Station, COMP_BANDS, DEFAULT_PRESET, PRESETS, SPECTRUM_BANDS};
use crate::platform::{self, PlatformEvent};
use crate::state::Core;
use crate::updater::{self, UpdateState, Updater};

// --- Palette -----------------------------------------------------------------

const BG: Color32 = Color32::from_rgb(0x0b, 0x0c, 0x0e);
const CARD: Color32 = Color32::from_rgb(0x15, 0x17, 0x1a);
const CARD_BORDER: Color32 = Color32::from_rgb(0x23, 0x26, 0x2b);
const CARD_BORDER_HOVER: Color32 = Color32::from_rgb(0x34, 0x39, 0x40);
const SURFACE: Color32 = Color32::from_rgb(0x1f, 0x22, 0x26);
const TRACK: Color32 = Color32::from_rgb(0x2a, 0x2e, 0x34);
const TEXT: Color32 = Color32::from_rgb(0xec, 0xee, 0xf1);
const MUTED: Color32 = Color32::from_rgb(0x84, 0x8b, 0x95);
/// Chiffres (LCD) : plus clairs que les libellés, ce sont eux qu'on lit.
const VALUE: Color32 = Color32::from_rgb(0xc2, 0xc8, 0xd0);
const ON_ACCENT: Color32 = Color32::from_rgb(0x12, 0x14, 0x10);
const WARM: Color32 = Color32::from_rgb(0xff, 0xa9, 0x3d);
const HOT: Color32 = Color32::from_rgb(0xff, 0x55, 0x4a);

/// Couleurs d'accent proposées dans les réglages.
pub const ACCENTS: [(&str, Color32); 6] = [
    ("Lime", Color32::from_rgb(0xbf, 0xf2, 0x3a)),
    ("Mint", Color32::from_rgb(0x3d, 0xf0, 0xb0)),
    ("Sky", Color32::from_rgb(0x52, 0xb9, 0xff)),
    ("Lavender", Color32::from_rgb(0xae, 0x93, 0xff)),
    ("Coral", Color32::from_rgb(0xff, 0x7d, 0x5c)),
    ("Pink", Color32::from_rgb(0xff, 0x6b, 0xb0)),
];

/// Accent affiché, animé vers l'accent choisi (stocké en RGBA empaqueté).
static ACCENT_NOW: AtomicU32 = AtomicU32::new(0xbff23aff);

fn accent() -> Color32 {
    let v = ACCENT_NOW.load(Ordering::Relaxed);
    Color32::from_rgb((v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8)
}

fn set_accent_now(c: Color32) {
    let v = (c.r() as u32) << 24 | (c.g() as u32) << 16 | (c.b() as u32) << 8 | 0xff;
    ACCENT_NOW.store(v, Ordering::Relaxed);
}

/// Version sombre de l'accent (bas des dégradés).
fn accent_deep() -> Color32 {
    let c = accent();
    let d = |v: u8| (v as f32 * 0.34) as u8;
    Color32::from_rgb(d(c.r()), d(c.g()), d(c.b()))
}

/// Fond flou de Windows actif : les grands aplats deviennent translucides.
static TRANSLUCENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn translucent(c: Color32, alpha: f32) -> Color32 {
    if TRANSLUCENT.load(Ordering::Relaxed) {
        Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (alpha * 255.0) as u8)
    } else {
        c
    }
}

/// Fond de la fenêtre.
fn window_fill() -> Color32 {
    translucent(BG, 0.55)
}

/// Fond des cartes.
fn card_fill() -> Color32 {
    translucent(CARD, 0.72)
}

/// Fond des zones creusées (spectre, graphes).
fn inset_fill() -> Color32 {
    translucent(BG, 0.7)
}

const RADIUS: u8 = 14;
const PAD: f32 = 16.0;
const MAIN_W: f32 = 720.0;
const PANEL_W: f32 = 460.0;
/// Hauteur ajustée pour que la dernière carte finisse à 20 px du bas.
const FULL_SIZE: Vec2 = Vec2::new(MAIN_W, 798.0);
const MIN_H: f32 = 480.0;
const MINI_SIZE: Vec2 = Vec2::new(680.0, 76.0);

/// Disposition de la fenêtre.
#[derive(Clone, Copy, PartialEq)]
enum WindowMode {
    Full,
    Panel,
    Mini,
    Visualizer,
}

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

/// Comme `animate_value_with_time`, mais avec un départ franc et une arrivée en
/// douceur (ease-out) au lieu d'un mouvement à vitesse constante. Un nouveau
/// changement en cours de route repart de la position affichée, sans saut.
fn animate_eased(ctx: &egui::Context, id: Id, target: f32, duration: f32) -> f32 {
    let now = ctx.input(|i| i.time);
    // (départ, arrivée, instant du départ, dernière valeur affichée)
    let state: Option<(f32, f32, f64, f32)> = ctx.data(|d| d.get_temp(id));
    let (from, to, start) = match state {
        None => (target, target, now),
        Some((from, to, start, _)) if to == target => (from, to, start),
        Some((_, _, _, shown)) => (shown, target, now),
    };
    let t = ((now - start) as f32 / duration).clamp(0.0, 1.0);
    let value = lerp(from, to, ease_out_cubic(t));
    if t < 1.0 {
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(id, (from, to, start, value)));
    value
}

/// Rapproche `current` de `target` de façon fluide, indépendamment du framerate.
fn approach(current: f32, target: f32, speed: f32, dt: f32) -> f32 {
    target + (current - target) * (-speed * dt).exp()
}

fn approach_color(current: Color32, target: Color32, speed: f32, dt: f32) -> Color32 {
    mix(current, target, 1.0 - (-speed * dt).exp())
}

fn text(p: &egui::Painter, pos: Pos2, align: Align2, s: &str, size: f32, color: Color32) {
    p.text(pos, align, s, FontId::proportional(size), color);
}

fn mono(p: &egui::Painter, pos: Pos2, align: Align2, s: &str, size: f32, color: Color32) {
    p.text(pos, align, s, FontId::monospace(size), color);
}

/// Valeur façon afficheur à cristaux liquides (DSEG7, 7 segments) : les chiffres en
/// segments, avec les segments éteints très pâles derrière, comme sur un
/// autoradio. Les unités (dB, %, LUFS, « / ») restent en JetBrains Mono pour
/// rester lisibles.
fn lcd(p: &egui::Painter, pos: Pos2, align: Align2, s: &str, size: f32, color: Color32) {
    lcd_on(p, pos, align, s, size, color, None);
}

/// Comme `lcd`, sur un fond plein (pour passer devant des graduations).
fn lcd_on(p: &egui::Painter, pos: Pos2, align: Align2, s: &str, size: f32, color: Color32, bg: Option<Color32>) {
    enum Piece {
        /// Chiffres en segments, avec leur « fantôme » (segments éteints).
        Seg(std::sync::Arc<egui::Galley>, std::sync::Arc<egui::Galley>),
        /// Point décimal : dessiné à la main, celui de la police est trop petit.
        Dot,
        Text(std::sync::Arc<egui::Galley>),
    }
    let s = s.replace('\u{2212}', "-");
    let seg = FontId::new(size, egui::FontFamily::Name("lcd".into()));
    let txt = FontId::monospace(size * 0.82);
    let dot_w = size * 0.3;
    let gap = size * 0.18;

    // Découpe : chiffres (et « - », « : ») / point / texte (unités, « + », « / »).
    let mut pieces: Vec<Piece> = Vec::new();
    let mut run = String::new();
    let mut run_is_seg = true;
    let flush = |run: &mut String, is_seg: bool, pieces: &mut Vec<Piece>| {
        let t = run.trim();
        if !t.is_empty() {
            if is_seg {
                let ghost: String = t.chars().map(|c| if c == ':' { c } else { '8' }).collect();
                pieces.push(Piece::Seg(
                    p.layout_no_wrap(t.to_owned(), seg.clone(), color),
                    p.layout_no_wrap(ghost, seg.clone(), color.gamma_multiply(0.06)),
                ));
            } else {
                pieces.push(Piece::Text(p.layout_no_wrap(t.to_owned(), txt.clone(), color.gamma_multiply(0.75))));
            }
        }
        run.clear();
    };
    for c in s.chars() {
        if c == '.' {
            flush(&mut run, run_is_seg, &mut pieces);
            pieces.push(Piece::Dot);
            continue;
        }
        let is_seg = c.is_ascii_digit() || matches!(c, '-' | ':');
        if c != ' ' && is_seg != run_is_seg {
            flush(&mut run, run_is_seg, &mut pieces);
            run_is_seg = is_seg;
        }
        run.push(c);
    }
    flush(&mut run, run_is_seg, &mut pieces);
    if pieces.is_empty() {
        return;
    }

    // Un espace seulement entre texte et segments.
    let is_text = |p: &Piece| matches!(p, Piece::Text(_));
    let width_of = |p: &Piece| match p {
        Piece::Seg(g, _) | Piece::Text(g) => g.size().x,
        Piece::Dot => dot_w,
    };
    let spacing = |i: usize| if i > 0 && is_text(&pieces[i]) != is_text(&pieces[i - 1]) { gap } else { 0.0 };
    let width: f32 = (0..pieces.len()).map(|i| width_of(&pieces[i]) + spacing(i)).sum();
    let height = pieces
        .iter()
        .map(|p| match p {
            Piece::Seg(g, _) | Piece::Text(g) => g.size().y,
            Piece::Dot => 0.0,
        })
        .fold(0.0, f32::max);
    let rect = align.anchor_size(pos, Vec2::new(width, height));
    if let Some(bg) = bg {
        p.rect_filled(rect.expand2(Vec2::new(3.0, 1.0)), CornerRadius::same(3), bg);
    }
    // Bas des chiffres : la police n'a pas de jambage, ils touchent la ligne de base.
    let digit_bottom = rect.center().y + size * 0.36;
    let mut x = rect.left();
    for (i, piece) in pieces.iter().enumerate() {
        x += spacing(i);
        match piece {
            Piece::Seg(g, ghost) => {
                let top = rect.center().y - g.size().y / 2.0;
                p.galley(Pos2::new(x + g.size().x - ghost.size().x, top), ghost.clone(), Color32::PLACEHOLDER);
                p.galley(Pos2::new(x, top), g.clone(), Color32::PLACEHOLDER);
            }
            Piece::Text(g) => {
                p.galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g.clone(), Color32::PLACEHOLDER);
            }
            Piece::Dot => {
                let d = (size * 0.16).max(1.5);
                let c = Pos2::new(x + dot_w / 2.0, digit_bottom - d / 2.0);
                p.rect_filled(Rect::from_center_size(c, Vec2::splat(d)), CornerRadius::ZERO, color);
            }
        }
        x += width_of(piece);
    }
}

/// Texte sur une seule ligne, coupé avec « … » s'il dépasse `max_width`.
fn text_ellipsis(p: &egui::Painter, pos: Pos2, s: &str, size: f32, color: Color32, max_width: f32) {
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_owned(), FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = p.layout_job(job);
    p.galley(pos, galley, color);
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
        mesh.add_triangle(0, ring_start(1) + k, ring_start(1) + next);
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
    p.rect_filled(rect, CornerRadius::same(RADIUS), card_fill());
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

/// Vumètre de sortie : accent jusqu'à −6 dBFS, orange jusqu'à −1, rouge au-delà.
fn level_meter(p: &egui::Painter, rect: Rect, db: f32, range_db: f32) {
    hbar(p, rect, 0.0, TRACK);
    let zones = [(-range_db, -6.0, accent()), (-6.0, -1.0, WARM), (-1.0, 0.0, HOT)];
    // Du plus chaud au plus froid : chaque zone recouvre le début de la suivante.
    for (from, to, color) in zones.iter().rev() {
        if db > *from {
            let end = db_frac(db.min(*to), range_db);
            hbar(p, Rect::from_min_size(rect.min, Vec2::new(rect.width() * end, rect.height())), 1.0, *color);
        }
    }
}

/// Barres de spectre (avec reflet et crêtes maintenues) dans `area`.
fn spectrum_bars(p: &egui::Painter, area: Rect, levels: &[f32], holds: &[f32], color_t: f32, reflection: bool) {
    let n = levels.len();
    let gap = (area.width() / n as f32 * 0.22).clamp(1.5, 4.0);
    let bw = (area.width() - gap * (n as f32 - 1.0)) / n as f32;
    let top = mix(MUTED, accent(), color_t);
    let bottom = mix(TRACK, accent_deep(), color_t);
    for i in 0..n {
        let x = area.left() + i as f32 * (bw + gap);
        let h = (area.height() * levels[i]).max(2.0);
        vgradient(p, Rect::from_min_max(Pos2::new(x, area.bottom() - h), Pos2::new(x + bw, area.bottom())), top, bottom);
        if reflection {
            let refl = Rect::from_min_size(Pos2::new(x, area.bottom() + 2.0), Vec2::new(bw, (h * 0.35).min(26.0)));
            vgradient(p, refl, bottom.gamma_multiply(0.35), Color32::TRANSPARENT);
        }
        if holds[i] > 0.05 {
            let y = area.bottom() - area.height() * holds[i];
            p.rect_filled(Rect::from_min_size(Pos2::new(x, y - 3.0), Vec2::new(bw, 2.0)), CornerRadius::same(1), TEXT.gamma_multiply(0.8));
        }
    }
}

// --- Widgets ------------------------------------------------------------------------

/// Réserve la place d'un contrôle et lui donne un identifiant **fixe**.
///
/// egui numérote sinon les contrôles dans l'ordre où ils sont dessinés. Si un
/// élément au-dessus apparaît ou disparaît entre l'appui et le relâchement du
/// bouton (morceau en cours, bouton de mise à jour…), le numéro change et le clic
/// est perdu. Avec un identifiant fixe, ça n'arrive plus.
fn alloc(ui: &mut egui::Ui, size: Vec2, id: Id, sense: Sense) -> (Rect, egui::Response) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let response = ui.interact(rect, id, sense);
    (rect, response)
}

/// Retour visuel d'appui. Renvoie l'enfoncement (0 à 1, animé) et dessine une
/// onde qui part du point de clic et s'efface.
fn press_feedback(ui: &egui::Ui, response: &egui::Response, color: Color32) -> f32 {
    let ctx = ui.ctx();
    let ripple_id = response.id.with("ripple");
    let now = ui.input(|i| i.time);
    if ui.input(|i| i.pointer.any_pressed()) && response.contains_pointer()
        && let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
            ctx.data_mut(|d| d.insert_temp(ripple_id, (now, pos)));
        }
    if let Some((start, pos)) = ctx.data(|d| d.get_temp::<(f64, Pos2)>(ripple_id)) {
        let age = (now - start) as f32;
        const LIFE: f32 = 0.6;
        if age < LIFE {
            let lin = age / LIFE;
            let k = ease_out_cubic(lin);
            let fade = (1.0 - lin).powi(2);
            // Taille de l'onde selon la hauteur du bouton, bornée pour rester discrète.
            let reach = (response.rect.height() * 1.4).clamp(24.0, 56.0);
            let p = ui.painter();
            p.circle_filled(pos, 3.0 + reach * k * 0.8, color.gamma_multiply(0.22 * fade));
            p.circle_stroke(pos, 3.0 + reach * k, Stroke::new(2.0, color.gamma_multiply(0.8 * fade)));
            ctx.request_repaint();
        }
    }
    ctx.animate_bool_with_time(response.id.with("press"), response.is_pointer_button_down_on(), 0.07)
}

/// Rétrécit un rectangle autour de son centre (effet « bouton enfoncé »).
fn pressed_rect(rect: Rect, press: f32, amount: f32) -> Rect {
    Rect::from_center_size(rect.center(), rect.size() * (1.0 - amount * press))
}

/// Un clic, même si la souris a un peu bougé ou si le bouton a été tenu longtemps.
fn activated(r: &egui::Response) -> bool {
    r.clicked() || (r.drag_stopped() && r.contains_pointer())
}

/// Fréquences des presets sur le cadran FM (MHz).
const DIAL_STATIONS: [f32; 5] = [89.6, 93.8, 98.0, 102.2, 106.4];
const DIAL_BAND: (f32, f32) = (87.5, 108.0);

/// Cadran FM : une réglette de 87,5 à 108 MHz, une station par preset et une
/// aiguille qui glisse de l'une à l'autre. Clic sur une station, ou glisser
/// l'aiguille : elle se cale sur la station la plus proche. La dernière station,
/// « Custom » (les réglages perso), est grisée tant qu'il n'y en a pas (`enabled`).
fn fm_dial(ui: &mut egui::Ui, id: Id, size: Vec2, labels: &[&str], enabled: &[bool], selected: Option<usize>) -> Option<usize> {
    let (rect, response) = alloc(ui, size, id, Sense::click_and_drag());
    let ctx = ui.ctx().clone();
    let p = ui.painter_at(rect);
    p.rect_filled(rect, CornerRadius::same(8), SURFACE);

    let scale = rect.shrink2(Vec2::new(16.0, 0.0));
    let x_of = |mhz: f32| lerp(scale.left(), scale.right(), (mhz - DIAL_BAND.0) / (DIAL_BAND.1 - DIAL_BAND.0));
    let mhz_of = |x: f32| lerp(DIAL_BAND.0, DIAL_BAND.1, ((x - scale.left()) / scale.width()).clamp(0.0, 1.0));
    let n = labels.len().min(DIAL_STATIONS.len());
    let usable = |i: usize| enabled.get(i).copied().unwrap_or(true);
    let nearest = |x: f32| (0..n).filter(|&i| usable(i)).min_by(|&a, &b| (x_of(DIAL_STATIONS[a]) - x).abs().total_cmp(&(x_of(DIAL_STATIONS[b]) - x).abs()));

    // Graduations : tous les 0,5 MHz, plus hautes tous les 2 MHz.
    let mut f = 88.0;
    while f <= DIAL_BAND.1 + 0.01 {
        let major = (f - 88.0).rem_euclid(2.0) < 0.01;
        let h = if major { 6.0 } else { 3.0 };
        let x = x_of(f);
        p.line_segment([Pos2::new(x, rect.bottom() - 4.0 - h), Pos2::new(x, rect.bottom() - 4.0)], Stroke::new(1.0, MUTED.gamma_multiply(if major { 0.55 } else { 0.3 })));
        f += 0.5;
    }

    // Stations : le nom au-dessus de sa fréquence.
    let hovered = response.hover_pos().filter(|_| !response.dragged()).and_then(|pos| nearest(pos.x));
    for i in 0..n {
        let color = if selected == Some(i) {
            TEXT
        } else if !usable(i) {
            MUTED.gamma_multiply(0.4)
        } else if hovered == Some(i) {
            mix(MUTED, TEXT, 0.6)
        } else {
            MUTED
        };
        text(&p, Pos2::new(x_of(DIAL_STATIONS[i]), rect.top() + 10.0), Align2::CENTER_CENTER, labels[i], 11.0, color);
    }

    // Aiguille : suit le doigt pendant qu'on la fait glisser, sinon glisse vers la
    // station choisie.
    let remembered: Option<usize> = ctx.data(|d| d.get_temp(id.with("last")));
    let last = selected.or(remembered).unwrap_or(0).min(n.saturating_sub(1));
    if let Some(i) = selected {
        ctx.data_mut(|d| d.insert_temp(id.with("last"), i));
    }
    let target = x_of(DIAL_STATIONS[last]);
    let x = match response.interact_pointer_pos().filter(|_| response.dragged()) {
        Some(pos) => {
            let x = x_of(mhz_of(pos.x));
            // Le glissé devient la nouvelle position de départ de l'animation.
            ctx.data_mut(|d| d.insert_temp(id.with("needle"), (x, x, 0.0f64, x)));
            x
        }
        None => animate_eased(&ctx, id.with("needle"), target, 0.45),
    };
    let strength = if selected.is_some() { 1.0 } else { 0.45 };
    let needle = accent().gamma_multiply(strength);
    // Sous les noms des stations, pour ne pas les barrer.
    let (top, bottom) = (rect.top() + 17.0, rect.bottom() - 2.0);
    for (w, a) in [(6.0, 0.12), (3.0, 0.25)] {
        p.line_segment([Pos2::new(x, top), Pos2::new(x, bottom)], Stroke::new(w, needle.gamma_multiply(a)));
    }
    p.line_segment([Pos2::new(x, top), Pos2::new(x, bottom)], Stroke::new(1.5, needle));
    p.circle_filled(Pos2::new(x, top), 2.0, needle);
    if response.dragged() {
        lcd_on(&p, Pos2::new(x + if x > rect.center().x { -7.0 } else { 7.0 }, rect.bottom() - 8.0),
            if x > rect.center().x { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER },
            &format!("{:.1}", mhz_of(x)), 10.0, accent(), Some(SURFACE));
    }
    if response.hovered() || response.dragged() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let pointer = response.interact_pointer_pos().map(|p| p.x);
    if activated(&response) || (response.drag_stopped() && pointer.is_some()) {
        let choice = pointer.and_then(nearest);
        if choice.is_some() && choice != selected {
            return choice;
        }
    }
    None
}

/// Sélecteur à plusieurs positions avec curseur glissant.
/// `selected` = None : aucun choix actif (le curseur s'efface).
fn segmented(ui: &mut egui::Ui, id: Id, size: Vec2, labels: &[&str], selected: Option<usize>) -> Option<usize> {
    let (rect, response) = alloc(ui, size, id, Sense::click_and_drag());
    let ctx = ui.ctx().clone();
    let p = ui.painter_at(rect);
    let n = labels.len() as f32;
    let seg_w = size.x / n;
    p.rect_filled(rect, CornerRadius::same((size.y / 2.0) as u8), SURFACE);

    let pos = animate_eased(&ctx, id.with("pos"), selected.unwrap_or(0) as f32, 0.32);
    let visible = ctx.animate_bool_with_time(id.with("vis"), selected.is_some(), 0.2);
    if visible > 0.0 {
        let thumb = Rect::from_min_size(rect.min + Vec2::new(pos * seg_w, 0.0), Vec2::new(seg_w, size.y)).shrink(3.0);
        let r = CornerRadius::same(((size.y - 6.0) / 2.0) as u8);
        p.rect_filled(thumb, r, accent().gamma_multiply(visible));
    }

    let hovered = response.hover_pos().map(|h| ((h.x - rect.left()) / seg_w).floor() as usize);
    let press = press_feedback(ui, &response, accent());
    if let (Some(i), true) = (hovered, press > 0.0) {
        let seg = Rect::from_min_size(rect.min + Vec2::new(i as f32 * seg_w, 0.0), Vec2::new(seg_w, size.y)).shrink(3.0);
        let r = CornerRadius::same(((size.y - 6.0) / 2.0) as u8);
        p.rect_filled(pressed_rect(seg, press, 0.08), r, TEXT.gamma_multiply(0.14 * press));
    }
    let font_size = (size.y * 0.38).clamp(11.0, 13.5);
    for (i, label) in labels.iter().enumerate() {
        // Le texte passe en sombre quand le curseur est dessous.
        let under = (1.0 - (pos - i as f32).abs()).clamp(0.0, 1.0) * visible;
        let base = if hovered == Some(i) { TEXT } else { MUTED };
        let c = Pos2::new(rect.left() + seg_w * (i as f32 + 0.5), rect.center().y);
        text(&p, c, Align2::CENTER_CENTER, label, font_size, mix(base, ON_ACCENT, under));
    }
    if response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if activated(&response) {
        let x = response.interact_pointer_pos()?.x;
        return Some((((x - rect.left()) / seg_w) as usize).min(labels.len() - 1));
    }
    None
}

/// Bouton en forme de pilule, avec transition de couleur au survol.
/// Son identifiant vient du libellé (utiliser `pill_button_id` s'il se répète).
fn pill_button(ui: &mut egui::Ui, label: &str, width: f32, highlight: bool) -> egui::Response {
    pill_button_id(ui, Id::NULL.with(("pill", label)), label, width, highlight)
}

fn pill_button_id(ui: &mut egui::Ui, id: Id, label: &str, width: f32, highlight: bool) -> egui::Response {
    let (rect, mut response) = alloc(ui, Vec2::new(width, 32.0), id, Sense::click_and_drag());
    if activated(&response) && !response.clicked() {
        response.flags.insert(egui::response::Flags::CLICKED);
    }
    let hover = ui.ctx().animate_bool_with_time(response.id, response.hovered(), 0.15);
    let press = press_feedback(ui, &response, if highlight { TEXT } else { accent() });
    let p = ui.painter_at(rect.expand(2.0));
    let (fill, ink) = if highlight {
        (mix(mix(accent(), TEXT, hover * 0.3), accent_deep(), press * 0.35), ON_ACCENT)
    } else {
        (mix(mix(SURFACE, TRACK, hover), CARD_BORDER_HOVER, press), TEXT)
    };
    let body = pressed_rect(rect, press, 0.05);
    p.rect_filled(body, CornerRadius::same(16), fill);
    let font = 13.0 * (1.0 - 0.04 * press);
    p.text(body.center(), Align2::CENTER_CENTER, label, FontId::proportional(font), ink);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// Interrupteur animé, d'identifiant `key`. Renvoie true s'il a été basculé.
fn toggle(ui: &mut egui::Ui, key: &str, on: &mut bool) -> bool {
    let size = Vec2::new(40.0, 22.0);
    let (rect, response) = alloc(ui, size, Id::NULL.with(("toggle", key)), Sense::click_and_drag());
    let clicked = activated(&response);
    if clicked {
        *on = !*on;
    }
    let t = ease_out_cubic(ui.ctx().animate_bool_with_time(response.id, *on, 0.18));
    let press = press_feedback(ui, &response, accent());
    let p = ui.painter_at(rect.expand(2.0));
    p.rect_filled(rect, CornerRadius::same(11), mix(mix(TRACK, accent(), t), TEXT, 0.12 * press));
    // Pastille : elle s'allonge pendant l'appui, comme sous le doigt.
    let x = lerp(rect.left() + 11.0, rect.right() - 11.0, t);
    let stretch = 5.0 * press;
    let knob = Rect::from_center_size(Pos2::new(x + stretch * (0.5 - t), rect.center().y), Vec2::new(16.0 + stretch, 16.0));
    p.rect_filled(knob, CornerRadius::same(8), mix(MUTED, ON_ACCENT, t));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    clicked
}

/// Bouton marche / arrêt rond, avec un halo qui pulse au niveau de sortie.
fn power_button(ui: &mut egui::Ui, on: bool, level: f32) -> egui::Response {
    let (rect, mut response) = alloc(ui, Vec2::splat(40.0), Id::NULL.with("power"), Sense::click_and_drag());
    if activated(&response) && !response.clicked() {
        response.flags.insert(egui::response::Flags::CLICKED);
    }
    let ctx = ui.ctx().clone();
    let t = ease_out_cubic(ctx.animate_bool_with_time(response.id, on, 0.3));
    let hover = ctx.animate_bool_with_time(response.id.with("h"), response.hovered(), 0.15);
    let press = press_feedback(ui, &response, accent());
    let p = ui.painter_at(rect.expand(18.0));
    let c = rect.center();
    if t > 0.0 {
        glow(&p, c, 34.0 + 10.0 * level, accent(), t * (0.6 + 1.4 * level));
    }
    p.circle_filled(c, (19.0 + hover) * (1.0 - 0.1 * press), mix(SURFACE, accent(), t));
    let ink = mix(MUTED, ON_ACCENT, t);
    // Pictogramme « power » : arc ouvert en haut + trait vertical.
    arc(&p, c, 8.0, 0.75, 2.0 * PI - 0.75, 2.2, ink, ink);
    p.line_segment([c - Vec2::new(0.0, 10.0), c - Vec2::new(0.0, 2.0)], Stroke::new(2.2, ink));
    if response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

#[derive(Clone, Copy, PartialEq)]
enum WinButton {
    Minimize,
    Close,
    Compact,
    Expand,
    /// Ouvre / ferme le panneau latéral (icône de curseurs).
    Panel,
    /// Visualiseur plein écran (icône de coins).
    Fullscreen,
}

/// Bouton de barre de titre, dessiné à la main.
fn window_button(ui: &mut egui::Ui, kind: WinButton) -> egui::Response {
    window_button_id(ui, Id::NULL.with(("winbtn", kind as u8)), kind)
}

fn window_button_id(ui: &mut egui::Ui, id: Id, kind: WinButton) -> egui::Response {
    let (rect, mut response) = alloc(ui, Vec2::splat(30.0), id, Sense::click_and_drag());
    if activated(&response) && !response.clicked() {
        response.flags.insert(egui::response::Flags::CLICKED);
    }
    let hover = ui.ctx().animate_bool_with_time(response.id, response.hovered(), 0.12);
    let close = kind == WinButton::Close;
    let press = press_feedback(ui, &response, if close { HOT } else { accent() });
    let p = ui.painter_at(rect.expand(1.0));
    let bg = mix(if close { HOT } else { TRACK }, if close { Color32::WHITE } else { CARD_BORDER_HOVER }, 0.25 * press);
    p.rect_filled(pressed_rect(rect, press, 0.1), CornerRadius::same(8), bg.gamma_multiply(hover.max(press)));
    let ink = mix(MUTED, if close { Color32::WHITE } else { TEXT }, hover);
    let c = rect.center();
    let stroke = Stroke::new(1.6, ink);
    match kind {
        WinButton::Close => {
            let d = 4.5;
            p.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], stroke);
            p.line_segment([c + Vec2::new(-d, d), c + Vec2::new(d, -d)], stroke);
        }
        WinButton::Minimize => {
            p.line_segment([c + Vec2::new(-5.0, 0.0), c + Vec2::new(5.0, 0.0)], stroke);
        }
        WinButton::Compact => {
            // Fenêtre avec une petite fenêtre en bas à droite (« image dans l'image »).
            let outer = Rect::from_center_size(c, Vec2::new(13.0, 10.0));
            p.rect_stroke(outer, CornerRadius::same(2), stroke, StrokeKind::Middle);
            let inner = Rect::from_min_max(outer.center() + Vec2::new(0.5, 0.5), outer.right_bottom() - Vec2::new(1.5, 1.5));
            p.rect_filled(inner, CornerRadius::same(1), ink);
        }
        WinButton::Expand => {
            let outer = Rect::from_center_size(c, Vec2::new(12.0, 12.0));
            p.rect_stroke(outer, CornerRadius::same(2), stroke, StrokeKind::Middle);
        }
        WinButton::Panel => {
            for (i, knob_x) in [(-1.0, 2.0), (0.0, -3.0), (1.0, 1.0)] {
                let y = c.y + i * 4.5;
                p.line_segment([Pos2::new(c.x - 6.0, y), Pos2::new(c.x + 6.0, y)], stroke);
                p.circle_filled(Pos2::new(c.x + knob_x, y), 2.2, ink);
            }
        }
        WinButton::Fullscreen => {
            let d = 5.5;
            let l = 3.5;
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let corner = c + Vec2::new(sx * d, sy * d);
                p.line_segment([corner, corner - Vec2::new(sx * l, 0.0)], stroke);
                p.line_segment([corner, corner - Vec2::new(0.0, sy * l)], stroke);
            }
        }
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// Bouton rond de lecture (précédent / lecture-pause / suivant).
fn media_button(ui: &mut egui::Ui, cmd: MediaCommand, playing: bool, size: f32) -> egui::Response {
    let key = match cmd {
        MediaCommand::PlayPause => 0,
        MediaCommand::Next => 1,
        MediaCommand::Previous => 2,
        MediaCommand::Seek(_) => 3,
    };
    let (rect, mut response) = alloc(ui, Vec2::splat(size), Id::NULL.with(("media", key, size as u32)), Sense::click_and_drag());
    if activated(&response) && !response.clicked() {
        response.flags.insert(egui::response::Flags::CLICKED);
    }
    let hover = ui.ctx().animate_bool_with_time(response.id, response.hovered(), 0.12);
    let press = press_feedback(ui, &response, accent());
    let p = ui.painter_at(rect.expand(2.0));
    let c = rect.center();
    let main = cmd == MediaCommand::PlayPause;
    let s = size / 30.0 * (1.0 - 0.12 * press);
    if main {
        p.circle_filled(c, (size / 2.0 + hover) * (1.0 - 0.1 * press), mix(TEXT, accent(), hover.max(press)));
    } else {
        p.circle_filled(c, size / 2.0 * (1.0 - 0.1 * press), TRACK.gamma_multiply(hover.max(press)));
    }
    let ink = if main { ON_ACCENT } else { mix(MUTED, TEXT, hover) };
    let tri = |pts: Vec<Pos2>| Shape::convex_polygon(pts, ink, Stroke::NONE);
    match cmd {
        MediaCommand::PlayPause if playing => {
            for dx in [-3.0, 3.0] {
                p.rect_filled(Rect::from_center_size(c + Vec2::new(dx * s, 0.0), Vec2::new(3.0 * s, 10.0 * s)), CornerRadius::same(1), ink);
            }
        }
        MediaCommand::PlayPause => {
            p.add(tri(vec![c + Vec2::new(-3.5, -6.0) * s, c + Vec2::new(6.0, 0.0) * s, c + Vec2::new(-3.5, 6.0) * s]));
        }
        MediaCommand::Seek(_) => {}
        MediaCommand::Next | MediaCommand::Previous => {
            let dir = if cmd == MediaCommand::Next { 1.0 } else { -1.0 };
            p.add(tri(vec![c + Vec2::new(-4.0 * dir, -5.0) * s, c + Vec2::new(3.0 * dir, 0.0) * s, c + Vec2::new(-4.0 * dir, 5.0) * s]));
            p.rect_filled(Rect::from_center_size(c + Vec2::new(4.5 * dir, 0.0) * s, Vec2::new(2.0 * s, 10.0 * s)), CornerRadius::ZERO, ink);
        }
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn format_time(seconds: f32) -> String {
    let s = seconds.max(0.0) as u32;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Barre de progression du morceau. Clic ou glisser pour avancer : renvoie la
/// position demandée (secondes) au relâchement.
fn progress_bar(ui: &mut egui::Ui, rect: Rect, position: f32, duration: f32, preview: &mut Option<f32>) -> Option<f32> {
    // Posée à un endroit précis : elle ne doit pas réserver de place dans la
    // colonne, sinon un vide apparaît sous la carte dès qu'un morceau joue.
    let response = ui.interact(rect, Id::NULL.with("progress"), Sense::click_and_drag());
    let hover = ui.ctx().animate_bool_with_time(response.id, response.hovered() || response.dragged(), 0.12);
    let p = ui.painter_at(rect.expand(8.0));
    let frac_at = |x: f32| ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);

    if (response.dragged() || response.is_pointer_button_down_on())
        && let Some(ptr) = response.interact_pointer_pos() {
            *preview = Some(frac_at(ptr.x) * duration);
        }
    let mut seek = None;
    if response.drag_stopped() || response.clicked() {
        seek = response.interact_pointer_pos().map(|ptr| frac_at(ptr.x) * duration).or(*preview);
        *preview = None;
    }

    let shown = preview.unwrap_or(position);
    let frac = if duration > 0.0 { (shown / duration).clamp(0.0, 1.0) } else { 0.0 };
    let h = 4.0 + 2.0 * hover;
    let bar = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), h));
    hbar(&p, bar, 0.0, TRACK);
    if frac > 0.0 {
        let fill = Rect::from_min_size(bar.min, Vec2::new((bar.width() * frac).max(h), h));
        p.rect_filled(fill, CornerRadius::same((h / 2.0) as u8), mix(TEXT, accent(), 0.5 + 0.5 * hover));
    }
    if hover > 0.0 {
        let x = bar.left() + bar.width() * frac;
        p.circle_filled(Pos2::new(x, bar.center().y), 5.0 * hover, TEXT);
        if let Some(ptr) = response.hover_pos() {
            let t = format_time(frac_at(ptr.x) * duration);
            let galley = p.layout_no_wrap(t, FontId::monospace(10.5), TEXT);
            let size = galley.size() + Vec2::new(10.0, 4.0);
            let bubble = Rect::from_min_size(Pos2::new(ptr.x - size.x / 2.0, rect.top() - size.y - 4.0), size);
            let bubble_p = ui.painter();
            bubble_p.rect_filled(bubble, CornerRadius::same(5), SURFACE);
            bubble_p.galley(bubble.min + Vec2::new(5.0, 2.0), galley, TEXT);
        }
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    seek
}

// --- Potard en anneau --------------------------------------------------------------

struct KnobSpec {
    label: &'static str,
    min: f32,
    max: f32,
    /// Valeur à partir de laquelle l'arc est tracé.
    origin: f32,
    format: fn(f32) -> String,
    field: fn(&mut Settings) -> &mut f32,
}

fn pct(v: f32) -> String {
    format!("{:.0} %", v * 100.0)
}

/// Rangée du haut : la couleur du son. Rangée du bas : la dynamique.
const KNOBS: [KnobSpec; 9] = [
    KnobSpec { label: "Bass", min: -6.0, max: 12.0, origin: 0.0, format: |v| format!("{v:+.1} dB"), field: |s| &mut s.bass_db },
    KnobSpec { label: "Treble", min: -6.0, max: 12.0, origin: 0.0, format: |v| format!("{v:+.1} dB"), field: |s| &mut s.treble_db },
    KnobSpec { label: "Bass+", min: 0.0, max: 1.0, origin: 0.0, format: pct, field: |s| &mut s.bass_boost },
    KnobSpec { label: "Air", min: 0.0, max: 1.0, origin: 0.0, format: pct, field: |s| &mut s.brilliance },
    KnobSpec { label: "Width", min: 0.0, max: 1.6, origin: 1.0, format: pct, field: |s| &mut s.width },
    KnobSpec { label: "Drive", min: -12.0, max: 12.0, origin: 0.0, format: |v| format!("{v:+.1} dB"), field: |s| &mut s.drive_db },
    KnobSpec { label: "Compression", min: 0.0, max: 1.0, origin: 0.0, format: pct, field: |s| &mut s.compression },
    KnobSpec { label: "Clipper", min: 0.0, max: 1.0, origin: 0.0, format: pct, field: |s| &mut s.clip },
    KnobSpec { label: "Volume", min: -18.0, max: 0.0, origin: -18.0, format: |v| format!("{v:.1} dB"), field: |s| &mut s.out_db },
];
const KNOBS_FIRST_ROW: usize = 5;

const KNOB_SIZE: Vec2 = Vec2::new(84.0, 112.0);

/// Glisser verticalement pour régler, Maj pour le réglage fin, double-clic pour
/// revenir à la valeur du preset. `shown` est la valeur affichée (animée).
fn knob(ui: &mut egui::Ui, value: &mut f32, shown: &mut f32, default: f32, spec: &KnobSpec, dt: f32) -> bool {
    let (rect, response) = alloc(ui, KNOB_SIZE, Id::NULL.with(("knob", spec.label)), Sense::click_and_drag());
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
        arc(&p, center, radius, a, b, width + 7.0, accent().gamma_multiply(0.06 + 0.06 * hover), accent().gamma_multiply(0.1 + 0.1 * hover));
        arc(&p, center, radius, a, b, width, accent_deep(), accent());
    }

    // Disque central et repère.
    let disc = 23.0 + hover;
    p.circle_filled(center + Vec2::new(0.0, 2.0), disc, Color32::from_black_alpha(90));
    p.circle_filled(center, disc, mix(SURFACE, TRACK, hover));
    p.circle_stroke(center, disc, Stroke::new(1.0, CARD_BORDER_HOVER));
    let dir = Vec2::new(b.sin(), -b.cos());
    p.line_segment([center + dir * (disc - 10.0), center + dir * (disc - 4.0)], Stroke::new(2.5, mix(TEXT, accent(), hover)));

    text(&p, Pos2::new(rect.center().x, rect.top() + 80.0), Align2::CENTER_TOP, spec.label, 12.5, TEXT);
    lcd(&p, Pos2::new(rect.center().x, rect.top() + 98.0), Align2::CENTER_TOP, &(spec.format)(*shown), 10.5, mix(VALUE, accent(), hover));
    changed
}

// --- Démo ---------------------------------------------------------------------------

/// Pochette inventée pour le mode démo : dégradé et cercles.
fn demo_artwork() -> (Vec<u8>, usize) {
    let n = 160usize;
    let mut px = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 / n as f32, y as f32 / n as f32);
            let d = ((fx - 0.62).powi(2) + (fy - 0.4).powi(2)).sqrt();
            let ring = ((d * 22.0).sin() * 0.5 + 0.5) * (1.0 - d).max(0.0);
            let r = 40.0 + 200.0 * fx + 30.0 * ring;
            let g = 30.0 + 60.0 * ring;
            let b = 120.0 + 120.0 * (1.0 - fy);
            let i = (y * n + x) * 4;
            px[i..i + 4].copy_from_slice(&[r.min(255.0) as u8, g as u8, b.min(255.0) as u8, 255]);
        }
    }
    (px, n)
}

// --- Application ------------------------------------------------------------------

struct ArtTexture {
    version: u64,
    texture: TextureHandle,
    dominant: Color32,
    palette: [Color32; 3],
}

pub struct RadioApp<'a> {
    core: &'a mut Core,
    // Vumètres affichés (avec retombée).
    out_db: [f32; 2],
    gr_db: [f32; COMP_BANDS + 1],
    agc_db: f32,
    lufs: f32,
    match_db: f32,
    spectrum: [f32; SPECTRUM_BANDS],
    peak_hold: [f32; SPECTRUM_BANDS],
    /// Énergie des graves, lissée : fait respirer le halo d'ambiance.
    bass_energy: f32,
    /// Valeurs affichées des potards (animées vers les vraies valeurs).
    knob_shown: [f32; KNOBS.len()],
    art: Option<ArtTexture>,
    /// Vinyle : angle (radians) et vitesse de rotation (radians/s, lissée).
    vinyl_angle: f32,
    vinyl: vinyl::VinylTextures,
    vinyl_speed: f32,
    /// Couleur du halo : celle de la pochette si possible, sinon l'accent.
    halo: Color32,
    /// Couleurs du fond animé (animées vers la palette de la pochette).
    bg_palette: [Color32; 3],
    /// Position affichée pendant qu'on fait glisser la barre de progression.
    seek_preview: Option<f32>,
    /// Dernière position demandée : affichée jusqu'à ce que le lecteur suive.
    pending_seek: Option<(f32, f32)>,
    /// Test à l'aveugle en cours.
    blind: Option<panel::BlindTest>,
    /// Disposition effectivement appliquée à la fenêtre.
    applied_mode: Option<WindowMode>,
    /// Réglage du fond flou effectivement appliqué.
    applied_blur: Option<bool>,
    /// Hauteur de la fenêtre en mode complet, pour la retrouver après le
    /// visualiseur (plein écran) ou le mode compact.
    normal_height: f32,
    /// Bas de la dernière carte de la colonne principale (pour aligner le panneau).
    main_bottom: f32,
    /// Ouverture animée du panneau latéral (0 à 1).
    panel_t: f32,
    /// Élargissement / rétrécissement animé de la fenêtre à l'ouverture du
    /// panneau : (largeur de départ, largeur visée, instant du départ).
    width_anim: Option<(f32, f32, f64)>,
    /// Boutons de lecture dans l'aperçu de la barre des tâches (Windows).
    thumbbar: platform::ThumbBar,
    new_preset_name: String,
    /// Défilement animé des paroles (px).
    lyrics_scroll: f32,
    visualizer_since: f32,
    time: f32,
    demo: bool,
}

/// Space Grotesk for text, JetBrains Mono for small labels, DSEG7 (LCD
/// segments) for values. egui's own fonts stay behind as a fallback.
fn install_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions, FontFamily};
    use std::sync::Arc;
    let mut fonts = FontDefinitions::default();
    for (name, bytes, family) in [
        ("space-grotesk", &include_bytes!("../../assets/fonts/SpaceGrotesk-Medium.ttf")[..], FontFamily::Proportional),
        ("jetbrains-mono", &include_bytes!("../../assets/fonts/JetBrainsMono-Medium.ttf")[..], FontFamily::Monospace),
    ] {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
        fonts.families.entry(family).or_default().insert(0, name.into());
    }
    // Afficheur à cristaux liquides pour les valeurs (repli : JetBrains Mono).
    fonts.font_data.insert("dseg7".into(), Arc::new(FontData::from_static(include_bytes!("../../assets/fonts/DSEG7Classic-Bold.ttf"))));
    fonts.families.insert(FontFamily::Name("lcd".into()), vec!["dseg7".into(), "jetbrains-mono".into()]);
    ctx.set_fonts(fonts);
}

impl<'a> RadioApp<'a> {
    pub fn new(cc: &eframe::CreationContext<'_>, core: &'a mut Core) -> Self {
        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = BG;
        style.visuals.widgets.inactive.bg_fill = SURFACE;
        style.visuals.widgets.inactive.weak_bg_fill = SURFACE;
        style.visuals.widgets.hovered.weak_bg_fill = TRACK;
        for w in [&mut style.visuals.widgets.inactive, &mut style.visuals.widgets.hovered, &mut style.visuals.widgets.active] {
            w.corner_radius = CornerRadius::same(8);
        }
        style.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        cc.egui_ctx.set_global_style(style);
        install_fonts(&cc.egui_ctx);
        // Un clic dans le menu de l'icône (ou le raccourci) réveille la fenêtre.
        let ctx = cc.egui_ctx.clone();
        platform::set_waker(Some(Box::new(move || ctx.request_repaint())));

        set_accent_now(ACCENTS[core.accent % ACCENTS.len()].1);
        let mut s = core.settings;
        let knob_shown = std::array::from_fn(|i| *(KNOBS[i].field)(&mut s));
        let demo = std::env::var_os("RADIO_FX_DEMO").is_some();
        let art = demo.then(|| {
            let (rgba, n) = demo_artwork();
            let image = egui::ColorImage::from_rgba_unmultiplied([n, n], &rgba);
            ArtTexture {
                version: u64::MAX,
                texture: cc.egui_ctx.load_texture("art", image, Self::ART_TEXTURE),
                dominant: Color32::from_rgb(0xd8, 0x4a, 0xc8),
                palette: [
                    Color32::from_rgb(0x4a, 0x3a, 0xe0),
                    Color32::from_rgb(0xff, 0x5a, 0x9a),
                    Color32::from_rgb(0xc0, 0x40, 0xd0),
                ],
            }
        });
        Self {
            core,
            out_db: [-60.0; 2],
            gr_db: [0.0; COMP_BANDS + 1],
            agc_db: 0.0,
            lufs: -60.0,
            match_db: 0.0,
            spectrum: [0.0; SPECTRUM_BANDS],
            peak_hold: [0.0; SPECTRUM_BANDS],
            bass_energy: 0.0,
            knob_shown,
            art,
            halo: accent(),
            bg_palette: [accent(); 3],
            seek_preview: None,
            pending_seek: None,
            blind: None,
            applied_mode: None,
            applied_blur: None,
            normal_height: FULL_SIZE.y,
            main_bottom: 0.0,
            panel_t: 0.0,
            width_anim: None,
            vinyl_angle: 0.0,
            vinyl: vinyl::VinylTextures::new(&cc.egui_ctx),
            vinyl_speed: 0.0,
            thumbbar: platform::ThumbBar::new(),
            new_preset_name: String::new(),
            lyrics_scroll: 0.0,
            visualizer_since: 0.0,
            time: 0.0,
            demo,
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
        m.out_lufs.set(-14.2 + 0.4 * (t * 0.7).sin());
        m.match_gain_db.set(-5.3);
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
        // Son arrêté : pas de mesure (la dernière valeur resterait affichée).
        let lufs = if self.core.running() || self.demo { m.out_lufs.get().max(-60.0) } else { -60.0 };
        self.lufs = approach(self.lufs, lufs, 4.0, dt);
        self.match_db = approach(self.match_db, m.match_gain_db.get(), 6.0, dt);
        for i in 0..SPECTRUM_BANDS {
            let v = db_frac(lin_to_db(m.spectrum[i].take()), 48.0);
            self.spectrum[i] = v.max(self.spectrum[i] - 1.6 * dt);
            self.peak_hold[i] = self.spectrum[i].max(self.peak_hold[i] - 0.35 * dt);
        }
        let bass = self.spectrum[..4].iter().sum::<f32>() / 4.0;
        self.bass_energy = approach(self.bass_energy, bass, if bass > self.bass_energy { 30.0 } else { 4.0 }, dt);
    }

    /// Recharge la pochette quand le morceau change, et anime les couleurs.
    fn update_media(&mut self, ctx: &egui::Context, dt: f32) {
        if !self.demo {
            let (version, art) = self.core.media.with(|np| match np {
                Some(np) => (np.version, np.art.clone()),
                None => (0, None),
            });
            let current = self.art.as_ref().map(|a| a.version);
            if current != Some(version) {
                self.art = art.map(|a| ArtTexture {
                    version,
                    texture: ctx.load_texture(
                        "art",
                        egui::ColorImage::from_rgba_unmultiplied([a.width, a.height], &a.rgba),
                        Self::ART_TEXTURE,
                    ),
                    dominant: Color32::from_rgb(a.dominant[0], a.dominant[1], a.dominant[2]),
                    palette: a.palette.map(|[r, g, b]| Color32::from_rgb(r, g, b)),
                });
            }
        }
        let target_accent = ACCENTS[self.core.accent % ACCENTS.len()].1;
        set_accent_now(approach_color(accent(), target_accent, 10.0, dt));
        let target_halo = self.art.as_ref().map_or(accent(), |a| a.dominant);
        self.halo = approach_color(self.halo, target_halo, 3.0, dt);
        let target_palette = self.art.as_ref().map_or([accent(); 3], |a| a.palette);
        for (c, t) in self.bg_palette.iter_mut().zip(target_palette) {
            *c = approach_color(*c, t, 1.5, dt);
        }
    }

    /// Position et durée du morceau, en tenant compte d'une demande de saut récente.
    fn timeline(&mut self) -> (f32, Option<f32>) {
        if self.demo {
            return (self.time % 210.0 + 37.0, Some(247.0));
        }
        let (position, duration) = self.core.media.with(|np| np.map_or((0.0, None), |n| (n.position_now(), n.duration_s)));
        if let Some((target, at)) = self.pending_seek {
            let elapsed = self.time - at;
            // Le lecteur a suivi, ou on a assez attendu.
            if (position - (target + elapsed)).abs() < 2.0 || elapsed > 2.5 {
                self.pending_seek = None;
            } else {
                return (target + elapsed, duration);
            }
        }
        (position, duration)
    }

    fn now_playing(&self) -> Option<(String, String, bool)> {
        if self.demo {
            return Some(("Demo track".into(), "Made-up artist".into(), true));
        }
        self.core.media.with(|np| np.map(|n| (n.title.clone(), n.artist.clone(), n.playing)))
    }

    fn handle_platform_events(&mut self, ctx: &egui::Context) {
        loop {
            let Some(event) = self.core.platform.as_ref().and_then(|p| p.poll()) else { return };
            match event {
                PlatformEvent::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                PlatformEvent::ToggleRadio => {
                    self.stop_blind_test();
                    self.core.toggle_radio();
                }
                PlatformEvent::Quit => {
                    crate::crashlog::log("quit: requested from the tray");
                    self.core.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    /// Raccourcis de la fenêtre. Ignorés pendant qu'on écrit dans un champ.
    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        // Sans répétition : garder la touche enfoncée ne saute pas dix morceaux.
        let pressed = |key: Key| {
            ctx.input_mut(|i| {
                let first = i.events.iter().any(|e| {
                    matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, modifiers, .. } if *k == key && *modifiers == Modifiers::NONE)
                });
                if first {
                    i.consume_key(Modifiers::NONE, key);
                }
                first
            })
        };
        for (key, cmd) in [
            (Key::Space, MediaCommand::PlayPause),
            (Key::ArrowLeft, MediaCommand::Previous),
            (Key::ArrowRight, MediaCommand::Next),
        ] {
            if pressed(key) {
                self.core.media.send(cmd);
            }
        }
        // Pendant le test à l'aveugle, O ne doit pas révéler ce qu'on écoute.
        if pressed(Key::O) && self.blind.is_none() {
            self.core.toggle_radio();
        }
    }

    fn wanted_mode(&self) -> WindowMode {
        if self.core.mini {
            WindowMode::Mini
        } else if self.core.visualizer {
            WindowMode::Visualizer
        } else if self.core.panel_open {
            WindowMode::Panel
        } else {
            WindowMode::Full
        }
    }

    /// Applique la taille, le niveau et le plein écran de la disposition voulue.
    fn apply_window_mode(&mut self, ctx: &egui::Context) {
        let mode = self.wanted_mode();
        let previous = self.applied_mode;
        // En mode complet, on retient la hauteur choisie par l'utilisateur.
        if matches!(previous, Some(WindowMode::Full | WindowMode::Panel)) {
            let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            if let Some(h) = ctx.input(|i| i.viewport().inner_rect.map(|r| r.height()))
                && !fullscreen && h >= MIN_H {
                    self.normal_height = h;
                }
        }
        if previous == Some(mode) {
            return;
        }
        let height = self.normal_height;
        let cmd = |c| ctx.send_viewport_cmd(c);
        if previous == Some(WindowMode::Visualizer) {
            cmd(egui::ViewportCommand::Fullscreen(false));
        }
        match mode {
            WindowMode::Mini => {
                cmd(egui::ViewportCommand::MinInnerSize(MINI_SIZE));
                cmd(egui::ViewportCommand::InnerSize(MINI_SIZE));
                cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
            }
            WindowMode::Visualizer => {
                self.visualizer_since = self.time;
                cmd(egui::ViewportCommand::Fullscreen(true));
            }
            WindowMode::Full | WindowMode::Panel => {
                // Premier affichage en mode complet : la taille de départ suffit.
                if previous.is_some() || mode == WindowMode::Panel {
                    let width = if mode == WindowMode::Panel { MAIN_W + PANEL_W } else { MAIN_W };
                    cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
                    let current = ctx.input(|i| i.viewport().inner_rect.map(|r| r.width()));
                    match (previous, current) {
                        // Panneau ouvert ou fermé : la fenêtre s'élargit en glissant.
                        (Some(WindowMode::Full | WindowMode::Panel), Some(from)) if (from - width).abs() > 1.0 => {
                            cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(MAIN_W, MIN_H)));
                            self.width_anim = Some((from, width, ctx.input(|i| i.time)));
                        }
                        _ => {
                            self.width_anim = None;
                            cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(width, MIN_H)));
                            cmd(egui::ViewportCommand::InnerSize(Vec2::new(width, height)));
                        }
                    }
                }
            }
        }
        self.applied_mode = Some(mode);
    }

    /// Fait avancer l'élargissement animé de la fenêtre (panneau latéral).
    fn step_width_anim(&mut self, ctx: &egui::Context) {
        const DURATION: f32 = 0.26;
        let Some((from, to, start)) = self.width_anim else { return };
        let t = ((ctx.input(|i| i.time) - start) as f32 / DURATION).clamp(0.0, 1.0);
        let width = lerp(from, to, ease_out_cubic(t)).round();
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(width, self.normal_height)));
        if t >= 1.0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(to, MIN_H)));
            self.width_anim = None;
        } else {
            ctx.request_repaint();
        }
    }

    /// Opacité d'apparition d'une section : les cartes arrivent l'une après l'autre.
    fn reveal(&self, index: usize) -> f32 {
        ease_out_cubic((self.time - 0.05 - index as f32 * 0.07) / 0.35)
    }

    fn output_level(&self) -> f32 {
        db_frac(self.out_db[0].max(self.out_db[1]), 36.0)
    }

    fn radio_anim(&self, ctx: &egui::Context) -> f32 {
        // Pendant le test à l'aveugle, les couleurs ne doivent rien trahir.
        let on = self.core.settings.radio_on || self.blind.is_some();
        ease_out_cubic(ctx.animate_bool_with_time(Id::NULL.with("radio_anim"), on, 0.35))
    }

    fn set_radio(&mut self, on: bool) {
        let mut s = self.core.settings;
        s.radio_on = on;
        self.core.set_settings(s);
    }

    /// Fond animé : trois grandes taches de couleur (palette de la pochette) qui
    /// dérivent lentement et respirent avec les graves.
    fn draw_ambient(&self, ui: &egui::Ui, rect: Rect) {
        let p = ui.painter().with_clip_rect(rect.shrink(1.0));
        let t = self.time;
        let has_art = self.art.is_some();
        let strength = if has_art { 0.55 + 0.5 * self.bass_energy } else { 0.18 };
        let size = rect.width().max(rect.height());
        for (k, color) in self.bg_palette.iter().enumerate() {
            let k = k as f32;
            let pos = rect.center()
                + Vec2::new(
                    (t * 0.05 * (k + 1.0) + k * 2.1).sin() * rect.width() * 0.38,
                    (t * 0.037 * (k + 1.5) + k * 1.3).cos() * rect.height() * 0.38,
                );
            glow(&p, pos, size * (0.45 + 0.08 * k), *color, strength);
        }
    }

    /// Mipmaps : la pochette est réduite à ~50 px sur le vinyle, sans eux elle
    /// scintille et paraît pixelisée en tournant.
    const ART_TEXTURE: egui::TextureOptions = egui::TextureOptions {
        mipmap_mode: Some(egui::TextureFilter::Linear),
        ..egui::TextureOptions::LINEAR
    };

    /// Vitesse d'un 33 tours, en radians par seconde.
    const VINYL_SPEED: f32 = 33.333 / 60.0 * std::f32::consts::TAU;

    /// Fait tourner le vinyle : il démarre et s'arrête en douceur, comme une
    /// platine, et ne coûte plus rien une fois à l'arrêt.
    fn step_vinyl(&mut self, dt: f32) {
        let playing = self.now_playing().is_some_and(|(_, _, playing)| playing);
        let target = if playing { Self::VINYL_SPEED } else { 0.0 };
        self.vinyl_speed += (target - self.vinyl_speed) * (1.0 - (-dt * 2.2).exp());
        if (self.vinyl_speed - target).abs() < 0.01 {
            self.vinyl_speed = target;
        }
        self.vinyl_angle = (self.vinyl_angle + self.vinyl_speed * dt) % std::f32::consts::TAU;
    }

    /// Vinyle dans `rect` : la pochette sert d'étiquette et tourne avec le disque,
    /// les sillons et le reflet de lumière restent fixes.
    fn draw_art(&self, ui: &egui::Ui, rect: Rect) {
        use std::f32::consts::TAU;
        let p = ui.painter();
        let c = rect.center();
        let r = rect.width().min(rect.height()) / 2.0;
        let label_r = r * vinyl::LABEL;
        if let Some(art) = &self.art {
            glow(p, c, r * 1.8, art.dominant, 0.5 + self.bass_energy);
        }

        // Ombre portée, puis le disque (matière + reflets, teintés par l'accent).
        p.circle_filled(c + Vec2::new(0.0, r * 0.05), r * 1.01, Color32::from_black_alpha(70));
        let square = Rect::from_center_size(c, Vec2::splat(2.0 * r));
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        p.image(self.vinyl.body.id(), square, uv, vinyl::body_tint(accent()));
        p.image(self.vinyl.shine.id(), square, uv, vinyl::shine_tint(accent()));
        let segs = 96;

        // Étiquette : la pochette, tournée de l'angle du disque.
        match &self.art {
            Some(art) => {
                // Le maillage n'est pas anti-crénelé par egui : on ajoute un
                // anneau d'un pixel qui passe en transparent sur le bord.
                let feather = 1.0 / ui.ctx().pixels_per_point();
                let mut label = egui::Mesh::with_texture(art.texture.id());
                label.vertices.push(egui::epaint::Vertex { pos: c, uv: Pos2::new(0.5, 0.5), color: Color32::WHITE });
                for k in 0..=segs {
                    let a = k as f32 / segs as f32 * TAU;
                    let dir = Vec2::new(a.cos(), a.sin());
                    let uv_a = a - self.vinyl_angle;
                    let uv = Pos2::new(0.5 + 0.5 * uv_a.cos(), 0.5 + 0.5 * uv_a.sin());
                    label.vertices.push(egui::epaint::Vertex { pos: c + dir * (label_r - feather * 0.5), uv, color: Color32::WHITE });
                    label.vertices.push(egui::epaint::Vertex { pos: c + dir * (label_r + feather * 0.5), uv, color: Color32::TRANSPARENT });
                    if k > 0 {
                        let (i0, o0, i1, o1) = (2 * k as u32 - 1, 2 * k as u32, 2 * k as u32 + 1, 2 * k as u32 + 2);
                        label.add_triangle(0, i0, i1);
                        label.add_triangle(i0, o0, i1);
                        label.add_triangle(i1, o0, o1);
                    }
                }
                p.add(egui::Shape::mesh(label));
            }
            None => {
                // Pas de pochette : étiquette à la couleur d'accent, avec un repère
                // pour voir le disque tourner.
                p.circle_filled(c, label_r, mix(accent_deep(), SURFACE, 0.35));
                let mark = Vec2::new(self.vinyl_angle.cos(), self.vinyl_angle.sin());
                p.line_segment([c + mark * label_r * 0.35, c + mark * label_r * 0.8], Stroke::new((r * 0.05).max(1.5), accent()));
            }
        }
        // Reflet sur l'étiquette, fixe lui aussi : plus fort face à la lampe.
        let mut gloss = egui::Mesh::default();
        gloss.colored_vertex(c, Color32::TRANSPARENT);
        for k in 0..=segs {
            let a = k as f32 / segs as f32 * TAU;
            let facing = (a - vinyl::LIGHT).cos().max(0.0);
            gloss.colored_vertex(c + Vec2::new(a.cos(), a.sin()) * label_r, Color32::from_white_alpha((facing.powi(3) * 34.0) as u8));
            if k > 0 {
                gloss.add_triangle(0, k as u32, k as u32 + 1);
            }
        }
        p.add(egui::Shape::mesh(gloss));
        p.circle_stroke(c, label_r + 0.3, Stroke::new(1.0, Color32::from_black_alpha(110)));
        // Trou central.
        let hole = (r * 0.045).max(1.8);
        p.circle_filled(c, hole * 1.9, Color32::from_white_alpha(18));
        p.circle_filled(c, hole, Color32::from_rgb(0x0b, 0x0b, 0x0d));
    }

    // --- Mode complet ------------------------------------------------------------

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
                accent(),
            );
        }
        p.text(Pos2::new(rect.left() + 40.0, rect.center().y), Align2::LEFT_CENTER, "radio fx", FontId::proportional(22.0), TEXT);

        // Pastille d'état.
        let running = self.core.running();
        let (label, color) = match (&self.core.engine, self.core.settings.radio_on) {
            _ if self.blind.is_some() => ("Blind test".to_string(), accent()),
            (None, _) => ("Stopped".to_string(), MUTED),
            (Some(e), true) if e.in_rate != e.out_rate => (
                format!("Live · {:.1} → {:.1} kHz", e.in_rate as f32 / 1000.0, e.out_rate as f32 / 1000.0),
                accent(),
            ),
            (Some(e), true) => (format!("Live · {:.1} kHz", e.in_rate as f32 / 1000.0), accent()),
            (Some(_), false) => ("Original sound".to_string(), WARM),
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

        // Mise à jour disponible : bouton à côté de la pastille.
        let update = self.core.updater.state();
        let update_label = match update {
            UpdateState::Available { .. } => Some("Update"),
            UpdateState::Downloading => Some("Downloading…"),
            _ => None,
        };
        if let Some(label) = update_label {
            let mut slot = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(Pos2::new(pill.right() + 10.0, rect.center().y - 16.0), Vec2::new(140.0, 32.0)))
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let pulse = 0.5 + 0.5 * (self.time * 2.5).sin();
            let r = pill_button(&mut slot, label, 140.0, true);
            slot.painter().rect_stroke(r.rect.expand(2.0 + 2.0 * pulse), CornerRadius::same(18), Stroke::new(1.5, accent().gamma_multiply(0.5 * (1.0 - pulse))), StrokeKind::Outside);
            if r.clicked() {
                self.core.updater.install();
            }
        }

        // À droite : marche / arrêt, puis compact, réduire et fermer.
        let mut right = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(Pos2::new(rect.right() - 192.0, rect.top()), rect.right_bottom()))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        right.spacing_mut().item_spacing.x = 6.0;
        let level = self.output_level();
        if power_button(&mut right, running, level)
            .on_hover_text(if running { "Stop" } else { "Start" })
            .clicked()
        {
            if running {
                self.core.stop();
            } else {
                self.core.start();
            }
        }
        right.add_space(8.0);
        let panel_hint = if self.core.panel_open { "Close the panel" } else { "EQ, headphones, presets, lyrics, settings" };
        if window_button(&mut right, WinButton::Panel).on_hover_text(panel_hint).clicked() {
            self.core.panel_open = !self.core.panel_open;
        }
        if window_button(&mut right, WinButton::Compact).on_hover_text("Compact mode").clicked() {
            self.core.mini = true;
        }
        self.minimize_and_close(&mut right);
    }

    fn minimize_and_close(&mut self, ui: &mut egui::Ui) {
        if window_button(ui, WinButton::Minimize).on_hover_text("Minimize").clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        let close_hint = if platform::SUPPORTS_TRAY && self.core.platform.is_some() {
            "Close (Radio FX keeps running in the system tray)"
        } else {
            "Close"
        };
        if window_button(ui, WinButton::Close).on_hover_text(close_hint).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn draw_monitor(&mut self, ui: &mut egui::Ui) {
        let rect = card(ui, 244.0, None);
        let inner = rect.shrink(PAD);
        let ctx = ui.ctx().clone();
        let radio = self.radio_anim(&ctx);
        let left_w = 276.0;

        // Sélecteur original / radio.
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(inner.min, Vec2::new(left_w, 40.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        if let Some(test) = &self.blind {
            // Pendant le test : A / B, synchronisé avec l'onglet Test.
            let listening = test.listening;
            if let Some(i) = segmented(&mut child, Id::NULL.with("mode_blind"), Vec2::new(left_w, 40.0), &["A", "B"], Some(listening)) {
                if let Some(t) = &mut self.blind {
                    t.listening = i;
                }
                self.apply_blind();
            }
        } else {
            let current = Some(self.core.settings.radio_on as usize);
            if let Some(i) = segmented(&mut child, Id::NULL.with("mode"), Vec2::new(left_w, 40.0), &["Original", "Radio"], current) {
                self.set_radio(i == 1);
            }
        }

        // Morceau en cours, ou message d'état.
        let block = Rect::from_min_size(inner.min + Vec2::new(0.0, 52.0), Vec2::new(left_w, 98.0));
        // Le vinyle à gauche ; titre, progression et boutons à sa droite.
        let art_rect = Rect::from_min_size(block.min, Vec2::splat(block.height()));
        let tx = art_rect.right() + 14.0;
        let tw = block.right() - tx;
        let playing = self.now_playing();
        if !self.core.status.is_empty() && !self.demo {
            let galley = ui.painter().layout(self.core.status.clone(), FontId::proportional(12.0), WARM, left_w);
            ui.painter().galley(block.min, galley, WARM);
        } else if let Some((title, artist, is_playing)) = playing {
            self.draw_art(ui, art_rect);
            let p = ui.painter();
            text_ellipsis(p, Pos2::new(tx, block.top()), &title, 14.0, TEXT, tw);
            text_ellipsis(p, Pos2::new(tx, block.top() + 19.0), &artist, 12.0, MUTED, tw);

            // Progression : la position demandée reste affichée le temps que le lecteur suive.
            let (position, duration) = self.timeline();
            if let Some(duration) = duration {
                let bar = Rect::from_min_size(Pos2::new(tx, block.top() + 38.0), Vec2::new(tw, 12.0));
                if let Some(target) = progress_bar(ui, bar, position, duration, &mut self.seek_preview) {
                    self.core.media.send(MediaCommand::Seek(target));
                    self.pending_seek = Some((target, self.time));
                }
                let y = block.top() + 57.0;
                lcd(ui.painter(), Pos2::new(tx, y), Align2::LEFT_CENTER, &format_time(self.seek_preview.unwrap_or(position)), 10.0, VALUE);
                lcd(ui.painter(), Pos2::new(block.right(), y), Align2::RIGHT_CENTER, &format_time(duration), 10.0, VALUE);
            }

            // Boutons centrés sous la progression.
            let row_w = 3.0 * 30.0 + 2.0 * 10.0;
            let mut controls = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(Pos2::new(tx + (tw - row_w) / 2.0, block.bottom() - 30.0), Vec2::new(row_w, 30.0)))
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            controls.spacing_mut().item_spacing.x = 10.0;
            for cmd in [MediaCommand::Previous, MediaCommand::PlayPause, MediaCommand::Next] {
                if media_button(&mut controls, cmd, is_playing, 30.0).clicked() {
                    self.core.media.send(cmd);
                }
            }
        } else {
            self.draw_art(ui, art_rect);
            let app = if self.core.direct { self.core.direct_app_name() } else { "Spotify".into() };
            let p = ui.painter();
            text(p, Pos2::new(tx, block.center().y - 11.0), Align2::LEFT_CENTER, "Nothing playing", 14.0, TEXT);
            text_ellipsis(p, Pos2::new(tx, block.center().y + 2.0), &format!("Play a song in {app}"), 12.0, MUTED, tw);
        }

        // Volume égal + volume perçu.
        let row_y = inner.bottom() - 46.0;
        let mut toggle_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(Pos2::new(inner.left(), row_y - 11.0), Vec2::new(40.0, 22.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let mut matched = self.core.settings.match_loudness;
        if toggle(&mut toggle_ui, "match_loudness", &mut matched) {
            let mut s = self.core.settings;
            s.match_loudness = matched;
            self.core.set_settings(s);
        }
        let p = ui.painter();
        let match_label = if matched { format!("Match volume  {:+.1} dB", self.match_db) } else { "Match volume".to_string() };
        text(p, Pos2::new(inner.left() + 48.0, row_y), Align2::LEFT_CENTER, &match_label, 12.0, if matched { TEXT } else { MUTED });
        let lufs = if self.lufs > -59.0 { format!("{:.1} LUFS", self.lufs) } else { "— LUFS".to_string() };
        lcd(p, Pos2::new(inner.left() + left_w, row_y), Align2::RIGHT_CENTER, &lufs, 11.0, VALUE);

        // Niveaux de sortie L / R.
        for (i, ch) in ["L", "R"].iter().enumerate() {
            let y = inner.bottom() - 23.0 + i as f32 * 17.0;
            // JetBrains Mono : le R de Space Grotesk ressemble à un A à cette taille.
            mono(p, Pos2::new(inner.left(), y - 1.0), Align2::LEFT_CENTER, ch, 11.5, MUTED);
            let bar = Rect::from_min_size(Pos2::new(inner.left() + 16.0, y - 3.0), Vec2::new(left_w - 70.0, 6.0));
            level_meter(p, bar, self.out_db[i], 48.0);
            let v = if self.out_db[i] <= -59.0 { "−∞".to_string() } else { format!("{:.1}", self.out_db[i]) };
            lcd(p, Pos2::new(inner.left() + left_w, y), Align2::RIGHT_CENTER, &v, 11.0, VALUE);
        }

        // Analyseur de spectre, avec halo teinté par la pochette.
        let spec = Rect::from_min_max(Pos2::new(inner.left() + left_w + 18.0, inner.top()), inner.right_bottom());
        p.rect_filled(spec, CornerRadius::same(10), inset_fill());
        let spec_p = p.with_clip_rect(spec.shrink(1.0));
        glow(&spec_p, Pos2::new(spec.center().x, spec.bottom() - 40.0), spec.width() * 0.6, self.halo, radio * (0.25 + self.bass_energy * 1.6));
        let area = Rect::from_min_max(spec.min + Vec2::new(12.0, 14.0), Pos2::new(spec.right() - 12.0, spec.bottom() - 46.0));
        spectrum_bars(&spec_p, area, &self.spectrum, &self.peak_hold, radio, true);
        // Bouton du visualiseur plein écran, dans le coin du spectre.
        let mut corner = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(Pos2::new(spec.right() - 36.0, spec.top() + 6.0), Vec2::splat(30.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        if window_button(&mut corner, WinButton::Fullscreen).on_hover_text("Fullscreen visualizer").clicked() {
            self.core.visualizer = true;
        }
        // Repères de fréquence (bandes espacées en log de 40 Hz à 16 kHz).
        let bw = area.width() / SPECTRUM_BANDS as f32;
        for (label, hz) in [("60", 60.0f32), ("250", 250.0), ("1k", 1000.0), ("4k", 4000.0), ("16k", 16000.0)] {
            let f = (hz / 40.0).ln() / (16000.0f32 / 40.0).ln();
            let x = area.left() + bw / 2.0 + (area.width() - bw) * f;
            mono(&spec_p, Pos2::new(x, spec.bottom() - 6.0), Align2::CENTER_BOTTOM, label, 9.5, MUTED);
        }
    }

    fn draw_knobs(&mut self, ui: &mut egui::Ui, dt: f32) {
        let rect = card(ui, 296.0, Some("Processing"));

        // Presets, en haut à droite de la carte.
        let preset_w = 330.0;
        let mut corner = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(Pos2::new(rect.right() - PAD - preset_w, rect.top() + 9.0), Vec2::new(preset_w, 30.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        // Dernière station du cadran : les réglages perso. Toucher un bouton y
        // amène l'aiguille ; cliquer dessus les retrouve après un preset.
        let mut names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
        names.push("Custom");
        let mut enabled = vec![true; PRESETS.len()];
        enabled.push(self.core.custom_tone.is_some());
        let current = self.core.settings.matching_preset().unwrap_or(PRESETS.len());
        if let Some(i) = fm_dial(&mut corner, Id::NULL.with("preset"), Vec2::new(preset_w, 30.0), &names, &enabled, Some(current)) {
            let s = match (PRESETS.get(i), self.core.custom_tone) {
                (Some(p), _) => self.core.settings.with_preset(p),
                (None, Some(t)) => self.core.settings.with_tone(t),
                (None, None) => self.core.settings,
            };
            self.core.set_settings(s);
        }

        // Type de station (FM, AM, vintage), juste après le titre de la carte.
        let station_w = 184.0;
        let mut station_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(Pos2::new(rect.left() + 100.0, rect.top() + 9.0), Vec2::new(station_w, 30.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        let labels = Station::ALL.map(Station::label);
        if let Some(i) = segmented(&mut station_ui, Id::NULL.with("station"), Vec2::new(station_w, 30.0), &labels, Some(self.core.settings.station.index())) {
            let mut s = self.core.settings;
            s.station = Station::from_index(i);
            self.core.set_settings(s);
        }

        // Deux rangées : 5 potards puis 4, centrés dans des colonnes égales.
        let area = Rect::from_min_max(rect.left_top() + Vec2::new(PAD, 52.0), rect.right_bottom() - Vec2::new(PAD, 8.0));
        let slot = area.width() / KNOBS_FIRST_ROW as f32;
        let reference = self.core.settings.with_preset(&PRESETS.get(current).unwrap_or(&PRESETS[DEFAULT_PRESET]));
        let mut s = self.core.settings;
        let mut changed = false;
        for (i, spec) in KNOBS.iter().enumerate() {
            let (row, col) = if i < KNOBS_FIRST_ROW { (0, i as f32) } else { (1, (i - KNOBS_FIRST_ROW) as f32 + 0.5) };
            let center_x = area.left() + slot * (col + 0.5);
            let top = area.top() + row as f32 * (KNOB_SIZE.y + 12.0);
            let knob_rect = Rect::from_min_size(Pos2::new(center_x - KNOB_SIZE.x / 2.0, top), KNOB_SIZE);
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(knob_rect));
            let mut r = reference;
            let default = if spec.label == "Volume" { 0.0 } else { *(spec.field)(&mut r) };
            changed |= knob(&mut child, (spec.field)(&mut s), &mut self.knob_shown[i], default, spec, dt);
        }
        // Séparateur discret entre les deux rangées.
        let y = area.top() + KNOB_SIZE.y + 6.0;
        ui.painter().line_segment(
            [Pos2::new(area.left() + 40.0, y), Pos2::new(area.right() - 40.0, y)],
            Stroke::new(1.0, CARD_BORDER),
        );
        if changed {
            self.core.set_settings(s);
        }
    }

    fn draw_dynamics(&mut self, ui: &mut egui::Ui) {
        let rect = card(ui, 144.0, Some("Gain reduction"));
        self.main_bottom = rect.bottom();

        // AGC : interrupteur + gain actuel, en haut à droite.
        let mut corner = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(Pos2::new(rect.right() - PAD - 40.0, rect.top() + 12.0), Vec2::new(40.0, 22.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        let mut agc = self.core.settings.agc;
        if toggle(&mut corner, "agc", &mut agc) {
            let mut s = self.core.settings;
            s.agc = agc;
            self.core.set_settings(s);
        }
        let p = ui.painter();
        let agc_label = if agc { format!("Auto volume  {:+.1} dB", self.agc_db) } else { "Auto volume".to_string() };
        text(p, Pos2::new(rect.right() - PAD - 52.0, rect.top() + 23.0), Align2::RIGHT_CENTER, &agc_label, 12.5, if agc { TEXT } else { MUTED });

        let labels = ["Bass", "Low mids", "Mids", "Presence", "Treble", "Limiter"];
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
            let value = if self.gr_db[i] < 0.05 { "0.0 dB".to_string() } else { format!("−{:.1} dB", self.gr_db[i]) };
            lcd(p, Pos2::new(x + col_w, y), Align2::RIGHT_CENTER, &value, 11.0, VALUE);
        }
    }

    fn draw_accent_picker(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Color").color(MUTED));
            ui.add_space(8.0);
            for (i, (name, color)) in ACCENTS.iter().enumerate() {
                let (rect, response) = alloc(ui, Vec2::splat(26.0), Id::NULL.with(("accent", i)), Sense::click());
                let press = press_feedback(ui, &response, *color);
                let hover = ui.ctx().animate_bool_with_time(response.id, response.hovered(), 0.12) - 0.6 * press;
                let selected = ui.ctx().animate_bool_with_time(response.id.with("sel"), self.core.accent == i, 0.2);
                let p = ui.painter_at(rect.expand(3.0));
                p.circle_filled(rect.center(), 9.0 + 2.0 * hover, *color);
                if selected > 0.0 {
                    p.circle_stroke(rect.center(), 12.5, Stroke::new(2.0, color.gamma_multiply(selected)));
                }
                if response.on_hover_text(*name).clicked() {
                    self.core.set_accent(i);
                }
            }
        });
    }

    fn draw_full(&mut self, ui: &mut egui::Ui, dt: f32) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        self.draw_ambient(ui, full);

        // En-tête fixe sur toute la largeur : il sert aussi de barre de titre.
        let header_opacity = self.reveal(0);
        egui::Frame::NONE.inner_margin(egui::Margin { left: 20, right: 14, top: 12, bottom: 0 }).show(ui, |ui| {
            ui.multiply_opacity(header_opacity);
            self.draw_header(ui);
        });
        let body_top = ui.cursor().top();

        // Colonne principale.
        let main_rect = Rect::from_min_max(Pos2::new(full.left(), body_top), Pos2::new(full.left() + MAIN_W, full.bottom()));
        let mut main = ui.new_child(egui::UiBuilder::new().max_rect(main_rect).layout(egui::Layout::top_down(egui::Align::Min)));
        let scrolled = egui::ScrollArea::vertical().id_salt("main_scroll").auto_shrink(false).show(&mut main, |ui| {
            egui::Frame::NONE.inner_margin(egui::Margin { left: 20, right: 20, top: 8, bottom: 20 }).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 14.0;
                let sections: [fn(&mut Self, &mut egui::Ui, f32); 3] = [
                    |a, ui, _| a.draw_monitor(ui),
                    |a, ui, dt| a.draw_knobs(ui, dt),
                    |a, ui, _| a.draw_dynamics(ui),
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

        // Panneau latéral : glisse depuis la droite en apparaissant.
        self.panel_t = approach(self.panel_t, if self.core.panel_open { 1.0 } else { 0.0 }, 14.0, dt);
        // Pendant la fermeture, le panneau reste dessiné le temps que la fenêtre
        // se resserre par-dessus.
        let closing = !self.core.panel_open && self.width_anim.is_some_and(|(from, to, _)| to < from);
        if (self.core.panel_open || closing) && full.width() > MAIN_W + 40.0 {
            let t = ease_out_cubic(self.panel_t);
            let offset = (1.0 - t) * 40.0;
            // Le bas du panneau s'aligne sur la dernière carte de gauche (sans tenir
            // compte du défilement de la colonne).
            let natural_bottom = self.main_bottom + scrolled.state.clamped_offset().y;
            let bottom = if natural_bottom > body_top + 200.0 { natural_bottom.min(full.bottom() - 20.0) } else { full.bottom() - 20.0 };
            let panel_rect = Rect::from_min_max(
                Pos2::new(full.left() + MAIN_W + offset, body_top + 8.0),
                // Largeur fixe : la fenêtre qui s'élargit dévoile le panneau au lieu
                // de le recomposer à chaque image.
                Pos2::new(full.right().max(full.left() + MAIN_W + PANEL_W) - 20.0 + offset, bottom),
            );
            let p = ui.painter();
            p.rect_filled(panel_rect, CornerRadius::same(RADIUS), card_fill().gamma_multiply(t));
            p.rect_stroke(panel_rect, CornerRadius::same(RADIUS), Stroke::new(1.0, CARD_BORDER.gamma_multiply(t)), StrokeKind::Inside);
            let mut panel = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(panel_rect.shrink(PAD))
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            panel.set_clip_rect(panel_rect.shrink(2.0));
            panel.multiply_opacity(t);
            self.draw_panel(&mut panel);
        }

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
        for (dx, dy) in [(6.0, 12.0), (12.0, 6.0), (12.0, 12.0)] {
            ui.painter().circle_filled(grip.left_top() + Vec2::new(dx - 3.0, dy - 3.0), 1.2, MUTED.gamma_multiply(0.6));
        }
    }

    // --- Mode compact ---------------------------------------------------------

    fn draw_mini(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        self.draw_ambient(ui, full);
        // Toute la barre sert à déplacer la fenêtre.
        let drag = ui.interact(full, Id::NULL.with("mini_drag"), Sense::click_and_drag());
        if drag.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            self.core.mini = false;
        }
        let radio = self.radio_anim(&ctx);
        let inner = full.shrink(10.0);

        // Pochette.
        let art_rect = Rect::from_min_size(inner.min, Vec2::splat(inner.height()));
        self.draw_art(ui, art_rect);

        // Titre / artiste, et fine barre de progression dessous.
        let tx = art_rect.right() + 12.0;
        let tw = 160.0;
        let now = self.now_playing();
        let (title, artist) = match &now {
            Some((t, a, _)) => (t.clone(), a.clone()),
            None => ("radio fx".to_string(), if self.core.running() { "Live".to_string() } else { "Stopped".to_string() }),
        };
        let p = ui.painter();
        text_ellipsis(p, Pos2::new(tx, inner.top() + 4.0), &title, 13.5, TEXT, tw);
        text_ellipsis(p, Pos2::new(tx, inner.top() + 24.0), &artist, 11.5, MUTED, tw);
        if now.is_some() {
            let (position, duration) = self.timeline();
            if let Some(duration) = duration {
                let bar = Rect::from_min_size(Pos2::new(tx, inner.bottom() - 10.0), Vec2::new(tw, 10.0));
                if let Some(target) = progress_bar(ui, bar, position, duration, &mut self.seek_preview) {
                    self.core.media.send(MediaCommand::Seek(target));
                    self.pending_seek = Some((target, self.time));
                }
            }
        }

        // Précédent / lecture / suivant.
        let controls = Rect::from_min_size(Pos2::new(tx + tw + 12.0, inner.top()), Vec2::new(92.0, inner.height()));
        let mut ctl = ui.new_child(
            egui::UiBuilder::new()
                .scope_id(Id::NULL.with("mini_controls"))
                .max_rect(controls)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        ctl.spacing_mut().item_spacing.x = 4.0;
        let playing = now.as_ref().is_some_and(|n| n.2);
        for cmd in [MediaCommand::Previous, MediaCommand::PlayPause, MediaCommand::Next] {
            let size = if cmd == MediaCommand::PlayPause { 32.0 } else { 26.0 };
            if media_button(&mut ctl, cmd, playing, size).clicked() {
                self.core.media.send(cmd);
            }
        }

        // Mini spectre.
        let p = ui.painter();
        let spec = Rect::from_min_size(Pos2::new(controls.right() + 12.0, inner.top() + 6.0), Vec2::new(96.0, inner.height() - 12.0));
        glow(p, spec.center(), spec.width() * 0.6, self.halo, radio * self.bass_energy * 1.2);
        spectrum_bars(p, spec, &self.spectrum, &self.peak_hold, radio, false);

        // Original / Radio, puis agrandir et fermer.
        let mut right = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_max(Pos2::new(spec.right() + 12.0, inner.top()), inner.right_bottom()))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        right.spacing_mut().item_spacing.x = 4.0;
        if let Some(listening) = self.blind.as_ref().map(|t| t.listening) {
            if let Some(i) = segmented(&mut right, Id::NULL.with("mode_mini_blind"), Vec2::new(112.0, 28.0), &["A", "B"], Some(listening)) {
                if let Some(t) = &mut self.blind {
                    t.listening = i;
                }
                self.apply_blind();
            }
        } else {
            let current = Some(self.core.settings.radio_on as usize);
            if let Some(i) = segmented(&mut right, Id::NULL.with("mode_mini"), Vec2::new(112.0, 28.0), &["Orig.", "Radio"], current) {
                self.set_radio(i == 1);
            }
        }
        right.add_space(6.0);
        if window_button(&mut right, WinButton::Expand).on_hover_text("Full mode").clicked() {
            self.core.mini = false;
        }
        if window_button(&mut right, WinButton::Close).on_hover_text("Close").clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// Fermer la fenêtre pendant un test à l'aveugle remet les réglages d'avant.
impl Drop for RadioApp<'_> {
    fn drop(&mut self) {
        platform::set_waker(None);
        self.stop_blind_test();
    }
}

impl eframe::App for RadioApp<'_> {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.applied_blur != Some(self.core.translucent) {
            let active = platform::set_backdrop(frame, self.core.translucent);
            TRANSLUCENT.store(active, Ordering::Relaxed);
            self.applied_blur = Some(self.core.translucent);
        }
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        self.time += dt;
        self.handle_platform_events(&ctx);
        self.apply_window_mode(&ctx);
        self.step_width_anim(&ctx);
        let frame_dt = ctx.input(|i| i.stable_dt).min(0.1);
        self.step_vinyl(frame_dt);
        let playing = self.demo || self.core.media.with(|np| np.is_some_and(|n| n.playing));
        self.thumbbar.update(frame, playing);
        if let Some(cmd) = platform::take_thumb_click() {
            self.core.media.send(cmd);
        }
        if self.core.updater.state() == UpdateState::Installed && !self.core.quit {
            match Updater::relaunch() {
                Ok(()) => {
                    self.core.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Err(e) => self.core.status = format!("Can't restart: {e}"),
            }
        }
        self.handle_shortcuts(&ctx);
        self.core.tick();
        self.core.save_if_due();
        self.update_meters(dt);
        self.update_media(&ctx, dt);
        // Cadence : 60 images/s quand du son passe, moins quand rien ne bouge
        // (les animations demandent elles-mêmes les images dont elles ont besoin).
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let sound = self.demo || self.out_db.iter().any(|&d| d > -55.0) || self.spectrum.iter().any(|&v| v > 0.01);
        let interval = match (minimized, self.core.running(), sound) {
            (true, _, _) => 250,
            (false, true, true) => 16,
            // Le vinyle tourne : 60 images/s aussi, mais pas plus (un écran à 144 Hz
            // ferait travailler la carte graphique pour rien).
            (false, _, _) if self.vinyl_speed > 0.0 => 16,
            (false, true, false) => 33,
            (false, false, _) => 50,
        };
        ctx.request_repaint_after(Duration::from_millis(interval));

        let full = ui.max_rect();
        let window_radius = CornerRadius::same(if self.core.visualizer { 0 } else { 12 });
        ui.painter().rect_filled(full, window_radius, window_fill());
        ui.painter().rect_stroke(full, window_radius, Stroke::new(1.0, CARD_BORDER), StrokeKind::Inside);

        // Fichier de config APO glissé sur la fenêtre : import comme correction casque.
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
            i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect()
        });
        if let Some(path) = dropped.into_iter().next() {
            self.core.import_apo(&path);
            self.core.panel_open = true;
            self.core.panel_tab = 1;
        }

        match self.applied_mode.unwrap_or(WindowMode::Full) {
            WindowMode::Mini => self.draw_mini(ui),
            WindowMode::Visualizer => self.draw_visualizer(ui),
            WindowMode::Full | WindowMode::Panel => self.draw_full(ui, dt),
        }
    }
}
