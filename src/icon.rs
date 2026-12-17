//! Icône générée par le code (fenêtre et zone de notification) :
//! carré sombre arrondi avec une petite forme d'onde vert citron.

/// Renvoie les pixels RGBA d'une icône carrée de `size` pixels de côté.
pub fn rgba(size: u32) -> (Vec<u8>, u32) {
    let s = size as f32;
    let mut px = vec![0u8; (size * size * 4) as usize];
    let radius = s * 0.22;
    let bars = [0.35, 0.6, 0.9, 0.5, 0.75, 0.3];
    let bar_w = s * 0.08;
    let gap = (s * 0.8 - bar_w * bars.len() as f32) / (bars.len() as f32 - 1.0);

    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Distance au bord du carré arrondi, pour un contour anticrénelé.
            let dx = (fx - s / 2.0).abs() - (s / 2.0 - radius);
            let dy = (fy - s / 2.0).abs() - (s / 2.0 - radius);
            let outside = dx.max(0.0).hypot(dy.max(0.0)) - radius;
            let alpha = (0.5 - outside).clamp(0.0, 1.0);
            if alpha == 0.0 {
                continue;
            }
            let mut rgb = [0x16u8, 0x18, 0x1b];
            for (i, h) in bars.iter().enumerate() {
                let left = s * 0.1 + i as f32 * (bar_w + gap);
                let half = s * 0.5 * h * 0.8;
                if fx >= left && fx < left + bar_w && (fy - s / 2.0).abs() < half {
                    rgb = [0xbf, 0xf2, 0x3a];
                }
            }
            let i = ((y * size + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], (alpha * 255.0) as u8]);
        }
    }
    (px, size)
}

/// Petits pictogrammes blancs des boutons de lecture (aperçu de la barre des
/// tâches de Windows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Glyph {
    Previous,
    Play,
    Pause,
    Next,
}

/// Pixels RGBA d'un pictogramme de `size` pixels, anticrénelé (4 × 4 échantillons
/// par pixel).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn glyph_rgba(glyph: Glyph, size: u32) -> Vec<u8> {
    type Tri = [(f32, f32); 3];
    let inside_tri = |t: &Tri, x: f32, y: f32| {
        let side = |(ax, ay): (f32, f32), (bx, by): (f32, f32)| (bx - ax) * (y - ay) - (by - ay) * (x - ax);
        let (a, b, c) = (side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0]));
        (a >= 0.0 && b >= 0.0 && c >= 0.0) || (a <= 0.0 && b <= 0.0 && c <= 0.0)
    };
    let inside_rect = |r: [f32; 4], x: f32, y: f32| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3];
    let shape = |x: f32, y: f32| match glyph {
        Glyph::Play => inside_tri(&[(0.3, 0.18), (0.3, 0.82), (0.84, 0.5)], x, y),
        Glyph::Pause => inside_rect([0.26, 0.2, 0.42, 0.8], x, y) || inside_rect([0.58, 0.2, 0.74, 0.8], x, y),
        Glyph::Previous => inside_rect([0.2, 0.22, 0.32, 0.78], x, y) || inside_tri(&[(0.8, 0.22), (0.8, 0.78), (0.32, 0.5)], x, y),
        Glyph::Next => inside_rect([0.68, 0.22, 0.8, 0.78], x, y) || inside_tri(&[(0.2, 0.22), (0.2, 0.78), (0.68, 0.5)], x, y),
    };
    let n = size as f32;
    let mut px = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let mut hits = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let fx = (x as f32 + (sx as f32 + 0.5) / 4.0) / n;
                    let fy = (y as f32 + (sy as f32 + 0.5) / 4.0) / n;
                    hits += shape(fx, fy) as u32;
                }
            }
            let i = ((y * size + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[255, 255, 255, (hits * 255 / 16) as u8]);
        }
    }
    px
}

#[cfg(test)]
mod tests {
    /// Régénère assets/icon.ico : `cargo test export_icon -- --ignored`
    /// (écrit les pixels bruts, convertis ensuite avec ImageMagick).
    #[test]
    #[ignore]
    fn export_icon() {
        std::fs::create_dir_all("target/icon").unwrap();
        for size in [16, 24, 32, 48, 64, 128, 256, 1024] {
            let (px, _) = super::rgba(size);
            std::fs::write(format!("target/icon/{size}.rgba"), px).unwrap();
        }
        for (name, glyph) in [("prev", super::Glyph::Previous), ("play", super::Glyph::Play), ("pause", super::Glyph::Pause), ("next", super::Glyph::Next)] {
            std::fs::write(format!("target/icon/{name}-20.rgba"), super::glyph_rgba(glyph, 20)).unwrap();
        }
    }
}
