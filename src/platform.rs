//! System integration: system tray, launch with Windows, single instance. On other
//! systems, all of it is disabled.

/// What the user asked for from outside the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum PlatformEvent {
    /// Open the window (or bring it to the front).
    Show,
    /// Switch between Original and Radio.
    ToggleRadio,
    Quit,
}

#[cfg(windows)]
pub use windows_impl::*;

#[cfg(not(windows))]
pub use fallback::*;

#[cfg(windows)]
mod windows_impl {
    use super::PlatformEvent;
    use std::ptr::{null, null_mut};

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
    /// The app's former name: a new one would turn off "Launch with Windows".
    const RUN_VALUE: &str = "RadioFX";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub const SUPPORTS_TRAY: bool = true;

    pub struct Platform {
        tray: TrayIcon,
        open_id: tray_icon::menu::MenuId,
        quit_id: tray_icon::menu::MenuId,
        radio_item: CheckMenuItem,
        /// Named event that a 2nd instance triggers to show the window.
        show_event: HANDLE,
    }

    /// Single instance. Returns false if HzFX is already running: with `signal`, it is
    /// then asked to show its window, and this instance must stop.
    pub fn claim_single_instance(signal: bool) -> bool {
        let name = wide(MUTEX_NAME);
        // SAFETY: Win32 calls with null-terminated UTF-16 strings.
        // If we get the mutex, it stays open until the process ends.
        unsafe {
            let mutex = CreateMutexW(null(), 0, name.as_ptr());
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return true;
            }
            // Not ours: give this handle back, so it doesn't keep the mutex alive.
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

    /// Is HzFX running (the real one, not the helper process)? This checks its event and
    /// not the mutex: opening it can't keep the app from starting.
    pub fn main_instance_running() -> bool {
        // SAFETY: null-terminated UTF-16 name, handle closed right away.
        unsafe {
            let ev = OpenEventW(EVENT_MODIFY_STATE, 0, wide(SHOW_EVENT_NAME).as_ptr());
            if ev.is_null() {
                return false;
            }
            CloseHandle(ev);
            true
        }
    }

    // --- Tray icon and menu events ----------------------------------------------
    //
    // With the window open, the window's loop sleeps as long as nothing happens to
    // it: a click on "Quit" in the menu was only seen the next time the mouse
    // went over the window. So events go through handlers that put them in our
    // queues, then wake the window up.

    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Mutex, OnceLock};

    type Waker = Box<dyn Fn() + Send + Sync>;

    struct Queues {
        menu: (Mutex<Sender<MenuEvent>>, Mutex<Receiver<MenuEvent>>),
        tray: (Mutex<Sender<TrayIconEvent>>, Mutex<Receiver<TrayIconEvent>>),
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

    /// Function that wakes the window up (None when it closes).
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
    }

    fn try_recv<T>(rx: &Mutex<Receiver<T>>) -> Option<T> {
        rx.lock().ok()?.try_recv().ok()
    }

    impl Platform {
        pub fn new(radio_on: bool) -> Result<Self, String> {
            install_event_handlers();
            let open = MenuItem::new("Open HzFX", true, None);
            let radio_item = CheckMenuItem::new("Radio sound", true, radio_on, None);
            let quit = MenuItem::new("Quit", true, None);
            let menu = Menu::with_items(&[&open, &radio_item, &PredefinedMenuItem::separator(), &quit])
                .map_err(|e| e.to_string())?;

            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("HzFX")
                .with_menu_on_left_click(false)
                .build()
                .map_err(|e| e.to_string())?;

            // SAFETY: null-terminated UTF-16 string; auto-reset event.
            let show_event = unsafe { CreateEventW(null(), 0, 0, wide(SHOW_EVENT_NAME).as_ptr()) };

            Ok(Self {
                tray,
                open_id: open.id().clone(),
                quit_id: quit.id().clone(),
                radio_item,
                show_event,
            })
        }

        /// Icon in the system tray, in the color of the accent.
        pub fn set_icon(&self, accent: usize) {
            let size = small_icon_size();
            let rgba = crate::icon::draw(size, crate::ui::icon_colors(accent));
            if let Ok(icon) = Icon::from_rgba(rgba, size, size) {
                let _ = self.tray.set_icon(Some(icon));
            }
        }

        pub fn set_radio_checked(&self, on: bool) {
            if self.radio_item.is_checked() != on {
                self.radio_item.set_checked(on);
            }
        }

        /// Pending events, without blocking. Windows messages are pumped by the
        /// window's loop when it is open, or by `wait`.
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
            // SAFETY: valid or null handle; WaitForSingleObject accepts a zero timeout.
            if !self.show_event.is_null() && unsafe { WaitForSingleObject(self.show_event, 0) } == WAIT_OBJECT_0 {
                return Some(PlatformEvent::Show);
            }
            None
        }

        /// Window closed: waits for the next event, `timeout_ms` at most, while pumping
        /// Windows messages (needed by the tray icon). None if the time runs out
        /// without an event.
        /// Uses almost nothing: the thread sleeps as long as nothing happens.
        pub fn wait(&self, timeout_ms: u32) -> Option<PlatformEvent> {
            if let Some(e) = self.poll() {
                return Some(e);
            }
            let handles = [self.show_event];
            let count = if self.show_event.is_null() { 0 } else { 1 };
            // SAFETY: array of `count` valid handles; MSG is a plain C struct,
            // zero-initialized then filled by PeekMessageW.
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

    /// Gives back to Windows the memory the process no longer uses (rendering pages,
    /// fonts…). Pages that are still needed come back on their own.
    pub fn trim_memory() {
        // SAFETY: GetCurrentProcess returns a pseudo-handle that is always valid.
        unsafe {
            K32EmptyWorkingSet(GetCurrentProcess());
        }
    }

    /// Windows 11 rounded corners and "acrylic" blurred background (computed by the
    /// Windows compositor: no extra work for the app). Returns true if the blur is
    /// active.
    pub fn set_backdrop(window: &impl raw_window_handle::HasWindowHandle, blur: bool) -> bool {
        use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
        if let Ok(handle) = window.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(w) = handle.as_raw() {
                let preference = DWMWCP_ROUND;
                // SAFETY: valid HWND provided by the window; a 4-byte integer is passed.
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

    // --- Playback buttons in the taskbar preview -------------------------------

    use crate::icon::Glyph;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList, THBF_ENABLED, THBN_CLICKED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{HICON, WNDPROC};

    /// Original window procedure (winit's), called for everything else.
    static THUMB_OLD_PROC: AtomicIsize = AtomicIsize::new(0);
    /// Last button clicked (0 = none).
    static THUMB_CLICK: AtomicU32 = AtomicU32::new(0);
    const THUMB_PREV: u32 = 1;
    const THUMB_PLAY: u32 = 2;
    const THUMB_NEXT: u32 = 3;

    /// Previous / play-pause / next under the window preview, shown when hovering its
    /// icon in the taskbar.
    pub struct ThumbBar {
        hwnd: isize,
        taskbar: Option<ITaskbarList3>,
        /// Previous, play, pause, next.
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

        /// To call on every frame: installs the buttons on the window (it changes each
        /// time it reopens) and keeps the play/pause icon up to date.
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
                // SAFETY: valid HWND of our window; see `subclass`.
                unsafe { subclass(HWND(hwnd as _)) };
            }
            if !self.added {
                // The taskbar may not be ready right after the window is created: try
                // a few times.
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
                // SAFETY: COM call on our window with a valid array.
                if unsafe { taskbar.ThumbBarUpdateButtons(HWND(self.hwnd as _), &[button]) }.is_ok() {
                    self.playing = Some(playing);
                }
            }
        }

        fn add_buttons(&mut self, playing: bool) -> Option<()> {
            use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
            // SAFETY: COM is already initialized by winit on this thread (the call then
            // has no effect); the other calls are on valid objects.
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
                        self.icons.push(make_icon(&crate::icon::glyph_rgba(glyph, size), size)?);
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
            destroy_icons(&mut self.icons);
        }
    }

    /// Preview button clicked since last time, if any.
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

    /// Icon of the window (taskbar, Alt+Tab) in the color of the accent. The exe and a
    /// shortcut keep the official one.
    pub struct WindowIcon {
        /// Window and accent of the current icons.
        shown: Option<(isize, usize)>,
        icons: Vec<HICON>,
    }

    impl WindowIcon {
        pub fn new() -> Self {
            Self { shown: None, icons: Vec::new() }
        }

        /// To call on every frame: does nothing as long as neither the window nor the
        /// accent changes.
        pub fn update(&mut self, window: &impl raw_window_handle::HasWindowHandle, accent: usize) {
            use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SendMessageW, ICON_BIG, ICON_SMALL, SM_CXICON, WM_SETICON};
            let Ok(handle) = window.window_handle() else { return };
            let raw_window_handle::RawWindowHandle::Win32(w) = handle.as_raw() else { return };
            let hwnd = w.hwnd.get();
            if self.shown == Some((hwnd, accent)) {
                return;
            }
            self.shown = Some((hwnd, accent));
            // SAFETY: simply reads a system metric.
            let large = unsafe { GetSystemMetrics(SM_CXICON) }.clamp(32, 256) as u32;
            let mut icons = Vec::new();
            for (kind, size) in [(ICON_BIG, large), (ICON_SMALL, small_icon_size())] {
                let rgba = crate::icon::draw(size, crate::ui::icon_colors(accent));
                // SAFETY: `rgba` holds size × size pixels; message to our own window. The
                // icon lives until the next change.
                unsafe {
                    if let Some(icon) = make_icon(&rgba, size) {
                        SendMessageW(HWND(hwnd as _), WM_SETICON, Some(WPARAM(kind as usize)), Some(LPARAM(icon.0 as isize)));
                        icons.push(icon);
                    }
                }
            }
            destroy_icons(&mut self.icons);
            self.icons = icons;
        }
    }

    impl Drop for WindowIcon {
        fn drop(&mut self) {
            destroy_icons(&mut self.icons);
        }
    }

    /// The icons must have been created by us and no longer be used.
    fn destroy_icons(icons: &mut Vec<HICON>) {
        for icon in icons.drain(..) {
            // SAFETY: see above.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyIcon(icon) };
        }
    }

    fn small_icon_size() -> u32 {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};
        // SAFETY: simply reads a system metric.
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
        size.clamp(16, 64) as u32
    }

    /// Windows icon from RGBA pixels.
    ///
    /// # Safety
    /// Standard GDI/USER calls; the intermediate bitmaps are freed.
    unsafe fn make_icon(rgba: &[u8], size: u32) -> Option<HICON> {
        use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
        use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};
        let bgra: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
        // All-zero 1-bit mask: the alpha of the color image is what counts.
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

    /// Timer for the animations while the window is moved or resized.
    const MOVE_TIMER: usize = 0x5246;

    /// Intercepts clicks on the preview buttons (WM_COMMAND / THBN_CLICKED) and leaves
    /// everything else to winit's window procedure.
    ///
    /// During a move, Windows keeps control and the app's loop is blocked: its
    /// scheduled frames no longer arrive, and the animation only advances when the
    /// mouse moves. Windows timers keep running, though: one is used to redraw, only
    /// for the length of the move.
    ///
    /// # Safety
    /// `hwnd` must be a valid window of this process.
    unsafe fn subclass(hwnd: HWND) {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowLongPtrW, GWLP_WNDPROC};
        let ours = thumb_proc as usize as isize;
        let old = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours) };
        // Never our own procedure as the "previous" one: that would be a loop.
        if old != 0 && old != ours {
            THUMB_OLD_PROC.store(old, Ordering::Relaxed);
        }
    }

    unsafe extern "system" fn thumb_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        use windows::Win32::Graphics::Gdi::InvalidateRect;
        use windows::Win32::UI::WindowsAndMessaging::{
            CallWindowProcW, DefWindowProcW, KillTimer, SetTimer, WM_COMMAND, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_TIMER,
        };
        // SAFETY: `hwnd` is the window receiving this message.
        unsafe {
            match msg {
                // 10 ms requested: Windows rounds it to about 60 frames per second.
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
        // SAFETY: `old` is the window's original procedure (non-null, checked in
        // `subclass`); otherwise, default handling.
        unsafe {
            if old == 0 {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let old: WNDPROC = std::mem::transmute::<isize, WNDPROC>(old);
            CallWindowProcW(old, hwnd, msg, wparam, lparam)
        }
    }

    // --- PC shutdown -----------------------------------------------------------
    //
    // Windows notifies windows, then stops programs without waiting. With its
    // window closed, HzFX has none of its own: a hidden one is kept just for this
    // message. Not a message-only window: those don't receive it.

    static ON_SESSION_END: OnceLock<fn()> = OnceLock::new();

    /// Calls `on_end` when Windows shuts down, restarts or closes the session.
    /// Returns the hidden window (0 if it couldn't be created).
    pub fn spawn_shutdown_watcher(on_end: fn()) -> isize {
        use windows_sys::Win32::System::Threading::SetProcessShutdownParameters;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, GetMessageW, SetWindowLongPtrW, GWLP_WNDPROC, WS_EX_TOOLWINDOW, WS_POPUP,
        };
        let _ = ON_SESSION_END.set(on_end);
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new().name("shutdown".into()).spawn(move || {
            // SAFETY: window of a standard class, created and handled by this thread.
            unsafe {
                // Notified before the other programs (0x3FF: the first ones): the
                // music app is still running, so its volume can be restored.
                SetProcessShutdownParameters(0x3FF, 0);
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    wide("STATIC").as_ptr(),
                    wide("HzFX").as_ptr(),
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
            // Never stand in the way of the shutdown.
            WM_QUERYENDSESSION => 1,
            WM_ENDSESSION => {
                // 0: the shutdown was canceled, carry on normally.
                if wparam != 0
                    && let Some(on_end) = ON_SESSION_END.get()
                {
                    on_end();
                }
                0
            }
            // SAFETY: same arguments as the ones received from Windows.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::{AtomicU32, Ordering};
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_ENDSESSION, WM_QUERYENDSESSION};

        #[test]
        fn the_startup_path_is_fixed_only_when_the_option_is_on() {
            const TEST_KEY: &str = r"Software\HzFX-test";
            let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(TEST_KEY).unwrap();
            let _ = key.delete_value("app");
            assert!(!fix_command(&key, "app", "new.exe").unwrap());
            assert!(key.get_value::<String, _>("app").is_err());
            key.set_value("app", &"old.exe").unwrap();
            assert!(fix_command(&key, "app", "new.exe").unwrap());
            assert_eq!(key.get_value::<String, _>("app").unwrap(), "new.exe");
            assert!(!fix_command(&key, "app", "new.exe").unwrap());
            let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey(TEST_KEY);
        }

        #[test]
        fn shutdown_is_noticed_and_never_blocked() {
            static CALLS: AtomicU32 = AtomicU32::new(0);
            let hwnd = spawn_shutdown_watcher(|| {
                CALLS.fetch_add(1, Ordering::SeqCst);
            });
            assert_ne!(hwnd, 0);
            // SAFETY: valid window, kept alive by its thread.
            let send = |msg, wparam| unsafe { SendMessageW(hwnd as _, msg, wparam, 0) };
            assert_eq!(send(WM_QUERYENDSESSION, 0), 1);
            send(WM_ENDSESSION, 0);
            assert_eq!(CALLS.load(Ordering::SeqCst), 0, "canceled shutdown");
            send(WM_ENDSESSION, 1);
            assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn animations_keep_a_timer_only_while_the_window_moves() {
            use windows::Win32::UI::WindowsAndMessaging::{WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_TIMER};
            use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
            // SAFETY: hidden window created, used and destroyed by this thread.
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
                assert!(ticks() >= 5, "the timer must run during the move");
                send(WM_EXITSIZEMOVE);
                assert_eq!(ticks(), 0);
                DestroyWindow(raw);
            }
        }
    }

    /// Ends the process right away, without unloading the libraries one by one. Only
    /// call it once everything is saved and stopped.
    pub fn exit_now() -> ! {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: ends our own process; nothing is left to write.
        unsafe { TerminateProcess(GetCurrentProcess(), 0) };
        std::process::exit(0)
    }

    /// Local hour (0 to 23).
    pub fn local_hour() -> Option<u8> {
        // SAFETY: GetLocalTime simply fills the struct it is given.
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        Some(t.wHour as u8)
    }

    /// Reads the volume of the default output every 500 ms (for the loudness).
    pub fn spawn_volume_watcher(params: std::sync::Arc<crate::params::Params>) {
        use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
        use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
        use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};

        let _ = std::thread::Builder::new().name("volume".into()).spawn(move || {
            // SAFETY: COM initialization of this thread, then standard COM calls on
            // interfaces obtained from Windows (reference counting handled by `windows`).
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let enumerator: Option<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    // Nothing to read while the loudness is off.
                    if !params.loudness.load(std::sync::atomic::Ordering::Relaxed) {
                        continue;
                    }
                    let db = enumerator.as_ref().and_then(|e| {
                        // The default output can change: ask for it every time.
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

    fn autostart_command() -> std::io::Result<String> {
        Ok(format!("\"{}\" --tray", std::env::current_exe()?.display()))
    }

    /// If the exe was renamed or moved, Windows would look for it in the old place at
    /// startup, without any message. Does nothing if "Launch with Windows" is off.
    pub fn fix_autostart_path() {
        let fixed = run_key(true).and_then(|key| fix_command(&key, RUN_VALUE, &autostart_command()?));
        if let Ok(true) = fixed {
            crate::crashlog::log("launch with Windows: path updated");
        }
    }

    /// Returns true if the command was there and had to be changed.
    fn fix_command(key: &RegKey, name: &str, command: &str) -> std::io::Result<bool> {
        match key.get_value::<String, _>(name) {
            Ok(current) if current != command => key.set_value(name, &command).map(|_| true),
            _ => Ok(false),
        }
    }

    pub fn set_autostart(on: bool) -> Result<(), String> {
        let key = run_key(true).map_err(|e| e.to_string())?;
        if on {
            let command = autostart_command().map_err(|e| e.to_string())?;
            key.set_value(RUN_VALUE, &command).map_err(|e| e.to_string())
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
        pub fn set_icon(&self, _accent: usize) {}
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

    /// Taskbar preview buttons: Windows only.
    pub struct ThumbBar;

    impl ThumbBar {
        pub fn new() -> Self {
            Self
        }

        pub fn update<W>(&mut self, _window: &W, _playing: bool) {}
    }

    /// Icon of the window in the taskbar: Windows only.
    pub struct WindowIcon;

    impl WindowIcon {
        pub fn new() -> Self {
            Self
        }

        pub fn update<W>(&mut self, _window: &W, _accent: usize) {}
    }

    pub fn take_thumb_click() -> Option<crate::media::MediaCommand> {
        None
    }

    /// Local hour (0 to 23).
    pub fn local_hour() -> Option<u8> {
        // SAFETY: time and localtime_r read the time and fill `tm`.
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

    pub fn fix_autostart_path() {}

    pub fn set_autostart(_on: bool) -> Result<(), String> {
        Err("Windows only.".into())
    }
}
