//! Caractère de la « station » (FM, AM, vieux poste) et crossfeed pour le casque.

use super::biquad::{Biquad, Coeffs};

/// Deux étages du 4e ordre de Butterworth (Q des deux biquads en cascade).
const BW4_Q: [f32; 2] = [0.541_196_1, 1.306_563];

/// Type de station imité.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Station {
    /// Bande complète, stéréo : la chaîne radio telle quelle.
    #[default]
    Fm,
    /// Radio AM : mono, bande de 120 Hz à 4,5 kHz.
    Am,
    /// Vieux poste à lampes : mono, bande de 300 Hz à 3 kHz, médiums en avant
    /// (le petit haut-parleur dans un boîtier en bois).
    Old,
}

impl Station {
    pub const ALL: [Station; 3] = [Station::Fm, Station::Am, Station::Old];

    pub fn label(self) -> &'static str {
        match self {
            Station::Fm => "FM",
            Station::Am => "AM",
            Station::Old => "Vintage",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or_default()
    }
}

/// Filtres d'une station mono : passe-haut puis passe-bas du 4e ordre, plus un
/// éventuel pic de résonance.
struct Band {
    filters: Vec<Biquad>,
}

impl Band {
    fn new(sr: f32, low: f32, high: f32, resonance: Option<(f32, f32, f32)>) -> Self {
        let mut filters = Vec::new();
        for q in BW4_Q {
            filters.push(Biquad::new(Coeffs::highpass(sr, low, q)));
        }
        for q in BW4_Q {
            filters.push(Biquad::new(Coeffs::lowpass(sr, high.min(sr * 0.45), q)));
        }
        if let Some((freq, q, gain_db)) = resonance {
            filters.push(Biquad::new(Coeffs::peaking(sr, freq, q, gain_db)));
        }
        Self { filters }
    }

    fn process(&mut self, x: f32) -> f32 {
        self.filters.iter_mut().fold(x, |acc, f| f.process(acc))
    }
}

/// Passe d'une station à l'autre en fondu : les trois versions sont calculées en
/// permanence (quelques filtres sur un signal mono, presque rien) et seuls leurs
/// poids glissent. Pas de clic au changement.
pub struct StationFilter {
    am: Band,
    old: Band,
    /// Poids FM, AM, vieux poste (somme = 1), lissés à chaque échantillon.
    weights: [f32; 3],
    coeff: f32,
}

impl StationFilter {
    pub fn new(sr: f32) -> Self {
        Self {
            am: Band::new(sr, 120.0, 4_500.0, None),
            old: Band::new(sr, 300.0, 3_000.0, Some((1_100.0, 1.2, 4.0))),
            weights: [1.0, 0.0, 0.0],
            // Fondu d'environ 80 ms.
            coeff: (-1.0 / (0.08 * sr)).exp(),
        }
    }

    #[inline]
    pub fn process(&mut self, l: f32, r: f32, station: Station) -> (f32, f32) {
        let mut target = [0.0; 3];
        target[station.index()] = 1.0;
        for (w, t) in self.weights.iter_mut().zip(target) {
            *w = t + self.coeff * (*w - t);
        }
        let mono = (l + r) * 0.5;
        let am = self.am.process(mono);
        let old = self.old.process(mono);
        let [fm_w, am_w, old_w] = self.weights;
        let coloured = am_w * am + old_w * old;
        (fm_w * l + coloured, fm_w * r + coloured)
    }
}

/// Crossfeed pour le casque, d'après bs2b (Boris Mikhaylov), réglage par défaut
/// (700 Hz, 4,5 dB) : chaque oreille reçoit l'autre canal filtré dans les graves,
/// et le canal direct est légèrement allégé en graves pour compenser. Le filtre
/// passe-bas apporte lui-même le petit retard d'une oreille à l'autre.
pub struct Crossfeed {
    a0_lo: f32,
    b1_lo: f32,
    a0_hi: f32,
    a1_hi: f32,
    b1_hi: f32,
    gain: f32,
    lo: [f32; 2],
    hi: [f32; 2],
    last_in: [f32; 2],
    /// Part du signal croisé (0 = coupé, 1 = complet), lissée pour un fondu.
    amount: f32,
    coeff: f32,
}

impl Crossfeed {
    pub fn new(sr: f32) -> Self {
        let (fcut, feed_db) = (700.0f32, 4.5f32);
        let gb_lo = feed_db * -5.0 / 6.0 - 3.0;
        let gb_hi = feed_db / 6.0 - 3.0;
        let g_lo = 10f32.powf(gb_lo / 20.0);
        let g_hi = 1.0 - 10f32.powf(gb_hi / 20.0);
        let fc_hi = fcut * 2f32.powf((gb_lo - 20.0 * g_hi.log10()) / 12.0);
        let x_lo = (-2.0 * std::f32::consts::PI * fcut / sr).exp();
        let x_hi = (-2.0 * std::f32::consts::PI * fc_hi / sr).exp();
        Self {
            a0_lo: g_lo * (1.0 - x_lo),
            b1_lo: x_lo,
            a0_hi: 1.0 - g_hi * (1.0 - x_hi),
            a1_hi: -x_hi,
            b1_hi: x_hi,
            gain: 1.0 / (1.0 - g_hi + g_lo),
            lo: [0.0; 2],
            hi: [0.0; 2],
            last_in: [0.0; 2],
            amount: 0.0,
            coeff: (-1.0 / (0.1 * sr)).exp(),
        }
    }

    #[inline]
    pub fn process(&mut self, l: f32, r: f32, on: bool) -> (f32, f32) {
        let target = if on { 1.0 } else { 0.0 };
        self.amount = target + self.coeff * (self.amount - target);
        // Les filtres tournent toujours, pour s'activer sans clic.
        let input = [l, r];
        for ch in 0..2 {
            self.lo[ch] = self.a0_lo * input[ch] + self.b1_lo * self.lo[ch];
            self.hi[ch] = self.a0_hi * input[ch] + self.a1_hi * self.last_in[ch] + self.b1_hi * self.hi[ch];
            self.last_in[ch] = input[ch];
        }
        let fed_l = (self.hi[0] + self.lo[1]) * self.gain;
        let fed_r = (self.hi[1] + self.lo[0]) * self.gain;
        let a = self.amount;
        (l + a * (fed_l - l), r + a * (fed_r - r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_level(f: impl FnMut(f32, f32) -> (f32, f32), freq: f32, left: f32, right: f32) -> (f32, f32) {
        let sr = 48_000.0;
        let mut f = f;
        let (mut el, mut er) = (0.0, 0.0);
        for n in 0..96_000 {
            let x = (2.0 * std::f32::consts::PI * freq * n as f32 / sr).sin();
            let (l, r) = f(x * left, x * right);
            if n >= 48_000 {
                el += l * l;
                er += r * r;
            }
        }
        let db = |e: f32| 10.0 * (e / 48_000.0 / 0.5).log10();
        (db(el), db(er))
    }

    #[test]
    fn crossfeed_keeps_mono_and_feeds_the_other_ear() {
        // Un son au centre garde son niveau dans les graves et perd moins de 2 dB
        // dans les aigus (comme bs2b).
        for freq in [60.0, 300.0, 1_000.0, 3_000.0, 8_000.0] {
            let mut cf = Crossfeed::new(48_000.0);
            let (l, r) = tone_level(|l, r| cf.process(l, r, true), freq, 1.0, 1.0);
            assert!(l > -2.0 && l < 0.3 && (l - r).abs() < 0.01, "mono à {freq} Hz : {l} / {r}");
        }
        // Son tout à gauche, dans les graves : l'oreille droite en reçoit ~4,5 dB plus bas.
        let mut cf = Crossfeed::new(48_000.0);
        let (l, r) = tone_level(|l, r| cf.process(l, r, true), 60.0, 1.0, 0.0);
        assert!((l - r - 4.5).abs() < 1.0, "gauche {l} dB, droite {r} dB");
        // Dans les aigus, très peu passe de l'autre côté.
        let mut cf = Crossfeed::new(48_000.0);
        let (_, r) = tone_level(|l, r| cf.process(l, r, true), 8_000.0, 1.0, 0.0);
        assert!(r < -20.0, "aigus croisés : {r} dB");
        // Coupé : le son passe tel quel.
        let mut cf = Crossfeed::new(48_000.0);
        let (l, r) = tone_level(|l, r| cf.process(l, r, false), 60.0, 1.0, 0.0);
        assert!(l.abs() < 0.1 && r < -60.0);
    }

    #[test]
    fn stations_limit_the_band_and_go_mono() {
        let run = |station, freq, left, right| {
            let mut s = StationFilter::new(48_000.0);
            tone_level(|l, r| s.process(l, r, station), freq, left, right)
        };
        // FM : rien ne change.
        let (l, _) = run(Station::Fm, 10_000.0, 1.0, 1.0);
        assert!(l.abs() < 0.1);
        // AM : 1 kHz passe, 10 kHz et 50 Hz sont coupés.
        assert!(run(Station::Am, 1_000.0, 1.0, 1.0).0.abs() < 1.0);
        assert!(run(Station::Am, 10_000.0, 1.0, 1.0).0 < -20.0);
        assert!(run(Station::Am, 50.0, 1.0, 1.0).0 < -12.0);
        // Vieux poste : encore plus étroit.
        assert!(run(Station::Old, 5_000.0, 1.0, 1.0).0 < -12.0);
        assert!(run(Station::Old, 150.0, 1.0, 1.0).0 < -10.0);
        // Mono : un son tout à gauche sort des deux côtés.
        let (l, r) = run(Station::Am, 1_000.0, 1.0, 0.0);
        assert!((l - r).abs() < 0.1);
    }
}
