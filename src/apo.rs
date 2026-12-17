//! Import d'une configuration Equalizer APO (typiquement une correction de casque).
//!
//! Pris en charge : `Preamp`, `Filter` (PK, LS/LSC, HS/HSC, LP/LPQ, HP/HPQ, avec Q
//! ou largeur en octaves), `GraphicEQ` et `Include`. Les lignes `Device`, `Channel`
//! et `Stage` sont ignorées : tout s'applique aux deux canaux.
//!
//! Un `GraphicEQ` est une courbe libre ; on l'approche avec 31 filtres en cloche
//! (un par tiers d'octave), dont on ajuste les gains par itérations jusqu'à coller
//! à la courbe visée.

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

/// Fréquences centrales d'un égaliseur graphique 31 bandes (tiers d'octave ISO).
const THIRD_OCTAVES: [f32; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0, 800.0,
    1_000.0, 1_250.0, 1_600.0, 2_000.0, 2_500.0, 3_150.0, 4_000.0, 5_000.0, 6_300.0, 8_000.0, 10_000.0, 12_500.0,
    16_000.0, 20_000.0,
];
/// Q d'une cloche large d'un tiers d'octave.
const THIRD_OCTAVE_Q: f32 = 4.32;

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

/// Approche la somme des courbes GraphicEQ par 31 cloches en tiers d'octave.
pub fn fit_graphic(curves: &[Vec<(f32, f32)>], sr: f32) -> Vec<EqBand> {
    let target: Vec<f32> = THIRD_OCTAVES
        .iter()
        .map(|&f| curves.iter().map(|c| graphic_gain(c, f)).sum())
        .collect();
    let mut bands: Vec<EqBand> = THIRD_OCTAVES
        .iter()
        .zip(&target)
        .map(|(&freq, &gain_db)| EqBand { kind: FilterKind::Peak, freq, gain_db, q: THIRD_OCTAVE_Q })
        .collect();
    // Les cloches voisines se chevauchent : on corrige les gains jusqu'à ce que la
    // réponse totale passe par les points visés.
    for _ in 0..30 {
        let coeffs: Vec<_> = bands.iter().map(|b| coeffs_for(b, sr)).collect();
        for (i, &f) in THIRD_OCTAVES.iter().enumerate() {
            let response: f32 = coeffs.iter().map(|c| c.magnitude_db(sr, f)).sum();
            bands[i].gain_db = (bands[i].gain_db + 0.6 * (target[i] - response)).clamp(-30.0, 30.0);
        }
    }
    bands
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
        // 4 filtres actifs reconnus + 31 cloches du GraphicEQ.
        assert_eq!(set.bands.len(), 4 + 31);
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
        for f in [40.0, 100.0, 500.0, 1_000.0, 3_000.0, 8_000.0] {
            let got = response_db(&set, 48_000.0, f);
            let want = graphic_gain(&curve, f);
            assert!((got - want).abs() < 1.0, "{f} Hz : {got} au lieu de {want}");
        }
    }
}
