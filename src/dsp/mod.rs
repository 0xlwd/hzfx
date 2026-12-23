//! "FM radio" processing chain:
//! 30 Hz high-pass → EQ → AGC → drive → Punch / Air → 5-band compression → stereo
//! width (mono bass) → oversampled clipper → look-ahead limiter → output volume
//! → mix with the original → headphone correction.
//!
//! The custom EQ sits right after the fixed EQ, before the auto volume. Loudness
//! sits right before the clipper, so the limiter keeps the headroom.

pub mod biquad;
pub mod character;
pub mod dynamics;
pub mod filters;
pub mod resampler;

use biquad::{Biquad, Coeffs};
use dynamics::{db_to_lin, lin_to_db, time_coeff, Agc, Compressor, Limiter, OversampledClipper};
use filters::{FilterBank, LoudnessMeter, TrackMeter};

use crate::params::{Meters, Params, COMP_BANDS, SPECTRUM_BANDS};
use std::sync::atomic::Ordering;

/// Crossover frequencies between the 5 compressor bands.
const XOVERS: [f32; COMP_BANDS - 1] = [120.0, 400.0, 2_000.0, 6_000.0];
const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// Ceiling of the clipper and the limiter.
const CEILING_DB: f32 = -0.3;

/// 4th-order Linkwitz-Riley filter (two 2nd-order Butterworths in series).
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

/// Splits into 5 bands whose sum has a flat amplitude.
///
/// The split is cascaded: band 0 = low-pass at f0, the rest moves on to f1, and so on.
/// Each band then goes through an all-pass at every following crossover, to stay in
/// phase with the higher bands (an LR4 low-pass + high-pass equals a 2nd-order
/// all-pass with Q = 1/√2).
#[derive(Clone, Copy)]
struct Crossover {
    lp: [Lr4; COMP_BANDS - 1],
    hp: [Lr4; COMP_BANDS - 1],
    /// ap[band][k]: all-pass at crossover k (only used for k > band).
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

/// EQ per channel: rumble high-pass, low shelf, low-mid dip, high shelf.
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

/// Spectrum analyzer: two band-passes in a row per band, log-spaced from 40 Hz to 16 kHz.
/// With a single one, a note also raised the bars far around its own.
struct Analyzer {
    bands: [[Biquad; 2]; SPECTRUM_BANDS],
}

/// Selectivity of each band-pass: a note between two bands only loses 4 dB.
const ANALYZER_Q: f32 = 4.0;

impl Analyzer {
    fn new(sr: f32) -> Self {
        let (lo, hi) = (40f32, 16_000f32.min(sr * 0.45));
        let bands = std::array::from_fn(|i| {
            let t = i as f32 / (SPECTRUM_BANDS - 1) as f32;
            let freq = lo * (hi / lo).powf(t);
            [Biquad::new(Coeffs::bandpass(sr, freq, ANALYZER_Q)); 2]
        });
        Self { bands }
    }

    /// Raises `levels` to the peak of each band.
    #[inline]
    fn process(&mut self, x: f32, levels: &mut [f32; SPECTRUM_BANDS]) {
        for ([a, b], level) in self.bands.iter_mut().zip(levels) {
            *level = level.max(b.process(a.process(x)).abs());
        }
    }
}

/// Punch: makes the bass audible on small headphones by adding its harmonics. The
/// brain "rebuilds" the fundamental from them.
struct BassEnhancer {
    low: Biquad,
    keep: [Biquad; 2],
}

impl BassEnhancer {
    fn new(sr: f32) -> Self {
        Self {
            low: Biquad::new(Coeffs::lowpass(sr, 120.0, BUTTERWORTH_Q)),
            // Only keep the harmonics created: 180–600 Hz.
            keep: [
                Biquad::new(Coeffs::highpass(sr, 180.0, BUTTERWORTH_Q)),
                Biquad::new(Coeffs::lowpass(sr, 600.0, BUTTERWORTH_Q)),
            ],
        }
    }

    /// Returns the harmonics to add (mono).
    #[inline]
    fn process(&mut self, mono: f32) -> f32 {
        let low = self.low.process(mono);
        let sat = (low * 6.0).tanh() / 6.0;
        let band = self.keep[0].process(sat);
        self.keep[1].process(band)
    }
}

/// Air: an exciter that adds harmonics to the highs, for more air.
#[derive(Clone, Copy)]
struct Exciter {
    high: Biquad,
    keep: Biquad,
}

impl Exciter {
    fn new(sr: f32) -> Self {
        Self {
            high: Biquad::new(Coeffs::highpass(sr, 3_500.0, BUTTERWORTH_Q)),
            keep: Biquad::new(Coeffs::highpass(sr, 5_000.0, BUTTERWORTH_Q)),
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let high = self.high.process(x);
        self.keep.process((high * 4.0).tanh() / 4.0)
    }
}

/// One-pole low-pass (6 dB/octave).
#[derive(Clone, Copy)]
struct OnePole {
    a: f32,
    y: f32,
}

impl OnePole {
    fn new(sr: f32, fc: f32) -> Self {
        Self { a: 1.0 - (-2.0 * std::f32::consts::PI * fc / sr).exp(), y: 0.0 }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.y += self.a * (x - self.y);
        self.y
    }
}

/// Copy of the settings, so filters are only recomputed when they change.
#[derive(Clone, Copy, PartialEq)]
struct Snapshot {
    bass_db: f32,
    treble_db: f32,
    compression: f32,
}

impl Snapshot {
    /// Moves toward `target` by at most `dt` seconds of glide: a preset change is
    /// spread over ~150 ms instead of jumping at once (no click).
    fn glide(self, target: Snapshot, dt: f32) -> Snapshot {
        Snapshot {
            bass_db: step_toward(self.bass_db, target.bass_db, 60.0 * dt),
            treble_db: step_toward(self.treble_db, target.treble_db, 60.0 * dt),
            compression: step_toward(self.compression, target.compression, 4.0 * dt),
        }
    }
}

fn step_toward(from: f32, to: f32, max_step: f32) -> f32 {
    from + (to - from).clamp(-max_step, max_step)
}

/// Settings per band: attack / release (ms) and threshold offset (dB).
/// Slow lows (or they distort the waveform), fast highs.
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
    user_eq: FilterBank,
    headphone: FilterBank,
    station: character::StationFilter,
    crossfeed: character::Crossfeed,
    /// Volume of the captured app: undone at the input, reapplied at the output (smoothed).
    app_gain: f32,
    app_target: f32,
    app_coeff: f32,
    /// Last safety net: the headphone correction and crossfeed come after the
    /// limiter and can exceed 0 dBFS.
    safety: Limiter,
    track_meter: TrackMeter,
    track_epoch: u32,
    dry_meter: LoudnessMeter,
    out_meter: LoudnessMeter,
    /// Loudness: one-pole low-pass and "treble" low-pass, per channel.
    loudness_lp: [OnePole; 2],
    loudness_hp: [OnePole; 2],
    /// Added gains (linear, 0 = neutral), smoothed on every sample.
    loudness_bass: f32,
    loudness_treble: f32,
    loudness_target: (f32, f32),
    loudness_coeff: f32,
    agc: Agc,
    xover: [Crossover; 2],
    comps: [Compressor; COMP_BANDS],
    bass_enhancer: BassEnhancer,
    exciter: [Exciter; 2],
    /// High-pass on the "side" channel: everything below 120 Hz becomes mono.
    side_hp: Biquad,
    clippers: [OversampledClipper; 2],
    limiter: Limiter,
    analyzer: Analyzer,
    /// Last value of `Meters::reads`, and samples processed since it changed.
    reads: u32,
    unread: usize,
    snapshot: Option<Snapshot>,
    /// Original → radio mix, smoothed to avoid clicks.
    mix: f32,
    mix_coeff: f32,
    // Smoothed settings, to avoid zipper noise when turning a knob.
    drive: f32,
    width: f32,
    clip_gain: f32,
    out_gain: f32,
    bass_boost: f32,
    brilliance: f32,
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
            user_eq: FilterBank::new(sr),
            headphone: FilterBank::new(sr),
            station: character::StationFilter::new(sr),
            crossfeed: character::Crossfeed::new(sr),
            app_gain: 1.0,
            app_target: 1.0,
            app_coeff: time_coeff(sr, 15.0),
            safety: Limiter::new(sr, 1.5, 80.0, 0.0),
            track_meter: TrackMeter::new(sr),
            track_epoch: 0,
            dry_meter: LoudnessMeter::new(sr),
            out_meter: LoudnessMeter::new(sr),
            loudness_lp: [OnePole::new(sr, 150.0); 2],
            loudness_hp: [OnePole::new(sr, 6_000.0); 2],
            loudness_bass: 0.0,
            loudness_treble: 0.0,
            loudness_target: (0.0, 0.0),
            // 150 ms time constant: the Windows volume is only read every 500 ms, so
            // a direct jump would be heard.
            loudness_coeff: (-1.0 / (0.15 * sr)).exp(),
            agc: Agc::new(sr),
            xover: [Crossover::new(sr); 2],
            comps: BAND_TIMING.map(|(a, r, _)| Compressor::new(sr, a, r)),
            bass_enhancer: BassEnhancer::new(sr),
            exciter: [Exciter::new(sr); 2],
            side_hp: Biquad::new(Coeffs::highpass(sr, 120.0, BUTTERWORTH_Q)),
            clippers: [OversampledClipper::new(sr), OversampledClipper::new(sr)],
            limiter: Limiter::new(sr, 2.0, 60.0, CEILING_DB),
            analyzer: Analyzer::new(sr),
            reads: 0,
            unread: 0,
            snapshot: None,
            mix: 1.0,
            mix_coeff: time_coeff(sr, 15.0),
            drive: 1.0,
            width: 1.0,
            clip_gain: 1.0,
            out_gain: 1.0,
            bass_boost: 0.0,
            brilliance: 0.0,
            param_coeff: time_coeff(sr, 20.0),
        }
    }

    /// Volume set in the captured app (0 to 1), already applied to the sound we get.
    /// It is undone at the input, so the auto volume and the compression see the real
    /// level of the song, and reapplied at the output. It is the same gain on both
    /// sides: the sound heard follows the slider right away.
    pub fn set_app_volume(&mut self, volume: f32) {
        // Spotify's slider isn't linear: at 15 or 20%, the actual volume is already
        // under 1%. Below 0.1%, the sound is almost silent and stays that way.
        self.app_target = volume.clamp(0.001, 1.0);
    }

    fn apply_snapshot(&mut self, s: Snapshot) {
        let sr = self.sr;
        for ch in &mut self.eq {
            ch.bass.set(Coeffs::low_shelf(sr, 110.0, s.bass_db));
            ch.treble.set(Coeffs::high_shelf(sr, 6_000.0, s.treble_db));
        }
        // 0% = transparent, 100% = heavily squashed, like commercial FM.
        let amt = s.compression.clamp(0.0, 1.0);
        for (comp, (_, _, thr_offset)) in self.comps.iter_mut().zip(BAND_TIMING) {
            comp.threshold_db = -4.0 - 26.0 * amt + thr_offset;
            comp.ratio = 1.0 + 5.0 * amt;
            // Partial makeup gain: the clipper and the limiter do the rest.
            comp.makeup_db = -comp.threshold_db * (1.0 - 1.0 / comp.ratio) * 0.6;
        }
        self.snapshot = Some(s);
    }

    /// Loudness: at low volume, the ear mostly loses the lows (and some of the highs).
    /// The lower the system volume, the more they are raised: nothing above −6 dB, up
    /// to +9 dB of lows and +4 dB of highs at −36 dB.
    pub fn loudness_for(volume_db: f32) -> (f32, f32) {
        let amount = ((-volume_db - 6.0) / 30.0).clamp(0.0, 1.0);
        (9.0 * amount, 4.0 * amount)
    }

    fn update_loudness(&mut self, params: &Params) {
        let (bass_db, treble_db) = if params.loudness.load(Ordering::Relaxed) {
            Self::loudness_for(params.system_volume_db.get() + lin_to_db(self.app_target))
        } else {
            (0.0, 0.0)
        };
        self.loudness_target = (db_to_lin(bass_db) - 1.0, db_to_lin(treble_db) - 1.0);
    }

    /// Processes an interleaved stereo block (L, R, L, R…) in place.
    /// Allocates nothing: can be called from the audio thread.
    pub fn process_interleaved(&mut self, buf: &mut [f32], params: &Params, meters: &Meters) {
        let snap = Snapshot {
            bass_db: params.bass_db.get(),
            treble_db: params.treble_db.get(),
            compression: params.compression.get(),
        };
        // Length of the block, so glides don't depend on its size.
        let dt = (buf.len() / 2) as f32 / self.sr;
        match self.snapshot {
            None => self.apply_snapshot(snap),
            Some(cur) if cur != snap => self.apply_snapshot(cur.glide(snap, dt)),
            _ => {}
        }
        let target_mix = if params.radio_on.load(Ordering::Relaxed) { 1.0 } else { 0.0 };
        let agc_on = params.agc.load(Ordering::Relaxed);
        let target_drive = db_to_lin(params.drive_db.get());
        let target_width = params.width.get();
        // The clipper gets up to +6 dB more at 100%.
        let target_clip = db_to_lin(6.0 * params.clip.get().clamp(0.0, 1.0));
        let target_out = db_to_lin(params.out_db.get());
        self.user_eq.sync(&params.user_eq);
        self.headphone.sync(&params.headphone);
        // Auto volume target: LUFS → average level per channel (−3 dB + 0.691).
        self.agc.target_db = params.agc_target_lufs.get() + Agc::LUFS_TO_LEVEL;
        // New song: its loudness if known, and a new measurement.
        let (epoch, known) = params.track();
        if epoch != self.track_epoch {
            self.track_epoch = epoch;
            self.agc.set_track(known);
            self.track_meter.reset();
        }
        self.agc.track_offset(self.dry_meter.lufs(), dt);
        self.update_loudness(params);
        let station = params.station();
        let crossfeed = params.crossfeed();
        let target_bass_boost = params.bass_boost.get().clamp(0.0, 1.0);
        let target_brilliance = params.brilliance.get().clamp(0.0, 1.0);
        let ceiling = db_to_lin(CEILING_DB);
        let knee = db_to_lin(CEILING_DB - 4.0);

        let mut peak = [0f32; 2];
        let mut gr = [0f32; COMP_BANDS + 1];
        let mut spectrum = [0f32; SPECTRUM_BANDS];
        // Window closed or minimized: the analysis stops after a second.
        let reads = meters.reads.load(Ordering::Relaxed);
        self.unread = if reads == self.reads { self.unread.saturating_add(buf.len() / 2) } else { 0 };
        self.reads = reads;
        let watched = self.unread < self.sr as usize;

        for frame in buf.chunks_exact_mut(2) {
            self.app_gain = self.app_target + self.app_coeff * (self.app_gain - self.app_target);
            // When the slider (or Windows) raises the volume at once, the sound arrives
            // louder a few milliseconds before we know about it. A song never exceeds
            // 1: beyond that, it is this delay, not music.
            let undo = |x: f32| (x / self.app_gain).clamp(-1.0, 1.0);
            let (dry_l, dry_r) = (undo(frame[0]), undo(frame[1]));

            let c = self.param_coeff;
            self.mix = target_mix + self.mix_coeff * (self.mix - target_mix);
            self.drive = target_drive + c * (self.drive - target_drive);
            self.width = target_width + c * (self.width - target_width);
            self.clip_gain = target_clip + c * (self.clip_gain - target_clip);
            self.out_gain = target_out + c * (self.out_gain - target_out);
            self.bass_boost = target_bass_boost + c * (self.bass_boost - target_bass_boost);
            self.brilliance = target_brilliance + c * (self.brilliance - target_brilliance);

            // Fixed EQ, custom EQ, AGC, drive
            let power = self.dry_meter.process(dry_l, dry_r);
            self.track_meter.add(power);
            let (l, r) = (self.eq[0].process(dry_l), self.eq[1].process(dry_r));
            let (l, r) = self.user_eq.process(l, r);
            // Station band (AM, old radio) before the auto volume, which then raises
            // the level, like in a real transmitter.
            let (l, r) = self.station.process(l, r, station);
            let (l, r) = self.agc.process(l, r, agc_on);
            let (l, r) = (l * self.drive, r * self.drive);

            // Punch (mono) and Air (per channel), before the compression that holds them.
            let harm = self.bass_enhancer.process((l + r) * 0.5) * 3.0 * self.bass_boost;
            let l = l + harm + self.exciter[0].process(l) * 1.2 * self.brilliance;
            let r = r + harm + self.exciter[1].process(r) * 1.2 * self.brilliance;

            // Multiband compression, each band with linked stereo
            let bl = self.xover[0].split(l);
            let br = self.xover[1].split(r);
            let (mut l, mut r) = (0.0, 0.0);
            for (i, comp) in self.comps.iter_mut().enumerate() {
                let (cl, cr) = comp.process(bl[i], br[i]);
                l += cl;
                r += cr;
                gr[i] = gr[i].max(comp.gain_reduction_db);
            }

            // Stereo width (mid/side), mono bass
            let mid = (l + r) * 0.5;
            let side = self.side_hp.process((l - r) * 0.5) * self.width;
            let (l, r) = (mid + side, mid - side);

            // Loudness: x + g·low-pass + g'·high-pass, one-pole filters (gentle slope,
            // no dip). The filters always run and only the gains move, so turning it on
            // can't click.
            let lc = self.loudness_coeff;
            let (tb, tt) = self.loudness_target;
            self.loudness_bass = tb + lc * (self.loudness_bass - tb);
            self.loudness_treble = tt + lc * (self.loudness_treble - tt);
            let (lo_l, lo_r) = (self.loudness_lp[0].process(l), self.loudness_lp[1].process(r));
            let (hi_l, hi_r) = (l - self.loudness_hp[0].process(l), r - self.loudness_hp[1].process(r));
            let l = l + self.loudness_bass * lo_l + self.loudness_treble * hi_l;
            let r = r + self.loudness_bass * lo_r + self.loudness_treble * hi_r;
            let l = self.clippers[0].process(l * self.clip_gain, knee, ceiling);
            let r = self.clippers[1].process(r * self.clip_gain, knee, ceiling);
            let (l, r) = self.limiter.process(l, r);
            gr[COMP_BANDS] = gr[COMP_BANDS].max(self.limiter.gain_reduction_db);
            let (l, r) = (l * self.out_gain, r * self.out_gain);

            let out_l = dry_l + self.mix * (l - dry_l);
            let out_r = dry_r + self.mix * (r - dry_r);
            // Crossfeed and headphone correction on everything that comes out (the
            // original too), then the safety limiter.
            let (out_l, out_r) = self.crossfeed.process(out_l, out_r, crossfeed);
            let (out_l, out_r) = self.headphone.process(out_l, out_r);
            let (out_l, out_r) = self.safety.process(out_l, out_r);
            // The spectrum ignores the volume (HzFX and app): full bars even when
            // listening quietly.
            if watched {
                let volume = 1.0 + self.mix * (self.out_gain - 1.0);
                self.analyzer.process((out_l + out_r) * 0.5 / volume, &mut spectrum);
            }
            let (out_l, out_r) = (out_l * self.app_gain, out_r * self.app_gain);
            self.out_meter.process(out_l, out_r);
            frame[0] = out_l;
            frame[1] = out_r;
            peak[0] = peak[0].max(out_l.abs());
            peak[1] = peak[1].max(out_r.abs());
        }

        // The UI reads these values, resets them and handles the fall of the meters.
        meters.out_peak_l.set(meters.out_peak_l.get().max(peak[0]));
        meters.out_peak_r.set(meters.out_peak_r.get().max(peak[1]));
        for (m, v) in meters.gr.iter().zip(gr) {
            m.set(m.get().max(v));
        }
        meters.agc_gain_db.set(self.agc.gain_db());
        let (lufs, secs) = self.track_meter.result();
        meters.track_lufs.set(lufs);
        meters.track_secs.set(secs);
        meters.track_epoch.store(self.track_epoch, Ordering::Release);
        meters.out_lufs.set(self.out_meter.lufs());
        meters.loudness_bass_db.set(dynamics::lin_to_db(1.0 + self.loudness_bass));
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
    fn a_note_only_raises_its_own_bars() {
        let sr = 48_000.0;
        let mut analyzer = Analyzer::new(sr);
        let mut levels = [0f32; SPECTRUM_BANDS];
        for x in sine(sr, 1_000.0, 0.5, 48_000).into_iter().step_by(2).skip(4_800) {
            analyzer.process(x, &mut levels);
        }
        levels.fill(0.0);
        for x in sine(sr, 1_000.0, 0.5, 48_000).into_iter().step_by(2) {
            analyzer.process(x, &mut levels);
        }
        let high = levels.iter().filter(|&&l| dynamics::lin_to_db(l) > -36.0).count();
        assert!((2..=7).contains(&high), "{high} bars");
    }

    #[test]
    fn no_analysis_when_nobody_looks() {
        let (params, meters) = (Params::default(), Meters::default());
        let mut chain = RadioChain::new(48_000);
        let mut peak = |read: bool| {
            if read {
                meters.reads.fetch_add(1, Ordering::Relaxed);
            }
            meters.spectrum.iter().for_each(|m| m.set(0.0));
            chain.process_interleaved(&mut sine(48_000.0, 1_000.0, 0.3, 48_000), &params, &meters);
            meters.spectrum.iter().map(|m| m.get()).fold(0.0, f32::max)
        };
        assert!(peak(true) > 0.01);
        peak(false);
        assert_eq!(peak(false), 0.0);
        assert!(peak(true) > 0.01);
    }

    #[test]
    fn spectrum_ignores_the_volume() {
        let run = |app: f32, out_db: f32, radio: bool| {
            let (params, meters) = (Params::default(), Meters::default());
            params.out_db.set(out_db);
            params.radio_on.store(radio, Ordering::Relaxed);
            let mut chain = RadioChain::new(48_000);
            chain.set_app_volume(app);
            let mut play = || {
                meters.reads.fetch_add(1, Ordering::Relaxed);
                meters.spectrum.iter().chain([&meters.out_peak_l]).for_each(|m| m.set(0.0));
                chain.process_interleaved(&mut sine(48_000.0, 1_000.0, 0.3 * app, 48_000), &params, &meters);
            };
            (0..4).for_each(|_| play());
            let top = meters.spectrum.iter().map(|m| m.get()).fold(0.0, f32::max);
            (dynamics::lin_to_db(top), dynamics::lin_to_db(meters.out_peak_l.get()))
        };
        for radio in [true, false] {
            let (loud, quiet) = (run(1.0, 0.0, radio), run(0.1, if radio { -12.0 } else { 0.0 }, radio));
            assert!((loud.0 - quiet.0).abs() < 0.5, "spectrum: {loud:?} {quiet:?}");
            assert!(loud.1 - quiet.1 > 19.0, "the output meters still follow it: {loud:?} {quiet:?}");
        }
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
            assert!((ratio - 1.0).abs() < 0.02, "{freq} Hz: gain {ratio}");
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

    /// "Second derivative" peak: a click clearly stands out on a sine.
    fn roughness(buf: &[f32]) -> f32 {
        buf.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn preset_and_loudness_changes_dont_click() {
        for loudness in [false, true] {
            let params = Params::default();
            params.agc.store(false, Ordering::Relaxed);
            params.compression.set(0.0);
            params.clip.set(0.0);
            params.bass_boost.set(0.0);
            params.brilliance.set(0.0);
            params.bass_db.set(-6.0);
            params.loudness.store(true, Ordering::Relaxed);
            params.system_volume_db.set(0.0);
            let meters = Meters::default();
            let mut chain = RadioChain::new(48_000);
            let input = sine(48_000.0, 70.0, 0.005, 480 * 200);
            let mut out = Vec::new();
            for (b, block) in input.chunks(960).enumerate() {
                if b == 100 {
                    if loudness { params.system_volume_db.set(-40.0) } else { params.bass_db.set(12.0) }
                }
                let mut buf = block.to_vec();
                chain.process_interleaved(&mut buf, &params, &meters);
                out.extend(buf.iter().step_by(2));
            }
            let switch = roughness(&out[100 * 480..110 * 480]);
            let settled = roughness(&out[150 * 480..160 * 480]);
            assert!(switch < settled * 1.5, "loudness={loudness}: {switch} vs {settled}");
        }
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
    fn bass_below_120_hz_ends_up_mono() {
        let params = Params::default();
        params.compression.set(0.0);
        params.clip.set(0.0);
        params.bass_boost.set(0.0);
        params.width.set(1.6);
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        // 50 Hz bass only on the left: at the output, left and right look alike.
        let mut buf: Vec<f32> = (0..48_000 * 2)
            .flat_map(|i| [0.3 * (2.0 * std::f32::consts::PI * 50.0 * i as f32 / 48_000.0).sin(), 0.0])
            .collect();
        chain.process_interleaved(&mut buf, &params, &meters);
        let tail = &buf[buf.len() - 48_000..];
        let (l, r): (Vec<f32>, Vec<f32>) = tail.chunks(2).map(|f| (f[0], f[1])).unzip();
        let ratio = rms(&r) / rms(&l);
        assert!(ratio > 0.8, "right / left = {ratio}");
    }

    #[test]
    fn bass_boost_adds_harmonics() {
        let run = |amount: f32| {
            let params = Params::default();
            params.bass_boost.set(amount);
            params.agc.store(false, Ordering::Relaxed);
            let meters = Meters::default();
            let mut chain = RadioChain::new(48_000);
            let mut buf = sine(48_000.0, 60.0, 0.3, 48_000);
            chain.process_interleaved(&mut buf, &params, &meters);
            // Energy above 150 Hz: harmonics only.
            let mut hp = Biquad::new(Coeffs::highpass(48_000.0, 150.0, BUTTERWORTH_Q));
            let mut hp2 = Biquad::new(Coeffs::highpass(48_000.0, 150.0, BUTTERWORTH_Q));
            let high: Vec<f32> = buf.chunks(2).map(|f| hp2.process(hp.process(f[0]))).collect();
            rms(&high[24_000..])
        };
        assert!(run(1.0) > run(0.0) * 3.0);
    }

    #[test]
    fn user_eq_boost_is_applied() {
        use crate::params::{EqBand, FilterKind, FilterSet};
        let run = |gain: f32| {
            let params = Params::default();
            params.agc.store(false, Ordering::Relaxed);
            params.compression.set(0.0);
            params.clip.set(0.0);
            params.bass_db.set(0.0);
            params.treble_db.set(0.0);
            params.bass_boost.set(0.0);
            params.brilliance.set(0.0);
            params.user_eq.set(FilterSet {
                enabled: true,
                preamp_db: 0.0,
                bands: vec![EqBand { kind: FilterKind::Peak, freq: 2_000.0, gain_db: gain, q: 1.0 }],
            });
            let meters = Meters::default();
            let mut chain = RadioChain::new(48_000);
            let mut buf = sine(48_000.0, 2_000.0, 0.05, 48_000);
            chain.process_interleaved(&mut buf, &params, &meters);
            rms(&buf[48_000..])
        };
        let db = 20.0 * (run(6.0) / run(0.0)).log10();
        assert!((db - 6.0).abs() < 1.0, "{db} dB");
    }

    #[test]
    fn loudness_boosts_bass_only_at_low_volume() {
        assert_eq!(RadioChain::loudness_for(0.0), (0.0, 0.0));
        assert_eq!(RadioChain::loudness_for(-6.0), (0.0, 0.0));
        let (bass, treble) = RadioChain::loudness_for(-21.0);
        assert!((bass - 4.5).abs() < 0.01 && (treble - 2.0).abs() < 0.01);
        assert_eq!(RadioChain::loudness_for(-60.0), (9.0, 4.0));

        let run = |volume_db: f32| {
            let params = Params::default();
            params.loudness.store(true, Ordering::Relaxed);
            params.system_volume_db.set(volume_db);
            params.agc.store(false, Ordering::Relaxed);
            params.compression.set(0.0);
            params.clip.set(0.0);
            params.bass_boost.set(0.0);
            let meters = Meters::default();
            let mut chain = RadioChain::new(48_000);
            let mut buf = sine(48_000.0, 60.0, 0.05, 48_000);
            chain.process_interleaved(&mut buf, &params, &meters);
            rms(&buf[48_000..])
        };
        let db = 20.0 * (run(-40.0) / run(0.0)).log10();
        assert!(db > 6.0, "boost at 60 Hz: {db} dB");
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
        // Identical, apart from the delay of the last limiter.
        let late = chain.safety.latency() * 2;
        assert!(buf[late..].iter().zip(&input).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    #[test]
    fn app_volume_slider_acts_at_once_and_auto_volume_ignores_it() {
        let params = Params::default();
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        // The sound received is already at volume `v`; returns the output level.
        let mut run = |v: f32, secs: f32| {
            chain.set_app_volume(v);
            let mut last = Vec::new();
            for _ in 0..(secs * 100.0) as usize {
                last = sine(48_000.0, 500.0, 0.2 * v, 480);
                chain.process_interleaved(&mut last, &params, &meters);
            }
            (rms(&last), meters.agc_gain_db.get())
        };
        let (full, agc) = run(1.0, 30.0);
        let (soon, _) = run(0.2, 0.1);
        let (later, agc_low) = run(0.2, 10.0);
        assert!((soon / full - 0.2).abs() < 0.02 && (later / full - 0.2).abs() < 0.02, "{} then {}", soon / full, later / full);
        assert!((agc - agc_low).abs() < 0.3, "auto volume: {agc} then {agc_low}");
        // Very low slider (Spotify around 15%): same.
        let (tiny, agc_tiny) = run(0.004, 10.0);
        assert!((tiny / full / 0.004 - 1.0).abs() < 0.05 && (agc - agc_tiny).abs() < 0.3, "{} et {agc_tiny} dB", tiny / full);
        let (back, _) = run(1.0, 0.1);
        assert!((back / full - 1.0).abs() < 0.1, "raised: {}", back / full);
    }

    /// What happened with the helper process: Spotify back at its normal volume while
    /// the capture still compensates for its −60 dB (×1000).
    #[test]
    fn a_huge_input_spike_stays_short_and_doesnt_upset_auto_volume() {
        let params = Params::default();
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        chain.set_app_volume(0.1);
        let mut run = |amp: f32, blocks: usize| {
            let mut peak = 0f32;
            for _ in 0..blocks {
                let mut b = sine(48_000.0, 500.0, amp, 480);
                chain.process_interleaved(&mut b, &params, &meters);
                peak = b.iter().fold(peak, |m, v| m.max(v.abs()));
            }
            (peak, meters.agc_gain_db.get())
        };
        let (_, before) = run(0.02, 3_000);
        let (peak, _) = run(20.0, 5);
        let (_, after) = run(0.02, 100);
        assert!(peak <= 0.1 + 1e-4, "peak at {peak}");
        assert!((before - after).abs() < 2.5, "auto volume: {before} then {after} dB");
    }

    #[test]
    fn nothing_clips_after_the_limiter() {
        use crate::params::{CrossfeedMode, EqBand, FilterKind, FilterSet};
        let params = Params::default();
        params.drive_db.set(12.0);
        params.clip.set(1.0);
        params.crossfeed.store(CrossfeedMode::Speakers.index(), Ordering::Relaxed);
        params.headphone.set(FilterSet {
            enabled: true,
            preamp_db: 0.0,
            bands: vec![EqBand { kind: FilterKind::Peak, freq: 100.0, gain_db: 6.0, q: 1.0 }],
        });
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        let mut buf = sine(48_000.0, 100.0, 1.0, 48_000 * 2);
        chain.process_interleaved(&mut buf, &params, &meters);
        let tail = &buf[96_000..];
        let flat = tail.chunks(2).filter(|f| f[0].abs() > 0.9999).count() as f32 / (tail.len() / 2) as f32;
        assert!(tail.iter().all(|v| v.abs() <= 1.0) && flat < 0.02, "{:.1} % clipped", flat * 100.0);
    }

    #[test]
    fn track_meter_measures_the_original_and_restarts_with_each_track() {
        let params = Params::default();
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        let mut run = |amp: f32| {
            for _ in 0..1_000 {
                let mut b = sine(48_000.0, 1_000.0, amp, 480);
                chain.process_interleaved(&mut b, &params, &meters);
            }
            (meters.track_epoch.load(Ordering::Acquire), meters.track_lufs.get(), meters.track_secs.get())
        };
        let (_, loud, secs) = run(0.5);
        params.set_track(None);
        let (epoch, soft, _) = run(0.05);
        assert!((secs - 10.0).abs() < 0.5 && epoch == 1, "{secs} s, song {epoch}");
        assert!((loud - soft - 20.0).abs() < 0.2, "{loud} then {soft}");
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    /// `cargo test --release bench_realtime -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_realtime() {
        let params = Params::default();
        // Realistic worst case: headphone correction with a GraphicEQ (≈ 73 filters).
        let text = "Preamp: -6 dB\nGraphicEQ: 20 12; 40 16; 50 4; 100 0; 2000 6; 2800 -4; 3000 0; 10000 3; 11300 -2\n".to_string()
            + &"Filter: ON PK Fc 1000 Hz Gain 2 dB Q 2\n".repeat(10);
        params.headphone.set(crate::apo::import_text(&text).set);
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        let seconds = 20;
        let mut buf: Vec<f32> = (0..48_000 * seconds * 2).map(|i| ((i as f32) * 0.01).sin() * 0.5).collect();
        let start = std::time::Instant::now();
        for block in buf.chunks_mut(960) {
            // With the window open.
            meters.reads.fetch_add(1, Ordering::Relaxed);
            chain.process_interleaved(block, &params, &meters);
        }
        let used = start.elapsed().as_secs_f64();
        println!("{seconds} s of audio processed in {used:.3} s → {:.1}% of a core", used / seconds as f64 * 100.0);
    }
}

