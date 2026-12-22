//! Updates from the "latest" release of the GitHub repo.
//!
//! The CI writes the commit of the build in the release notes. The app compares it
//! with its own; if they differ, it offers the update. To install it: download,
//! rename the running exe (Windows allows it), copy the new one in its place, then
//! restart.
//!
//! No HTTP library: it uses `curl.exe`, which comes with Windows 10 and 11.
//! The release must be public (a private repo answers "not found").

use std::sync::{Arc, Mutex};

/// Commit of this build (see build.rs).
pub const COMMIT: &str = env!("HZFX_COMMIT");
/// Release followed: "latest" (main branch) or "experimental".
pub const CHANNEL: &str = env!("HZFX_CHANNEL");

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum UpdateState {
    Checking,
    UpToDate,
    Available { url: String },
    Downloading,
    /// New exe in place: all that's left is to restart.
    Installed,
    /// Can't check (offline, private repo…).
    Unavailable(String),
    Failed(String),
}

/// The app often stays open for days in the system tray.
#[cfg(windows)]
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

pub struct Updater {
    state: Arc<Mutex<UpdateState>>,
    /// Version kept during the last update (its commit).
    previous: Option<String>,
}

/// The version kept, if we can go back to it: not the one already running.
#[cfg_attr(not(windows), allow(dead_code))]
fn usable_previous(saved: &str, exe_size: u64, current: &str) -> Option<String> {
    let commit = saved.lines().next().unwrap_or("").trim();
    let valid = commit.len() >= 7 && commit.bytes().all(|b| b.is_ascii_hexdigit());
    (valid && commit != current && exe_size >= MIN_EXE_BYTES).then(|| commit.to_string())
}

/// Below this, the exe is incomplete.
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
                        // An installation in progress or done must not start again.
                        let busy = matches!(*state, UpdateState::Downloading | UpdateState::Installed);
                        // Offline at the time of the check: keep what we knew.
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

    /// Commit (short) of the previous version, if we can go back to it.
    pub fn previous(&self) -> Option<&str> {
        self.previous.as_deref().map(|c| &c[..7])
    }

    /// Puts the previous version back. The app then restarts, as after an
    /// update.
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

    /// Downloads and installs the new version, in the background.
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

    /// Restarts the exe (after installation). The caller must then quit.
    pub fn relaunch() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        std::process::Command::new(exe)
            .arg("--updated")
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// From the release JSON: (commit noted in the description, link to the exe).
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_release(json: &str) -> Result<(String, String), &'static str> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| "Unreadable response.")?;
    let commit = v["body"]
        .as_str()
        .and_then(|b| b.trim().strip_prefix("commit: "))
        .ok_or("Release has no commit number.")?;
    let url = v["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|a| a["name"].as_str() == Some("HzFX.exe")))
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

    const API: &str = concat!("https://api.github.com/repos/0xlwd/hzfx/releases/tags/", env!("HZFX_CHANNEL"));
    /// Keeps curl from opening a console.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
        let out = Command::new("curl.exe")
            .args(["-sSL", "--fail", "--max-time", "60", "-H", "User-Agent: HzFX"])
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
                return UpdateState::Unavailable("Release not found.".into())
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
        let download = std::env::temp_dir().join("hzfx-update.exe");
        let target = download.to_string_lossy().into_owned();
        curl(&["-o", &target, url])?;
        let size = std::fs::metadata(&download).map_err(|e| e.to_string())?.len();
        if size < MIN_EXE_BYTES {
            return Err("Downloaded file is incomplete.".into());
        }
        // No space or protected folder: the update still goes through, without a way
        // back.
        if let Err(e) = keep_current(&exe) {
            crate::crashlog::log(&format!("previous version not kept: {e}"));
        }
        replace_exe(&exe, &download)?;
        let _ = std::fs::remove_file(&download);
        Ok(())
    }

    /// Puts `new` in place of the running exe. Windows forbids overwriting it, but
    /// allows renaming it.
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

    /// (exe kept, file that notes its commit). A single version, replaced on every
    /// update, in the settings folder.
    fn previous_paths() -> Option<(PathBuf, PathBuf)> {
        crate::config::dir().map(|d| (d.join("previous.exe"), d.join("previous.txt")))
    }

    fn keep_current(exe: &std::path::Path) -> std::io::Result<()> {
        let Some((copy, note)) = previous_paths() else { return Ok(()) };
        // The note last: without it, a copy cut halfway doesn't count.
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
        crate::config::restore_former_folder_if_needed();
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn replaces_the_exe_and_keeps_it_if_the_copy_fails() {
            let dir = std::env::temp_dir().join(format!("hzfx-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let (exe, new) = (dir.join("app.exe"), dir.join("new.exe"));
            std::fs::write(&exe, "un").unwrap();
            std::fs::write(&new, "deux").unwrap();
            replace_exe(&exe, &new).unwrap();
            assert_eq!(std::fs::read_to_string(&exe).unwrap(), "deux");
            // Missing source file: the app stays as it was.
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
        assert_eq!(usable_previous(&format!("{a}\nRadioFX\n"), 8_600_000, b).as_deref(), Some(a));
        assert_eq!(usable_previous(a, 8_600_000, a), None);
        assert_eq!(usable_previous(a, 1_000, b), None);
        assert_eq!(usable_previous("dev", 8_600_000, b), None);
    }

    #[test]
    fn reads_release_json_and_picks_the_exe() {
        let json = r#"{"tag_name":"latest","body":"commit: abc123","assets":[
            {"name":"HzFX-macos.zip","browser_download_url":"https://example.com/HzFX-macos.zip"},
            {"name":"HzFX.exe","browser_download_url":"https://example.com/HzFX.exe"}]}"#;
        assert_eq!(parse_release(json), Ok(("abc123".into(), "https://example.com/HzFX.exe".into())));
        assert!(parse_release(r#"{"body":"rien"}"#).is_err());
    }
}
