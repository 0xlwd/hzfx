//! Intégration système : zone de notification, raccourci global, démarrage avec
//! Windows, instance unique. Sur les autres systèmes, tout est désactivé.

/// Ce que l'utilisateur a demandé depuis l'extérieur de la fenêtre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum PlatformEvent {
    /// Ouvrir (ou ramener au premier plan) la fenêtre.
    Show,
    /// Basculer Original / Radio.
    ToggleRadio,
    Quit,
}

pub const HOTKEY_LABEL: &str = "Ctrl + Alt + R";

#[cfg(windows)]
pub use windows_impl::*;

#[cfg(not(windows))]
pub use fallback::*;

#[cfg(windows)]
mod windows_impl {
    use super::PlatformEvent;
    use std::ptr::{null, null_mut};

    use global_hotkey::hotkey::{Code, HotKey, Modifiers};
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, GetCurrentProcess, OpenEventW, SetEvent, WaitForSingleObject,
        EVENT_MODIFY_STATE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, MSG,
        PM_REMOVE, QS_ALLINPUT,
    };
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
    use winreg::RegKey;

    const MUTEX_NAME: &str = "RadioFX_SingleInstance";
    const SHOW_EVENT_NAME: &str = "RadioFX_Show";
    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const RUN_VALUE: &str = "RadioFX";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub const SUPPORTS_TRAY: bool = true;

    pub struct Platform {
        _tray: TrayIcon,
        _hotkeys: GlobalHotKeyManager,
        hotkey_id: u32,
        open_id: tray_icon::menu::MenuId,
        quit_id: tray_icon::menu::MenuId,
        radio_item: CheckMenuItem,
        /// Événement nommé qu'une 2ᵉ instance déclenche pour afficher la fenêtre.
        show_event: HANDLE,
    }

    /// Instance unique. Renvoie false si Radio FX tourne déjà : si `signal`, on lui
    /// demande alors d'afficher sa fenêtre, et cette instance doit s'arrêter.
    pub fn claim_single_instance(signal: bool) -> bool {
        let name = wide(MUTEX_NAME);
        // SAFETY : appels Win32 avec des chaînes UTF-16 terminées par un zéro.
        // Si on obtient le mutex, il reste ouvert jusqu'à la fin du processus.
        unsafe {
            let mutex = CreateMutexW(null(), 0, name.as_ptr());
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return true;
            }
            // Pas à nous : on rend ce handle pour ne pas garder le mutex en vie.
            if !mutex.is_null() {
                CloseHandle(mutex);
            }
            if !signal {
                return false;
            }
            let ev = OpenEventW(EVENT_MODIFY_STATE, 0, wide(SHOW_EVENT_NAME).as_ptr());
            if !ev.is_null() {
                SetEvent(ev);
            }
        }
        false
    }

    impl Platform {
        pub fn new(radio_on: bool) -> Result<Self, String> {
            let open = MenuItem::new("Open Radio FX", true, None);
            let radio_item = CheckMenuItem::new("Radio sound", true, radio_on, None);
            let quit = MenuItem::new("Quit", true, None);
            let menu = Menu::with_items(&[&open, &radio_item, &PredefinedMenuItem::separator(), &quit])
                .map_err(|e| e.to_string())?;

            let (rgba, size) = crate::icon::rgba(32);
            let icon = Icon::from_rgba(rgba, size, size).map_err(|e| e.to_string())?;
            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Radio FX")
                .with_icon(icon)
                .with_menu_on_left_click(false)
                .build()
                .map_err(|e| e.to_string())?;

            let hotkeys = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
            let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyR);
            // Si le raccourci est déjà pris par une autre app, on continue sans.
            let _ = hotkeys.register(hotkey);

            // SAFETY : chaîne UTF-16 terminée par un zéro ; événement à réarmement auto.
            let show_event = unsafe { CreateEventW(null(), 0, 0, wide(SHOW_EVENT_NAME).as_ptr()) };

            Ok(Self {
                _tray: tray,
                _hotkeys: hotkeys,
                hotkey_id: hotkey.id(),
                open_id: open.id().clone(),
                quit_id: quit.id().clone(),
                radio_item,
                show_event,
            })
        }

        pub fn set_radio_checked(&self, on: bool) {
            if self.radio_item.is_checked() != on {
                self.radio_item.set_checked(on);
            }
        }

        /// Événements en attente, sans bloquer. Les messages Windows sont pompés par
        /// la boucle de la fenêtre quand elle est ouverte, ou par `wait`.
        pub fn poll(&self) -> Option<PlatformEvent> {
            if let Ok(e) = MenuEvent::receiver().try_recv() {
                if e.id == self.open_id {
                    return Some(PlatformEvent::Show);
                }
                if e.id == self.quit_id {
                    return Some(PlatformEvent::Quit);
                }
                if e.id == *self.radio_item.id() {
                    return Some(PlatformEvent::ToggleRadio);
                }
            }
            while let Ok(e) = TrayIconEvent::receiver().try_recv() {
                let open = matches!(
                    e,
                    TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
                        | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
                );
                if open {
                    return Some(PlatformEvent::Show);
                }
            }
            while let Ok(e) = GlobalHotKeyEvent::receiver().try_recv() {
                if e.id == self.hotkey_id && e.state == HotKeyState::Pressed {
                    return Some(PlatformEvent::ToggleRadio);
                }
            }
            // SAFETY : handle valide ou nul ; WaitForSingleObject accepte un délai nul.
            if !self.show_event.is_null() && unsafe { WaitForSingleObject(self.show_event, 0) } == WAIT_OBJECT_0 {
                return Some(PlatformEvent::Show);
            }
            None
        }

        /// Fenêtre fermée : attend le prochain événement, au plus `timeout_ms`, en
        /// pompant les messages Windows (nécessaires à l'icône de notification et
        /// au raccourci). None si le délai est écoulé sans événement.
        /// Ne consomme presque rien : le thread dort tant qu'il ne se passe rien.
        pub fn wait(&self, timeout_ms: u32) -> Option<PlatformEvent> {
            if let Some(e) = self.poll() {
                return Some(e);
            }
            let handles = [self.show_event];
            let count = if self.show_event.is_null() { 0 } else { 1 };
            // SAFETY : tableau de `count` handles valides ; MSG est une simple
            // structure C, initialisée à zéro puis remplie par PeekMessageW.
            unsafe {
                MsgWaitForMultipleObjects(count, handles.as_ptr(), 0, timeout_ms, QS_ALLINPUT);
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            self.poll()
        }
    }

    /// Rend à Windows la mémoire que le processus n'utilise plus (pages du rendu
    /// graphique, polices…). Les pages encore utiles reviennent d'elles-mêmes.
    pub fn trim_memory() {
        // SAFETY : GetCurrentProcess renvoie un pseudo-handle toujours valide.
        unsafe {
            K32EmptyWorkingSet(GetCurrentProcess());
        }
    }

    /// Coins arrondis de Windows 11 et fond flou « acrylique » (calculé par le
    /// compositeur de Windows : rien de plus à charge pour l'app). Renvoie true si
    /// le flou est actif.
    pub fn set_backdrop(window: &impl raw_window_handle::HasWindowHandle, blur: bool) -> bool {
        use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
        if let Ok(handle) = window.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(w) = handle.as_raw() {
                let preference = DWMWCP_ROUND;
                // SAFETY : HWND valide fourni par la fenêtre ; on passe un entier de 4 octets.
                unsafe {
                    DwmSetWindowAttribute(
                        w.hwnd.get() as _,
                        DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                        &preference as *const _ as *const core::ffi::c_void,
                        std::mem::size_of_val(&preference) as u32,
                    );
                }
            }
        }
        if blur {
            window_vibrancy::apply_acrylic(window, Some((11, 12, 14, 125))).is_ok()
        } else {
            let _ = window_vibrancy::clear_acrylic(window);
            false
        }
    }

    /// Lit le volume de la sortie par défaut toutes les 500 ms (pour la loudness).
    pub fn spawn_volume_watcher(params: std::sync::Arc<crate::params::Params>) {
        use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
        use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
        use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};

        let _ = std::thread::Builder::new().name("volume".into()).spawn(move || {
            // SAFETY : initialisation COM de ce thread, puis appels COM classiques sur
            // des interfaces obtenues de Windows (comptage de références géré par `windows`).
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let enumerator: Option<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    // Rien à lire tant que la loudness est coupée.
                    if !params.loudness.load(std::sync::atomic::Ordering::Relaxed) {
                        continue;
                    }
                    let db = enumerator.as_ref().and_then(|e| {
                        // La sortie par défaut peut changer : on la redemande à chaque fois.
                        let device = e.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
                        let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
                        if volume.GetMute().map(|m| m.as_bool()).unwrap_or(false) {
                            return Some(-60.0);
                        }
                        volume.GetMasterVolumeLevel().ok()
                    });
                    params.system_volume_db.set(db.unwrap_or(0.0));
                }
            }
        });
    }

    fn run_key(write: bool) -> std::io::Result<RegKey> {
        let flags = if write { KEY_READ | KEY_WRITE } else { KEY_READ };
        RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, flags)
    }

    pub fn autostart_enabled() -> bool {
        run_key(false)
            .and_then(|k| k.get_value::<String, _>(RUN_VALUE))
            .is_ok()
    }

    pub fn set_autostart(on: bool) -> Result<(), String> {
        let key = run_key(true).map_err(|e| e.to_string())?;
        if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            key.set_value(RUN_VALUE, &format!("\"{}\" --tray", exe.display()))
                .map_err(|e| e.to_string())
        } else {
            match key.delete_value(RUN_VALUE) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            }
        }
    }
}

#[cfg(not(windows))]
mod fallback {
    use super::PlatformEvent;

    pub const SUPPORTS_TRAY: bool = false;

    pub struct Platform;

    pub fn claim_single_instance(_signal: bool) -> bool {
        true
    }

    impl Platform {
        pub fn new(_radio_on: bool) -> Result<Self, String> {
            Ok(Self)
        }
        pub fn set_radio_checked(&self, _on: bool) {}
        pub fn poll(&self) -> Option<PlatformEvent> {
            None
        }
        pub fn wait(&self, _timeout_ms: u32) -> Option<PlatformEvent> {
            Some(PlatformEvent::Quit)
        }
    }

    pub fn trim_memory() {}

    pub fn spawn_volume_watcher(_params: std::sync::Arc<crate::params::Params>) {}

    pub fn set_backdrop<W>(_window: &W, _blur: bool) -> bool {
        false
    }

    pub fn autostart_enabled() -> bool {
        false
    }

    pub fn set_autostart(_on: bool) -> Result<(), String> {
        Err("Windows only.".into())
    }
}
