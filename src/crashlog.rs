//! Journal de diagnostic (version expérimentale) : étapes de la capture directe
//! et plantages, dans le dossier des réglages. Sans console ni débogueur sur le
//! PC de test, c'est le seul moyen de savoir ce qui s'est passé.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

const LOG: &str = "radio-fx.log";
/// Au-delà, le journal repart de zéro (il ne sert qu'au dernier essai).
const MAX_BYTES: u64 = 256 * 1024;

/// Ajoute une ligne horodatée au journal.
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

/// Note les paniques (message, endroit, pile) et, sous Windows, les plantages
/// natifs (code d'exception, module fautif) avant que l'app ne se ferme.
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        log(&format!("PANIC: {info}\n{backtrace}"));
        default(info);
    }));
    log(&format!("Radio FX started ({} {} build)", crate::updater::short_commit(), crate::updater::CHANNEL));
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
        // SAFETY : enregistre un filtre appelé par Windows en cas de plantage natif.
        unsafe { SetUnhandledExceptionFilter(Some(filter)) };
    }

    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY : Windows passe des pointeurs valides à ce filtre.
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
        0 // EXCEPTION_CONTINUE_SEARCH : Windows ferme l'app comme d'habitude.
    }
}
