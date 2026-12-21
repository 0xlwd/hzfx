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

/// Intensité du crossfeed (casque).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CrossfeedMode {
    #[default]
    Off,
    /// Discret (bs2b « Jan Meier » : 650 Hz, 9,5 dB).
    Light,
    /// Réglage par défaut de bs2b (700 Hz, 4,5 dB).
    Natural,
    /// Façon enceintes : plus de signal croisé, le retard d'une oreille à
    /// l'autre et quelques échos de pièce très discrets, pour sortir le son de
    /// la tête.
    Speakers,
}

impl CrossfeedMode {
    pub const ALL: [Self; 4] = [Self::Off, Self::Light, Self::Natural, Self::Speakers];

    pub fn index(self) -> u8 {
        self as u8
    }

    pub fn from_index(i: u8) -> Self {
        Self::ALL.get(i as usize).copied().unwrap_or_default()
    }

    /// Anciens fichiers : « true » / « false ».
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "true" => Self::Natural,
            "false" => Self::Off,
            v => Self::from_index(v.parse().unwrap_or(0)),
        }
    }

    pub fn label(self) -> &'static str {
        ["Off", "Light", "Natural", "Speakers"][self as usize]
    }

    /// (coupure du filtre croisé en Hz, écart de niveau en dB, retard entre les
    /// oreilles en ms, échos de pièce).
    fn shape(self) -> (f32, f32, f32, bool) {
        match self {
            Self::Off | Self::Natural => (700.0, 4.5, 0.0, false),
            Self::Light => (650.0, 9.5, 0.0, false),
            Self::Speakers => (700.0, 3.0, 0.26, true),
        }
    }
}

/// Filtres de bs2b (Boris Mikhaylov) : chaque oreille reçoit l'autre canal
/// filtré dans les graves, et le canal direct est un peu allégé en graves.
#[derive(Clone, Copy)]
struct Bs2b {
    a0_lo: f32,
    b1_lo: f32,
    a0_hi: f32,
    a1_hi: f32,
    b1_hi: f32,
    gain: f32,
}

impl Bs2b {
    fn new(sr: f32, fcut: f32, feed_db: f32) -> Self {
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
        }
    }
}

/// Échos de pièce du mode Speakers : (retard en ms, gain en dB, vient du canal
/// opposé). Les deux côtés sont décalés pour ne pas sonner « au centre ».
const REFLECTIONS: [[(f32, f32, bool); 4]; 2] = [
    [(5.3, -17.0, true), (9.7, -19.0, false), (14.9, -22.0, true), (21.1, -25.0, false)],
    [(6.1, -17.0, true), (10.9, -19.0, false), (13.7, -22.0, true), (19.6, -25.0, false)],
];
const RING: usize = 2048;

pub struct Crossfeed {
    sr: f32,
    mode: CrossfeedMode,
    f: Bs2b,
    delay: usize,
    taps: [[(usize, f32, bool); 4]; 2],
    lo: [f32; 2],
    hi: [f32; 2],
    last_in: [f32; 2],
    /// Signal croisé, pour le retarder.
    cross: [[f32; RING]; 2],
    /// Signal des échos (filtré), pour les retarder.
    room: [[f32; RING]; 2],
    room_lp: [f32; 2],
    room_hp: [f32; 2],
    pos: usize,
    lp: f32,
    hp: f32,
    /// Part de l'effet (0 = coupé, 1 = complet), lissée pour des fondus.
    amount: f32,
    coeff: f32,
}

impl Crossfeed {
    pub fn new(sr: f32) -> Self {
        let mut cf = Self {
            sr,
            mode: CrossfeedMode::Off,
            f: Bs2b::new(sr, 700.0, 4.5),
            delay: 0,
            taps: [[(0, 0.0, false); 4]; 2],
            lo: [0.0; 2],
            hi: [0.0; 2],
            last_in: [0.0; 2],
            cross: [[0.0; RING]; 2],
            room: [[0.0; RING]; 2],
            room_lp: [0.0; 2],
            room_hp: [0.0; 2],
            pos: 0,
            lp: (-2.0 * std::f32::consts::PI * 4500.0 / sr).exp(),
            hp: (-2.0 * std::f32::consts::PI * 220.0 / sr).exp(),
            amount: 0.0,
            coeff: (-1.0 / (0.04 * sr)).exp(),
        };
        cf.set_mode(CrossfeedMode::Off);
        cf
    }

    fn set_mode(&mut self, mode: CrossfeedMode) {
        let (fcut, feed_db, delay_ms, _) = mode.shape();
        self.mode = mode;
        self.f = Bs2b::new(self.sr, fcut, feed_db);
        self.delay = ((delay_ms / 1000.0 * self.sr).round() as usize).min(RING - 1);
        let samples = |ms: f32| ((ms / 1000.0 * self.sr).round() as usize).clamp(1, RING - 1);
        self.taps = REFLECTIONS.map(|side| side.map(|(ms, db, opp)| (samples(ms), 10f32.powf(db / 20.0), opp)));
        // L'effet est coupé à ce moment : repartir de zéro n'est pas audible.
        self.lo = [0.0; 2];
        self.hi = [0.0; 2];
        self.last_in = [0.0; 2];
        self.room_lp = [0.0; 2];
        self.room_hp = [0.0; 2];
        self.cross = [[0.0; RING]; 2];
        self.room = [[0.0; RING]; 2];
    }

    #[inline]
    pub fn process(&mut self, l: f32, r: f32, mode: CrossfeedMode) -> (f32, f32) {
        // Changement d'intensité : fondu vers l'original, bascule, puis fondu
        // vers le nouveau réglage. Aucun clic.
        if mode != self.mode && self.amount < 1e-4 {
            self.set_mode(mode);
        }
        let target = if mode == self.mode && mode != CrossfeedMode::Off { 1.0 } else { 0.0 };
        self.amount = target + self.coeff * (self.amount - target);
        if self.mode == CrossfeedMode::Off && self.amount < 1e-6 {
            return (l, r);
        }

        let f = self.f;
        let input = [l, r];
        let pos = self.pos;
        let mut crossed = [0.0; 2];
        for ch in 0..2 {
            self.lo[ch] = f.a0_lo * input[ch] + f.b1_lo * self.lo[ch];
            self.hi[ch] = f.a0_hi * input[ch] + f.a1_hi * self.last_in[ch] + f.b1_hi * self.hi[ch];
            self.last_in[ch] = input[ch];
            self.cross[ch][pos] = self.lo[ch];
            crossed[ch] = self.cross[ch][(pos + RING - self.delay) % RING];
        }
        let mut out = [(self.hi[0] + crossed[1]) * f.gain, (self.hi[1] + crossed[0]) * f.gain];

        if self.mode.shape().3 {
            // Échos : le son direct sans le grave (pas de bourdonnement) ni
            // l'extrême aigu (des murs absorbent les aigus).
            for ch in 0..2 {
                self.room_lp[ch] = (1.0 - self.lp) * input[ch] + self.lp * self.room_lp[ch];
                self.room_hp[ch] = (1.0 - self.hp) * self.room_lp[ch] + self.hp * self.room_hp[ch];
                self.room[ch][pos] = self.room_lp[ch] - self.room_hp[ch];
            }
            for ch in 0..2 {
                for &(d, g, opp) in &self.taps[ch] {
                    let from = if opp { 1 - ch } else { ch };
                    out[ch] += g * self.room[from][(pos + RING - d) % RING];
                }
            }
        }
        self.pos = (pos + 1) % RING;
        let a = self.amount;
        (l + a * (out[0] - l), r + a * (out[1] - r))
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
            let (l, r) = tone_level(|l, r| cf.process(l, r, CrossfeedMode::Natural), freq, 1.0, 1.0);
            assert!(l > -2.0 && l < 0.3 && (l - r).abs() < 0.01, "mono à {freq} Hz : {l} / {r}");
        }
        // Son tout à gauche, dans les graves : l'oreille droite en reçoit ~4,5 dB plus bas.
        let mut cf = Crossfeed::new(48_000.0);
        let (l, r) = tone_level(|l, r| cf.process(l, r, CrossfeedMode::Natural), 60.0, 1.0, 0.0);
        assert!((l - r - 4.5).abs() < 1.0, "gauche {l} dB, droite {r} dB");
        // Dans les aigus, très peu passe de l'autre côté.
        let mut cf = Crossfeed::new(48_000.0);
        let (_, r) = tone_level(|l, r| cf.process(l, r, CrossfeedMode::Natural), 8_000.0, 1.0, 0.0);
        assert!(r < -20.0, "aigus croisés : {r} dB");
        // Coupé : le son passe tel quel.
        let mut cf = Crossfeed::new(48_000.0);
        let (l, r) = tone_level(|l, r| cf.process(l, r, CrossfeedMode::Off), 60.0, 1.0, 0.0);
        assert!(l.abs() < 0.1 && r < -60.0);
    }

    #[test]
    fn light_feeds_less_and_speakers_more() {
        let other_ear = |mode| {
            let mut cf = Crossfeed::new(48_000.0);
            let (l, r) = tone_level(|l, r| cf.process(l, r, mode), 100.0, 1.0, 0.0);
            l - r
        };
        let (light, natural, speakers) =
            (other_ear(CrossfeedMode::Light), other_ear(CrossfeedMode::Natural), other_ear(CrossfeedMode::Speakers));
        assert!(light > natural + 3.0 && natural > speakers + 0.5, "{light} {natural} {speakers}");
    }

    #[test]
    fn speakers_delays_the_other_ear() {
        // Une impulsion à gauche : à droite, rien avant le retard entre les oreilles.
        let mut cf = Crossfeed::new(48_000.0);
        for _ in 0..48_000 {
            cf.process(0.0, 0.0, CrossfeedMode::Speakers);
        }
        let right: Vec<f32> = (0..40).map(|n| cf.process(if n == 0 { 1.0 } else { 0.0 }, 0.0, CrossfeedMode::Speakers).1).collect();
        assert!(right[..10].iter().all(|v| v.abs() < 1e-6), "{:?}", &right[..14]);
        assert!(right[12..].iter().any(|v| v.abs() > 1e-4));
    }

    #[test]
    fn switching_modes_does_not_click() {
        let sr = 48_000.0;
        let mut cf = Crossfeed::new(sr);
        let mut prev = 0.0f32;
        let mut worst = 0.0f32;
        for n in 0..(sr as usize * 3) {
            let mode = CrossfeedMode::ALL[(n / 24_000) % 4];
            let x = (2.0 * std::f32::consts::PI * 220.0 * n as f32 / sr).sin() * 0.5;
            let (l, _) = cf.process(x, -x, mode);
            if n > 0 {
                worst = worst.max((l - prev).abs());
            }
            prev = l;
        }
        // Une sinus de 220 Hz à 0,5 bouge au plus de ~0,015 par échantillon.
        assert!(worst < 0.03, "saut de {worst}");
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
