//! Dynamique : AGC, compresseur (une bande, stéréo lié), clipper doux et limiteur
//! avec anticipation.

use super::biquad::{Biquad, Coeffs};

#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[inline]
pub fn lin_to_db(lin: f32) -> f32 {
    20.0 * lin.max(1e-9).log10()
}

/// Coefficient d'un lissage exponentiel pour une constante de temps en ms.
#[inline]
pub fn time_coeff(sr: f32, ms: f32) -> f32 {
    (-1.0 / (sr * ms / 1000.0)).exp()
}

// --- AGC -------------------------------------------------------------------------

/// Contrôle automatique du gain : ramène lentement le niveau moyen vers une cible,
/// pour que tous les morceaux sortent au même volume.
///
/// Le niveau est mesuré après une pondération « K » (celle de la norme LUFS) :
/// les graves comptent moins et le haut-médium un peu plus, comme pour l'oreille.
///
/// Deux garde-fous :
/// - silence (pause, blanc entre deux morceaux) : tout est figé, mesure comprise.
///   Sans ça, la moyenne retombait pendant la pause, et à la reprise la musique
///   paraissait faible quelques secondes : le gain montait pour rien ;
/// - baisse nette par rapport au niveau du morceau (fondu de fin, passage
///   calme) : le gain ne monte pas. Sinon il remontait pendant les fondus et le
///   morceau suivant démarrait trop fort.
///
/// Quand le morceau a déjà été écouté, son volume moyen est connu (`set_track`) :
/// le gain va directement à la bonne valeur et n'en bouge plus jusqu'à la fin.
pub struct Agc {
    /// Filtres de pondération du détecteur, par canal : passe-haut 38 Hz + plateau +4 dB.
    weighting: [[Biquad; 2]; 2],
    /// Moyenne glissante du carré du signal (~3 s) : le niveau à corriger.
    mean_square: f32,
    ms_coeff: f32,
    /// Moyenne courte (~400 ms), pour repérer vite les silences.
    momentary: f32,
    mom_coeff: f32,
    /// Niveau habituel du morceau (dB), suivi lentement (~10 s).
    program_db: Option<f32>,
    /// Échantillons depuis la fin du dernier silence (reprise en cours).
    since_silence: u32,
    warmup: u32,
    program_coeff: f32,
    /// Volume moyen connu du morceau, avant traitement (dB, même échelle que `level_db`).
    known_db: Option<f32>,
    /// Ce que les égaliseurs ajoutent au niveau avant l'AGC (dB), mesuré en continu.
    offset_db: Option<f32>,
    /// Échantillons restants d'approche rapide, au début d'un morceau connu.
    quick: u32,
    quick_len: u32,
    quick_coeff: f32,
    /// Échantillons depuis le dernier changement de morceau. Avant `settle_len`,
    /// les moyennes contiennent encore le morceau précédent.
    track_age: u32,
    settle_len: u32,
    gain_db: f32,
    up_coeff: f32,
    down_coeff: f32,
    pub target_db: f32,
    pub max_boost_db: f32,
    pub max_cut_db: f32,
    /// En dessous de ce niveau, on considère que c'est un silence : le gain est figé.
    pub gate_db: f32,
    /// Écart sous le niveau habituel à partir duquel le gain ne monte plus.
    pub hold_below_db: f32,
}

impl Agc {
    pub fn new(sr: f32) -> Self {
        let k = [
            Biquad::new(Coeffs::highpass(sr, 38.0, 0.5)),
            Biquad::new(Coeffs::high_shelf(sr, 1_681.0, 4.0)),
        ];
        Self {
            weighting: [k; 2],
            mean_square: 0.0,
            ms_coeff: time_coeff(sr, 3_000.0),
            momentary: 0.0,
            mom_coeff: time_coeff(sr, 400.0),
            program_db: None,
            since_silence: 0,
            warmup: (1.2 * sr) as u32,
            program_coeff: time_coeff(sr, 10_000.0),
            known_db: None,
            offset_db: None,
            quick: 0,
            quick_len: (2.0 * sr) as u32,
            quick_coeff: time_coeff(sr, 400.0),
            track_age: 0,
            settle_len: (15.0 * sr) as u32,
            gain_db: 0.0,
            // Monter doucement (5 s) évite de faire remonter les fins de morceau ;
            // baisser plus vite (1,5 s) évite qu'un morceau fort arrive trop fort.
            up_coeff: time_coeff(sr, 5_000.0),
            down_coeff: time_coeff(sr, 1_500.0),
            target_db: -18.0,
            max_boost_db: 10.0,
            max_cut_db: 10.0,
            gate_db: -50.0,
            hold_below_db: 6.0,
        }
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    /// Écart entre un volume en LUFS et le niveau moyen par canal mesuré ici.
    pub const LUFS_TO_LEVEL: f32 = -2.32;
    /// Au-delà, le volume retenu ne correspond pas à ce qui joue : on l'oublie.
    const KNOWN_MARGIN_DB: f32 = 6.0;

    /// Nouveau morceau. `lufs` : son volume moyen avant traitement, si on le connaît.
    pub fn set_track(&mut self, lufs: Option<f32>) {
        self.known_db = lufs.map(|v| v + Self::LUFS_TO_LEVEL);
        self.quick = if lufs.is_some() { self.quick_len } else { 0 };
        self.track_age = 0;
    }

    /// À appeler à chaque bloc de `dt` secondes avec le volume avant traitement :
    /// mesure ce que les égaliseurs ajoutent.
    pub fn track_offset(&mut self, dry_lufs: f32, dt: f32) {
        // Les deux moyennes doivent couvrir la même musique, sans silence.
        if self.track_age < self.settle_len || self.since_silence < self.settle_len {
            return;
        }
        let level_db = 10.0 * self.mean_square.max(1e-12).log10();
        let now = (level_db - (dry_lufs + Self::LUFS_TO_LEVEL)).clamp(-24.0, 24.0);
        let old = self.offset_db.unwrap_or(now);
        self.offset_db = Some(now + (-dt / 5.0).exp() * (old - now));
    }

    #[inline]
    pub fn process(&mut self, l: f32, r: f32, enabled: bool) -> (f32, f32) {
        let [wl, wr] = &mut self.weighting;
        let kl = wl[0].process(l);
        let kl = wl[1].process(kl);
        let kr = wr[0].process(r);
        let kr = wr[1].process(kr);
        let x = 0.5 * (kl * kl + kr * kr);
        self.momentary = x + self.mom_coeff * (self.momentary - x);
        let to_db = |ms: f32| 10.0 * ms.max(1e-12).log10();
        let silent = to_db(self.momentary) < self.gate_db;

        if silent {
            self.since_silence = 0;
        } else {
            self.since_silence = self.since_silence.saturating_add(1);
        }
        self.track_age = self.track_age.saturating_add(1);
        let gain_for = |level_db: f32| (self.target_db - level_db).clamp(-self.max_cut_db, self.max_boost_db);
        // Ce que l'AGC ferait sans rien savoir du morceau.
        let measured = if silent {
            self.gain_db
        } else if self.since_silence < self.warmup || self.program_db.is_none() {
            // Reprise après un silence (ou tout premier son) : la moyenne repart
            // du niveau du moment, le gain attend.
            self.mean_square = self.momentary;
            if self.since_silence + 1 >= self.warmup {
                self.program_db = Some(self.program_db.unwrap_or(to_db(self.momentary)));
            }
            self.gain_db
        } else {
            self.mean_square = x + self.ms_coeff * (self.mean_square - x);
            let level_db = to_db(self.mean_square);
            let program = self.program_db.unwrap_or(level_db);
            self.program_db = Some(level_db + self.program_coeff * (program - level_db));
            let wanted = gain_for(level_db);
            // Le son baisse en ce moment (fondu, fin de morceau) ou reste bien
            // sous le niveau du morceau : on ne monte pas.
            let falling = to_db(self.momentary) < level_db - 2.0;
            if wanted > self.gain_db && (falling || level_db < program - self.hold_below_db) {
                self.gain_db
            } else {
                wanted
            }
        };
        // Morceau déjà écouté : gain fixe, même pendant une intro silencieuse.
        let known = self.known_db.map(|v| v + self.offset_db.unwrap_or(0.0));
        let wanted = match known {
            _ if !enabled => 0.0,
            Some(level) => gain_for(level),
            None => measured,
        };
        // Bien plus fort que prévu : ce n'est pas le morceau annoncé.
        if known.is_some_and(|k| self.track_age > self.settle_len && to_db(self.mean_square) > k + Self::KNOWN_MARGIN_DB) {
            self.known_db = None;
        }
        let coeff = if self.quick > 0 {
            self.quick -= 1;
            self.quick_coeff
        } else if wanted > self.gain_db {
            self.up_coeff
        } else {
            self.down_coeff
        };
        self.gain_db = wanted + coeff * (self.gain_db - wanted);
        let g = db_to_lin(self.gain_db);
        (l * g, r * g)
    }
}

// --- Compresseur -------------------------------------------------------------------

/// Compresseur feed-forward, détection crête, stéréo lié.
pub struct Compressor {
    attack: f32,
    release: f32,
    /// Enveloppe en dB du niveau détecté.
    env_db: f32,
    pub threshold_db: f32,
    pub ratio: f32,
    pub makeup_db: f32,
    /// Dernière réduction de gain calculée (dB, positif), pour les vumètres.
    pub gain_reduction_db: f32,
}

impl Compressor {
    pub fn new(sr: f32, attack_ms: f32, release_ms: f32) -> Self {
        Self {
            attack: time_coeff(sr, attack_ms),
            release: time_coeff(sr, release_ms),
            env_db: -120.0,
            threshold_db: 0.0,
            ratio: 1.0,
            makeup_db: 0.0,
            gain_reduction_db: 0.0,
        }
    }

    #[inline]
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let level_db = lin_to_db(l.abs().max(r.abs()));
        let coeff = if level_db > self.env_db {
            self.attack
        } else {
            self.release
        };
        self.env_db = level_db + coeff * (self.env_db - level_db);

        let over = self.env_db - self.threshold_db;
        let gr = if over > 0.0 {
            over * (1.0 - 1.0 / self.ratio)
        } else {
            0.0
        };
        self.gain_reduction_db = gr;
        let g = db_to_lin(self.makeup_db - gr);
        (l * g, r * g)
    }
}

// --- Clipper doux ------------------------------------------------------------------

/// Arrondit les pics au-dessus d'un genou au lieu de baisser tout le volume.
/// Laisse le signal intact sous le genou, et ne dépasse jamais `ceiling`.
#[inline]
pub fn soft_clip(x: f32, knee: f32, ceiling: f32) -> f32 {
    let a = x.abs();
    if a <= knee {
        return x;
    }
    let range = ceiling - knee;
    let y = knee + range * ((a - knee) / range).tanh();
    y.copysign(x)
}

/// Clipper doux calculé à double fréquence d'échantillonnage.
///
/// Écrêter crée des harmoniques ; au-dessus de la moitié de la fréquence
/// d'échantillonnage, elles se replient en sons parasites métalliques. En travaillant
/// à 2× puis en filtrant avant de revenir à 1×, on les élimine presque toutes.
pub struct OversampledClipper {
    up: [Biquad; 4],
    down: [Biquad; 4],
}

/// Q des 4 cellules d'un Butterworth d'ordre 8.
const BUTTERWORTH_8_Q: [f32; 4] = [0.5098, 0.6013, 0.9000, 2.5629];

impl OversampledClipper {
    pub fn new(sr: f32) -> Self {
        // Coupure à 0,45 × la fréquence d'origine, exprimée à la fréquence doublée.
        let lp = |q| Biquad::new(Coeffs::lowpass(sr * 2.0, sr * 0.45, q));
        Self {
            up: BUTTERWORTH_8_Q.map(lp),
            down: BUTTERWORTH_8_Q.map(lp),
        }
    }

    #[inline]
    fn run(filters: &mut [Biquad; 4], x: f32) -> f32 {
        filters.iter_mut().fold(x, |acc, f| f.process(acc))
    }

    #[inline]
    pub fn process(&mut self, x: f32, knee: f32, ceiling: f32) -> f32 {
        // Insertion d'un zéro entre chaque échantillon (gain ×2 pour compenser).
        let a = Self::run(&mut self.up, x * 2.0);
        let b = Self::run(&mut self.up, 0.0);
        let a = Self::run(&mut self.down, soft_clip(a, knee, ceiling));
        Self::run(&mut self.down, soft_clip(b, knee, ceiling));
        // On ne garde qu'un échantillon sur deux.
        a
    }
}

// --- Limiteur avec anticipation ------------------------------------------------------

/// Limiteur « look-ahead » : l'audio est retardé de quelques ms, ce qui permet de
/// baisser le gain *avant* l'arrivée d'un pic. Pas de dépassement, peu de distorsion.
///
/// Principe : gain requis par échantillon → maintien du minimum sur la fenêtre →
/// relâchement lissé → moyenne glissante sur la même fenêtre (rampe d'attaque douce).
pub struct Limiter {
    len: usize,
    pos: usize,
    delay: Vec<[f32; 2]>,
    required: Vec<f32>,
    smooth: Vec<f32>,
    smooth_sum: f64,
    held_gain: f32,
    release: f32,
    pub ceiling: f32,
    pub gain_reduction_db: f32,
}

impl Limiter {
    pub fn new(sr: f32, lookahead_ms: f32, release_ms: f32, ceiling_db: f32) -> Self {
        let len = ((sr * lookahead_ms / 1000.0).round() as usize).max(1);
        Self {
            len,
            pos: 0,
            delay: vec![[0.0; 2]; len],
            required: vec![1.0; len],
            smooth: vec![1.0; len],
            smooth_sum: len as f64,
            held_gain: 1.0,
            release: time_coeff(sr, release_ms),
            ceiling: db_to_lin(ceiling_db),
            gain_reduction_db: 0.0,
        }
    }

    /// Latence ajoutée, en échantillons.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn latency(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let peak = l.abs().max(r.abs());
        let need = if peak > self.ceiling {
            self.ceiling / peak
        } else {
            1.0
        };
        self.required[self.pos] = need;

        // Minimum sur la fenêtre : le gain doit déjà être bas quand le pic sortira.
        let min = self.required.iter().copied().fold(1.0f32, f32::min);

        // Attaque immédiate, relâchement exponentiel.
        self.held_gain = if min < self.held_gain {
            min
        } else {
            min + self.release * (self.held_gain - min)
        };

        // Moyenne glissante : transforme la marche en rampe sur toute la fenêtre.
        self.smooth_sum += self.held_gain as f64 - self.smooth[self.pos] as f64;
        self.smooth[self.pos] = self.held_gain;
        let gain = (self.smooth_sum / self.len as f64) as f32;

        let [dl, dr] = self.delay[self.pos];
        self.delay[self.pos] = [l, r];
        self.pos = (self.pos + 1) % self.len;

        self.gain_reduction_db = -lin_to_db(gain.min(1.0));
        let c = self.ceiling;
        // Filet de sécurité : la moyenne flottante peut dériver d'un epsilon.
        ((dl * gain).clamp(-c, c), (dr * gain).clamp(-c, c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_clip_is_transparent_below_knee_and_bounded_above() {
        assert_eq!(soft_clip(0.3, 0.7, 1.0), 0.3);
        assert_eq!(soft_clip(-0.3, 0.7, 1.0), -0.3);
        for x in [0.8, 1.0, 2.0, 10.0, -5.0] {
            assert!(soft_clip(x, 0.7, 1.0).abs() <= 1.0);
        }
    }

    #[test]
    fn limiter_catches_isolated_peak_without_hard_clipping() {
        let sr = 48_000.0;
        let mut lim = Limiter::new(sr, 2.0, 50.0, 0.0);
        let mut out = Vec::new();
        for i in 0..4_800 {
            let x = if i == 2_000 { 4.0 } else { 0.1 };
            out.push(lim.process(x, x).0);
        }
        // Le pic sort après la latence, ramené exactement au plafond (pas au-dessus).
        let peak_out = out[2_000 + lim.latency()];
        assert!(peak_out <= 1.0 + 1e-4 && peak_out > 0.9, "pic : {peak_out}");
        // Le gain a commencé à baisser avant le pic (anticipation).
        assert!(out[2_000 + lim.latency() - 1] < 0.1);
    }

    #[test]
    fn agc_brings_quiet_signal_towards_target() {
        let sr = 48_000.0;
        let mut agc = Agc::new(sr);
        let amp = db_to_lin(-30.0) * std::f32::consts::SQRT_2; // sinus à −30 dB RMS
        for i in 0..(sr as usize * 30) {
            let x = amp * (i as f32 * 0.05).sin();
            agc.process(x, x, true);
        }
        // La cible est −18 dB : il faut +12 dB, plafonné à +10.
        assert!((agc.gain_db() - 10.0).abs() < 0.5, "gain : {}", agc.gain_db());
    }

    #[test]
    fn oversampled_clipper_is_transparent_when_not_clipping() {
        let sr = 48_000.0;
        for freq in [100.0, 1_000.0, 10_000.0] {
            let mut c = OversampledClipper::new(sr);
            let input: Vec<f32> = (0..9_600)
                .map(|i| 0.3 * (2.0 * std::f32::consts::PI * freq * i as f32 / sr).sin())
                .collect();
            let out: Vec<f32> = input.iter().map(|&x| c.process(x, 0.7, 1.0)).collect();
            let rms = |b: &[f32]| (b.iter().map(|x| x * x).sum::<f32>() / b.len() as f32).sqrt();
            let ratio = rms(&out[4_800..]) / rms(&input[4_800..]);
            assert!((ratio - 1.0).abs() < 0.03, "{freq} Hz : {ratio}");
        }
    }

    #[test]
    fn oversampled_clipper_tames_loud_input() {
        let mut c = OversampledClipper::new(48_000.0);
        let peak = (0..9_600)
            .map(|i| c.process(3.0 * (i as f32 * 0.13).sin(), 0.7, 1.0).abs())
            .skip(200)
            .fold(0.0f32, f32::max);
        // Le filtrage peut dépasser légèrement le plafond ; le limiteur suit derrière.
        assert!(peak < 1.15, "crête {peak}");
    }

    /// Sinus à `db` dB RMS pendant `secs` secondes, gain de l'AGC à la fin.
    fn agc_run(agc: &mut Agc, db: f32, secs: f32) -> f32 {
        let amp = db_to_lin(db) * std::f32::consts::SQRT_2;
        for i in 0..(48_000.0 * secs) as usize {
            let x = amp * (i as f32 * 0.05).sin();
            agc.process(x, x, true);
        }
        agc.gain_db()
    }

    #[test]
    fn agc_does_not_rise_during_a_fade_out() {
        let mut agc = Agc::new(48_000.0);
        let before = agc_run(&mut agc, -20.0, 30.0);
        // Fondu de 8 s : −20 dB → −50 dB.
        let amp_at = |t: f32| db_to_lin(-20.0 - 30.0 * t / 8.0) * std::f32::consts::SQRT_2;
        let mut highest = before;
        for i in 0..48_000 * 8 {
            let x = amp_at(i as f32 / 48_000.0) * (i as f32 * 0.05).sin();
            agc.process(x, x, true);
            highest = highest.max(agc.gain_db());
        }
        assert!(highest - before < 1.0, "avant {before} dB, jusqu'à {highest} dB");
    }

    #[test]
    fn agc_holds_through_a_pause() {
        let mut agc = Agc::new(48_000.0);
        let before = agc_run(&mut agc, -20.0, 30.0);
        agc_run(&mut agc, -120.0, 5.0);
        // Reprise : le gain ne doit pas partir à la hausse.
        let mut highest = before;
        let amp = db_to_lin(-20.0) * std::f32::consts::SQRT_2;
        for i in 0..48_000 * 5 {
            let x = amp * (i as f32 * 0.05).sin();
            agc.process(x, x, true);
            highest = highest.max(agc.gain_db());
        }
        assert!(highest - before < 0.5, "avant {before} dB, jusqu'à {highest} dB");
    }

    #[test]
    fn agc_still_corrects_a_quieter_next_track() {
        let mut agc = Agc::new(48_000.0);
        let loud = agc_run(&mut agc, -14.0, 30.0);
        let quiet = agc_run(&mut agc, -26.0, 60.0);
        // −18 voulu : −4 dB pour le premier, +8 dB pour le second.
        assert!((loud + 4.0).abs() < 0.5 && (quiet - 8.0).abs() < 0.7, "{loud} puis {quiet}");
    }

    #[test]
    fn agc_goes_straight_to_the_level_of_a_known_track() {
        let mut agc = Agc::new(48_000.0);
        // Un sinus stéréo à −X dB RMS par canal vaut environ −X + 3 − 0,7 LUFS.
        let lufs = |db: f32| db - Agc::LUFS_TO_LEVEL;
        agc_run(&mut agc, -14.0, 30.0);
        agc.set_track(Some(lufs(-26.0)));
        let soon = agc_run(&mut agc, -26.0, 2.0);
        assert!((soon - 8.0).abs() < 0.3, "après 2 s : {soon}");
        // Passage calme puis fort : le gain ne bouge plus.
        let quiet = agc_run(&mut agc, -34.0, 20.0);
        let loud = agc_run(&mut agc, -24.0, 20.0);
        assert!((quiet - 8.0).abs() < 0.3 && (loud - 8.0).abs() < 0.3, "{quiet} puis {loud}");
    }

    #[test]
    fn agc_forgets_a_wrong_known_level() {
        let mut agc = Agc::new(48_000.0);
        agc.set_track(Some(-40.0));
        let end = agc_run(&mut agc, -14.0, 40.0);
        assert!((end + 4.0).abs() < 0.5, "{end}");
    }

    #[test]
    fn agc_does_not_boost_silence() {
        let mut agc = Agc::new(48_000.0);
        for _ in 0..48_000 * 10 {
            agc.process(1e-5, 1e-5, true);
        }
        assert!(agc.gain_db().abs() < 0.01);
    }
}
