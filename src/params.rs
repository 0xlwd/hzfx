//! Paramètres et mesures partagés entre l'UI et le thread audio, sans verrou.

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

/// Nombre de bandes de l'analyseur de spectre.
pub const SPECTRUM_BANDS: usize = 20;

/// Réglages modifiés par l'UI, lus par le thread audio.
pub struct Params {
    /// Traitement radio actif (sinon : son original).
    pub radio_on: AtomicBool,
    /// Gain d'entrée en dB (pousse le signal dans la compression).
    pub drive_db: AtomicF32,
    /// Plateau grave en dB.
    pub bass_db: AtomicF32,
    /// Plateau aigu en dB.
    pub treble_db: AtomicF32,
    /// Quantité de compression multibande, de 0 à 1.
    pub compression: AtomicF32,
    /// Largeur stéréo : 1 = inchangée, 0 = mono, 1.5 = élargie.
    pub width: AtomicF32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            radio_on: AtomicBool::new(true),
            drive_db: AtomicF32::new(0.0),
            bass_db: AtomicF32::new(4.0),
            treble_db: AtomicF32::new(3.0),
            compression: AtomicF32::new(0.6),
            width: AtomicF32::new(1.15),
        }
    }
}

impl Params {
    pub fn reset(&self) {
        let d = Self::default();
        self.drive_db.set(d.drive_db.get());
        self.bass_db.set(d.bass_db.get());
        self.treble_db.set(d.treble_db.get());
        self.compression.set(d.compression.get());
        self.width.set(d.width.get());
    }
}

/// Mesures écrites par le thread audio, lues par l'UI pour les vumètres.
#[derive(Default)]
pub struct Meters {
    pub out_peak_l: AtomicF32,
    pub out_peak_r: AtomicF32,
    /// Réduction de gain par bande (dB) : graves, médiums, aigus, limiteur.
    pub gr: [AtomicF32; 4],
    /// Niveau crête de chaque bande de l'analyseur (linéaire).
    pub spectrum: [AtomicF32; SPECTRUM_BANDS],
    /// Nombre de trous dans le flux (sortie plus rapide que l'entrée).
    pub underruns: AtomicU32,
}

impl Default for AtomicF32 {
    fn default() -> Self {
        Self::new(0.0)
    }
}
