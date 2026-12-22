//! Adjustable filter banks (custom EQ, headphone correction) and perceived loudness
//! measurement (LUFS).

use super::biquad::{Biquad, Coeffs};
use super::dynamics::{db_to_lin, time_coeff};
use crate::params::{EqBand, FilterKind, FilterSet, SharedFilters, MAX_FILTERS};

pub fn coeffs_for(band: &EqBand, sr: f32) -> Coeffs {
    // A frequency above Nyquist would make the filter unstable.
    let freq = band.freq.clamp(10.0, sr * 0.49);
    let q = band.q.clamp(0.1, 20.0);
    match band.kind {
        FilterKind::Peak => Coeffs::peaking(sr, freq, q, band.gain_db),
        FilterKind::LowShelf => Coeffs::low_shelf_q(sr, freq, band.gain_db, q),
        FilterKind::HighShelf => Coeffs::high_shelf_q(sr, freq, band.gain_db, q),
        FilterKind::LowPass => Coeffs::lowpass(sr, freq, q),
        FilterKind::HighPass => Coeffs::highpass(sr, freq, q),
    }
}

/// Total response (dB) of a filter bank at one frequency, preamp included.
pub fn response_db(set: &FilterSet, sr: f32, freq: f32) -> f32 {
    set.preamp_db + set.bands.iter().map(|b| coeffs_for(b, sr).magnitude_db(sr, freq)).sum::<f32>()
}

/// Audio version of a `FilterSet`: stereo filters, updated without allocating.
pub struct FilterBank {
    sr: f32,
    filters: Vec<[Biquad; 2]>,
    preamp: f32,
    enabled: bool,
    version: u32,
}

impl FilterBank {
    pub fn new(sr: f32) -> Self {
        Self {
            sr,
            // Capacity reserved upfront: the audio thread will never allocate.
            filters: Vec::with_capacity(MAX_FILTERS),
            preamp: 1.0,
            enabled: false,
            version: 0,
        }
    }

    /// Reads the settings again if they changed (without ever waiting for the UI).
    pub fn sync(&mut self, shared: &SharedFilters) {
        let version = shared.version();
        if version == self.version {
            return;
        }
        let Some(set) = shared.try_read() else { return };
        self.enabled = set.enabled && !set.bands.is_empty();
        self.preamp = db_to_lin(set.preamp_db);
        let bands = &set.bands[..set.bands.len().min(MAX_FILTERS)];
        if bands.len() == self.filters.len() {
            // Same number of filters: keep their state, no click.
            for (f, b) in self.filters.iter_mut().zip(bands) {
                let c = coeffs_for(b, self.sr);
                f[0].set(c);
                f[1].set(c);
            }
        } else {
            self.filters.clear();
            for b in bands {
                let c = coeffs_for(b, self.sr);
                self.filters.push([Biquad::new(c), Biquad::new(c)]);
            }
        }
        self.version = version;
    }

    #[inline]
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        if !self.enabled {
            return (l, r);
        }
        let (mut l, mut r) = (l * self.preamp, r * self.preamp);
        for f in &mut self.filters {
            l = f[0].process(l);
            r = f[1].process(r);
        }
        (l, r)
    }
}

/// "Short-term" perceived loudness (~3 s window), K-weighted like the LUFS standard.
pub struct LoudnessMeter {
    weighting: [[Biquad; 2]; 2],
    mean_square: [f32; 2],
    coeff: f32,
}

impl LoudnessMeter {
    pub fn new(sr: f32) -> Self {
        let k = [
            Biquad::new(Coeffs::highpass(sr, 38.0, 0.5)),
            Biquad::new(Coeffs::high_shelf(sr, 1_681.0, 4.0)),
        ];
        Self { weighting: [k; 2], mean_square: [0.0; 2], coeff: time_coeff(sr, 3_000.0) }
    }

    /// Returns the weighted power of the frame (sum of both channels).
    #[inline]
    pub fn process(&mut self, l: f32, r: f32) -> f32 {
        let mut power = 0.0;
        for (ch, x) in [l, r].into_iter().enumerate() {
            let y = self.weighting[ch][0].process(x);
            let y = self.weighting[ch][1].process(y);
            self.mean_square[ch] = y * y + self.coeff * (self.mean_square[ch] - y * y);
            power += y * y;
        }
        power
    }

    /// Loudness in LUFS (−0.691 + 10·log10 of the channel sum).
    pub fn lufs(&self) -> f32 {
        -0.691 + 10.0 * (self.mean_square[0] + self.mean_square[1]).max(1e-12).log10()
    }
}

/// Average loudness of a song since its start (LUFS), silences left out.
pub struct TrackMeter {
    block: f64,
    block_len: u32,
    filled: u32,
    sum: f64,
    blocks: u32,
}

impl TrackMeter {
    const BLOCK_S: f32 = 0.4;
    /// Below this level, a block is silence.
    const GATE_LUFS: f64 = -50.0;

    pub fn new(sr: f32) -> Self {
        Self { block: 0.0, block_len: (Self::BLOCK_S * sr) as u32, filled: 0, sum: 0.0, blocks: 0 }
    }

    pub fn reset(&mut self) {
        *self = Self { block_len: self.block_len, block: 0.0, filled: 0, sum: 0.0, blocks: 0 };
    }

    /// `power`: what `LoudnessMeter::process` returns.
    #[inline]
    pub fn add(&mut self, power: f32) {
        self.block += power as f64;
        self.filled += 1;
        if self.filled == self.block_len {
            let mean = self.block / self.block_len as f64;
            if -0.691 + 10.0 * mean.max(1e-12).log10() > Self::GATE_LUFS {
                self.sum += mean;
                self.blocks += 1;
            }
            self.block = 0.0;
            self.filled = 0;
        }
    }

    /// (average loudness in LUFS, seconds of music measured).
    pub fn result(&self) -> (f32, f32) {
        let mean = self.sum / self.blocks.max(1) as f64;
        ((-0.691 + 10.0 * mean.max(1e-12).log10()) as f32, self.blocks as f32 * Self::BLOCK_S)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_matches_band_gain_at_center() {
        let sr = 48_000.0;
        let set = FilterSet {
            enabled: true,
            preamp_db: -2.0,
            bands: vec![EqBand { kind: FilterKind::Peak, freq: 1_000.0, gain_db: 6.0, q: 1.0 }],
        };
        assert!((response_db(&set, sr, 1_000.0) - 4.0).abs() < 0.05);
        assert!(response_db(&set, sr, 50.0).abs() - 2.0 < 0.1);
    }

    #[test]
    fn sine_at_minus_20_dbfs_reads_about_minus_20_lufs() {
        // Reference from the standard: 1 kHz sine at −20 dBFS on both channels ≈ −20 LUFS
        // (+/- the weighting at 1 kHz, almost zero).
        let sr = 48_000.0;
        let mut m = LoudnessMeter::new(sr);
        let amp = db_to_lin(-20.0);
        for i in 0..(sr as usize * 10) {
            let x = amp * (2.0 * std::f32::consts::PI * 1_000.0 * i as f32 / sr).sin();
            m.process(x, x);
        }
        assert!((m.lufs() - -20.0).abs() < 0.8, "{}", m.lufs());
    }
}
