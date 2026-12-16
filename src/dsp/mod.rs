//! Chaîne de traitement « radio FM » :
//! passe-haut 30 Hz → EQ → AGC → drive → compression 5 bandes → largeur stéréo
//! → clipper doux → limiteur avec anticipation → volume de sortie.

pub mod biquad;
pub mod dynamics;
pub mod resampler;

use biquad::{Biquad, Coeffs};
use dynamics::{db_to_lin, soft_clip, time_coeff, Agc, Compressor, Limiter};

use crate::params::{Meters, Params, COMP_BANDS, SPECTRUM_BANDS};
use std::sync::atomic::Ordering;

/// Fréquences de coupure entre les 5 bandes du compresseur.
const XOVERS: [f32; COMP_BANDS - 1] = [120.0, 400.0, 2_000.0, 6_000.0];
const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// Plafond du clipper et du limiteur.
const CEILING_DB: f32 = -0.3;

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

/// Séparation en 5 bandes dont la somme est plate en amplitude.
///
/// On découpe en cascade : bande 0 = passe-bas à f0, le reste continue vers f1, etc.
/// Chaque bande passe ensuite par un passe-tout à chacune des coupures suivantes,
/// pour rester en phase avec les bandes plus aiguës (un LR4 passe-bas + passe-haut
/// équivaut à un passe-tout d'ordre 2 avec Q = 1/√2).
#[derive(Clone, Copy)]
struct Crossover {
    lp: [Lr4; COMP_BANDS - 1],
    hp: [Lr4; COMP_BANDS - 1],
    /// ap[bande][k] : passe-tout à la coupure k (utilisé seulement pour k > bande).
    ap: [[Biquad; COMP_BANDS - 1]; COMP_BANDS - 1],
}

impl Crossover {
    fn new(sr: f32) -> Self {
        Self {
            lp: XOVERS.map(|f| Lr4::new(Coeffs::lowpass(sr, f, BUTTERWORTH_Q))),
            hp: XOVERS.map(|f| Lr4::new(Coeffs::highpass(sr, f, BUTTERWORTH_Q))),
            ap: [XOVERS.map(|f| Biquad::new(Coeffs::allpass(sr, f, BUTTERWORTH_Q))); COMP_BANDS - 1],
        }
    }

    #[inline]
    fn split(&mut self, x: f32) -> [f32; COMP_BANDS] {
        let mut out = [0.0; COMP_BANDS];
        let mut rest = x;
        for k in 0..COMP_BANDS - 1 {
            let mut band = self.lp[k].process(rest);
            for j in k + 1..COMP_BANDS - 1 {
                band = self.ap[k][j].process(band);
            }
            out[k] = band;
            rest = self.hp[k].process(rest);
        }
        out[COMP_BANDS - 1] = rest;
        out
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

/// Réglages par bande : attaque / relâchement (ms) et décalage du seuil (dB).
/// Graves lents (sinon ils déforment la forme d'onde), aigus rapides.
const BAND_TIMING: [(f32, f32, f32); COMP_BANDS] = [
    (30.0, 300.0, 0.0),
    (20.0, 200.0, 0.0),
    (10.0, 150.0, 0.0),
    (5.0, 100.0, -1.0),
    (3.0, 80.0, -2.0),
];

pub struct RadioChain {
    sr: f32,
    eq: [ChannelEq; 2],
    agc: Agc,
    xover: [Crossover; 2],
    comps: [Compressor; COMP_BANDS],
    limiter: Limiter,
    analyzer: Analyzer,
    snapshot: Option<Snapshot>,
    /// Mélange original → radio, lissé pour éviter les clics.
    mix: f32,
    mix_coeff: f32,
    // Réglages lissés pour éviter les « zips » quand on tourne un potard.
    drive: f32,
    width: f32,
    clip_gain: f32,
    out_gain: f32,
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
            agc: Agc::new(sr),
            xover: [Crossover::new(sr); 2],
            comps: BAND_TIMING.map(|(a, r, _)| Compressor::new(sr, a, r)),
            limiter: Limiter::new(sr, 2.0, 60.0, CEILING_DB),
            analyzer: Analyzer::new(sr),
            snapshot: None,
            mix: 1.0,
            mix_coeff: time_coeff(sr, 15.0),
            drive: 1.0,
            width: 1.0,
            clip_gain: 1.0,
            out_gain: 1.0,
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
        for (comp, (_, _, thr_offset)) in self.comps.iter_mut().zip(BAND_TIMING) {
            comp.threshold_db = -4.0 - 26.0 * amt + thr_offset;
            comp.ratio = 1.0 + 5.0 * amt;
            // Gain de compensation partiel : le clipper et le limiteur font le reste.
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
        let target_mix = if params.radio_on.load(Ordering::Relaxed) { 1.0 } else { 0.0 };
        let agc_on = params.agc.load(Ordering::Relaxed);
        let target_drive = db_to_lin(params.drive_db.get());
        let target_width = params.width.get();
        // Le clipper reçoit jusqu'à +6 dB de plus à 100 %.
        let target_clip = db_to_lin(6.0 * params.clip.get().clamp(0.0, 1.0));
        let target_out = db_to_lin(params.out_db.get());
        let ceiling = db_to_lin(CEILING_DB);
        let knee = db_to_lin(CEILING_DB - 4.0);

        let mut peak = [0f32; 2];
        let mut gr = [0f32; COMP_BANDS + 1];
        let mut spectrum = [0f32; SPECTRUM_BANDS];

        for frame in buf.chunks_exact_mut(2) {
            let (dry_l, dry_r) = (frame[0], frame[1]);

            let c = self.param_coeff;
            self.mix = target_mix + self.mix_coeff * (self.mix - target_mix);
            self.drive = target_drive + c * (self.drive - target_drive);
            self.width = target_width + c * (self.width - target_width);
            self.clip_gain = target_clip + c * (self.clip_gain - target_clip);
            self.out_gain = target_out + c * (self.out_gain - target_out);

            // EQ, AGC, drive
            let (l, r) = (self.eq[0].process(dry_l), self.eq[1].process(dry_r));
            let (l, r) = self.agc.process(l, r, agc_on);
            let (l, r) = (l * self.drive, r * self.drive);

            // Compression multibande, chaque bande stéréo liée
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
            let (l, r) = (mid + side, mid - side);

            // Clipper doux puis limiteur
            let l = soft_clip(l * self.clip_gain, knee, ceiling);
            let r = soft_clip(r * self.clip_gain, knee, ceiling);
            let (l, r) = self.limiter.process(l, r);
            gr[COMP_BANDS] = gr[COMP_BANDS].max(self.limiter.gain_reduction_db);
            let (l, r) = (l * self.out_gain, r * self.out_gain);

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

        // L'UI lit ces valeurs, les remet à zéro et gère la retombée des vumètres.
        meters.out_peak_l.set(meters.out_peak_l.get().max(peak[0]));
        meters.out_peak_r.set(meters.out_peak_r.get().max(peak[1]));
        for (m, v) in meters.gr.iter().zip(gr) {
            m.set(m.get().max(v));
        }
        meters.agc_gain_db.set(self.agc.gain_db());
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
        for freq in [50.0, 120.0, 300.0, 1_000.0, 2_000.0, 4_000.0, 6_000.0, 12_000.0] {
            let mut x = Crossover::new(sr);
            let n = 48_000;
            let input: Vec<f32> = sine(sr, freq, 0.5, n).into_iter().step_by(2).collect();
            let out: Vec<f32> = input.iter().map(|&s| x.split(s).iter().sum()).collect();
            let ratio = rms(&out[n / 2..]) / rms(&input[n / 2..]);
            assert!((ratio - 1.0).abs() < 0.02, "{freq} Hz : gain {ratio}");
        }
    }

    #[test]
    fn output_never_exceeds_ceiling() {
        let params = Params::default();
        params.compression.set(1.0);
        params.clip.set(1.0);
        params.drive_db.set(12.0);
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        let mut buf = sine(48_000.0, 80.0, 1.0, 48_000);
        chain.process_interleaved(&mut buf, &params, &meters);
        let ceiling = db_to_lin(CEILING_DB);
        assert!(buf.iter().all(|s| s.abs() <= ceiling + 1e-6));
    }

    #[test]
    fn radio_makes_quiet_audio_louder() {
        let params = Params::default();
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        let input = sine(48_000.0, 1_000.0, 0.05, 48_000 * 4);
        let mut buf = input.clone();
        chain.process_interleaved(&mut buf, &params, &meters);
        let tail = buf.len() - 48_000;
        assert!(rms(&buf[tail..]) > rms(&input[tail..]) * 1.5);
    }

    #[test]
    fn output_volume_lowers_processed_sound() {
        let meters = Meters::default();
        let input = sine(48_000.0, 1_000.0, 0.3, 48_000);
        let run = |out_db: f32| {
            let params = Params::default();
            params.out_db.set(out_db);
            let mut chain = RadioChain::new(48_000);
            let mut buf = input.clone();
            chain.process_interleaved(&mut buf, &params, &meters);
            rms(&buf[48_000..])
        };
        let ratio = run(-6.0) / run(0.0);
        assert!((ratio - db_to_lin(-6.0)).abs() < 0.02, "ratio {ratio}");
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
