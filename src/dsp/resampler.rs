//! Rééchantillonneur stéréo à ratio variable (sinus cardinal fenêtré).
//!
//! Sert à deux choses : convertir la fréquence de l'entrée vers celle de la sortie,
//! et corriger en douceur la dérive entre les deux horloges en ajustant très
//! légèrement le ratio (au lieu de jeter ou dupliquer des échantillons).
//!
//! Cette correction fait glisser en permanence la position de lecture entre deux
//! échantillons. Avec une interpolation cubique, les aigus baissaient de 2,5 dB à
//! 15 kHz à mi-chemin, puis remontaient : ils ondulaient. Le sinus cardinal garde
//! le même niveau à toutes les positions.

/// Échantillons d'entrée utilisés pour chaque frame de sortie.
const TAPS: usize = 48;
/// Positions calculées à l'avance entre deux échantillons (interpolées ensuite).
const PHASES: usize = 256;
/// Fenêtre de Kaiser : environ 80 dB d'atténuation.
const KAISER_BETA: f64 = 8.0;

/// Fonction de Bessel I0, pour la fenêtre de Kaiser.
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..40 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
    }
    sum
}

/// Coefficients pour chaque position, de 0 à 1 inclus (`PHASES + 1` lignes).
/// `cutoff` : coupure en fraction de la fréquence d'entrée (0,5 = tout passe).
fn sinc_table(cutoff: f64) -> Vec<[f32; TAPS]> {
    let half = TAPS as f64 / 2.0;
    (0..=PHASES)
        .map(|p| {
            let t = p as f64 / PHASES as f64;
            let mut row = [0f64; TAPS];
            for (k, c) in row.iter_mut().enumerate() {
                // Distance à la position lue, entre les échantillons du milieu.
                let x = k as f64 - (half - 1.0) - t;
                let arg = std::f64::consts::TAU * cutoff * x;
                let sinc = if x.abs() < 1e-9 { 1.0 } else { arg.sin() / arg };
                let w = 1.0 - (x / half).powi(2);
                let window = if w > 0.0 { bessel_i0(KAISER_BETA * w.sqrt()) / bessel_i0(KAISER_BETA) } else { 0.0 };
                *c = sinc * window;
            }
            // Gain exact de 1 pour un signal constant, à toutes les positions.
            let sum: f64 = row.iter().sum();
            row.map(|c| (c / sum) as f32)
        })
        .collect()
}

pub struct Resampler {
    table: Vec<[f32; TAPS]>,
    /// Dernières frames d'entrée, écrites deux fois : on lit toujours `TAPS`
    /// frames d'affilée, sans gérer le retour au début.
    hist: Box<[[f32; 2]; TAPS * 2]>,
    write: usize,
    /// Position entre les deux frames du milieu, en fraction de frame.
    pos: f64,
    /// Frames d'entrée consommées par frame de sortie (in_rate / out_rate).
    base_step: f64,
    /// Correction relative appliquée au pas (ex. 0.001 = +0,1 %).
    correction: f64,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        // Vers une fréquence plus basse, on coupe ce qu'elle ne peut pas contenir.
        let cutoff = 0.5 * (out_rate as f64 / in_rate as f64).min(1.0);
        Self {
            table: sinc_table(cutoff),
            hist: Box::new([[0.0; 2]; TAPS * 2]),
            write: 0,
            pos: 0.0,
            base_step: in_rate as f64 / out_rate as f64,
            correction: 0.0,
        }
    }

    /// Retard ajouté, en frames d'entrée.
    #[cfg(test)]
    const DELAY: usize = TAPS / 2;

    /// Ajuste le ratio : positif = produit moins de frames (vide le tampon).
    pub fn set_correction(&mut self, c: f64) {
        self.correction = c.clamp(-0.005, 0.005);
    }

    /// Consomme des frames stéréo entrelacées et appelle `emit` pour chaque frame produite.
    #[inline]
    pub fn process(&mut self, input: &[f32], mut emit: impl FnMut(f32, f32)) {
        let step = self.base_step * (1.0 + self.correction);
        for frame in input.chunks_exact(2) {
            let f = [frame[0], frame[1]];
            self.hist[self.write] = f;
            self.hist[self.write + TAPS] = f;
            self.write = (self.write + 1) % TAPS;
            // De la plus ancienne à la plus récente.
            let recent = &self.hist[self.write..self.write + TAPS];
            while self.pos < 1.0 {
                let x = self.pos * PHASES as f64;
                let i = (x as usize).min(PHASES - 1);
                let t = (x - i as f64) as f32;
                let (a, b) = (&self.table[i], &self.table[i + 1]);
                let (mut l, mut r) = (0.0f32, 0.0f32);
                for ((ca, cb), s) in a.iter().zip(b).zip(recent) {
                    let c = ca + t * (cb - ca);
                    l += c * s[0];
                    r += c * s[1];
                }
                emit(l, r);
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
        assert!((out[100] - (100 - Resampler::DELAY) as f32).abs() < 1e-3, "{}", out[100]);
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
        // Compare avec le sinus idéal à 48 kHz (au retard du filtre près).
        let delay = Resampler::DELAY as f32 / 44_100.0;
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

    /// Niveau min et max (dB) d'un sinus à `freq`, par tranches de 5 ms.
    fn level_range(freq: f64, in_rate: u32, out_rate: u32, correction: f64) -> (f32, f32) {
        let mut r = Resampler::new(in_rate, out_rate);
        r.set_correction(correction);
        let input: Vec<f32> = (0..in_rate * 2)
            .flat_map(|i| {
                let v = (std::f64::consts::TAU * (freq * i as f64 / in_rate as f64).fract()).sin() as f32;
                [v, v]
            })
            .collect();
        let mut out = Vec::new();
        r.process(&input, |l, _| out.push(l));
        let n = out_rate as usize / 200;
        out[n * 4..]
            .chunks_exact(n)
            .map(|c| 10.0 * (2.0 * c.iter().map(|x| x * x).sum::<f32>() / n as f32).max(1e-12).log10())
            .fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)))
    }

    #[test]
    fn treble_stays_steady_while_the_clock_is_corrected() {
        for freq in [1_000.0, 10_000.0, 15_000.0, 18_000.0, 20_000.0] {
            let (lo, hi) = level_range(freq, 48_000, 48_000, 0.0002);
            assert!(lo > -0.1 && hi < 0.1, "{freq} Hz : de {lo} à {hi} dB");
        }
    }

    #[test]
    fn other_rates_keep_the_treble_and_reject_what_doesnt_fit() {
        for (a, b) in [(44_100, 48_000), (48_000, 44_100), (48_000, 96_000), (48_000, 192_000)] {
            let (lo, hi) = level_range(15_000.0, a, b, 0.0);
            assert!(lo > -0.1 && hi < 0.1, "{a} → {b} : de {lo} à {hi} dB");
        }
        // 30 kHz n'existe pas à 44,1 kHz : il ne doit pas se replier dans l'audible.
        let (_, hi) = level_range(30_000.0, 96_000, 44_100, 0.0);
        assert!(hi < -70.0, "repliement à {hi} dB");
    }
}
