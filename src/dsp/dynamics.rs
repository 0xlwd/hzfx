//! Dynamique : AGC, compresseur (une bande, stéréo lié), clipper doux et limiteur
//! avec anticipation.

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

/// Contrôle automatique du gain : ramène lentement le niveau moyen (RMS) vers une
/// cible, pour que tous les morceaux sortent au même volume.
pub struct Agc {
    /// Moyenne glissante du carré du signal (~3 s).
    mean_square: f32,
    ms_coeff: f32,
    gain_db: f32,
    up_coeff: f32,
    down_coeff: f32,
    pub target_db: f32,
    pub max_boost_db: f32,
    pub max_cut_db: f32,
    /// En dessous de ce niveau, on considère que c'est un silence : le gain est figé.
    pub gate_db: f32,
}

impl Agc {
    pub fn new(sr: f32) -> Self {
        Self {
            mean_square: 0.0,
            ms_coeff: time_coeff(sr, 3_000.0),
            gain_db: 0.0,
            // Monter doucement (5 s) évite de faire remonter les fins de morceau ;
            // baisser plus vite (1,5 s) évite qu'un morceau fort arrive trop fort.
            up_coeff: time_coeff(sr, 5_000.0),
            down_coeff: time_coeff(sr, 1_500.0),
            target_db: -18.0,
            max_boost_db: 10.0,
            max_cut_db: 10.0,
            gate_db: -50.0,
        }
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    #[inline]
    pub fn process(&mut self, l: f32, r: f32, enabled: bool) -> (f32, f32) {
        let x = 0.5 * (l * l + r * r);
        self.mean_square = x + self.ms_coeff * (self.mean_square - x);
        let level_db = 10.0 * self.mean_square.max(1e-12).log10();

        let wanted = if !enabled {
            0.0
        } else if level_db < self.gate_db {
            self.gain_db
        } else {
            (self.target_db - level_db).clamp(-self.max_cut_db, self.max_boost_db)
        };
        let coeff = if wanted > self.gain_db {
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
    fn agc_does_not_boost_silence() {
        let mut agc = Agc::new(48_000.0);
        for _ in 0..48_000 * 10 {
            agc.process(1e-5, 1e-5, true);
        }
        assert!(agc.gain_db().abs() < 0.01);
    }
}
