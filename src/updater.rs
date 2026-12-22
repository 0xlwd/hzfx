//! Updates from the releases of the GitHub repo.
//!
//! The app compares its version with the one of the latest release; if that one is
//! newer, it offers the update. To install it: download, rename the running exe
//! (Windows allows it), copy the new one in its place, then restart.
//!
//! No HTTP library: it uses `curl.exe`, which comes with Windows 10 and 11.
//! The release must be public (a private repo answers "not found").

use std::sync::{Arc, Mutex};

/// Version of this build, set in Cargo.toml.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Commit of this build (see build.rs), for the log.
const COMMIT: &str = env!("HZFX_COMMIT");

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum UpdateState {
    Checking,
    UpToDate,
    Available { version: String, url: String },
    /// Newer version, but Scoop installed the app: it must also do the update.
    AvailableInScoop { version: String },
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
    /// Version kept during the last update (its commit if it dates from before 1.0).
    previous: Option<String>,
}

/// The version kept, if we can go back to it: not the one already running.
#[cfg_attr(not(windows), allow(dead_code))]
fn usable_previous(saved: &str, exe_size: u64, current: &str) -> Option<String> {
    let id = saved.lines().next().unwrap_or("").trim();
    let is_commit = id.len() >= 7 && id.bytes().all(|b| b.is_ascii_hexdigit());
    let valid = is_commit || version_numbers(id).is_some();
    (valid && id != current && exe_size >= MIN_EXE_BYTES)
        .then(|| if is_commit { id[..7].to_string() } else { id.to_string() })
}

/// Scoop leaves two files next to the apps it installs. Their names had no "scoop-" in
/// its older versions.
#[cfg_attr(not(windows), allow(dead_code))]
fn installed_by_scoop(folder: &std::path::Path) -> bool {
    ["manifest.json", "install.json"]
        .iter()
        .all(|f| folder.join(format!("scoop-{f}")).is_file() || folder.join(f).is_file())
}

/// "1.2.3" or "v1.2.3" → (1, 2, 3).
#[cfg_attr(not(windows), allow(dead_code))]
fn version_numbers(s: &str) -> Option<(u32, u32, u32)> {
    let mut parts = s.strip_prefix('v').unwrap_or(s).split('.').map(|n| n.parse().ok());
    let numbers = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(numbers)
}

/// Should the release be offered to someone running `current`?
#[cfg_attr(not(windows), allow(dead_code))]
fn is_newer(release: &str, current: &str) -> bool {
    matches!((version_numbers(release), version_numbers(current)), (Some(r), Some(c)) if r > c)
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
                        let known = matches!(*state, UpdateState::Available { .. } | UpdateState::AvailableInScoop { .. });
                        let lost = known && matches!(result, UpdateState::Unavailable(_));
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

    /// The previous version, if we can go back to it.
    pub fn previous(&self) -> Option<&str> {
        self.previous.as_deref()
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
        let UpdateState::Available { url, .. } = self.state() else { return };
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

/// From the release JSON: (version, link to the exe).
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_release(json: &str) -> Result<(String, String), &'static str> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| "Unreadable response.")?;
    let version = v["tag_name"]
        .as_str()
        .filter(|t| version_numbers(t).is_some())
        .map(|t| t.trim_start_matches('v'))
        .ok_or("Release has no version number.")?;
    let url = v["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|a| a["name"].as_str() == Some("HzFX.exe")))
        .and_then(|a| a["browser_download_url"].as_str())
        .ok_or("Release has no Windows exe.")?;
    Ok((version.to_string(), url.to_string()))
}

#[cfg(windows)]
mod imp {
    use super::{installed_by_scoop, is_newer, parse_release, usable_previous, UpdateState, MIN_EXE_BYTES, VERSION};
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Command;

    const API: &str = "https://api.github.com/repos/0xlwd/hzfx/releases/latest";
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
        let json = match curl(&[API]) {
            Ok(body) => String::from_utf8_lossy(&body).into_owned(),
            Err(e) if e.contains("404") => {
                return UpdateState::Unavailable("Release not found.".into())
            }
            Err(e) => return UpdateState::Unavailable(e),
        };
        match parse_release(&json) {
            Ok((version, _)) if is_newer(&version, VERSION) && by_scoop() => UpdateState::AvailableInScoop { version },
            Ok((version, url)) if is_newer(&version, VERSION) => UpdateState::Available { version, url },
            Ok(_) => UpdateState::UpToDate,
            Err(e) => UpdateState::Unavailable(e.into()),
        }
    }

    fn by_scoop() -> bool {
        std::env::current_exe().is_ok_and(|exe| exe.parent().is_some_and(installed_by_scoop))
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

    /// (exe kept, file that notes its version). A single version, replaced on every
    /// update, in the settings folder.
    fn previous_paths() -> Option<(PathBuf, PathBuf)> {
        crate::config::dir().map(|d| (d.join("previous.exe"), d.join("previous.txt")))
    }

    fn keep_current(exe: &std::path::Path) -> std::io::Result<()> {
        let Some((copy, note)) = previous_paths() else { return Ok(()) };
        // The note last: without it, a copy cut halfway doesn't count.
        let _ = std::fs::remove_file(&note);
        std::fs::copy(exe, &copy)?;
        std::fs::write(&note, VERSION)
    }

    pub fn previous() -> Option<String> {
        if by_scoop() {
            return None;
        }
        let (copy, note) = previous_paths()?;
        usable_previous(&std::fs::read_to_string(note).ok()?, std::fs::metadata(copy).ok()?.len(), VERSION)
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
        assert_eq!(usable_previous("1.0.0\n", 8_600_000, "1.1.0").as_deref(), Some("1.0.0"));
        assert_eq!(usable_previous("1.1.0", 8_600_000, "1.1.0"), None);
        assert_eq!(usable_previous("1.0.0", 1_000, "1.1.0"), None);
        assert_eq!(usable_previous("dev", 8_600_000, "1.0.0"), None);
        // Before 1.0, versions were commits.
        let commit = "613993d0c93690e1506ddd1b0eb4da2c0d96407f";
        assert_eq!(usable_previous(commit, 8_600_000, "1.0.0").as_deref(), Some("613993d"));
        assert_eq!(usable_previous(&format!("{commit}\nRadioFX\n"), 8_600_000, "1.0.0").as_deref(), Some("613993d"));
    }

    #[test]
    fn recognizes_a_scoop_install() {
        let dir = std::env::temp_dir().join(format!("hzfx-scoop-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (manifest, install) in [("scoop-manifest.json", "scoop-install.json"), ("manifest.json", "install.json")] {
            std::fs::write(dir.join(manifest), "{}").unwrap();
            assert!(!installed_by_scoop(&dir));
            std::fs::write(dir.join(install), "{}").unwrap();
            assert!(installed_by_scoop(&dir));
            std::fs::remove_file(dir.join(manifest)).unwrap();
            std::fs::remove_file(dir.join(install)).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_offers_newer_versions() {
        assert!(is_newer("1.0.1", "1.0.0"));
        assert!(is_newer("1.10.0", "1.9.3"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("1.0.0", "1.1.0"));
        assert!(!is_newer("latest", "1.0.0"));
        assert!(version_numbers(VERSION).is_some());
    }

    #[test]
    fn this_version_has_its_release_notes() {
        let heading = format!("## {VERSION} ");
        assert!(include_str!("../CHANGELOG.md").lines().any(|l| l.starts_with(&heading)), "{heading}");
    }

    #[test]
    fn reads_release_json_and_picks_the_exe() {
        let json = r#"{"tag_name":"v1.2.0","body":"notes","assets":[
            {"name":"HzFX-macos.zip","browser_download_url":"https://example.com/HzFX-macos.zip"},
            {"name":"HzFX.exe","browser_download_url":"https://example.com/HzFX.exe"}]}"#;
        assert_eq!(parse_release(json), Ok(("1.2.0".into(), "https://example.com/HzFX.exe".into())));
        assert!(parse_release(r#"{"tag_name":"latest"}"#).is_err());
    }
}
