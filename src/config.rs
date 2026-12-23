//! Saves the settings in a small `key = value` text file.
//!
//! Windows: %APPDATA%\HzFX\config.ini, elsewhere: ~/.config/hzfx/config.ini.

use std::fs;
use std::path::{Path, PathBuf};

use crate::params::{CrossfeedMode, CustomPreset, EqBand, FilterKind, FilterSet, Settings, Station, Tone};

/// Settings remembered for an audio output (headphones, speakers…).
#[derive(Clone, Debug, PartialEq)]
pub struct OutputProfile {
    pub output: String,
    pub tone: Tone,
    pub user_eq: FilterSet,
    pub headphone: FilterSet,
    pub headphone_source: Option<String>,
    /// Crossfeed only makes sense on headphones: it follows the output.
    pub crossfeed: CrossfeedMode,
}

impl OutputProfile {
    fn to_line(&self) -> String {
        format!(
            "profile = {}|{}|{}|{}|{}|{}|{}|{}|{}\n",
            self.output.replace(['|', '\n'], " "),
            self.tone.to_csv(),
            self.user_eq.enabled,
            bands_to_string(&self.user_eq.bands),
            self.headphone.enabled,
            self.headphone.preamp_db,
            bands_to_string(&self.headphone.bands),
            self.headphone_source.as_deref().unwrap_or(""),
            self.crossfeed.index(),
        )
    }

    fn from_value(value: &str) -> Option<Self> {
        let f: Vec<&str> = value.split('|').collect();
        // The 9th field (crossfeed) doesn't exist in older files.
        let (fields, crossfeed) = match f.len() {
            8 => (&f[..], CrossfeedMode::Off),
            9 => (&f[..8], CrossfeedMode::parse(f[8])),
            _ => return None,
        };
        let [output, tone, ueq_on, ueq, hp_on, hp_pre, hp, src] = fields[..] else { return None };
        let mut user_eq = FilterSet::default_user_eq();
        user_eq.enabled = ueq_on.trim() == "true";
        let bands = bands_from_string(ueq);
        if !bands.is_empty() {
            user_eq.bands = bands;
        }
        Some(Self {
            output: output.trim().to_string(),
            tone: Tone::from_csv(tone)?,
            user_eq,
            headphone: FilterSet {
                enabled: hp_on.trim() == "true",
                preamp_db: hp_pre.trim().parse().unwrap_or(0.0),
                bands: bands_from_string(hp),
            },
            headphone_source: Some(src.trim().to_string()).filter(|s| !s.is_empty()),
            crossfeed,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub settings: Settings,
    pub input: Option<String>,
    pub output: Option<String>,
    /// Index of the chosen accent color.
    pub accent: usize,
    pub user_eq: FilterSet,
    pub headphone: FilterSet,
    /// File the headphone correction comes from (to display it).
    pub headphone_source: Option<String>,
    pub custom_presets: Vec<CustomPreset>,
    /// Blurred transparent background (Windows).
    pub translucent: bool,
    /// Follow the system default output.
    pub follow_default: bool,
    /// Remember different settings for each output.
    pub per_output: bool,
    pub profiles: Vec<OutputProfile>,
    /// Settings to restore at the end of the night (automatic Night preset).
    pub night_restore: Option<Tone>,
    /// Last custom settings ("Custom" preset).
    pub custom_tone: Option<Tone>,
    /// Direct capture of a music app instead of the virtual cable.
    pub direct_capture: bool,
    /// Captured app (id, "spotify" by default).
    pub direct_app: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            input: None,
            output: None,
            accent: crate::ui::ICON_ACCENT,
            user_eq: FilterSet::default_user_eq(),
            headphone: FilterSet::default(),
            headphone_source: None,
            night_restore: None,
            custom_tone: None,
            direct_capture: false,
            direct_app: "spotify".into(),
            custom_presets: Vec::new(),
            translucent: true,
            follow_default: true,
            per_output: true,
            profiles: Vec::new(),
        }
    }
}

fn kind_code(k: FilterKind) -> &'static str {
    match k {
        FilterKind::Peak => "PK",
        FilterKind::LowShelf => "LS",
        FilterKind::HighShelf => "HS",
        FilterKind::LowPass => "LP",
        FilterKind::HighPass => "HP",
    }
}

/// Filters in the "PK:1000:3:1;LS:80:0:0.71" format.
fn bands_to_string(bands: &[EqBand]) -> String {
    bands
        .iter()
        .map(|b| format!("{}:{}:{}:{}", kind_code(b.kind), b.freq, b.gain_db, b.q))
        .collect::<Vec<_>>()
        .join(";")
}

fn bands_from_string(s: &str) -> Vec<EqBand> {
    s.split(';')
        .filter_map(|item| {
            let mut it = item.trim().split(':');
            let kind = match it.next()? {
                "PK" => FilterKind::Peak,
                "LS" => FilterKind::LowShelf,
                "HS" => FilterKind::HighShelf,
                "LP" => FilterKind::LowPass,
                "HP" => FilterKind::HighPass,
                _ => return None,
            };
            let mut num = || it.next()?.parse::<f32>().ok().filter(|v| v.is_finite());
            Some(EqBand { kind, freq: num()?, gain_db: num()?, q: num()? })
        })
        .collect()
}

fn path() -> Option<PathBuf> {
    Some(dir()?.join("config.ini"))
}

/// Writes to a file next to it, then swaps it in at once: a power cut while writing
/// never leaves an empty or half-written settings file.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

/// Name of the settings folder, and the one it had when the app was called Radio FX.
const FOLDER: &str = if cfg!(windows) { "HzFX" } else { "hzfx" };
const FORMER_FOLDER: &str = if cfg!(windows) { "RadioFX" } else { "radio-fx" };

fn base() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }
}

/// Settings (and log) folder.
pub fn dir() -> Option<PathBuf> {
    base().map(|b| dir_in(&b))
}

/// The former folder is still used as long as it hasn't been renamed.
fn dir_in(base: &Path) -> PathBuf {
    let (new, former) = (base.join(FOLDER), base.join(FORMER_FOLDER));
    if !new.exists() && former.exists() { former } else { new }
}

/// Renames the former folder. To call at launch, once no other version is running.
/// If it fails (file in use), the former folder is used until the next launch.
pub fn rename_former_folder() {
    let Some(base) = base() else { return };
    match rename_former_in(&base) {
        Ok(true) => crate::crashlog::log("settings folder renamed"),
        Ok(false) => {}
        Err(e) => crate::crashlog::log(&format!("settings folder not renamed: {e}")),
    }
}

fn rename_former_in(base: &Path) -> std::io::Result<bool> {
    let (new, former) = (base.join(FOLDER), base.join(FORMER_FOLDER));
    if new.exists() || !former.exists() {
        return Ok(false);
    }
    fs::rename(&former, &new)?;
    crate::crashlog::adopt_former_log(&new);
    // The version kept for going back only knows the former folder: note it.
    let note = new.join("previous.txt");
    if let Ok(commit) = fs::read_to_string(&note) {
        let _ = fs::write(&note, format!("{}\n{FORMER_FOLDER}\n", commit.trim()));
    }
    Ok(true)
}

/// Going back to a version that only knows the former folder: gives the folder its
/// former name back, or that version would start with the default settings.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn restore_former_folder_if_needed() {
    if let Some(base) = base()
        && let Err(e) = restore_former_in(&base)
    {
        crate::crashlog::log(&format!("former settings folder not restored: {e}"));
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn restore_former_in(base: &Path) -> std::io::Result<()> {
    let new = base.join(FOLDER);
    let needed = fs::read_to_string(new.join("previous.txt")).is_ok_and(|t| t.lines().nth(1) == Some(FORMER_FOLDER));
    if needed { fs::rename(&new, base.join(FORMER_FOLDER)) } else { Ok(()) }
}

impl Config {
    pub fn load() -> Self {
        path()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let p = path().ok_or("Config folder not found.")?;
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        write_atomic(&p, &self.serialize()).map_err(|e| e.to_string())
    }

    /// Tolerant reading: an unreadable line keeps the default value.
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
                "accent" => c.accent = value.parse().unwrap_or(c.accent),
                "translucent" => c.translucent = flag().unwrap_or(true),
                "follow_default" => c.follow_default = flag().unwrap_or(true),
                "per_output" => c.per_output = flag().unwrap_or(true),
                "profile" => c.profiles.extend(OutputProfile::from_value(value)),
                "agc_target_lufs" => s.agc_target_lufs = num().unwrap_or(s.agc_target_lufs).clamp(-24.0, -8.0),
                "match_loudness" => s.match_loudness = flag().unwrap_or(s.match_loudness),
                "loudness" => s.loudness = flag().unwrap_or(s.loudness),
                "station" => s.station = Station::from_index(value.parse().unwrap_or(0)),
                "crossfeed" => s.crossfeed = CrossfeedMode::parse(value),
                "night_auto" => s.night_auto = flag().unwrap_or(false),
                "night_start" => s.night_start = value.parse::<u8>().unwrap_or(s.night_start).min(23),
                "night_end" => s.night_end = value.parse::<u8>().unwrap_or(s.night_end).min(23),
                "night_restore" => c.night_restore = Tone::from_csv(value),
                "custom_tone" => c.custom_tone = Tone::from_csv(value),
                "direct_capture" => c.direct_capture = flag().unwrap_or(false),
                "direct_app" if !value.is_empty() => c.direct_app = value.to_string(),
                "user_eq_enabled" => c.user_eq.enabled = flag().unwrap_or(true),
                "user_eq" => {
                    let bands = bands_from_string(value);
                    if !bands.is_empty() {
                        c.user_eq.bands = bands;
                    }
                }
                "headphone_enabled" => c.headphone.enabled = flag().unwrap_or(false),
                "headphone_preamp" => c.headphone.preamp_db = num().unwrap_or(0.0).clamp(-30.0, 12.0),
                "headphone" => c.headphone.bands = bands_from_string(value),
                "headphone_source" if !value.is_empty() => c.headphone_source = Some(value.to_string()),
                "preset" => {
                    if let Some((name, csv)) = value.split_once('|')
                        && let Some(tone) = Tone::from_csv(csv) {
                            c.custom_presets.push(CustomPreset { name: name.trim().to_string(), tone });
                        }
                }
                _ => {}
            }
        }
        c
    }

    pub fn serialize(&self) -> String {
        let s = &self.settings;
        format!(
            "# HzFX settings\n\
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
        ) + &format!(
            "loudness = {}\nstation = {}\ncrossfeed = {}\nnight_auto = {}\nnight_start = {}\nnight_end = {}\nnight_restore = {}\ncustom_tone = {}\ndirect_capture = {}\ndirect_app = {}\ntranslucent = {}\nfollow_default = {}\nper_output = {}\nagc_target_lufs = {}\nmatch_loudness = {}\nuser_eq_enabled = {}\nuser_eq = {}\n\
             headphone_enabled = {}\nheadphone_preamp = {}\nheadphone = {}\nheadphone_source = {}\n",
            s.loudness,
            s.station.index(),
            s.crossfeed.index(),
            s.night_auto,
            s.night_start,
            s.night_end,
            self.night_restore.map(|t| t.to_csv()).unwrap_or_default(),
            self.custom_tone.map(|t| t.to_csv()).unwrap_or_default(),
            self.direct_capture,
            self.direct_app,
            self.translucent,
            self.follow_default,
            self.per_output,
            s.agc_target_lufs,
            s.match_loudness,
            self.user_eq.enabled,
            bands_to_string(&self.user_eq.bands),
            self.headphone.enabled,
            self.headphone.preamp_db,
            bands_to_string(&self.headphone.bands),
            self.headphone_source.as_deref().unwrap_or(""),
        ) + &self
            .custom_presets
            .iter()
            .map(|p| format!("preset = {}|{}\n", p.name.replace(['|', '\n'], " "), p.tone.to_csv()))
            .collect::<String>()
            + &self.profiles.iter().map(OutputProfile::to_line).collect::<String>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_former_folder_is_renamed_once_and_given_back_when_going_back() {
        let base = std::env::temp_dir().join(format!("hzfx-folder-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (new, former) = (base.join(FOLDER), base.join(FORMER_FOLDER));
        fs::create_dir_all(&base).unwrap();
        // First install: nothing to rename.
        assert_eq!(dir_in(&base), new);
        assert!(!rename_former_in(&base).unwrap());

        fs::create_dir_all(&former).unwrap();
        fs::write(former.join("config.ini"), "bass_db = 4").unwrap();
        fs::write(former.join("previous.txt"), "613993d0c93690e1").unwrap();
        assert_eq!(dir_in(&base), former);
        assert!(rename_former_in(&base).unwrap());
        assert_eq!(dir_in(&base), new);
        assert!(!former.exists());
        assert_eq!(fs::read_to_string(new.join("config.ini")).unwrap(), "bass_db = 4");
        assert!(!rename_former_in(&base).unwrap());

        // The version kept dates from before the rename: it needs its folder.
        restore_former_in(&base).unwrap();
        assert_eq!(dir_in(&base), former);
        assert!(former.join("config.ini").exists());

        // The next update keeps a version that knows the new folder.
        assert!(rename_former_in(&base).unwrap());
        fs::write(new.join("previous.txt"), "3a529e54e6148523").unwrap();
        restore_former_in(&base).unwrap();
        assert_eq!(dir_in(&base), new);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn round_trip() {
        let mut c = Config::default();
        c.settings.bass_db = 7.5;
        c.settings.agc = false;
        c.input = Some("CABLE Output (VB-Audio Virtual Cable)".into());
        c.settings.match_loudness = true;
        c.user_eq.bands[2].gain_db = -3.5;
        c.headphone = FilterSet {
            enabled: true,
            preamp_db: -5.7,
            bands: vec![EqBand { kind: FilterKind::LowShelf, freq: 105.0, gain_db: 10.5, q: 0.71 }],
        };
        c.headphone_source = Some(r"C:\Program Files\EqualizerAPO\config\config.txt".into());
        c.custom_presets.push(CustomPreset { name: "Soirée".into(), tone: c.settings.tone() });
        c.follow_default = false;
        c.profiles.push(OutputProfile {
            output: "Haut-parleurs (Realtek(R) Audio)".into(),
            tone: c.settings.tone(),
            user_eq: c.user_eq.clone(),
            headphone: c.headphone.clone(),
            headphone_source: c.headphone_source.clone(),
            crossfeed: CrossfeedMode::Speakers,
        });
        c.settings.station = Station::Old;
        c.settings.crossfeed = CrossfeedMode::Light;
        c.settings.night_auto = true;
        c.settings.night_start = 22;
        c.night_restore = Some(c.settings.tone());
        c.custom_tone = Some(c.settings.tone());
        c.direct_capture = true;
        c.direct_app = "deezer".into();
        assert_eq!(Config::parse(&c.serialize()), c);
        // Profiles from older versions (8 fields) can still be read.
        let old = "profile = Casque|0,4,3,0.6,0.4,1.15,0.25,0.35|true||false|0||";
        assert_eq!(Config::parse(old).profiles.len(), 1);
    }

    #[test]
    fn garbage_keeps_defaults_and_clamps() {
        let c = Config::parse("bass_db = banane\ncompression = 5\n=\nrandom");
        assert_eq!(c.settings.bass_db, Settings::default().bass_db);
        assert_eq!(c.settings.compression, 1.0);
    }
}
