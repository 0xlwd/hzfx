//! Réglages et mesures partagés entre l'UI et le thread audio, sans verrou.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Un f32 atomique (stocké sous forme de bits dans un AtomicU32).
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    #[inline]
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    #[inline]
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
    /// Lit la valeur et la remet à zéro (pour les crêtes accumulées).
    #[inline]
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Ordering::Relaxed))
    }
}

impl Default for AtomicF32 {
    fn default() -> Self {
        Self::new(0.0)
    }
}

/// Nombre de bandes de l'analyseur de spectre.
pub const SPECTRUM_BANDS: usize = 20;
/// Nombre de bandes du compresseur.
pub const COMP_BANDS: usize = 5;

/// Valeurs des réglages, copiables (pour l'UI, les presets et la sauvegarde).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub radio_on: bool,
    pub agc: bool,
    /// Gain avant la compression, en dB.
    pub drive_db: f32,
    pub bass_db: f32,
    pub treble_db: f32,
    /// Quantité de compression multibande, de 0 à 1.
    pub compression: f32,
    /// Quantité d'écrêtage doux avant le limiteur, de 0 à 1.
    pub clip: f32,
    /// Largeur stéréo : 1 = inchangée, 0 = mono.
    pub width: f32,
    /// Harmoniques ajoutées aux graves, de 0 à 1.
    pub bass_boost: f32,
    /// Harmoniques ajoutées aux aigus (exciter), de 0 à 1.
    pub brilliance: f32,
    /// Volume de sortie du son traité, en dB (pour comparer à volume égal).
    pub out_db: f32,
}

pub struct Preset {
    pub name: &'static str,
    pub drive_db: f32,
    pub bass_db: f32,
    pub treble_db: f32,
    pub compression: f32,
    pub clip: f32,
    pub width: f32,
    pub bass_boost: f32,
    pub brilliance: f32,
}

pub const PRESETS: [Preset; 3] = [
    Preset { name: "Doux", drive_db: -2.0, bass_db: 2.0, treble_db: 1.5, compression: 0.35, clip: 0.15, width: 1.05, bass_boost: 0.1, brilliance: 0.15 },
    Preset { name: "Pop FM", drive_db: 0.0, bass_db: 4.0, treble_db: 3.0, compression: 0.6, clip: 0.4, width: 1.15, bass_boost: 0.25, brilliance: 0.35 },
    Preset { name: "Urbain", drive_db: 3.0, bass_db: 7.0, treble_db: 3.5, compression: 0.8, clip: 0.65, width: 1.25, bass_boost: 0.55, brilliance: 0.3 },
];

/// Index du preset utilisé au premier lancement.
pub const DEFAULT_PRESET: usize = 1;

impl Settings {
    pub fn with_preset(mut self, p: &Preset) -> Self {
        self.drive_db = p.drive_db;
        self.bass_db = p.bass_db;
        self.treble_db = p.treble_db;
        self.compression = p.compression;
        self.clip = p.clip;
        self.width = p.width;
        self.bass_boost = p.bass_boost;
        self.brilliance = p.brilliance;
        self
    }

    /// Index du preset dont les réglages correspondent (à 0,01 près), s'il y en a un.
    pub fn matching_preset(&self) -> Option<usize> {
        let close = |a: f32, b: f32| (a - b).abs() < 0.01;
        PRESETS.iter().position(|p| {
            close(self.drive_db, p.drive_db)
                && close(self.bass_db, p.bass_db)
                && close(self.treble_db, p.treble_db)
                && close(self.compression, p.compression)
                && close(self.clip, p.clip)
                && close(self.width, p.width)
                && close(self.bass_boost, p.bass_boost)
                && close(self.brilliance, p.brilliance)
        })
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            radio_on: true,
            agc: true,
            drive_db: 0.0,
            bass_db: 0.0,
            treble_db: 0.0,
            compression: 0.0,
            clip: 0.0,
            width: 1.0,
            bass_boost: 0.0,
            brilliance: 0.0,
            out_db: 0.0,
        }
        .with_preset(&PRESETS[DEFAULT_PRESET])
    }
}

/// Réglages modifiés par l'UI, lus par le thread audio.
pub struct Params {
    pub radio_on: AtomicBool,
    pub agc: AtomicBool,
    pub drive_db: AtomicF32,
    pub bass_db: AtomicF32,
    pub treble_db: AtomicF32,
    pub compression: AtomicF32,
    pub clip: AtomicF32,
    pub width: AtomicF32,
    pub bass_boost: AtomicF32,
    pub brilliance: AtomicF32,
    pub out_db: AtomicF32,
}

impl Params {
    pub fn new(s: &Settings) -> Self {
        let p = Self {
            radio_on: AtomicBool::new(true),
            agc: AtomicBool::new(true),
            drive_db: AtomicF32::default(),
            bass_db: AtomicF32::default(),
            treble_db: AtomicF32::default(),
            compression: AtomicF32::default(),
            clip: AtomicF32::default(),
            width: AtomicF32::default(),
            bass_boost: AtomicF32::default(),
            brilliance: AtomicF32::default(),
            out_db: AtomicF32::default(),
        };
        p.apply(s);
        p
    }

    pub fn apply(&self, s: &Settings) {
        self.radio_on.store(s.radio_on, Ordering::Relaxed);
        self.agc.store(s.agc, Ordering::Relaxed);
        self.drive_db.set(s.drive_db);
        self.bass_db.set(s.bass_db);
        self.treble_db.set(s.treble_db);
        self.compression.set(s.compression);
        self.clip.set(s.clip);
        self.width.set(s.width);
        self.bass_boost.set(s.bass_boost);
        self.brilliance.set(s.brilliance);
        self.out_db.set(s.out_db);
    }
}

impl Default for Params {
    fn default() -> Self {
        Self::new(&Settings::default())
    }
}

/// Mesures écrites par le thread audio, lues par l'UI pour les vumètres.
#[derive(Default)]
pub struct Meters {
    pub out_peak_l: AtomicF32,
    pub out_peak_r: AtomicF32,
    /// Réduction de gain (dB) : les 5 bandes puis le limiteur.
    pub gr: [AtomicF32; COMP_BANDS + 1],
    /// Gain actuel de l'AGC (dB, peut être négatif). Valeur instantanée, pas une crête.
    pub agc_gain_db: AtomicF32,
    /// Niveau crête de chaque bande de l'analyseur (linéaire).
    pub spectrum: [AtomicF32; SPECTRUM_BANDS],
    /// Nombre de trous dans le flux (sortie plus rapide que l'entrée).
    pub underruns: AtomicU32,
}
