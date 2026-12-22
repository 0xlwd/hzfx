//! Mise à jour automatique depuis la release « latest » du dépôt GitHub.
//!
//! La CI écrit le commit du build dans les notes de la release. L'app compare ce
//! commit au sien ; s'il diffère, elle propose la mise à jour. Pour l'installer :
//! téléchargement, renommage de l'exe en cours (Windows l'autorise), copie du
//! nouveau à sa place, puis relance.
//!
//! Pas de bibliothèque HTTP : on utilise `curl.exe`, livré avec Windows 10 et 11.
//! La release doit être publique (un dépôt privé renvoie « introuvable »).

use std::sync::{Arc, Mutex};

/// Commit de ce build (voir build.rs).
pub const COMMIT: &str = env!("RADIO_FX_COMMIT");
/// Release suivie : « latest » (branche main) ou « experimental ».
pub const CHANNEL: &str = env!("RADIO_FX_CHANNEL");

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum UpdateState {
    Checking,
    UpToDate,
    Available { url: String },
    Downloading,
    /// Nouvel exe en place : il reste à relancer.
    Installed,
    /// Vérification impossible (hors ligne, dépôt privé…).
    Unavailable(String),
    Failed(String),
}

/// L'app reste souvent ouverte des jours dans la zone de notification.
#[cfg(windows)]
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

pub struct Updater {
    state: Arc<Mutex<UpdateState>>,
}

pub fn short_commit() -> &'static str {
    &COMMIT[..COMMIT.len().min(7)]
}

impl Updater {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(UpdateState::Checking));
        #[cfg(windows)]
        {
            imp::cleanup_old_exe();
            let s = state.clone();
            let _ = std::thread::Builder::new().name("update-check".into()).spawn(move || {
                loop {
                    let result = imp::check();
                    {
                        let mut state = s.lock().unwrap_or_else(|e| e.into_inner());
                        // Une installation en cours ou finie n'est pas à recommencer.
                        let busy = matches!(*state, UpdateState::Downloading | UpdateState::Installed);
                        // Hors ligne au moment du contrôle : on garde ce qu'on savait.
                        let lost = matches!((&*state, &result), (UpdateState::Available { .. }, UpdateState::Unavailable(_)));
                        if !busy && !lost {
                            *state = result;
                        }
                    }
                    std::thread::sleep(CHECK_EVERY);
                }
            });
        }
        #[cfg(not(windows))]
        {
            *state.lock().unwrap_or_else(|e| e.into_inner()) =
                UpdateState::Unavailable("Windows only.".into());
        }
        Self { state }
    }

    pub fn state(&self) -> UpdateState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Télécharge et met en place la nouvelle version, en tâche de fond.
    pub fn install(&self) {
        let UpdateState::Available { url } = self.state() else { return };
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = UpdateState::Downloading;
        let s = self.state.clone();
        let _ = std::thread::Builder::new().name("update-install".into()).spawn(move || {
            #[cfg(windows)]
            let result = match imp::install(&url) {
                Ok(()) => UpdateState::Installed,
                Err(e) => UpdateState::Failed(e),
            };
            #[cfg(not(windows))]
            let result = UpdateState::Failed(format!("Not supported ({url})."));
            *s.lock().unwrap_or_else(|e| e.into_inner()) = result;
        });
    }

    /// Relance l'exe (après installation). L'appelant doit ensuite quitter.
    pub fn relaunch() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        std::process::Command::new(exe)
            .arg("--updated")
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// Depuis le JSON de la release : (commit noté dans la description, lien de l'exe).
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_release(json: &str) -> Result<(String, String), &'static str> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| "Unreadable response.")?;
    let commit = v["body"]
        .as_str()
        .and_then(|b| b.trim().strip_prefix("commit: "))
        .ok_or("Release has no commit number.")?;
    let url = v["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|a| a["name"].as_str() == Some("radio-fx.exe")))
        .and_then(|a| a["browser_download_url"].as_str())
        .ok_or("Release has no Windows exe.")?;
    Ok((commit.trim().to_string(), url.to_string()))
}

#[cfg(windows)]
mod imp {
    use super::{parse_release, UpdateState, COMMIT};
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Command;

    const API: &str = concat!("https://api.github.com/repos/0xlwd/radio-fx/releases/tags/", env!("RADIO_FX_CHANNEL"));
    /// Empêche curl d'ouvrir une console.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
        let out = Command::new("curl.exe")
            .args(["-sSL", "--fail", "--max-time", "60", "-H", "User-Agent: radio-fx"])
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("curl not found: {e}"))?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    pub fn check() -> UpdateState {
        if COMMIT == "dev" {
            return UpdateState::Unavailable("Development build.".into());
        }
        let json = match curl(&[API]) {
            Ok(body) => String::from_utf8_lossy(&body).into_owned(),
            Err(e) if e.contains("404") => {
                return UpdateState::Unavailable("Release not found (private repo?).".into())
            }
            Err(e) => return UpdateState::Unavailable(e),
        };
        match parse_release(&json) {
            Ok((remote, _)) if remote == COMMIT => UpdateState::UpToDate,
            Ok((_, url)) => UpdateState::Available { url },
            Err(e) => UpdateState::Unavailable(e.into()),
        }
    }

    fn old_path(exe: &std::path::Path) -> PathBuf {
        exe.with_extension("old.exe")
    }

    pub fn cleanup_old_exe() {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::fs::remove_file(old_path(&exe));
        }
    }

    pub fn install(url: &str) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let download = std::env::temp_dir().join("radio-fx-update.exe");
        let target = download.to_string_lossy().into_owned();
        curl(&["-o", &target, url])?;
        let size = std::fs::metadata(&download).map_err(|e| e.to_string())?.len();
        if size < 1_000_000 {
            return Err("Downloaded file is incomplete.".into());
        }
        // Windows interdit d'écraser un exe en cours, mais autorise de le renommer.
        let old = old_path(&exe);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&exe, &old).map_err(|e| format!("Can't rename: {e}"))?;
        if let Err(e) = std::fs::copy(&download, &exe) {
            let _ = std::fs::rename(&old, &exe);
            return Err(format!("Can't copy: {e}"));
        }
        let _ = std::fs::remove_file(&download);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_release_json_and_picks_the_exe() {
        let json = r#"{"tag_name":"latest","body":"commit: abc123","assets":[
            {"name":"radio-fx-macos.zip","browser_download_url":"https://example.com/radio-fx-macos.zip"},
            {"name":"radio-fx.exe","browser_download_url":"https://example.com/radio-fx.exe"}]}"#;
        assert_eq!(parse_release(json), Ok(("abc123".into(), "https://example.com/radio-fx.exe".into())));
        assert!(parse_release(r#"{"body":"rien"}"#).is_err());
    }
}
