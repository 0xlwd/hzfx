//! Chaîne de traitement « radio FM » :
//! passe-haut 30 Hz → EQ → drive → compression 3 bandes → largeur stéréo → limiteur.

pub mod biquad;
pub mod dynamics;

use biquad::{Biquad, Coeffs};
use dynamics::{db_to_lin, time_coeff, Compressor, Limiter};

use crate::params::{Meters, Params, SPECTRUM_BANDS};
use std::sync::atomic::Ordering;

/// Fréquences de coupure entre les bandes graves / médiums / aigus.
const XOVER_LOW: f32 = 200.0;
const XOVER_HIGH: f32 = 3_000.0;
const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Filtre Linkwitz-Riley d'ordre 4 (deux Butterworth d'ordre 2 en série).
#[derive(Clone, Copy, Default)]
struct Lr4 {
    a: Biquad,
    b: Biquad,
}

impl Lr4 {
    fn new(c: Coeffs) -> Self {
        Self {
            a: Biquad::new(c),
            b: Biquad::new(c),
        }
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.b.process(self.a.process(x))
    }
}

/// Séparation 3 bandes dont la somme est plate en amplitude.
/// La bande grave passe par un passe-tout à XOVER_HIGH pour rester en phase
/// avec les deux autres.
#[derive(Clone, Copy)]
struct Crossover3 {
    lp1: Lr4,
    hp1: Lr4,
    lp2: Lr4,
    hp2: Lr4,
    ap: Biquad,
}

impl Crossover3 {
    fn new(sr: f32) -> Self {
        Self {
            lp1: Lr4::new(Coeffs::lowpass(sr, XOVER_LOW, BUTTERWORTH_Q)),
            hp1: Lr4::new(Coeffs::highpass(sr, XOVER_LOW, BUTTERWORTH_Q)),
            lp2: Lr4::new(Coeffs::lowpass(sr, XOVER_HIGH, BUTTERWORTH_Q)),
            hp2: Lr4::new(Coeffs::highpass(sr, XOVER_HIGH, BUTTERWORTH_Q)),
            ap: Biquad::new(Coeffs::allpass(sr, XOVER_HIGH, BUTTERWORTH_Q)),
        }
    }

    #[inline]
    fn split(&mut self, x: f32) -> [f32; 3] {
        let low = self.ap.process(self.lp1.process(x));
        let rest = self.hp1.process(x);
        [low, self.lp2.process(rest), self.hp2.process(rest)]
    }
}

/// EQ par canal : passe-haut anti-rumble, plateau grave, creux bas-médiums, plateau aigu.
#[derive(Clone, Copy)]
struct ChannelEq {
    rumble: Biquad,
    bass: Biquad,
    low_mid: Biquad,
    treble: Biquad,
}

impl ChannelEq {
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.treble
            .process(self.low_mid.process(self.bass.process(self.rumble.process(x))))
    }
}

/// Analyseur de spectre : un passe-bande par bande, espacées en log de 40 Hz à 16 kHz.
struct Analyzer {
    bands: [Biquad; SPECTRUM_BANDS],
}

impl Analyzer {
    fn new(sr: f32) -> Self {
        let (lo, hi) = (40f32, 16_000f32.min(sr * 0.45));
        let bands = std::array::from_fn(|i| {
            let t = i as f32 / (SPECTRUM_BANDS - 1) as f32;
            let freq = lo * (hi / lo).powf(t);
            Biquad::new(Coeffs::bandpass(sr, freq, 2.5))
        });
        Self { bands }
    }
}

/// Copie des réglages, pour ne recalculer les filtres que s'ils changent.
#[derive(Clone, Copy, PartialEq)]
struct Snapshot {
    bass_db: f32,
    treble_db: f32,
    compression: f32,
}

pub struct RadioChain {
    sr: f32,
    eq: [ChannelEq; 2],
    xover: [Crossover3; 2],
    comps: [Compressor; 3],
    limiter: Limiter,
    analyzer: Analyzer,
    snapshot: Option<Snapshot>,
    /// Mélange original → radio, lissé pour éviter les clics.
    mix: f32,
    mix_coeff: f32,
    drive: f32,
    width: f32,
    param_coeff: f32,
}

impl RadioChain {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f32;
        let eq = ChannelEq {
            rumble: Biquad::new(Coeffs::highpass(sr, 30.0, BUTTERWORTH_Q)),
            bass: Biquad::new(Coeffs::low_shelf(sr, 110.0, 0.0)),
            low_mid: Biquad::new(Coeffs::peaking(sr, 350.0, 1.0, -2.5)),
            treble: Biquad::new(Coeffs::high_shelf(sr, 6_000.0, 0.0)),
        };
        Self {
            sr,
            eq: [eq; 2],
            xover: [Crossover3::new(sr); 2],
            // Attaque / relâchement par bande : graves lents, aigus rapides.
            comps: [
                Compressor::new(sr, 25.0, 250.0),
                Compressor::new(sr, 8.0, 150.0),
                Compressor::new(sr, 3.0, 90.0),
            ],
            limiter: Limiter::new(sr, 60.0, -0.3),
            analyzer: Analyzer::new(sr),
            snapshot: None,
            mix: 1.0,
            mix_coeff: time_coeff(sr, 15.0),
            drive: 1.0,
            width: 1.0,
            param_coeff: time_coeff(sr, 20.0),
        }
    }

    fn apply_snapshot(&mut self, s: Snapshot) {
        let sr = self.sr;
        for ch in &mut self.eq {
            ch.bass.set(Coeffs::low_shelf(sr, 110.0, s.bass_db));
            ch.treble.set(Coeffs::high_shelf(sr, 6_000.0, s.treble_db));
        }
        // 0 % = transparent, 100 % = très écrasé façon FM commerciale.
        let amt = s.compression.clamp(0.0, 1.0);
        let per_band = [(1.0, 0.0), (1.0, 0.0), (1.2, -2.0)];
        for (comp, (ratio_scale, thr_offset)) in self.comps.iter_mut().zip(per_band) {
            comp.threshold_db = -4.0 - 26.0 * amt + thr_offset;
            comp.ratio = 1.0 + 5.0 * amt * ratio_scale;
            // Gain de compensation partiel : le limiteur fait le reste.
            comp.makeup_db = -comp.threshold_db * (1.0 - 1.0 / comp.ratio) * 0.6;
        }
        self.snapshot = Some(s);
    }

    /// Traite un bloc stéréo entrelacé (L, R, L, R…) sur place.
    /// N'alloue rien : appelable depuis le thread audio.
    pub fn process_interleaved(&mut self, buf: &mut [f32], params: &Params, meters: &Meters) {
        let snap = Snapshot {
            bass_db: params.bass_db.get(),
            treble_db: params.treble_db.get(),
            compression: params.compression.get(),
        };
        if self.snapshot != Some(snap) {
            self.apply_snapshot(snap);
        }
        let target_mix = if params.radio_on.load(Ordering::Relaxed) {
            1.0
        } else {
            0.0
        };
        let target_drive = db_to_lin(params.drive_db.get());
        let target_width = params.width.get();

        let mut peak = [0f32; 2];
        let mut gr = [0f32; 4];
        let mut spectrum = [0f32; SPECTRUM_BANDS];

        for frame in buf.chunks_exact_mut(2) {
            let (dry_l, dry_r) = (frame[0], frame[1]);

            self.mix = target_mix + self.mix_coeff * (self.mix - target_mix);
            self.drive = target_drive + self.param_coeff * (self.drive - target_drive);
            self.width = target_width + self.param_coeff * (self.width - target_width);

            // EQ + drive
            let l = self.eq[0].process(dry_l) * self.drive;
            let r = self.eq[1].process(dry_r) * self.drive;

            // Compression 3 bandes, chaque bande stéréo liée
            let bl = self.xover[0].split(l);
            let br = self.xover[1].split(r);
            let (mut l, mut r) = (0.0, 0.0);
            for (i, comp) in self.comps.iter_mut().enumerate() {
                let (cl, cr) = comp.process(bl[i], br[i]);
                l += cl;
                r += cr;
                gr[i] = gr[i].max(comp.gain_reduction_db);
            }

            // Largeur stéréo (mid/side)
            let mid = (l + r) * 0.5;
            let side = (l - r) * 0.5 * self.width;
            let (l, r) = self.limiter.process(mid + side, mid - side);
            gr[3] = gr[3].max(self.limiter.gain_reduction_db);

            let out_l = dry_l + self.mix * (l - dry_l);
            let out_r = dry_r + self.mix * (r - dry_r);
            frame[0] = out_l;
            frame[1] = out_r;
            peak[0] = peak[0].max(out_l.abs());
            peak[1] = peak[1].max(out_r.abs());

            let mono = (out_l + out_r) * 0.5;
            for (band, level) in self.analyzer.bands.iter_mut().zip(spectrum.iter_mut()) {
                *level = level.max(band.process(mono).abs());
            }
        }

        // L'UI lit ces valeurs et gère elle-même la retombée des vumètres.
        meters.out_peak_l.set(meters.out_peak_l.get().max(peak[0]));
        meters.out_peak_r.set(meters.out_peak_r.get().max(peak[1]));
        for (m, v) in meters.gr.iter().zip(gr) {
            m.set(m.get().max(v));
        }
        for (m, v) in meters.spectrum.iter().zip(spectrum) {
            m.set(m.get().max(v));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(sr: f32, freq: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .flat_map(|i| {
                let v = amp * (2.0 * std::f32::consts::PI * freq * i as f32 / sr).sin();
                [v, v]
            })
            .collect()
    }

    fn rms(buf: &[f32]) -> f32 {
        (buf.iter().map(|x| x * x).sum::<f32>() / buf.len() as f32).sqrt()
    }

    #[test]
    fn crossover_sums_flat() {
        let sr = 48_000.0;
        for freq in [60.0, 200.0, 1_000.0, 3_000.0, 10_000.0] {
            let mut x = Crossover3::new(sr);
            let n = 48_000;
            let mut out = Vec::with_capacity(n);
            let input: Vec<f32> = sine(sr, freq, 0.5, n).into_iter().step_by(2).collect();
            for &s in &input {
                out.push(x.split(s).iter().sum::<f32>());
            }
            let ratio = rms(&out[n / 2..]) / rms(&input[n / 2..]);
            assert!((ratio - 1.0).abs() < 0.02, "{freq} Hz : gain {ratio}");
        }
    }

    #[test]
    fn output_never_exceeds_ceiling() {
        let params = Params::default();
        params.compression.set(1.0);
        params.drive_db.set(12.0);
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        let mut buf = sine(48_000.0, 80.0, 1.0, 48_000);
        chain.process_interleaved(&mut buf, &params, &meters);
        let ceiling = db_to_lin(-0.3);
        assert!(buf.iter().all(|s| s.abs() <= ceiling + 1e-6));
    }

    #[test]
    fn radio_makes_quiet_audio_louder() {
        let params = Params::default();
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        let input = sine(48_000.0, 1_000.0, 0.05, 48_000);
        let mut buf = input.clone();
        chain.process_interleaved(&mut buf, &params, &meters);
        assert!(rms(&buf[48_000..]) > rms(&input[48_000..]) * 1.5);
    }

    #[test]
    fn bypass_is_transparent() {
        let params = Params::default();
        params.radio_on.store(false, Ordering::Relaxed);
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        chain.mix = 0.0;
        let input = sine(48_000.0, 440.0, 0.3, 4_800);
        let mut buf = input.clone();
        chain.process_interleaved(&mut buf, &params, &meters);
        assert!(buf.iter().zip(&input).all(|(a, b)| (a - b).abs() < 1e-6));
    }
}
