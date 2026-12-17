//! Import d'une configuration Equalizer APO (typiquement une correction de casque).
//!
//! Pris en charge : `Preamp`, `Filter` (PK, LS/LSC, HS/HSC, LP/LPQ, HP/HPQ, avec Q
//! ou largeur en octaves), `GraphicEQ` et `Include`. Les lignes `Device`, `Channel`
//! et `Stage` sont ignorées : tout s'applique aux deux canaux.
//!
//! Un `GraphicEQ` est une courbe libre ; on l'approche avec 61 filtres en cloche
//! (un par sixième d'octave), dont les gains sont ajustés par moindres carrés sur
//! toute la courbe, pas seulement aux centres des bandes.

use std::path::{Path, PathBuf};

use crate::dsp::filters::coeffs_for;
use crate::params::{EqBand, FilterKind, FilterSet, MAX_FILTERS};

pub struct ApoImport {
    pub set: FilterSet,
    /// Lignes non reprises, à signaler à l'utilisateur.
    pub warnings: Vec<String>,
}

/// Emplacement par défaut de la config d'Equalizer APO.
pub fn default_config_path() -> Option<PathBuf> {
    let base = std::env::var_os("ProgramFiles")?;
    let path = PathBuf::from(base).join("EqualizerAPO").join("config").join("config.txt");
    path.exists().then_some(path)
}

pub fn import_file(path: &Path) -> Result<ApoImport, String> {
    let mut acc = Accumulator::default();
    acc.read_file(path, 0)?;
    Ok(acc.finish())
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn import_text(text: &str) -> ApoImport {
    let mut acc = Accumulator::default();
    acc.parse(text, Path::new("."), 0);
    acc.finish()
}

#[derive(Default)]
struct Accumulator {
    preamp_db: f32,
    bands: Vec<EqBand>,
    /// Une courbe par ligne GraphicEQ : (fréquence, gain dB), triée.
    graphic: Vec<Vec<(f32, f32)>>,
    warnings: Vec<String>,
}

/// Premier nombre d'une chaîne (« -5.7 dB » → -5.7).
fn first_number(s: &str) -> Option<f32> {
    s.split_whitespace().find_map(|t| t.replace(',', ".").parse().ok())
}

/// Valeur qui suit un mot-clé (« Fc 105 Hz » → 105), en tenant compte des kHz.
fn value_after(tokens: &[&str], key: &str) -> Option<f32> {
    let mut i = tokens.iter().position(|t| t.eq_ignore_ascii_case(key))?;
    // « BW Oct 1 » : l'unité vient avant la valeur.
    if tokens.get(i + 1).is_some_and(|t| t.eq_ignore_ascii_case("Oct")) {
        i += 1;
    }
    let v: f32 = tokens.get(i + 1)?.replace(',', ".").parse().ok()?;
    let khz = tokens.get(i + 2).is_some_and(|u| u.eq_ignore_ascii_case("kHz"));
    Some(if khz { v * 1000.0 } else { v })
}

impl Accumulator {
    fn read_file(&mut self, path: &Path, depth: usize) -> Result<(), String> {
        if depth > 8 {
            return Err("Too many nested Include lines.".into());
        }
        let bytes = std::fs::read(path).map_err(|e| format!("{} : {e}", path.display()))?;
        // APO écrit en UTF-8, parfois avec BOM ; on tolère le reste.
        let text = String::from_utf8_lossy(&bytes);
        let base = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        self.parse(text.trim_start_matches('\u{feff}'), &base, depth);
        Ok(())
    }

    fn parse(&mut self, text: &str, base: &Path, depth: usize) {
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((command, args)) = line.split_once(':') else { continue };
            let command = command.trim();
            let args = args.trim();
            let name = command.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
            match name.as_str() {
                "preamp" => self.preamp_db += first_number(args).unwrap_or(0.0),
                "filter" => self.parse_filter(args, line),
                "graphiceq" => self.parse_graphic(args),
                "include" => {
                    for file in args.split(';').map(str::trim).filter(|f| !f.is_empty()) {
                        if let Err(e) = self.read_file(&base.join(file), depth + 1) {
                            self.warnings.push(format!("Include skipped: {e}"));
                        }
                    }
                }
                "device" | "channel" | "stage" => {}
                _ => self.warnings.push(format!("Line skipped: {line}")),
            }
        }
    }

    fn parse_filter(&mut self, args: &str, line: &str) {
        let tokens: Vec<&str> = args.split_whitespace().collect();
        let Some(&state) = tokens.first() else { return };
        if state.eq_ignore_ascii_case("OFF") {
            return;
        }
        let kind = match tokens.get(1).map(|t| t.to_ascii_uppercase()).as_deref() {
            Some("PK" | "PEQ" | "MODAL") => FilterKind::Peak,
            Some("LS" | "LSC") => FilterKind::LowShelf,
            Some("HS" | "HSC") => FilterKind::HighShelf,
            Some("LP" | "LPQ") => FilterKind::LowPass,
            Some("HP" | "HPQ") => FilterKind::HighPass,
            _ => {
                self.warnings.push(format!("Unsupported filter: {line}"));
                return;
            }
        };
        let Some(freq) = value_after(&tokens, "Fc") else {
            self.warnings.push(format!("Filter without a frequency: {line}"));
            return;
        };
        let gain_db = value_after(&tokens, "Gain").unwrap_or(0.0);
        let q = value_after(&tokens, "Q")
            .or_else(|| {
                // Largeur en octaves → Q.
                value_after(&tokens, "BW").map(|n| {
                    let p = 2f32.powf(n);
                    p.sqrt() / (p - 1.0)
                })
            })
            .unwrap_or(match kind {
                FilterKind::Peak => 1.0,
                _ => std::f32::consts::FRAC_1_SQRT_2,
            });
        self.bands.push(EqBand { kind, freq, gain_db, q });
    }

    fn parse_graphic(&mut self, args: &str) {
        let mut points: Vec<(f32, f32)> = args
            .split(';')
            .filter_map(|pair| {
                let mut it = pair.split_whitespace().filter_map(|t| t.replace(',', ".").parse::<f32>().ok());
                Some((it.next()?, it.next()?))
            })
            .filter(|(f, _)| *f > 0.0)
            .collect();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        if !points.is_empty() {
            self.graphic.push(points);
        }
    }

    fn finish(mut self) -> ApoImport {
        if !self.graphic.is_empty() {
            let fitted = fit_graphic(&self.graphic, 48_000.0);
            self.bands.extend(fitted);
        }
        if self.bands.len() > MAX_FILTERS {
            self.warnings.push(format!("{} filters: only the first {MAX_FILTERS} are kept.", self.bands.len()));
            self.bands.truncate(MAX_FILTERS);
        }
        ApoImport {
            set: FilterSet { enabled: true, preamp_db: self.preamp_db, bands: self.bands },
            warnings: self.warnings,
        }
    }
}

/// Bandes de l'approximation : une cloche par sixième d'octave, de 12,6 Hz à
/// 20 kHz. Les deux bandes sous 20 Hz tiennent le niveau du bas de la courbe.
const GRAPHIC_BANDS_PER_OCTAVE: f32 = 6.0;
const GRAPHIC_BANDS: usize = 63;
/// Assez large pour que les cloches voisines se chevauchent sans creux entre elles.
const GRAPHIC_Q: f32 = 3.0;
/// Pénalité sur les zigzags de gain d'une bande à l'autre : garde des gains sages
/// (et une courbe juste aussi à 44,1 kHz) pour une perte de précision minime.
const GRAPHIC_SMOOTHNESS: f64 = 0.01;

fn graphic_band_freq(i: usize) -> f32 {
    20.0 * 2f32.powf((i as f32 - 2.0) / GRAPHIC_BANDS_PER_OCTAVE)
}

/// Gain d'une courbe GraphicEQ à `f` : interpolation linéaire en échelle log,
/// valeur des extrémités au-delà (comme Equalizer APO).
fn graphic_gain(points: &[(f32, f32)], f: f32) -> f32 {
    let Some(&(f0, g0)) = points.first() else { return 0.0 };
    if f <= f0 {
        return g0;
    }
    for w in points.windows(2) {
        let ((fa, ga), (fb, gb)) = (w[0], w[1]);
        if f <= fb {
            let t = (f / fa).ln() / (fb / fa).ln();
            return ga + (gb - ga) * t;
        }
    }
    points.last().map_or(0.0, |p| p.1)
}

/// Approche la somme des courbes GraphicEQ par des cloches au sixième d'octave.
///
/// Méthode de Gauss-Newton : à chaque tour, on linéarise la réponse (en dB) autour
/// des gains actuels, puis on résout les moindres carrés sur 300 fréquences, avec
/// une pénalité sur la dérivée seconde des gains.
pub fn fit_graphic(curves: &[Vec<(f32, f32)>], sr: f32) -> Vec<EqBand> {
    const GRID: usize = 300;
    let grid: Vec<f32> = (0..GRID).map(|i| 20.0 * 1000f32.powf(i as f32 / (GRID - 1) as f32)).collect();
    let target: Vec<f64> = grid.iter().map(|&f| curves.iter().map(|c| graphic_gain(c, f)).sum::<f32>() as f64).collect();
    let mut bands: Vec<EqBand> = (0..GRAPHIC_BANDS)
        .map(|i| {
            let freq = graphic_band_freq(i);
            let gain_db = curves.iter().map(|c| graphic_gain(c, freq)).sum();
            EqBand { kind: FilterKind::Peak, freq, gain_db, q: GRAPHIC_Q }
        })
        .collect();
    let n = GRAPHIC_BANDS;
    let shape = |b: &EqBand, gain: f32, f: f32| coeffs_for(&EqBand { gain_db: gain, ..*b }, sr).magnitude_db(sr, f) as f64;

    for _ in 0..15 {
        // Jacobien : effet de chaque bande (par dB de gain) sur chaque fréquence.
        let jac: Vec<Vec<f64>> = bands
            .iter()
            .map(|b| grid.iter().map(|&f| shape(b, b.gain_db + 0.5, f) - shape(b, b.gain_db - 0.5, f)).collect())
            .collect();
        let residual: Vec<f64> = grid
            .iter()
            .enumerate()
            .map(|(k, &f)| target[k] - bands.iter().map(|b| shape(b, b.gain_db, f)).sum::<f64>())
            .collect();
        // Système normal : (JᵀJ + λDᵀD) g = Jᵀ(r + J g), avec D la dérivée seconde.
        let mut a = vec![vec![0.0f64; n + 1]; n];
        for i in 0..n {
            for j in i..n {
                let v: f64 = (0..GRID).map(|k| jac[i][k] * jac[j][k]).sum();
                a[i][j] = v;
                a[j][i] = v;
            }
            let jg: Vec<f64> = (0..GRID).map(|k| residual[k] + (0..n).map(|m| jac[m][k] * bands[m].gain_db as f64).sum::<f64>()).collect();
            a[i][n] = (0..GRID).map(|k| jac[i][k] * jg[k]).sum();
        }
        for r in 0..n.saturating_sub(2) {
            for (x, wx) in [(r, 1.0), (r + 1, -2.0), (r + 2, 1.0)] {
                for (y, wy) in [(r, 1.0), (r + 1, -2.0), (r + 2, 1.0)] {
                    a[x][y] += GRAPHIC_SMOOTHNESS * wx * wy;
                }
            }
        }
        let Some(gains) = solve(a) else { break };
        for (b, g) in bands.iter_mut().zip(gains) {
            b.gain_db = (g as f32).clamp(-30.0, 30.0);
        }
    }
    bands
}

/// Élimination de Gauss avec pivot partiel sur une matrice augmentée [A | b].
fn solve(mut a: Vec<Vec<f64>>) -> Option<Vec<f64>> {
    let n = a.len();
    for col in 0..n {
        let pivot = (col..n).max_by(|&x, &y| a[x][col].abs().total_cmp(&a[y][col].abs()))?;
        if a[pivot][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        for row in col + 1..n {
            let factor = a[row][col] / a[col][col];
            for k in col..=n {
                a[row][k] -= factor * a[col][k];
            }
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let rest: f64 = (row + 1..n).map(|k| a[row][k] * x[k]).sum();
        x[row] = (a[row][n] - rest) / a[row][row];
    }
    Some(x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::filters::response_db;

    const SAMPLE: &str = "\
# Correction casque
Preamp: -5.70 dB
Filter 1: ON PK Fc 35 Hz Gain -1.0 dB Q 1.40
Filter 2: ON LSC Fc 105 Hz Gain 10.5 dB Q 0.71
Filter 3: OFF PK Fc 600 Hz Gain 1.0 dB Q 2.0
Filter 4: ON HSC Fc 10 kHz Gain 5.0 dB Q 0.71
Filter 5: ON PK Fc 1000 Hz Gain 2 dB BW Oct 1
Filter 6: ON NO Fc 50 Hz
GraphicEQ: 20 2; 1000 2; 20000 2
Device: Headphones
";

    #[test]
    fn parses_filters_preamp_and_warnings() {
        let import = import_text(SAMPLE);
        let set = &import.set;
        assert_eq!(set.preamp_db, -5.7);
        // 4 filtres actifs reconnus + les cloches du GraphicEQ.
        assert_eq!(set.bands.len(), 4 + GRAPHIC_BANDS);
        assert_eq!(set.bands[1].kind, FilterKind::LowShelf);
        assert_eq!(set.bands[2].freq, 10_000.0);
        assert!((set.bands[3].q - 1.414).abs() < 0.01, "Q d'une octave : {}", set.bands[3].q);
        assert_eq!(import.warnings.len(), 1, "{:?}", import.warnings);
    }

    #[test]
    fn graphic_eq_fit_follows_the_curve() {
        let curve = vec![(20.0, 6.0), (200.0, 0.0), (2_000.0, -4.0), (20_000.0, 3.0)];
        let set = FilterSet {
            enabled: true,
            preamp_db: 0.0,
            bands: fit_graphic(std::slice::from_ref(&curve), 48_000.0),
        };
        // Toute la courbe, pas seulement les centres des bandes, et aussi à 44,1 kHz.
        // Sous 30 Hz, le bord de la courbe reste à ~0,5 dB près : inaudible. À
        // 44,1 kHz, l'ajustement (fait pour 48 kHz) dérive d'un demi-dB au-dessus
        // de 12 kHz, ce qui reste négligeable.
        for (sr, top) in [(48_000.0, 15_000.0), (44_100.0, 12_000.0)] {
            for i in 0..200 {
                let f = 30.0 * (top / 30.0f32).powf(i as f32 / 199.0);
                let got = response_db(&set, sr, f);
                let want = graphic_gain(&curve, f);
                assert!((got - want).abs() < 0.4, "{sr} Hz, {f} Hz : {got} au lieu de {want}");
            }
        }
    }

    #[test]
    fn graphic_eq_fit_handles_sharp_curves() {
        // Pics étroits comme dans les corrections de casque réelles.
        let curve = vec![(20.0, 12.0), (31.5, 11.0), (40.0, 16.5), (50.0, 4.0), (100.0, 0.0), (1_900.0, 6.3), (2_800.0, -4.2), (3_000.0, 0.5), (10_000.0, 3.0), (11_300.0, -2.0)];
        let set = FilterSet { enabled: true, preamp_db: 0.0, bands: fit_graphic(std::slice::from_ref(&curve), 48_000.0) };
        let (mut worst, mut sq) = (0f32, 0f32);
        for i in 0..400 {
            let f = 20.0 * 800f32.powf(i as f32 / 399.0);
            let e = response_db(&set, 48_000.0, f) - graphic_gain(&curve, f);
            worst = worst.max(e.abs());
            sq += e * e;
        }
        let rms = (sq / 400.0).sqrt();
        assert!(worst < 2.0 && rms < 0.35, "écart max {worst} dB, moyen {rms} dB");
        assert!(set.bands.iter().all(|b| b.gain_db.abs() < 20.0));
    }
}

