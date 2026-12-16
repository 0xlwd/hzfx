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
    }
}
