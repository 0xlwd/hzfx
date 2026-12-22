//! Chaîne de traitement « radio FM » :
//! passe-haut 30 Hz → EQ → AGC → drive → Basses+ / Brillance → compression 5 bandes
//! → largeur stéréo (basses mono) → clipper suréchantillonné → limiteur avec
//! anticipation → volume de sortie (et « volume égal ») → mélange avec l'original
//! → correction casque.
//!
//! L'EQ perso se place juste après l'EQ fixe, avant le volume auto. La loudness
//! se place juste avant le clipper, pour que le limiteur garde la marge.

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

/// Basses+ : fait entendre les graves sur un petit casque en ajoutant leurs
/// harmoniques. Le cerveau « reconstruit » la fondamentale à partir d'elles.
struct BassEnhancer {
    low: Biquad,
    keep: [Biquad; 2],
}

impl BassEnhancer {
    fn new(sr: f32) -> Self {
        Self {
            low: Biquad::new(Coeffs::lowpass(sr, 120.0, BUTTERWORTH_Q)),
            // On ne garde que les harmoniques créées : 180–600 Hz.
            keep: [
                Biquad::new(Coeffs::highpass(sr, 180.0, BUTTERWORTH_Q)),
                Biquad::new(Coeffs::lowpass(sr, 600.0, BUTTERWORTH_Q)),
            ],
        }
    }

    /// Renvoie les harmoniques à ajouter (mono).
    #[inline]
    fn process(&mut self, mono: f32) -> f32 {
        let low = self.low.process(mono);
        let sat = (low * 6.0).tanh() / 6.0;
        let band = self.keep[0].process(sat);
        self.keep[1].process(band)
    }
}

/// Brillance : « exciter » qui ajoute des harmoniques aux aigus pour plus d'air.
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

/// Passe-bas à un pôle (6 dB/octave).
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

/// Copie des réglages, pour ne recalculer les filtres que s'ils changent.
#[derive(Clone, Copy, PartialEq)]
struct Snapshot {
    bass_db: f32,
    treble_db: f32,
    compression: f32,
}

impl Snapshot {
    /// Avance vers `target` d'au plus `dt` secondes de glissement : un changement
    /// de preset s'étale sur ~150 ms au lieu de sauter d'un coup (pas de clic).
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
    user_eq: FilterBank,
    headphone: FilterBank,
    station: character::StationFilter,
    crossfeed: character::Crossfeed,
    /// Volume de l'app capturée : annulé à l'entrée, réappliqué en sortie (lissé).
    app_gain: f32,
    app_target: f32,
    app_coeff: f32,
    /// Dernier filet : la correction casque, le crossfeed et le volume égal
    /// passent après le limiteur et peuvent dépasser 0 dBFS.
    safety: Limiter,
    track_meter: TrackMeter,
    track_epoch: u32,
    dry_meter: LoudnessMeter,
    wet_meter: LoudnessMeter,
    out_meter: LoudnessMeter,
    /// Loudness : passe-bas et passe-bas « aigu » à un pôle, par canal.
    loudness_lp: [OnePole; 2],
    loudness_hp: [OnePole; 2],
    /// Gains ajoutés (linéaires, 0 = neutre), lissés à chaque échantillon.
    loudness_bass: f32,
    loudness_treble: f32,
    loudness_target: (f32, f32),
    loudness_coeff: f32,
    /// Gain (linéaire) appliqué par « volume égal », lissé lentement.
    match_gain: f32,
    match_coeff: f32,
    agc: Agc,
    xover: [Crossover; 2],
    comps: [Compressor; COMP_BANDS],
    bass_enhancer: BassEnhancer,
    exciter: [Exciter; 2],
    /// Passe-haut sur le canal « side » : tout ce qui est sous 120 Hz devient mono.
    side_hp: Biquad,
    clippers: [OversampledClipper; 2],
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
            wet_meter: LoudnessMeter::new(sr),
            out_meter: LoudnessMeter::new(sr),
            loudness_lp: [OnePole::new(sr, 150.0); 2],
            loudness_hp: [OnePole::new(sr, 6_000.0); 2],
            loudness_bass: 0.0,
            loudness_treble: 0.0,
            loudness_target: (0.0, 0.0),
            // Constante de temps de 150 ms : le volume Windows n'est relu que
            // toutes les 500 ms, un saut direct s'entendrait.
            loudness_coeff: (-1.0 / (0.15 * sr)).exp(),
            match_gain: 1.0,
            match_coeff: time_coeff(sr, 1_500.0),
            agc: Agc::new(sr),
            xover: [Crossover::new(sr); 2],
            comps: BAND_TIMING.map(|(a, r, _)| Compressor::new(sr, a, r)),
            bass_enhancer: BassEnhancer::new(sr),
            exciter: [Exciter::new(sr); 2],
            side_hp: Biquad::new(Coeffs::highpass(sr, 120.0, BUTTERWORTH_Q)),
            clippers: [OversampledClipper::new(sr), OversampledClipper::new(sr)],
            limiter: Limiter::new(sr, 2.0, 60.0, CEILING_DB),
            analyzer: Analyzer::new(sr),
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

    /// Volume réglé dans l'app capturée (0 à 1), déjà appliqué au son qu'on reçoit.
    /// On l'annule à l'entrée, pour que l'auto volume et la compression voient le
    /// vrai niveau du morceau, et on le réapplique à la sortie. C'est le même gain
    /// des deux côtés : le son entendu suit le curseur tout de suite.
    pub fn set_app_volume(&mut self, volume: f32) {
        // Le curseur de Spotify n'est pas linéaire : à 15 ou 20 %, le volume réel
        // est déjà sous 1 %. En dessous de 0,1 %, le son est quasi muet et le reste.
        self.app_target = volume.clamp(0.001, 1.0);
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

    /// Loudness : à bas volume, l'oreille perd surtout les graves (et un peu les
    /// aigus). On les remonte d'autant plus que le volume du système est bas :
    /// rien au-dessus de −6 dB, jusqu'à +9 dB de graves et +4 dB d'aigus à −36 dB.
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

    /// Traite un bloc stéréo entrelacé (L, R, L, R…) sur place.
    /// N'alloue rien : appelable depuis le thread audio.
    pub fn process_interleaved(&mut self, buf: &mut [f32], params: &Params, meters: &Meters) {
        let snap = Snapshot {
            bass_db: params.bass_db.get(),
            treble_db: params.treble_db.get(),
            compression: params.compression.get(),
        };
        // Durée du bloc, pour que les glissements ne dépendent pas de sa taille.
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
        // Le clipper reçoit jusqu'à +6 dB de plus à 100 %.
        let target_clip = db_to_lin(6.0 * params.clip.get().clamp(0.0, 1.0));
        let target_out = db_to_lin(params.out_db.get());
        self.user_eq.sync(&params.user_eq);
        self.headphone.sync(&params.headphone);
        // Cible du volume auto : LUFS → niveau moyen par canal (−3 dB + 0,691).
        self.agc.target_db = params.agc_target_lufs.get() + Agc::LUFS_TO_LEVEL;
        // Nouveau morceau : son volume s'il est connu, et une nouvelle mesure.
        let (epoch, known) = params.track();
        if epoch != self.track_epoch {
            self.track_epoch = epoch;
            self.agc.set_track(known);
            self.track_meter.reset();
        }
        self.agc.track_offset(self.dry_meter.lufs(), dt);
        // « Volume égal » : écart de volume perçu entre l'original et le traité.
        let (dry_lufs, wet_lufs) = (self.dry_meter.lufs(), self.wet_meter.lufs());
        let target_match = if params.match_loudness.load(Ordering::Relaxed) && dry_lufs > -60.0 && wet_lufs > -60.0 {
            db_to_lin((dry_lufs - wet_lufs).clamp(-24.0, 3.0))
        } else {
            1.0
        };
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

        for frame in buf.chunks_exact_mut(2) {
            self.app_gain = self.app_target + self.app_coeff * (self.app_gain - self.app_target);
            // Quand le curseur (ou Windows) remonte le volume d'un coup, le son arrive
            // plus fort quelques millisecondes avant qu'on le sache. Un morceau ne
            // dépasse jamais 1 : au-delà, c'est ce décalage, pas de la musique.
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

            // EQ fixe, EQ perso, AGC, drive
            let power = self.dry_meter.process(dry_l, dry_r);
            self.track_meter.add(power);
            let (l, r) = (self.eq[0].process(dry_l), self.eq[1].process(dry_r));
            let (l, r) = self.user_eq.process(l, r);
            // Bande de la station (AM, vieux poste) avant le volume auto, qui
            // remonte le niveau ensuite, comme dans un vrai émetteur.
            let (l, r) = self.station.process(l, r, station);
            let (l, r) = self.agc.process(l, r, agc_on);
            let (l, r) = (l * self.drive, r * self.drive);

            // Basses+ (mono) et Brillance (par canal), avant la compression qui les tient.
            let harm = self.bass_enhancer.process((l + r) * 0.5) * 3.0 * self.bass_boost;
            let l = l + harm + self.exciter[0].process(l) * 1.2 * self.brilliance;
            let r = r + harm + self.exciter[1].process(r) * 1.2 * self.brilliance;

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

            // Largeur stéréo (mid/side), basses en mono
            let mid = (l + r) * 0.5;
            let side = self.side_hp.process((l - r) * 0.5) * self.width;
            let (l, r) = (mid + side, mid - side);

            // Loudness : x + g·passe-bas + g'·passe-haut, filtres à un pôle (pente
            // douce, sans creux). Les filtres tournent toujours et seuls les gains
            // bougent, donc l'activation ne peut pas cliquer.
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
            // Mesuré avant la compensation, sinon elle se corrigerait elle-même.
            self.wet_meter.process(l, r);
            self.match_gain = target_match + self.match_coeff * (self.match_gain - target_match);
            let (l, r) = (l * self.match_gain, r * self.match_gain);

            let out_l = dry_l + self.mix * (l - dry_l);
            let out_r = dry_r + self.mix * (r - dry_r);
            // Crossfeed et correction casque sur tout ce qui sort (original
            // compris), puis sécurité.
            let (out_l, out_r) = self.crossfeed.process(out_l, out_r, crossfeed);
            let (out_l, out_r) = self.headphone.process(out_l, out_r);
            let (out_l, out_r) = self.safety.process(out_l, out_r);
            let (out_l, out_r) = (out_l * self.app_gain, out_r * self.app_gain);
            self.out_meter.process(out_l, out_r);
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
        let (lufs, secs) = self.track_meter.result();
        meters.track_lufs.set(lufs);
        meters.track_secs.set(secs);
        meters.track_epoch.store(self.track_epoch, Ordering::Release);
        meters.out_lufs.set(self.out_meter.lufs());
        meters.match_gain_db.set(dynamics::lin_to_db(self.match_gain));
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

    /// Pic de « dérivée seconde » : un clic ressort nettement sur une sinusoïde.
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
            assert!(switch < settled * 1.5, "loudness={loudness} : {switch} contre {settled}");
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
        // Basse à 50 Hz uniquement à gauche : à la sortie, gauche et droite se ressemblent.
        let mut buf: Vec<f32> = (0..48_000 * 2)
            .flat_map(|i| [0.3 * (2.0 * std::f32::consts::PI * 50.0 * i as f32 / 48_000.0).sin(), 0.0])
            .collect();
        chain.process_interleaved(&mut buf, &params, &meters);
        let tail = &buf[buf.len() - 48_000..];
        let (l, r): (Vec<f32>, Vec<f32>) = tail.chunks(2).map(|f| (f[0], f[1])).unzip();
        let ratio = rms(&r) / rms(&l);
        assert!(ratio > 0.8, "droite / gauche = {ratio}");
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
            // Énergie au-dessus de 150 Hz : uniquement des harmoniques.
            let mut hp = Biquad::new(Coeffs::highpass(48_000.0, 150.0, BUTTERWORTH_Q));
            let mut hp2 = Biquad::new(Coeffs::highpass(48_000.0, 150.0, BUTTERWORTH_Q));
            let high: Vec<f32> = buf.chunks(2).map(|f| hp2.process(hp.process(f[0]))).collect();
            rms(&high[24_000..])
        };
        assert!(run(1.0) > run(0.0) * 3.0);
    }

    #[test]
    fn match_loudness_brings_radio_to_original_level() {
        let params = Params::default();
        params.match_loudness.store(true, Ordering::Relaxed);
        params.compression.set(1.0);
        params.drive_db.set(6.0);
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        let input = sine(48_000.0, 500.0, 0.1, 48_000 * 15);
        let mut buf = input.clone();
        for block in buf.chunks_mut(960) {
            chain.process_interleaved(block, &params, &meters);
        }
        // On compare le volume perçu (LUFS), ce que la compensation égalise.
        let loudness = |b: &[f32]| {
            let mut m = LoudnessMeter::new(48_000.0);
            b.chunks(2).for_each(|f| { m.process(f[0], f[1]); });
            m.lufs()
        };
        let diff = loudness(&buf) - loudness(&input);
        assert!(diff.abs() < 1.0, "écart {diff} LU");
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
        assert!(db > 6.0, "renfort à 60 Hz : {db} dB");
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
        // Identique, au retard du dernier limiteur près.
        let late = chain.safety.latency() * 2;
        assert!(buf[late..].iter().zip(&input).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    #[test]
    fn app_volume_slider_acts_at_once_and_auto_volume_ignores_it() {
        let params = Params::default();
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        // Le son reçu est déjà au volume `v` ; on renvoie le niveau de sortie.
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
        assert!((soon / full - 0.2).abs() < 0.02 && (later / full - 0.2).abs() < 0.02, "{} puis {}", soon / full, later / full);
        assert!((agc - agc_low).abs() < 0.3, "auto volume : {agc} puis {agc_low}");
        // Curseur très bas (Spotify vers 15 %) : pareil.
        let (tiny, agc_tiny) = run(0.004, 10.0);
        assert!((tiny / full / 0.004 - 1.0).abs() < 0.05 && (agc - agc_tiny).abs() < 0.3, "{} et {agc_tiny} dB", tiny / full);
        let (back, _) = run(1.0, 0.1);
        assert!((back / full - 1.0).abs() < 0.1, "remonté : {}", back / full);
    }

    /// Ce qui s'est passé avec le processus de secours : Spotify remis à son volume
    /// normal pendant que la capture compense encore ses −60 dB (×1000).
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
        assert!(peak <= 0.1 + 1e-4, "pic à {peak}");
        assert!((before - after).abs() < 2.5, "auto volume : {before} puis {after} dB");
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
        assert!(tail.iter().all(|v| v.abs() <= 1.0) && flat < 0.02, "{:.1} % écrêtés", flat * 100.0);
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
        assert!((secs - 10.0).abs() < 0.5 && epoch == 1, "{secs} s, morceau {epoch}");
        assert!((loud - soft - 20.0).abs() < 0.2, "{loud} puis {soft}");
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
        // Pire cas réaliste : correction casque avec GraphicEQ (≈ 73 filtres).
        let text = "Preamp: -6 dB\nGraphicEQ: 20 12; 40 16; 50 4; 100 0; 2000 6; 2800 -4; 3000 0; 10000 3; 11300 -2\n".to_string()
            + &"Filter: ON PK Fc 1000 Hz Gain 2 dB Q 2\n".repeat(10);
        params.headphone.set(crate::apo::import_text(&text).set);
        let meters = Meters::default();
        let mut chain = RadioChain::new(48_000);
        let seconds = 20;
        let mut buf: Vec<f32> = (0..48_000 * seconds * 2).map(|i| ((i as f32) * 0.01).sin() * 0.5).collect();
        let start = std::time::Instant::now();
        for block in buf.chunks_mut(960) {
            chain.process_interleaved(block, &params, &meters);
        }
        let used = start.elapsed().as_secs_f64();
        println!("{seconds} s d'audio traitées en {used:.3} s → {:.1} % d'un cœur", used / seconds as f64 * 100.0);
    }
}

