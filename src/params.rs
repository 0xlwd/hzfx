//! Réglages et mesures partagés entre l'UI et le thread audio, sans verrou.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

pub use crate::dsp::character::{CrossfeedMode, Station};
use std::sync::{Mutex, MutexGuard};

/// Volume réglé dans l'app capturée (curseur de Spotify), de 0 à 1.
/// Le traitement l'annule à l'entrée et le réapplique tout à la fin (voir
/// `RadioChain::set_app_volume`) : l'auto volume voit le vrai niveau du morceau,
/// et le curseur de Spotify reste un simple bouton de volume. 1 hors capture
/// directe.
static APP_VOLUME: AtomicU32 = AtomicU32::new(0x3f80_0000);

#[cfg_attr(not(windows), allow(dead_code))]
pub fn set_app_volume(v: f32) {
    APP_VOLUME.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
}

pub fn app_volume() -> f32 {
    f32::from_bits(APP_VOLUME.load(Ordering::Relaxed))
}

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
pub const SPECTRUM_BANDS: usize = 32;
/// Nombre maximal de filtres par banc (EQ ou correction casque).
pub const MAX_FILTERS: usize = 128;

// --- Bancs de filtres (EQ perso, correction casque) -------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterKind {
    Peak,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqBand {
    pub kind: FilterKind,
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
}

/// Une liste de filtres en série, avec un pré-ampli.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilterSet {
    pub enabled: bool,
    pub preamp_db: f32,
    pub bands: Vec<EqBand>,
}

impl FilterSet {
    /// EQ perso par défaut : 6 bandes à plat.
    pub fn default_user_eq() -> Self {
        let band = |kind, freq, q| EqBand { kind, freq, gain_db: 0.0, q };
        Self {
            enabled: true,
            preamp_db: 0.0,
            bands: vec![
                band(FilterKind::LowShelf, 80.0, 0.71),
                band(FilterKind::Peak, 250.0, 1.0),
                band(FilterKind::Peak, 1_000.0, 1.0),
                band(FilterKind::Peak, 3_000.0, 1.0),
                band(FilterKind::Peak, 6_000.0, 1.0),
                band(FilterKind::HighShelf, 10_000.0, 0.71),
            ],
        }
    }
}

/// Banc de filtres partagé avec le thread audio. L'UI écrit sous verrou et
/// incrémente la version ; le thread audio ne fait qu'un `try_lock` quand la
/// version change, il n'attend donc jamais.
pub struct SharedFilters {
    version: AtomicU32,
    data: Mutex<FilterSet>,
}

impl SharedFilters {
    pub fn new(set: FilterSet) -> Self {
        Self { version: AtomicU32::new(1), data: Mutex::new(set) }
    }

    pub fn set(&self, set: FilterSet) {
        *self.data.lock().unwrap_or_else(|e| e.into_inner()) = set;
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn version(&self) -> u32 {
        self.version.load(Ordering::Acquire)
    }

    /// Accès sans attente : None si l'UI est en train d'écrire.
    pub fn try_read(&self) -> Option<MutexGuard<'_, FilterSet>> {
        self.data.try_lock().ok()
    }
}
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
    /// Niveau visé par le volume auto, en LUFS.
    pub agc_target_lufs: f32,
    /// Ramène automatiquement le son traité au volume de l'original.
    pub match_loudness: bool,
    /// Loudness : plus de graves et d'aigus quand le volume du système est bas.
    pub loudness: bool,
    /// Type de station imité (FM, AM, vieux poste).
    pub station: Station,
    /// Crossfeed pour le casque.
    pub crossfeed: CrossfeedMode,
    /// Preset Night automatique la nuit, entre ces deux heures (0 à 23).
    pub night_auto: bool,
    pub night_start: u8,
    pub night_end: u8,
}

/// La « couleur » d'un réglage : tout ce qu'un preset change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone {
    pub drive_db: f32,
    pub bass_db: f32,
    pub treble_db: f32,
    pub compression: f32,
    pub clip: f32,
    pub width: f32,
    pub bass_boost: f32,
    pub brilliance: f32,
}

impl Tone {
    pub fn close_to(&self, o: &Tone) -> bool {
        let close = |a: f32, b: f32| (a - b).abs() < 0.01;
        close(self.drive_db, o.drive_db)
            && close(self.bass_db, o.bass_db)
            && close(self.treble_db, o.treble_db)
            && close(self.compression, o.compression)
            && close(self.clip, o.clip)
            && close(self.width, o.width)
            && close(self.bass_boost, o.bass_boost)
            && close(self.brilliance, o.brilliance)
    }

    /// Valeurs séparées par des virgules (sauvegarde des presets perso).
    pub fn to_csv(&self) -> String {
        let v = [self.drive_db, self.bass_db, self.treble_db, self.compression, self.clip, self.width, self.bass_boost, self.brilliance];
        v.map(|x| x.to_string()).join(",")
    }

    pub fn from_csv(s: &str) -> Option<Self> {
        let v: Vec<f32> = s.split(',').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
        let [drive_db, bass_db, treble_db, compression, clip, width, bass_boost, brilliance] = v[..] else { return None };
        Some(Self { drive_db, bass_db, treble_db, compression, clip, width, bass_boost, brilliance })
    }
}

pub struct Preset {
    pub name: &'static str,
    pub tone: Tone,
}

/// Preset créé par l'utilisateur.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomPreset {
    pub name: String,
    pub tone: Tone,
}

const fn tone(drive_db: f32, bass_db: f32, treble_db: f32, compression: f32, clip: f32, width: f32, bass_boost: f32, brilliance: f32) -> Tone {
    Tone { drive_db, bass_db, treble_db, compression, clip, width, bass_boost, brilliance }
}

pub const PRESETS: [Preset; 4] = [
    Preset { name: "Soft", tone: tone(-2.0, 2.0, 1.5, 0.35, 0.15, 1.05, 0.1, 0.15) },
    Preset { name: "Pop FM", tone: tone(0.0, 4.0, 3.0, 0.6, 0.4, 1.15, 0.25, 0.35) },
    Preset { name: "Urban", tone: tone(3.0, 7.0, 3.5, 0.8, 0.65, 1.25, 0.55, 0.3) },
    // Nuit : tout est ramené au même niveau, pour tout entendre à faible volume
    // (dialogues compris) sans pics qui réveillent. Graves raisonnables, stéréo
    // un peu resserrée pour un son plus « proche ».
    Preset { name: "Night", tone: tone(4.0, 2.0, 2.5, 1.0, 0.35, 0.9, 0.35, 0.25) },
];

/// Index du preset Night (utilisé par le mode nuit automatique).
pub const NIGHT_PRESET: usize = 3;

/// Index du preset utilisé au premier lancement.
pub const DEFAULT_PRESET: usize = 1;

impl Settings {
    pub fn tone(&self) -> Tone {
        Tone {
            drive_db: self.drive_db,
            bass_db: self.bass_db,
            treble_db: self.treble_db,
            compression: self.compression,
            clip: self.clip,
            width: self.width,
            bass_boost: self.bass_boost,
            brilliance: self.brilliance,
        }
    }

    pub fn with_tone(mut self, t: Tone) -> Self {
        self.drive_db = t.drive_db;
        self.bass_db = t.bass_db;
        self.treble_db = t.treble_db;
        self.compression = t.compression;
        self.clip = t.clip;
        self.width = t.width;
        self.bass_boost = t.bass_boost;
        self.brilliance = t.brilliance;
        self
    }

    pub fn with_preset(self, p: &Preset) -> Self {
        self.with_tone(p.tone)
    }

    /// Index du preset intégré qui correspond aux réglages, s'il y en a un.
    pub fn matching_preset(&self) -> Option<usize> {
        PRESETS.iter().position(|p| p.tone.close_to(&self.tone()))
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
            agc_target_lufs: -16.0,
            match_loudness: false,
            loudness: false,
            station: Station::Fm,
            crossfeed: CrossfeedMode::Off,
            night_auto: false,
            night_start: 23,
            night_end: 7,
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
    pub agc_target_lufs: AtomicF32,
    pub match_loudness: AtomicBool,
    pub loudness: AtomicBool,
    pub station: AtomicU8,
    pub crossfeed: AtomicU8,
    /// Volume du système (dB, 0 = maximum), lu en tâche de fond sur Windows.
    pub system_volume_db: AtomicF32,
    /// Volume moyen connu du morceau en cours (LUFS ; NaN = jamais écouté).
    track_lufs: AtomicF32,
    /// Change à chaque nouveau morceau.
    track_epoch: AtomicU32,
    pub user_eq: SharedFilters,
    pub headphone: SharedFilters,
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
            agc_target_lufs: AtomicF32::default(),
            match_loudness: AtomicBool::new(false),
            loudness: AtomicBool::new(false),
            station: AtomicU8::new(0),
            crossfeed: AtomicU8::new(0),
            system_volume_db: AtomicF32::default(),
            track_lufs: AtomicF32::new(f32::NAN),
            track_epoch: AtomicU32::new(0),
            user_eq: SharedFilters::new(FilterSet::default_user_eq()),
            headphone: SharedFilters::new(FilterSet::default()),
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
        self.agc_target_lufs.set(s.agc_target_lufs);
        self.match_loudness.store(s.match_loudness, Ordering::Relaxed);
        self.loudness.store(s.loudness, Ordering::Relaxed);
        self.station.store(s.station.index() as u8, Ordering::Relaxed);
        self.crossfeed.store(s.crossfeed.index(), Ordering::Relaxed);
    }

    /// Nouveau morceau, avec son volume moyen s'il a déjà été écouté.
    pub fn set_track(&self, lufs: Option<f32>) {
        self.track_lufs.set(lufs.unwrap_or(f32::NAN));
        self.track_epoch.fetch_add(1, Ordering::Release);
    }

    /// (numéro du morceau, volume moyen connu).
    pub fn track(&self) -> (u32, Option<f32>) {
        let epoch = self.track_epoch.load(Ordering::Acquire);
        (epoch, Some(self.track_lufs.get()).filter(|v| v.is_finite()))
    }

    pub fn crossfeed(&self) -> CrossfeedMode {
        CrossfeedMode::from_index(self.crossfeed.load(Ordering::Relaxed))
    }

    pub fn station(&self) -> Station {
        Station::from_index(self.station.load(Ordering::Relaxed) as usize)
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
    /// Volume perçu de la sortie (LUFS, fenêtre de 3 s). Valeur instantanée.
    pub out_lufs: AtomicF32,
    /// Correction appliquée par « volume égal » (dB). Valeur instantanée.
    pub match_gain_db: AtomicF32,
    /// Renfort des graves appliqué par la loudness (dB). Valeur instantanée.
    pub loudness_bass_db: AtomicF32,
    /// Niveau crête de chaque bande de l'analyseur (linéaire).
    pub spectrum: [AtomicF32; SPECTRUM_BANDS],
    /// Mesure du morceau en cours : son numéro (`Params::track`), son volume moyen
    /// avant traitement (LUFS) et la durée mesurée (s).
    pub track_epoch: AtomicU32,
    pub track_lufs: AtomicF32,
    pub track_secs: AtomicF32,
    /// Nombre de trous dans le flux (sortie plus rapide que l'entrée).
    pub underruns: AtomicU32,
}
