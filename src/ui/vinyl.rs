//! Textures du vinyle, calculées une seule fois au démarrage.
//!
//! Les sillons sont des cercles : le disque peut rester une image fixe, et seule
//! l'étiquette tourne. Les reflets restent donc à la même place, comme sous une
//! vraie lampe.
//!
//! Deux couches sans couleur, teintées à l'affichage par l'accent (qui s'anime) :
//! - `body` : la matière (sillons, plages entre les morceaux), en niveaux de gris ;
//! - `shine` : les reflets, à ajouter par-dessus.

use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};

/// Rayon de l'étiquette, en fraction du rayon du disque.
pub const LABEL: f32 = 0.5;
/// Début de la zone gravée (avant : la cire lisse autour de l'étiquette).
const WAX: f32 = 0.57;
/// Fin de la zone gravée (après : le bord lisse du disque).
const RIM: f32 = 0.965;
/// Direction de la lampe (radians, y vers le bas) : en haut à gauche.
pub const LIGHT: f32 = -2.35;
/// Côté des textures, en pixels. Les mipmaps s'occupent des petites tailles.
const SIZE: usize = 768;

pub struct VinylTextures {
    pub body: TextureHandle,
    pub shine: TextureHandle,
}

impl VinylTextures {
    pub fn new(ctx: &egui::Context) -> Self {
        let opts = TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..TextureOptions::LINEAR };
        let (body, shine) = images(SIZE);
        Self { body: ctx.load_texture("vinyl-body", body, opts), shine: ctx.load_texture("vinyl-shine", shine, opts) }
    }
}

/// Couleur de la matière pour un accent donné : plus sombre et plus saturée
/// (une puissance assombrit davantage les composantes faibles).
pub fn body_tint(accent: Color32) -> Color32 {
    let f = |v: u8| ((v as f32 / 255.0).powf(1.8) * 0.62 * 255.0) as u8;
    Color32::from_rgb(f(accent.r()), f(accent.g()), f(accent.b()))
}

/// Couleur des reflets : l'accent tiré vers le blanc.
pub fn shine_tint(accent: Color32) -> Color32 {
    let f = |v: u8| ((v as f32 / 255.0 * 0.7 + 0.33).min(1.0) * 255.0) as u8;
    Color32::from_rgb(f(accent.r()), f(accent.g()), f(accent.b()))
}

/// Petit bruit déterministe pour varier la brillance d'un sillon à l'autre.
fn hash(n: f32) -> f32 {
    let h = (n * 12.9898).sin() * 43758.547;
    h - h.floor()
}

fn images(size: usize) -> (ColorImage, ColorImage) {
    let half = size as f32 / 2.0;
    let mut body = Vec::with_capacity(size * size * 4);
    let mut shine = Vec::with_capacity(size * size * 4);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 + 0.5 - half) / half;
            let dy = (y as f32 + 0.5 - half) / half;
            let rho = (dx * dx + dy * dy).sqrt();
            // Bord anti-crénelé.
            let cover = ((1.0 - rho) * half + 0.5).clamp(0.0, 1.0);
            if cover <= 0.0 {
                body.extend_from_slice(&[0; 4]);
                shine.extend_from_slice(&[0; 4]);
                continue;
            }
            let a = dy.atan2(dx);
            let grooved = rho > WAX && rho < RIM;

            // Matière : chaque sillon a sa brillance, et quatre plages plus
            // sombres marquent les pauses entre les morceaux.
            let px = rho * half;
            let h = hash((px * 0.9).floor());
            let wave = 0.5 + 0.5 * (px * 2.3).sin();
            let gaps: f32 = [0.66, 0.74, 0.81, 0.89].iter().map(|t| (-((rho - t) * half / 2.2).powi(2)).exp()).sum();
            let detail = if grooved { (0.78 + 0.14 * h + 0.08 * wave) * (1.0 - 0.28 * gaps.min(1.0)) } else { 0.95 };
            let facing = (a - LIGHT).cos().abs();
            let shade = (0.62 + 0.38 * facing.powf(1.5)) * (0.85 + 0.15 * rho);
            let l = shade * detail * cover;
            body.extend_from_slice(&[byte(l), byte(l), byte(l), byte(cover)]);

            // Reflets : deux traînées opposées face à la lampe, et deux plus
            // faibles en travers. Les sillons les font scintiller.
            let across = (a - LIGHT - std::f32::consts::FRAC_PI_2).cos().abs();
            let mut spec = 0.95 * facing.powi(28) + 0.35 * facing.powi(5) + 0.12 * across.powi(10);
            spec *= (0.55 + if grooved { 0.45 * (0.6 + 0.4 * h) } else { 0.0 }) * ((rho - LABEL) / 0.15).clamp(0.0, 1.0);
            // Arête du bord, éclairée du côté de la lampe.
            let rim = (-((rho - 0.985) * half / 3.0).powi(2)).exp() * 0.35 * (0.5 + 0.5 * (a - LIGHT).cos());
            // Prémultiplié : l'alpha recouvre la matière, le reste s'ajoute.
            let add = (spec * 0.95 + rim) * cover;
            shine.extend_from_slice(&[byte(add), byte(add), byte(add), byte(spec * 0.8 * cover)]);
        }
    }
    (
        ColorImage::from_rgba_premultiplied([size, size], &body),
        ColorImage::from_rgba_premultiplied([size, size], &shine),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_are_transparent_and_center_is_opaque() {
        let (body, shine) = images(64);
        assert_eq!(body.pixels[0].a(), 0);
        assert_eq!(shine.pixels[0].a(), 0);
        assert_eq!(body.pixels[32 * 64 + 20].a(), 255);
    }

    #[test]
    fn highlight_faces_the_light() {
        let (_, shine) = images(256);
        let at = |a: f32| {
            let (x, y) = (128.0 + 100.0 * a.cos(), 128.0 + 100.0 * a.sin());
            shine.pixels[y as usize * 256 + x as usize].r()
        };
        assert!(at(LIGHT) > 3 * at(LIGHT + std::f32::consts::FRAC_PI_2));
    }
}
