//! Sauvegarde des réglages dans un petit fichier texte `clé = valeur`.
//!
//! Windows : %APPDATA%\RadioFX\config.ini — ailleurs : ~/.config/radio-fx/config.ini.

use std::fs;
use std::path::PathBuf;

use crate::params::Settings;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    pub settings: Settings,
    pub input: Option<String>,
    pub output: Option<String>,
    /// Index de la couleur d'accent choisie.
    pub accent: usize,
}

fn path() -> Option<PathBuf> {
    if cfg!(windows) {
        let base = std::env::var_os("APPDATA")?;
        Some(PathBuf::from(base).join("RadioFX").join("config.ini"))
    } else {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("radio-fx").join("config.ini"))
    }
}

impl Config {
    pub fn load() -> Self {
        path()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let p = path().ok_or("Dossier de configuration introuvable.")?;
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        fs::write(&p, self.serialize()).map_err(|e| e.to_string())
    }

    /// Lecture tolérante : une ligne illisible garde la valeur par défaut.
    pub fn parse(text: &str) -> Self {
        let mut c = Self::default();
        let s = &mut c.settings;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let (key, value) = (key.trim(), value.trim());
            let num = || value.parse::<f32>().ok().filter(|v| v.is_finite());
            let flag = || match value {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            };
            match key {
                "radio_on" => s.radio_on = flag().unwrap_or(s.radio_on),
                "agc" => s.agc = flag().unwrap_or(s.agc),
                "drive_db" => s.drive_db = num().unwrap_or(s.drive_db).clamp(-12.0, 12.0),
                "bass_db" => s.bass_db = num().unwrap_or(s.bass_db).clamp(-6.0, 12.0),
                "treble_db" => s.treble_db = num().unwrap_or(s.treble_db).clamp(-6.0, 12.0),
                "compression" => s.compression = num().unwrap_or(s.compression).clamp(0.0, 1.0),
                "clip" => s.clip = num().unwrap_or(s.clip).clamp(0.0, 1.0),
                "width" => s.width = num().unwrap_or(s.width).clamp(0.0, 1.6),
                "bass_boost" => s.bass_boost = num().unwrap_or(s.bass_boost).clamp(0.0, 1.0),
                "brilliance" => s.brilliance = num().unwrap_or(s.brilliance).clamp(0.0, 1.0),
                "out_db" => s.out_db = num().unwrap_or(s.out_db).clamp(-18.0, 0.0),
                "input" if !value.is_empty() => c.input = Some(value.to_string()),
                "output" if !value.is_empty() => c.output = Some(value.to_string()),
                "accent" => c.accent = value.parse().unwrap_or(0),
                _ => {}
            }
        }
        c
    }

    pub fn serialize(&self) -> String {
        let s = &self.settings;
        format!(
            "# Réglages de Radio FX\n\
             radio_on = {}\nagc = {}\ndrive_db = {}\nbass_db = {}\ntreble_db = {}\n\
             compression = {}\nclip = {}\nwidth = {}\nbass_boost = {}\nbrilliance = {}\nout_db = {}\n\
             input = {}\noutput = {}\naccent = {}\n",
            s.radio_on,
            s.agc,
            s.drive_db,
            s.bass_db,
            s.treble_db,
            s.compression,
            s.clip,
            s.width,
            s.bass_boost,
            s.brilliance,
            s.out_db,
            self.input.as_deref().unwrap_or(""),
            self.output.as_deref().unwrap_or(""),
            self.accent,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut c = Config::default();
        c.settings.bass_db = 7.5;
        c.settings.agc = false;
        c.input = Some("CABLE Output (VB-Audio Virtual Cable)".into());
        assert_eq!(Config::parse(&c.serialize()), c);
    }

    #[test]
    fn garbage_keeps_defaults_and_clamps() {
        let c = Config::parse("bass_db = banane\ncompression = 5\n=\nrandom");
        assert_eq!(c.settings.bass_db, Settings::default().bass_db);
        assert_eq!(c.settings.compression, 1.0);
    }
}
