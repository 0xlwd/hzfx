//! Icon of the app, drawn by the code at any size and in any color: a record whose grooves
//! rise and fade away, like a note. Each groove is twice as thick as the one inside it and
//! the outer one twice as wide as the inner one: a ratio of two is an octave.
//!
//! The window and the system tray use the accent color. The files of `assets/` (exe and
//! macOS app) come from the same drawing: see `packaging/icons.sh`.

use std::f32::consts::{PI, SQRT_2, TAU};

type Rgb = [f32; 3];

/// Drawing for a range of sizes. Lengths are in units of 1/512 of the icon, before `scale`.
struct Design {
    /// Radius and thickness of the grooves, from the inside.
    grooves: &'static [(f32, f32)],
    scale: f32,
    /// Height of the lines above the record.
    rise: f32,
    /// Space between the end of the grooves and the first rising line.
    gap: f32,
    /// Label: outer radius, then radius of the hole.
    label: (f32, f32),
    /// Share of a groove that fades in, share of the rising lines that fades out.
    tail: f32,
    fade: f32,
    glow: f32,
}

const LARGE: Design = Design {
    grooves: &[(67.0, 8.0), (134.0 / SQRT_2, 16.0), (134.0, 32.0)],
    scale: 1.03,
    rise: 30.0,
    gap: 15.5,
    label: (36.0, 11.0),
    tail: 0.32,
    fade: 0.98,
    glow: 0.24,
};
/// Two thicker grooves and no hole: details would only blur.
const SMALL: Design = Design {
    grooves: &[(76.0, 30.0), (136.0, 38.0)],
    scale: 1.098,
    rise: 34.0,
    gap: 12.0,
    label: (34.0, 0.0),
    tail: 0.24,
    fade: 0.62,
    glow: 0.0,
};
const TINY: Design = Design {
    grooves: &[(74.0, 42.0), (142.0, 48.0)],
    scale: 1.142,
    label: (27.0, 0.0),
    tail: 0.16,
    fade: 0.45,
    ..SMALL
};

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

impl Design {
    fn for_size(size: u32) -> &'static Design {
        match size {
            0..20 => &TINY,
            20..40 => &SMALL,
            _ => &LARGE,
        }
    }

    /// For a point of the drawing (center of the record at 0, y downward), the two parts of
    /// a groove: on the record, then the rising line. For each: distance to its edge (< 0
    /// inside), position along the groove (0 = its end, 1 = top of the line), opacity there.
    fn groove(&self, (radius, width): (f32, f32), x: f32, y: f32) -> [(f32, f32, f32); 2] {
        let (first, outer) = (self.grooves[0], self.grooves[self.grooves.len() - 1]);
        let top = outer.0 + outer.1 / 2.0 + self.rise;
        // The grooves stop at the same distance from the first line.
        let past_top = ((first.0 - first.1 / 2.0 - self.gap - width / 2.0).max(0.0) / radius).asin();
        let turn = 1.5 * PI + past_top;
        let (arc, line) = (turn * radius, top - width / 2.0);
        let angle = (past_top - PI / 2.0 - y.atan2(x)).rem_euclid(TAU);
        let on_record = if angle <= turn {
            ((x.hypot(y) - radius).abs(), angle * radius)
        } else {
            let end = (past_top - PI / 2.0).sin_cos();
            ((x - radius * end.1).hypot(y - radius * end.0), 0.0)
        };
        let height = (-y).clamp(0.0, line);
        let on_line = ((x - radius).hypot(y + height), arc + height);
        let fade = smooth((y + top) / (self.fade * top)).powf(1.3);
        [(on_record, 1.0), (on_line, fade)].map(|((distance, along), fade)| {
            let t = along / (arc + line);
            (distance - width / 2.0, t, smooth(t / self.tail) * fade)
        })
    }
}

/// Draws the icon: RGBA pixels, `size` × `size`. `color` gives the color along the grooves,
/// from their end (0) to the top of the lines (1).
pub fn draw(size: u32, color: impl Fn(f32) -> [u8; 3]) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let design = Design::for_size(size);
    let color = |t: f32| color(t).map(f32::from);
    let unit = 512.0 / size as f32;
    let mut px = Vec::with_capacity((size * size * 4) as usize);
    for row in 0..size {
        for column in 0..size {
            let (mut sum, mut covered) = ([0.0; 3], 0.0);
            for i in 0..SAMPLES * SAMPLES {
                let at = |pixel: u32, sample: u32| (pixel as f32 + (sample as f32 + 0.5) / SAMPLES as f32) * unit;
                if let Some(c) = design.sample(at(column, i % SAMPLES), at(row, i / SAMPLES), &color) {
                    sum = std::array::from_fn(|k| sum[k] + c[k]);
                    covered += 1.0;
                }
            }
            px.extend(sum.map(|v| (v / f32::max(covered, 1.0)).round() as u8));
            px.push((covered * 255.0 / (SAMPLES * SAMPLES) as f32).round() as u8);
        }
    }
    px
}

impl Design {
    /// Color at a point of the icon (0 to 512), None outside the rounded square.
    fn sample(&self, x: f32, y: f32, color: &impl Fn(f32) -> Rgb) -> Option<Rgb> {
        const HALF: f32 = 232.0;
        const CORNER: f32 = 104.0;
        let (dx, dy) = ((x - 256.0).abs() - HALF + CORNER, (y - 256.0).abs() - HALF + CORNER);
        let edge = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - CORNER;
        if edge > 0.0 {
            return None;
        }
        let v = (y - 24.0) / (2.0 * HALF);
        let mut c = mix([29.0, 31.0, 38.0], [12.0, 13.0, 16.0], v);
        if edge > -6.0 {
            c = mix(c, [255.0; 3], if v < 0.5 { 0.22 - 0.36 * v } else { 0.06 - 0.04 * v });
        }
        let (x, y) = ((x - 256.0) / self.scale, (y - 256.0) / self.scale - self.rise / 2.0);
        let parts = || self.grooves.iter().flat_map(|&g| self.groove(g, x, y));
        let glow = |&(d, _, opacity): &(f32, f32, f32)| self.glow * opacity * (-(d.max(0.0) / 15.0).powi(2)).exp();
        if self.glow > 0.0
            && let Some(p) = parts().max_by(|a, b| glow(a).total_cmp(&glow(b)))
        {
            c = mix(c, color(p.1), glow(&p));
        }
        // The two parts overlap a little where they meet: draw one of them only.
        for g in self.grooves {
            if let Some((_, t, opacity)) = self.groove(*g, x, y).into_iter().find(|p| p.0 <= 0.0) {
                c = mix(c, color(t), opacity);
            }
        }
        let center = x.hypot(y);
        Some(if (self.label.1..=self.label.0).contains(&center) { [255.0; 3] } else { c })
    }
}

/// Small white glyphs of the playback buttons (Windows taskbar
/// preview).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Glyph {
    Previous,
    Play,
    Pause,
    Next,
}

/// RGBA pixels of a glyph of `size` pixels, antialiased (4 × 4 samples per
/// pixel).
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
    use super::*;

    /// The icon of the exe and of the macOS app.
    fn official(size: u32) -> Vec<u8> {
        draw(size, crate::ui::icon_colors(crate::ui::ICON_ACCENT))
    }

    /// Raw pixels for `packaging/icons.sh`.
    #[test]
    #[ignore]
    fn export_icon() {
        std::fs::create_dir_all("target/icon").unwrap();
        for size in [16, 20, 24, 32, 40, 48, 64, 128, 256, 1024] {
            std::fs::write(format!("target/icon/{size}.rgba"), official(size)).unwrap();
        }
    }

    #[test]
    fn icon_at_every_size() {
        for size in [16, 24, 32, 48, 96] {
            let px = official(size);
            assert_eq!(px.len(), (size * size * 4) as usize);
            assert_eq!(px[3], 0, "transparent corner");
            let middle = ((size / 2 * size + size / 8) * 4 + 3) as usize;
            assert_eq!(px[middle], 255, "opaque inside");
        }
    }

    #[test]
    fn grooves_are_an_octave_apart() {
        let g = LARGE.grooves;
        assert_eq!(g[1].1, 2.0 * g[0].1);
        assert_eq!(g[2].1, 2.0 * g[1].1);
        assert_eq!(g[2].0, 2.0 * g[0].0);
    }

    #[test]
    fn icon_follows_the_accent() {
        let sky = draw(32, crate::ui::icon_colors(2));
        assert_ne!(sky, official(32));
    }
}
