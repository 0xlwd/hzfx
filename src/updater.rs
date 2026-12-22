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
    /// Version gardée lors de la dernière mise à jour (son commit).
    previous: Option<String>,
}

/// La version gardée, si on peut y revenir : pas celle qui tourne déjà.
#[cfg_attr(not(windows), allow(dead_code))]
fn usable_previous(saved: &str, exe_size: u64, current: &str) -> Option<String> {
    let commit = saved.trim();
    let valid = commit.len() >= 7 && commit.bytes().all(|b| b.is_ascii_hexdigit());
    (valid && commit != current && exe_size >= MIN_EXE_BYTES).then(|| commit.to_string())
}

/// En dessous, l'exe est incomplet.
#[cfg_attr(not(windows), allow(dead_code))]
const MIN_EXE_BYTES: u64 = 1_000_000;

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
        #[cfg(windows)]
        let previous = imp::previous();
        #[cfg(not(windows))]
        let previous = None;
        Self { state, previous }
    }

    pub fn state(&self) -> UpdateState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Commit (court) de la version précédente, si on peut y revenir.
    pub fn previous(&self) -> Option<&str> {
        self.previous.as_deref().map(|c| &c[..7])
    }

    /// Remet la version précédente en place. L'app se relance ensuite, comme après
    /// une mise à jour.
    pub fn go_back(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.previous.is_none() || matches!(*state, UpdateState::Downloading | UpdateState::Installed) {
            return;
        }
        #[cfg(windows)]
        let result = match imp::go_back() {
            Ok(()) => UpdateState::Installed,
            Err(e) => UpdateState::Failed(e),
        };
        #[cfg(not(windows))]
        let result = UpdateState::Failed("Windows only.".into());
        *state = result;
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
    use super::{parse_release, usable_previous, UpdateState, COMMIT, MIN_EXE_BYTES};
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
        if size < MIN_EXE_BYTES {
            return Err("Downloaded file is incomplete.".into());
        }
        // Pas de place ou dossier protégé : la mise à jour passe quand même, sans
        // retour en arrière possible.
        if let Err(e) = keep_current(&exe) {
            crate::crashlog::log(&format!("previous version not kept: {e}"));
        }
        replace_exe(&exe, &download)?;
        let _ = std::fs::remove_file(&download);
        Ok(())
    }

    /// Met `new` à la place de l'exe en cours. Windows interdit de l'écraser, mais
    /// autorise de le renommer.
    fn replace_exe(exe: &std::path::Path, new: &std::path::Path) -> Result<(), String> {
        let old = old_path(exe);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(exe, &old).map_err(|e| format!("Can't rename: {e}"))?;
        if let Err(e) = std::fs::copy(new, exe) {
            let _ = std::fs::remove_file(exe);
            let _ = std::fs::rename(&old, exe);
            return Err(format!("Can't copy: {e}"));
        }
        Ok(())
    }

    /// (exe gardé, fichier qui note son commit). Une seule version, remplacée à
    /// chaque mise à jour, dans le dossier des réglages.
    fn previous_paths() -> Option<(PathBuf, PathBuf)> {
        crate::config::dir().map(|d| (d.join("previous.exe"), d.join("previous.txt")))
    }

    fn keep_current(exe: &std::path::Path) -> std::io::Result<()> {
        let Some((copy, note)) = previous_paths() else { return Ok(()) };
        // La note en dernier : sans elle, une copie coupée au milieu ne compte pas.
        let _ = std::fs::remove_file(&note);
        std::fs::copy(exe, &copy)?;
        std::fs::write(&note, COMMIT)
    }

    pub fn previous() -> Option<String> {
        let (copy, note) = previous_paths()?;
        usable_previous(&std::fs::read_to_string(note).ok()?, std::fs::metadata(copy).ok()?.len(), COMMIT)
    }

    pub fn go_back() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let (copy, _) = previous_paths().ok_or("No previous version.")?;
        replace_exe(&exe, &copy)?;
        crate::crashlog::log("going back to the previous version");
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn replaces_the_exe_and_keeps_it_if_the_copy_fails() {
            let dir = std::env::temp_dir().join(format!("radio-fx-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let (exe, new) = (dir.join("app.exe"), dir.join("new.exe"));
            std::fs::write(&exe, "un").unwrap();
            std::fs::write(&new, "deux").unwrap();
            replace_exe(&exe, &new).unwrap();
            assert_eq!(std::fs::read_to_string(&exe).unwrap(), "deux");
            // Fichier source absent : l'app reste comme elle était.
            assert!(replace_exe(&exe, &dir.join("absent.exe")).is_err());
            assert_eq!(std::fs::read_to_string(&exe).unwrap(), "deux");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_back_only_to_a_complete_and_different_version() {
        let (a, b) = ("613993d0c93690e1506ddd1b0eb4da2c0d96407f", "3a529e54e6148523d9d70db88386b2a84a3858f4");
        assert_eq!(usable_previous(&format!("{a}\n"), 8_600_000, b).as_deref(), Some(a));
        assert_eq!(usable_previous(a, 8_600_000, a), None);
        assert_eq!(usable_previous(a, 1_000, b), None);
        assert_eq!(usable_previous("dev", 8_600_000, b), None);
    }

    #[test]
    fn reads_release_json_and_picks_the_exe() {
        let json = r#"{"tag_name":"latest","body":"commit: abc123","assets":[
            {"name":"radio-fx-macos.zip","browser_download_url":"https://example.com/radio-fx-macos.zip"},
            {"name":"radio-fx.exe","browser_download_url":"https://example.com/radio-fx.exe"}]}"#;
        assert_eq!(parse_release(json), Ok(("abc123".into(), "https://example.com/radio-fx.exe".into())));
        assert!(parse_release(r#"{"body":"rien"}"#).is_err());
    }
}
