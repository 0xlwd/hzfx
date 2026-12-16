//! Compresseur (une bande, stéréo lié) et limiteur final.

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

/// Limiteur sans anticipation : attaque instantanée, relâchement lissé.
/// Le léger écrêtage qu'il produit fait partie du « son radio ».
pub struct Limiter {
    release: f32,
    gain: f32,
    pub ceiling: f32,
    pub gain_reduction_db: f32,
}

impl Limiter {
    pub fn new(sr: f32, release_ms: f32, ceiling_db: f32) -> Self {
        Self {
            release: time_coeff(sr, release_ms),
            gain: 1.0,
            ceiling: db_to_lin(ceiling_db),
            gain_reduction_db: 0.0,
        }
    }

    #[inline]
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        let peak = l.abs().max(r.abs());
        let target = if peak > self.ceiling {
            self.ceiling / peak
        } else {
            1.0
        };
        self.gain = if target < self.gain {
            target
        } else {
            target + self.release * (self.gain - target)
        };
        self.gain_reduction_db = -lin_to_db(self.gain);
        let c = self.ceiling;
        ((l * self.gain).clamp(-c, c), (r * self.gain).clamp(-c, c))
    }
}
