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
                let result = imp::check();
                *s.lock().unwrap_or_else(|e| e.into_inner()) = result;
            });
        }
        #[cfg(not(windows))]
        {
            *state.lock().unwrap_or_else(|e| e.into_inner()) =
                UpdateState::Unavailable("Disponible uniquement sur Windows.".into());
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
            let result = UpdateState::Failed(format!("Non pris en charge ({url})."));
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

/// Extrait la valeur texte de la première clé `"key":"…"` d'un JSON simple.
#[cfg_attr(not(windows), allow(dead_code))]
fn json_string<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let pattern = format!("\"{key}\":\"");
    let start = json.find(&pattern)? + pattern.len();
    let end = json[start..].find('"')?;
    Some(&json[start..start + end])
}

#[cfg(windows)]
mod imp {
    use super::{json_string, UpdateState, COMMIT};
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Command;

    const API: &str = "https://api.github.com/repos/0xlwd/radio-fx/releases/tags/latest";
    /// Empêche curl d'ouvrir une console.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
        let out = Command::new("curl.exe")
            .args(["-sSL", "--fail", "--max-time", "60", "-H", "User-Agent: radio-fx"])
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("curl introuvable : {e}"))?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    pub fn check() -> UpdateState {
        if COMMIT == "dev" {
            return UpdateState::Unavailable("Version de développement.".into());
        }
        let json = match curl(&[API]) {
            Ok(body) => String::from_utf8_lossy(&body).into_owned(),
            Err(e) if e.contains("404") => {
                return UpdateState::Unavailable("Release introuvable (dépôt privé ?).".into())
            }
            Err(e) => return UpdateState::Unavailable(e),
        };
        let Some(remote) = json_string(&json, "body").and_then(|b| b.strip_prefix("commit: ")) else {
            return UpdateState::Unavailable("Release sans numéro de commit.".into());
        };
        let Some(url) = json_string(&json, "browser_download_url") else {
            return UpdateState::Unavailable("Release sans exe.".into());
        };
        if remote.trim() == COMMIT {
            UpdateState::UpToDate
        } else {
            UpdateState::Available { url: url.to_string() }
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
            return Err("Fichier téléchargé incomplet.".into());
        }
        // Windows interdit d'écraser un exe en cours, mais autorise de le renommer.
        let old = old_path(&exe);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&exe, &old).map_err(|e| format!("Renommage impossible : {e}"))?;
        if let Err(e) = std::fs::copy(&download, &exe) {
            let _ = std::fs::rename(&old, &exe);
            return Err(format!("Copie impossible : {e}"));
        }
        let _ = std::fs::remove_file(&download);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_release_json() {
        let json = r#"{"tag_name":"latest","body":"commit: abc123","assets":[{"name":"radio-fx.exe","browser_download_url":"https://example.com/radio-fx.exe"}]}"#;
        assert_eq!(json_string(json, "body"), Some("commit: abc123"));
        assert_eq!(json_string(json, "browser_download_url"), Some("https://example.com/radio-fx.exe"));
        assert_eq!(json_string(json, "absent"), None);
    }
}
