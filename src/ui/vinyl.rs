//! Vinyl textures, computed once at startup.
//!
//! The grooves are circles: the record can stay a still image, and only the label
//! spins. So the reflections stay in the same place, as under a real lamp.
//!
//! Two colorless layers, tinted when displayed:
//! - `body`: the material (grooves, gaps between songs), in shades of gray;
//! - `shine`: the reflections, to add on top.

use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};

/// Radius of the label, as a fraction of the record's radius.
pub const LABEL: f32 = 0.5;
/// Start of the grooves (before: the smooth wax around the label).
const WAX: f32 = 0.57;
/// End of the grooves (after: the smooth edge of the record).
const RIM: f32 = 0.965;
/// Direction of the lamp (radians, y pointing down): top left.
pub const LIGHT: f32 = -2.35;
/// Side of the textures, in pixels. The mipmaps take care of small sizes.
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

/// Color of the material: a black with a hint of blue.
pub fn body_tint(_accent: Color32) -> Color32 {
    Color32::from_rgb(0x25, 0x27, 0x2b)
}

/// Color of the reflections: a silvery white, with a touch of accent.
pub fn shine_tint(accent: Color32) -> Color32 {
    let f = |v: u8| ((0.62 + 0.08 * v as f32 / 255.0) * 255.0) as u8;
    Color32::from_rgb(f(accent.r()), f(accent.g()), f(accent.b()))
}

/// Small deterministic noise, to vary the shine from one groove to the next.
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
            // Antialiased edge.
            let cover = ((1.0 - rho) * half + 0.5).clamp(0.0, 1.0);
            if cover <= 0.0 {
                body.extend_from_slice(&[0; 4]);
                shine.extend_from_slice(&[0; 4]);
                continue;
            }
            let a = dy.atan2(dx);
            let grooved = rho > WAX && rho < RIM;

            // Material: each groove has its own shine, and four darker bands mark
            // the gaps between songs.
            let px = rho * half;
            let h = hash((px * 0.9).floor());
            let wave = 0.5 + 0.5 * (px * 2.3).sin();
            let gaps: f32 = [0.66, 0.74, 0.81, 0.89].iter().map(|t| (-((rho - t) * half / 2.2).powi(2)).exp()).sum();
            let detail = if grooved { (0.62 + 0.28 * h + 0.10 * wave) * (1.0 - 0.45 * gaps.min(1.0)) } else { 0.9 };
            let facing = (a - LIGHT).cos().abs();
            let shade = (0.62 + 0.38 * facing.powf(1.5)) * (0.85 + 0.15 * rho);
            let l = shade * detail * cover;
            body.extend_from_slice(&[byte(l), byte(l), byte(l), byte(cover)]);

            // Reflections: two opposite streaks facing the lamp, and two weaker ones
            // across. The grooves make them shimmer.
            let across = (a - LIGHT - std::f32::consts::FRAC_PI_2).cos().abs();
            let mut spec = 0.95 * facing.powi(28) + 0.22 * facing.powi(5) + 0.12 * across.powi(10);
            spec *= (0.45 + if grooved { 0.55 * (0.35 + 0.65 * h) * (1.0 - 0.6 * gaps.min(1.0)) } else { 0.0 }) * ((rho - LABEL) / 0.15).clamp(0.0, 1.0);
            // Edge of the rim, lit on the lamp's side.
            let rim = (-((rho - 0.985) * half / 3.0).powi(2)).exp() * 0.35 * (0.5 + 0.5 * (a - LIGHT).cos());
            // Premultiplied: the alpha covers the material, the rest is added.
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
        assert_eq!(body.pixels()[0].a(), 0);
        assert_eq!(shine.pixels()[0].a(), 0);
        assert_eq!(body.pixels()[32 * 64 + 20].a(), 255);
    }

    #[test]
    fn highlight_faces_the_light() {
        let (_, shine) = images(256);
        let at = |a: f32| {
            let (x, y) = (128.0 + 100.0 * a.cos(), 128.0 + 100.0 * a.sin());
            shine.pixels()[y as usize * 256 + x as usize].r()
        };
        assert!(at(LIGHT) > 3 * at(LIGHT + std::f32::consts::FRAC_PI_2));
    }
}
