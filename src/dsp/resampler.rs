//! Rééchantillonneur stéréo à ratio variable (interpolation cubique d'Hermite).
//!
//! Sert à deux choses : convertir la fréquence de l'entrée vers celle de la sortie,
//! et corriger en douceur la dérive entre les deux horloges en ajustant très
//! légèrement le ratio (au lieu de jeter ou dupliquer des échantillons).

/// Interpolation d'Hermite entre `x1` et `x2`, à la position `t` ∈ [0, 1).
#[inline]
fn hermite(x0: f32, x1: f32, x2: f32, x3: f32, t: f32) -> f32 {
    let c1 = 0.5 * (x2 - x0);
    let c2 = x0 - 2.5 * x1 + 2.0 * x2 - 0.5 * x3;
    let c3 = 0.5 * (x3 - x0) + 1.5 * (x1 - x2);
    ((c3 * t + c2) * t + c1) * t + x1
}

pub struct Resampler {
    /// Les 4 dernières frames d'entrée (la plus ancienne en premier).
    hist: [[f32; 2]; 4],
    /// Position entre hist[1] et hist[2], en fraction de frame.
    pos: f64,
    /// Frames d'entrée consommées par frame de sortie (in_rate / out_rate).
    base_step: f64,
    /// Correction relative appliquée au pas (ex. 0.001 = +0,1 %).
    correction: f64,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            hist: [[0.0; 2]; 4],
            pos: 0.0,
            base_step: in_rate as f64 / out_rate as f64,
            correction: 0.0,
        }
    }

    /// Ajuste le ratio : positif = produit moins de frames (vide le tampon).
    pub fn set_correction(&mut self, c: f64) {
        self.correction = c.clamp(-0.005, 0.005);
    }

    /// Consomme des frames stéréo entrelacées et appelle `emit` pour chaque frame produite.
    #[inline]
    pub fn process(&mut self, input: &[f32], mut emit: impl FnMut(f32, f32)) {
        let step = self.base_step * (1.0 + self.correction);
        for frame in input.chunks_exact(2) {
            self.hist = [self.hist[1], self.hist[2], self.hist[3], [frame[0], frame[1]]];
            while self.pos < 1.0 {
                let t = self.pos as f32;
                let h = &self.hist;
                emit(
                    hermite(h[0][0], h[1][0], h[2][0], h[3][0], t),
                    hermite(h[0][1], h[1][1], h[2][1], h[3][1], t),
                );
                self.pos += step;
            }
            self.pos -= 1.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_output(in_rate: u32, out_rate: u32, frames: usize) -> usize {
        let mut r = Resampler::new(in_rate, out_rate);
        let input = vec![0.0f32; frames * 2];
        let mut n = 0;
        r.process(&input, |_, _| n += 1);
        n
    }

    #[test]
    fn output_length_follows_ratio() {
        let n = count_output(44_100, 48_000, 44_100);
        assert!((n as i64 - 48_000).abs() <= 2, "{n}");
        let n = count_output(48_000, 44_100, 48_000);
        assert!((n as i64 - 44_100).abs() <= 2, "{n}");
        assert_eq!(count_output(48_000, 48_000, 1_000), 1_000);
    }

    #[test]
    fn same_rate_is_a_pure_delay() {
        let mut r = Resampler::new(48_000, 48_000);
        let input: Vec<f32> = (0..200).flat_map(|i| [i as f32, -(i as f32)]).collect();
        let mut out = Vec::new();
        r.process(&input, |l, _| out.push(l));
        // Deux frames de retard (hist[1] est la sortie à t = 0).
        assert_eq!(out[10], 8.0);
    }

    #[test]
    fn sine_survives_conversion() {
        let mut r = Resampler::new(44_100, 48_000);
        let f = 1_000.0f32;
        let input: Vec<f32> = (0..44_100)
            .flat_map(|i| {
                let v = (2.0 * std::f32::consts::PI * f * i as f32 / 44_100.0).sin();
                [v, v]
            })
            .collect();
        let mut out = Vec::new();
        r.process(&input, |l, _| out.push(l));
        // Compare avec le sinus idéal à 48 kHz (retard de 2 frames d'entrée).
        let delay = 2.0 / 44_100.0;
        let err = out[100..40_000]
            .iter()
            .enumerate()
            .map(|(i, &y)| {
                let t = (i + 100) as f32 / 48_000.0 - delay;
                (y - (2.0 * std::f32::consts::PI * f * t).sin()).abs()
            })
            .fold(0.0f32, f32::max);
        assert!(err < 0.01, "erreur max {err}");
    }
}
