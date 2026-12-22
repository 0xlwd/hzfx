//! Diagnostic log: direct capture steps and crashes, in the settings folder.
//! Without a console or debugger on the user's PC, it is the only way to know
//! what happened.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

const LOG: &str = "hzfx.log";
const FORMER_LOG: &str = "radio-fx.log";
/// Beyond this, the log starts over (only the last runs matter).
const MAX_BYTES: u64 = 256 * 1024;

/// Adds a timestamped line to the log.
pub fn log(msg: &str) {
    let Some(dir) = crate::config::dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(LOG);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::remove_file(&path);
    }
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let thread = std::thread::current();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{secs:.3}] [{}] {msg}", thread.name().unwrap_or("?"));
    }
}

/// Older versions logged the titles played: these lines are removed, so the log
/// can be attached to a public report.
fn without_titles(text: &str) -> Option<String> {
    const OLD: &str = "media: read \"";
    text.contains(OLD).then(|| text.lines().filter(|l| !l.contains(OLD)).map(|l| format!("{l}\n")).collect())
}

fn forget_titles() {
    let Some(path) = crate::config::dir().map(|d| d.join(LOG)) else { return };
    if let Some(clean) = std::fs::read(&path).ok().and_then(|b| without_titles(&String::from_utf8_lossy(&b))) {
        let _ = std::fs::write(&path, clean);
    }
}

/// Puts the log of the Radio FX days before the current one.
pub fn adopt_former_log(dir: &std::path::Path) {
    let (log, former) = (dir.join(LOG), dir.join(FORMER_LOG));
    let Ok(bytes) = std::fs::read(&former) else { return };
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    text = without_titles(&text).unwrap_or(text);
    text.push_str(&std::fs::read_to_string(&log).unwrap_or_default());
    if std::fs::write(&log, text).is_ok() {
        let _ = std::fs::remove_file(former);
    }
}

/// Logs panics (message, location, stack) and, on Windows, native crashes
/// (exception code, faulty module) before the app closes.
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        log(&format!("PANIC: {info}\n{backtrace}"));
        default(info);
    }));
    forget_titles();
    log(&format!("HzFX started ({} {} build)", crate::updater::short_commit(), crate::updater::CHANNEL));
    #[cfg(windows)]
    native::install();
}

#[cfg(windows)]
mod native {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };

    pub fn install() {
        // SAFETY: registers a filter that Windows calls on a native crash.
        unsafe { SetUnhandledExceptionFilter(Some(filter)) };
    }

    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: Windows passes valid pointers to this filter.
        unsafe {
            if let Some(record) = info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) {
                let address = record.ExceptionAddress as usize;
                let mut module: HMODULE = std::ptr::null_mut();
                let mut name = [0u16; 260];
                let mut base = 0usize;
                if GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    address as *const u16,
                    &mut module,
                ) != 0
                {
                    base = module as usize;
                    GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32);
                }
                let len = name.iter().position(|&c| c == 0).unwrap_or(0);
                super::log(&format!(
                    "CRASH: exception 0x{:08X} at 0x{address:X} ({} + 0x{:X})",
                    record.ExceptionCode as u32,
                    String::from_utf16_lossy(&name[..len]),
                    address.wrapping_sub(base),
                ));
            }
        }
        0 // EXCEPTION_CONTINUE_SEARCH: Windows closes the app as usual.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_song_titles_are_removed_from_the_log() {
        let old = "[1] [main] quit\n[2] [media] media: read \"Song\" by \"X\", playing true\n[3] [media] media: read nothing\n";
        assert_eq!(without_titles(old).unwrap(), "[1] [main] quit\n[3] [media] media: read nothing\n");
        assert_eq!(without_titles("[3] [media] media: read nothing\n"), None);
    }

    #[test]
    fn the_former_log_comes_first_and_disappears() {
        let dir = std::env::temp_dir().join(format!("hzfx-log-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FORMER_LOG), "[1] old\n[2] media: read \"Song\"\n").unwrap();
        std::fs::write(dir.join(LOG), "[3] new\n").unwrap();
        adopt_former_log(&dir);
        assert_eq!(std::fs::read_to_string(dir.join(LOG)).unwrap(), "[1] old\n[3] new\n");
        assert!(!dir.join(FORMER_LOG).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
