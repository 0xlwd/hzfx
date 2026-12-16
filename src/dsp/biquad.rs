//! Filtres biquad (formules RBJ « Audio EQ Cookbook »), forme transposée directe II.

use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, Default)]
pub struct Coeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coeffs {
    fn normalize(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    fn w0_alpha(sr: f32, freq: f32, q: f32) -> (f32, f32, f32) {
        let w0 = 2.0 * PI * freq / sr;
        let (sin, cos) = w0.sin_cos();
        (cos, sin / (2.0 * q), sin)
    }

    pub fn lowpass(sr: f32, freq: f32, q: f32) -> Self {
        let (cos, alpha, _) = Self::w0_alpha(sr, freq, q);
        let b1 = 1.0 - cos;
        Self::normalize(b1 / 2.0, b1, b1 / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    pub fn highpass(sr: f32, freq: f32, q: f32) -> Self {
        let (cos, alpha, _) = Self::w0_alpha(sr, freq, q);
        let b1 = -(1.0 + cos);
        Self::normalize(-b1 / 2.0, b1, -b1 / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    /// Passe-bande, gain de 0 dB au centre.
    pub fn bandpass(sr: f32, freq: f32, q: f32) -> Self {
        let (cos, alpha, _) = Self::w0_alpha(sr, freq, q);
        Self::normalize(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
    }

    pub fn allpass(sr: f32, freq: f32, q: f32) -> Self {
        let (cos, alpha, _) = Self::w0_alpha(sr, freq, q);
        Self::normalize(
            1.0 - alpha,
            -2.0 * cos,
            1.0 + alpha,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        )
    }

    pub fn peaking(sr: f32, freq: f32, q: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let (cos, alpha, _) = Self::w0_alpha(sr, freq, q);
        Self::normalize(
            1.0 + alpha * a,
            -2.0 * cos,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos,
            1.0 - alpha / a,
        )
    }

    /// Plateau grave (pente S = 1).
    pub fn low_shelf(sr: f32, freq: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let (cos, _, sin) = Self::w0_alpha(sr, freq, 1.0);
        let alpha = sin / 2.0 * 2f32.sqrt();
        let sq = 2.0 * a.sqrt() * alpha;
        Self::normalize(
            a * ((a + 1.0) - (a - 1.0) * cos + sq),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
            a * ((a + 1.0) - (a - 1.0) * cos - sq),
            (a + 1.0) + (a - 1.0) * cos + sq,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos),
            (a + 1.0) + (a - 1.0) * cos - sq,
        )
    }

    /// Plateau aigu (pente S = 1).
    pub fn high_shelf(sr: f32, freq: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let (cos, _, sin) = Self::w0_alpha(sr, freq, 1.0);
        let alpha = sin / 2.0 * 2f32.sqrt();
        let sq = 2.0 * a.sqrt() * alpha;
        Self::normalize(
            a * ((a + 1.0) + (a - 1.0) * cos + sq),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
            a * ((a + 1.0) + (a - 1.0) * cos - sq),
            (a + 1.0) - (a - 1.0) * cos + sq,
            2.0 * ((a - 1.0) - (a + 1.0) * cos),
            (a + 1.0) - (a - 1.0) * cos - sq,
        )
    }
}

/// Un biquad mono avec son état interne.
#[derive(Clone, Copy, Debug, Default)]
pub struct Biquad {
    c: Coeffs,
    z1: f32,
    z2: f32,
}

impl Biquad {
    pub fn new(c: Coeffs) -> Self {
        Self { c, z1: 0.0, z2: 0.0 }
    }

    /// Change les coefficients sans remettre l'état à zéro (pas de clic).
    pub fn set(&mut self, c: Coeffs) {
        self.c = c;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.c.b0 * x + self.z1;
        self.z1 = self.c.b1 * x - self.c.a1 * y + self.z2;
        self.z2 = self.c.b2 * x - self.c.a2 * y;
        y
    }
}
