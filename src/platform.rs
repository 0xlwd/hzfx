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

    /// Radio FX tourne-t-il (le vrai, pas le processus de secours) ? On regarde son
    /// événement et pas le mutex : l'ouvrir ne peut pas empêcher l'app de démarrer.
    pub fn main_instance_running() -> bool {
        // SAFETY : nom UTF-16 terminé par un zéro, handle refermé aussitôt.
        unsafe {
            let ev = OpenEventW(EVENT_MODIFY_STATE, 0, wide(SHOW_EVENT_NAME).as_ptr());
            if ev.is_null() {
                return false;
            }
            CloseHandle(ev);
            true
        }
    }

    // --- Événements de l'icône, du menu et du raccourci ------------------------
    //
    // Avec la fenêtre ouverte, la boucle de la fenêtre dort tant qu'il ne lui
    // arrive rien : un clic sur « Quit » dans le menu n'était vu qu'au prochain
    // survol de la fenêtre. Les événements passent donc par des gestionnaires qui
    // les rangent dans nos files, puis réveillent la fenêtre.

    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Mutex, OnceLock};

    type Waker = Box<dyn Fn() + Send + Sync>;

    struct Queues {
        menu: (Mutex<Sender<MenuEvent>>, Mutex<Receiver<MenuEvent>>),
        tray: (Mutex<Sender<TrayIconEvent>>, Mutex<Receiver<TrayIconEvent>>),
        hotkey: (Mutex<Sender<GlobalHotKeyEvent>>, Mutex<Receiver<GlobalHotKeyEvent>>),
        waker: Mutex<Option<Waker>>,
    }

    fn queues() -> &'static Queues {
        static QUEUES: OnceLock<Queues> = OnceLock::new();
        fn pair<T>() -> (Mutex<Sender<T>>, Mutex<Receiver<T>>) {
            let (tx, rx) = channel();
            (Mutex::new(tx), Mutex::new(rx))
        }
        QUEUES.get_or_init(|| {
            Queues {
                menu: pair(),
                tray: pair(),
                hotkey: pair(),
                waker: Mutex::new(None),
            }
        })
    }

    fn wake() {
        if let Ok(waker) = queues().waker.lock()
            && let Some(w) = waker.as_ref()
        {
            w();
        }
    }

    /// Fonction qui réveille la fenêtre (None quand elle se ferme).
    pub fn set_waker(waker: Option<Waker>) {
        if let Ok(mut w) = queues().waker.lock() {
            *w = waker;
        }
    }

    fn install_event_handlers() {
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(|e: MenuEvent| {
            if let Ok(tx) = queues().menu.0.lock() {
                let _ = tx.send(e);
            }
            wake();
        })));
        TrayIconEvent::set_event_handler(Some(|e: TrayIconEvent| {
            if let Ok(tx) = queues().tray.0.lock() {
                let _ = tx.send(e);
            }
            wake();
        }));
        GlobalHotKeyEvent::set_event_handler(Some(|e: GlobalHotKeyEvent| {
            if let Ok(tx) = queues().hotkey.0.lock() {
                let _ = tx.send(e);
            }
            wake();
        }));
    }

    fn try_recv<T>(rx: &Mutex<Receiver<T>>) -> Option<T> {
        rx.lock().ok()?.try_recv().ok()
    }

    impl Platform {
        pub fn new(radio_on: bool) -> Result<Self, String> {
            install_event_handlers();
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
            let q = queues();
            if let Some(e) = try_recv(&q.menu.1) {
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
            while let Some(e) = try_recv(&q.tray.1) {
                let open = matches!(
                    e,
                    TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
                        | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
                );
                if open {
                    return Some(PlatformEvent::Show);
                }
            }
            while let Some(e) = try_recv(&q.hotkey.1) {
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

    // --- Boutons de lecture dans l'aperçu de la barre des tâches ---------------

    use crate::icon::Glyph;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList, THBF_ENABLED, THBN_CLICKED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{HICON, WNDPROC};

    /// Procédure de fenêtre d'origine (celle de winit), appelée pour tout le reste.
    static THUMB_OLD_PROC: AtomicIsize = AtomicIsize::new(0);
    /// Dernier bouton cliqué (0 = aucun).
    static THUMB_CLICK: AtomicU32 = AtomicU32::new(0);
    const THUMB_PREV: u32 = 1;
    const THUMB_PLAY: u32 = 2;
    const THUMB_NEXT: u32 = 3;

    /// Précédent / lecture-pause / suivant sous l'aperçu de la fenêtre, quand on
    /// survole son icône dans la barre des tâches.
    pub struct ThumbBar {
        hwnd: isize,
        taskbar: Option<ITaskbarList3>,
        /// Précédent, lecture, pause, suivant.
        icons: Vec<HICON>,
        added: bool,
        playing: Option<bool>,
        attempts: u32,
        next_try: Option<Instant>,
    }

    impl ThumbBar {
        pub fn new() -> Self {
            Self { hwnd: 0, taskbar: None, icons: Vec::new(), added: false, playing: None, attempts: 0, next_try: None }
        }

        /// À appeler à chaque image : installe les boutons sur la fenêtre (elle
        /// change à chaque réouverture) et tient l'icône lecture/pause à jour.
        pub fn update(&mut self, window: &impl raw_window_handle::HasWindowHandle, playing: bool) {
            let Ok(handle) = window.window_handle() else { return };
            let raw_window_handle::RawWindowHandle::Win32(w) = handle.as_raw() else { return };
            let hwnd = w.hwnd.get();
            if hwnd != self.hwnd {
                self.hwnd = hwnd;
                self.added = false;
                self.playing = None;
                self.attempts = 0;
                self.next_try = None;
                // SAFETY : HWND valide de notre fenêtre ; voir `subclass`.
                unsafe { subclass(HWND(hwnd as _)) };
            }
            if !self.added {
                // La barre des tâches peut ne pas être prête juste après la création
                // de la fenêtre : on réessaie quelques fois.
                let now = Instant::now();
                if self.attempts >= 20 || self.next_try.is_some_and(|t| now < t) {
                    return;
                }
                self.attempts += 1;
                self.next_try = Some(now + Duration::from_millis(500));
                self.added = self.add_buttons(playing).is_some();
                if self.added {
                    self.playing = Some(playing);
                }
                return;
            }
            if self.playing != Some(playing)
                && let Some(taskbar) = &self.taskbar
            {
                let button = self.play_button(playing);
                // SAFETY : appel COM sur notre fenêtre avec un tableau valide.
                if unsafe { taskbar.ThumbBarUpdateButtons(HWND(self.hwnd as _), &[button]) }.is_ok() {
                    self.playing = Some(playing);
                }
            }
        }

        fn add_buttons(&mut self, playing: bool) -> Option<()> {
            use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
            // SAFETY : COM est déjà initialisé par winit sur ce thread (l'appel est
            // alors sans effet) ; les autres appels portent sur des objets valides.
            unsafe {
                if self.taskbar.is_none() {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    let taskbar: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok()?;
                    taskbar.HrInit().ok()?;
                    self.taskbar = Some(taskbar);
                }
                if self.icons.is_empty() {
                    let size = small_icon_size();
                    for glyph in [Glyph::Previous, Glyph::Play, Glyph::Pause, Glyph::Next] {
                        self.icons.push(make_icon(glyph, size)?);
                    }
                }
                let buttons = [
                    button(THUMB_PREV, self.icons[0], "Previous"),
                    self.play_button(playing),
                    button(THUMB_NEXT, self.icons[3], "Next"),
                ];
                self.taskbar.as_ref()?.ThumbBarAddButtons(HWND(self.hwnd as _), &buttons).ok()
            }
        }

        fn play_button(&self, playing: bool) -> THUMBBUTTON {
            if playing { button(THUMB_PLAY, self.icons[2], "Pause") } else { button(THUMB_PLAY, self.icons[1], "Play") }
        }
    }

    impl Drop for ThumbBar {
        fn drop(&mut self) {
            for icon in self.icons.drain(..) {
                // SAFETY : icônes créées par nous et plus utilisées.
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyIcon(icon) };
            }
        }
    }

    /// Bouton de l'aperçu cliqué depuis la dernière fois, s'il y en a un.
    pub fn take_thumb_click() -> Option<crate::media::MediaCommand> {
        use crate::media::MediaCommand;
        match THUMB_CLICK.swap(0, Ordering::Relaxed) {
            THUMB_PREV => Some(MediaCommand::Previous),
            THUMB_PLAY => Some(MediaCommand::PlayPause),
            THUMB_NEXT => Some(MediaCommand::Next),
            _ => None,
        }
    }

    fn button(id: u32, icon: HICON, tip: &str) -> THUMBBUTTON {
        let mut sz_tip = [0u16; 260];
        for (dst, src) in sz_tip.iter_mut().zip(tip.encode_utf16().take(259)) {
            *dst = src;
        }
        THUMBBUTTON { dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS, iId: id, iBitmap: 0, hIcon: icon, szTip: sz_tip, dwFlags: THBF_ENABLED }
    }

    fn small_icon_size() -> u32 {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};
        // SAFETY : simple lecture d'une métrique système.
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
        size.clamp(16, 64) as u32
    }

    /// Icône Windows à partir d'un pictogramme RGBA.
    ///
    /// # Safety
    /// Appels GDI/USER classiques ; les bitmaps intermédiaires sont libérés.
    unsafe fn make_icon(glyph: Glyph, size: u32) -> Option<HICON> {
        use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
        use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};
        let bgra: Vec<u8> = crate::icon::glyph_rgba(glyph, size).chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
        // Masque 1 bit tout à zéro : c'est l'alpha de l'image couleur qui compte.
        let mask_bits = vec![0u8; (size.div_ceil(16) * 2 * size) as usize];
        unsafe {
            let color = CreateBitmap(size as i32, size as i32, 1, 32, Some(bgra.as_ptr().cast()));
            let mask = CreateBitmap(size as i32, size as i32, 1, 1, Some(mask_bits.as_ptr().cast()));
            let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
            let icon = CreateIconIndirect(&info).ok();
            let _ = DeleteObject(color.into());
            let _ = DeleteObject(mask.into());
            icon
        }
    }

    /// Minuterie des animations pendant qu'on déplace ou redimensionne la fenêtre.
    const MOVE_TIMER: usize = 0x5246;

    /// Intercepte les clics sur les boutons de l'aperçu (WM_COMMAND / THBN_CLICKED)
    /// et laisse tout le reste à la procédure de fenêtre de winit.
    ///
    /// Pendant un déplacement, Windows garde la main et la boucle de l'app est
    /// bloquée : ses images programmées n'arrivent plus, et l'animation n'avance que
    /// quand la souris bouge. Les minuteries de Windows, elles, continuent : on s'en
    /// sert pour redessiner, seulement le temps du déplacement.
    ///
    /// # Safety
    /// `hwnd` doit être une fenêtre valide de ce processus.
    unsafe fn subclass(hwnd: HWND) {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowLongPtrW, GWLP_WNDPROC};
        let ours = thumb_proc as usize as isize;
        let old = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours) };
        // Jamais notre propre procédure comme « ancienne » : ce serait une boucle.
        if old != 0 && old != ours {
            THUMB_OLD_PROC.store(old, Ordering::Relaxed);
        }
    }

    unsafe extern "system" fn thumb_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        use windows::Win32::Graphics::Gdi::InvalidateRect;
        use windows::Win32::UI::WindowsAndMessaging::{
            CallWindowProcW, DefWindowProcW, KillTimer, SetTimer, WM_COMMAND, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_TIMER,
        };
        // SAFETY : `hwnd` est la fenêtre qui reçoit ce message.
        unsafe {
            match msg {
                // 10 ms demandées : Windows arrondit à environ 60 images par seconde.
                WM_ENTERSIZEMOVE => {
                    SetTimer(Some(hwnd), MOVE_TIMER, 10, None);
                }
                WM_EXITSIZEMOVE => {
                    let _ = KillTimer(Some(hwnd), MOVE_TIMER);
                }
                WM_TIMER if wparam.0 == MOVE_TIMER => {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        if msg == WM_COMMAND && ((wparam.0 >> 16) & 0xffff) as u32 == THBN_CLICKED {
            THUMB_CLICK.store((wparam.0 & 0xffff) as u32, Ordering::Relaxed);
            return LRESULT(0);
        }
        let old = THUMB_OLD_PROC.load(Ordering::Relaxed);
        // SAFETY : `old` est la procédure d'origine de la fenêtre (non nulle,
        // vérifié dans `subclass`) ; sinon, traitement par défaut.
        unsafe {
            if old == 0 {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let old: WNDPROC = std::mem::transmute::<isize, WNDPROC>(old);
            CallWindowProcW(old, hwnd, msg, wparam, lparam)
        }
    }

    // --- Extinction du PC ------------------------------------------------------
    //
    // Windows prévient les fenêtres, puis arrête les programmes sans attendre.
    // Fenêtre fermée, Radio FX n'en a pas à lui : on en garde une, cachée, juste
    // pour ce message. Pas une fenêtre « message-only » : elles ne le reçoivent pas.

    static ON_SESSION_END: OnceLock<fn()> = OnceLock::new();

    /// Appelle `on_end` quand Windows s'éteint, redémarre ou ferme la session.
    /// Renvoie la fenêtre cachée (0 si elle n'a pas pu être créée).
    pub fn spawn_shutdown_watcher(on_end: fn()) -> isize {
        use windows_sys::Win32::System::Threading::SetProcessShutdownParameters;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, GetMessageW, SetWindowLongPtrW, GWLP_WNDPROC, WS_EX_TOOLWINDOW, WS_POPUP,
        };
        let _ = ON_SESSION_END.set(on_end);
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new().name("shutdown".into()).spawn(move || {
            // SAFETY : fenêtre d'une classe standard, créée et gérée par ce thread.
            unsafe {
                // Prévenu avant les autres programmes (0x3FF : les premiers) : l'app
                // de musique tourne encore, on peut lui remettre son volume.
                SetProcessShutdownParameters(0x3FF, 0);
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    wide("STATIC").as_ptr(),
                    wide("Radio FX").as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                );
                if !hwnd.is_null() {
                    let ours = shutdown_proc
                        as unsafe extern "system" fn(windows_sys::Win32::Foundation::HWND, u32, usize, isize) -> isize;
                    SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours as usize as isize);
                }
                let _ = tx.send(hwnd as isize);
                let mut msg: MSG = std::mem::zeroed();
                while !hwnd.is_null() && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });
        if spawned.is_err() {
            return 0;
        }
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap_or(0)
    }

    unsafe extern "system" fn shutdown_proc(
        hwnd: windows_sys::Win32::Foundation::HWND,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        use windows_sys::Win32::UI::WindowsAndMessaging::{DefWindowProcW, WM_ENDSESSION, WM_QUERYENDSESSION};
        match msg {
            // On ne s'oppose jamais à l'extinction.
            WM_QUERYENDSESSION => 1,
            WM_ENDSESSION => {
                // 0 : l'extinction a été annulée, on continue normalement.
                if wparam != 0
                    && let Some(on_end) = ON_SESSION_END.get()
                {
                    on_end();
                }
                0
            }
            // SAFETY : mêmes arguments que ceux reçus de Windows.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::{AtomicU32, Ordering};
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_ENDSESSION, WM_QUERYENDSESSION};

        #[test]
        fn shutdown_is_noticed_and_never_blocked() {
            static CALLS: AtomicU32 = AtomicU32::new(0);
            let hwnd = spawn_shutdown_watcher(|| {
                CALLS.fetch_add(1, Ordering::SeqCst);
            });
            assert_ne!(hwnd, 0);
            // SAFETY : fenêtre valide, gardée en vie par son thread.
            let send = |msg, wparam| unsafe { SendMessageW(hwnd as _, msg, wparam, 0) };
            assert_eq!(send(WM_QUERYENDSESSION, 0), 1);
            send(WM_ENDSESSION, 0);
            assert_eq!(CALLS.load(Ordering::SeqCst), 0, "extinction annulée");
            send(WM_ENDSESSION, 1);
            assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn animations_keep_a_timer_only_while_the_window_moves() {
            use windows::Win32::UI::WindowsAndMessaging::{WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_TIMER};
            use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
            // SAFETY : fenêtre cachée créée, utilisée et détruite par ce thread.
            unsafe {
                let raw = CreateWindowExW(0, wide("STATIC").as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), null_mut(), null());
                assert!(!raw.is_null());
                let ticks = || {
                    let mut n = 0;
                    for _ in 0..20 {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        let mut msg: MSG = std::mem::zeroed();
                        while PeekMessageW(&mut msg, raw, WM_TIMER, WM_TIMER, PM_REMOVE) != 0 {
                            n += (msg.wParam == MOVE_TIMER) as u32;
                        }
                    }
                    n
                };
                let send = |msg| thumb_proc(HWND(raw as _), msg, WPARAM(0), LPARAM(0));
                assert_eq!(ticks(), 0);
                send(WM_ENTERSIZEMOVE);
                assert!(ticks() >= 5, "la minuterie doit tourner pendant le déplacement");
                send(WM_EXITSIZEMOVE);
                assert_eq!(ticks(), 0);
                DestroyWindow(raw);
            }
        }
    }

    /// Termine le processus tout de suite, sans décharger les bibliothèques une à
    /// une. À n'appeler qu'une fois tout sauvé et arrêté.
    pub fn exit_now() -> ! {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY : termine notre propre processus ; rien ne reste à écrire.
        unsafe { TerminateProcess(GetCurrentProcess(), 0) };
        std::process::exit(0)
    }

    /// Heure locale (0 à 23).
    pub fn local_hour() -> Option<u8> {
        // SAFETY : GetLocalTime remplit simplement la structure passée.
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        Some(t.wHour as u8)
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

    pub fn set_waker(_waker: Option<Box<dyn Fn() + Send + Sync>>) {}

    /// Boutons de l'aperçu de la barre des tâches : Windows seulement.
    pub struct ThumbBar;

    impl ThumbBar {
        pub fn new() -> Self {
            Self
        }

        pub fn update<W>(&mut self, _window: &W, _playing: bool) {}
    }

    pub fn take_thumb_click() -> Option<crate::media::MediaCommand> {
        None
    }

    /// Heure locale (0 à 23).
    pub fn local_hour() -> Option<u8> {
        // SAFETY : time et localtime_r lisent l'heure et remplissent `tm`.
        unsafe {
            let now = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            (!libc::localtime_r(&now, &mut tm).is_null()).then_some(tm.tm_hour as u8)
        }
    }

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
