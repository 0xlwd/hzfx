//! Direct capture of a music app's sound (Spotify by default), without a virtual
//! cable (Windows 10 version 2004 and later). In the comments, "Spotify" stands
//! for the chosen app.
//!
//! Windows can capture the sound of a single application ("process loopback"). But
//! Spotify keeps playing in the headphones, so the original would be heard on top
//! of the radio version. Muting Spotify in the mixer doesn't work: the capture
//! happens after the app's volume, so it would be silent too.
//!
//! So Spotify's volume in the mixer is lowered to −60 dB (inaudible under the radio
//! version) and the capture is raised by the same amount: this is done in floating
//! point, so nothing is lost. The original volume is noted in a file, to be
//! restored even if the app crashes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    eConsole, eRender, ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient,
    IAudioClient, IAudioSessionControl, IAudioSessionControl2, AudioSessionStateExpired, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    IChannelAudioVolume, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, BLOB, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;

/// Capture rate (Windows converts from Spotify's own rate).
pub const RATE: u32 = 48_000;
/// Volume given to Spotify in the mixer: −60 dB with a floating point capture,
/// −30 dB with the 16-bit fallback (less headroom above the noise).
fn quiet_level(float: bool) -> f32 {
    if float { 0.001 } else { 0.03 }
}

/// A music app that HzFX can capture.
pub struct MusicApp {
    /// Id kept in the settings.
    pub id: &'static str,
    pub name: &'static str,
    /// Executable names (lowercase).
    exes: &'static [&'static str],
    /// Part of the id of its Windows media player (current song), if it has a
    /// readable one.
    pub media_key: &'static str,
}

/// Known music apps. The first one (Spotify) is the default.
pub const MUSIC_APPS: &[MusicApp] = &[
    MusicApp { id: "spotify", name: "Spotify", exes: &["spotify.exe"], media_key: "spotify" },
    MusicApp { id: "deezer", name: "Deezer", exes: &["deezer.exe"], media_key: "deezer" },
    MusicApp { id: "apple-music", name: "Apple Music", exes: &["applemusic.exe"], media_key: "applemusic" },
    MusicApp { id: "itunes", name: "iTunes", exes: &["itunes.exe"], media_key: "itunes" },
    MusicApp { id: "tidal", name: "TIDAL", exes: &["tidal.exe"], media_key: "tidal" },
    MusicApp { id: "amazon-music", name: "Amazon Music", exes: &["amazon music.exe", "amazonmusic.exe"], media_key: "amazon" },
    MusicApp { id: "qobuz", name: "Qobuz", exes: &["qobuz.exe"], media_key: "qobuz" },
    MusicApp {
        id: "youtube-music",
        name: "YouTube Music",
        exes: &["youtube music.exe", "youtube-music.exe", "youtube-music-desktop-app.exe", "ytmdesktop.exe"],
        media_key: "youtube",
    },
    MusicApp { id: "media-player", name: "Media Player", exes: &["microsoft.media.player.exe", "wmplayer.exe"], media_key: "zunemusic" },
    MusicApp { id: "foobar2000", name: "foobar2000", exes: &["foobar2000.exe"], media_key: "foobar" },
    MusicApp { id: "musicbee", name: "MusicBee", exes: &["musicbee.exe"], media_key: "musicbee" },
    MusicApp { id: "aimp", name: "AIMP", exes: &["aimp.exe"], media_key: "aimp" },
    MusicApp { id: "winamp", name: "Winamp", exes: &["winamp.exe"], media_key: "winamp" },
    MusicApp { id: "vlc", name: "VLC", exes: &["vlc.exe"], media_key: "vlc" },
];

/// The app with this `id`, else Spotify.
pub fn app_by_id(id: &str) -> &'static MusicApp {
    MUSIC_APPS.iter().find(|a| a.id == id).unwrap_or(&MUSIC_APPS[0])
}

/// The known music apps that are running right now.
pub fn running_apps() -> Vec<&'static MusicApp> {
    let snapshot = process_snapshot();
    MUSIC_APPS.iter().filter(|a| !app_processes(a, &snapshot).pids.is_empty()).collect()
}

/// Status shown in the settings (also useful in test reports).
#[derive(Clone, Debug, Default)]
pub struct DirectStatus {
    pub text: String,
    /// Peak of the raw capture (before compensation), in dBFS.
    pub raw_peak_db: f32,
    pub capturing: bool,
}

/// Running capture. Stopping it (drop) restores Spotify's volume.
pub struct DirectCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub status: Arc<Mutex<DirectStatus>>,
}

impl Drop for DirectCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Starts the capture. `on_audio` receives interleaved stereo blocks at `RATE`.
/// `failed` is set to true if the app closes or the capture breaks (the engine then
/// restarts on its own).
pub fn start(app: &'static MusicApp, mut on_audio: Box<dyn FnMut(&[f32]) + Send>, failed: Arc<AtomicBool>) -> DirectCapture {
    let stop = Arc::new(AtomicBool::new(false));
    let status = Arc::new(Mutex::new(DirectStatus { text: "Starting…".into(), raw_peak_db: -120.0, capturing: false }));
    let (thread_stop, thread_status) = (stop.clone(), status.clone());
    let thread = std::thread::Builder::new()
        .name("music-capture".into())
        .spawn(move || {
            set_marker(true);
            log(&format!("capture thread started ({})", app.name));
            // SAFETY: COM initialized for this thread, released at the end.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            // A panic here stops the capture, not the app (see Cargo.toml).
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(app, &mut *on_audio, &thread_stop, &thread_status)))
                .unwrap_or_else(|_| Err("Direct capture crashed (details in radio-fx.log).".into()));
            restore_volumes();
            match result {
                Ok(()) => log("capture stopped"),
                Err(e) => {
                    log(&format!("capture failed: {e}"));
                    set_status(&thread_status, |s| {
                        s.text = e;
                        s.capturing = false;
                    });
                    failed.store(true, Ordering::Relaxed);
                }
            }
            unsafe { CoUninitialize() };
            set_marker(false);
        })
        .ok();
    DirectCapture { stop, thread, status }
}

fn log(msg: &str) {
    crate::crashlog::log(&format!("direct: {msg}"));
}

/// File present during the capture: if it is still there at the next launch, the
/// app closed abruptly during a direct capture.
fn marker_path() -> Option<PathBuf> {
    crate::config::dir().map(|d| d.join("direct.running"))
}

fn set_marker(on: bool) {
    if let Some(p) = marker_path() {
        if on {
            let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
            let _ = std::fs::write(p, "");
        } else {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Did the app close abruptly during a direct capture? (Also clears the
/// marker.)
pub fn crashed_last_time() -> bool {
    let crashed = marker_path().is_some_and(|p| p.exists());
    if crashed {
        set_marker(false);
    }
    crashed
}

fn set_status(status: &Mutex<DirectStatus>, f: impl FnOnce(&mut DirectStatus)) {
    if let Ok(mut s) = status.lock() {
        f(&mut s);
    }
}

fn run(app: &'static MusicApp, on_audio: &mut dyn FnMut(&[f32]), stop: &AtomicBool, status: &Mutex<DirectStatus>) -> Result<(), String> {
    // 1. Wait for Spotify.
    let mut silence = SilenceClock::new();
    let mut last_look: Option<Instant> = None;
    let root = loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if last_look.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            last_look = Some(Instant::now());
            let procs = app_processes(app, &process_snapshot());
            if let Some(root) = procs.root {
                log(&format!("{} found: root pid {root}, all {:?}", app.name, procs.pids));
                break root;
            }
            set_status(status, |s| s.text = format!("Waiting for {}…", app.name));
        }
        // Silence in the meantime, so the output doesn't run dry.
        silence.feed(on_audio);
        std::thread::sleep(Duration::from_millis(20));
    };

    // A previous capture (older version, abrupt stop, update) may have left
    // Spotify lowered: restore its original volumes first, or it would be
    // lowered twice.
    if restore_pending() {
        restore_volumes();
    }

    // 2. Open the capture of its process tree.
    // SAFETY: COM / Win32 calls on objects created just above.
    let (client, format_float) = unsafe { open_loopback(root) }?;
    log(&format!("audio client ready ({})", if format_float { "float" } else { "16-bit" }));
    let capture: IAudioCaptureClient = unsafe { client.GetService() }.map_err(|e| format!("Capture service: {e}"))?;
    log("capture service ok");
    let event = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.map_err(|e| e.to_string())?;
    let _event_guard = HandleGuard(event);
    unsafe { client.SetEventHandle(event) }.map_err(|e| format!("Capture event: {e}"))?;
    log("event ok");
    unsafe { client.Start() }.map_err(|e| format!("Capture start: {e}"))?;
    log("capture started");

    // 3. Capture. The capture thread only drains the sound card: looking after Spotify
    // (processes, sessions, volumes), which can take tens of ms, runs alongside.
    // Otherwise the capture overflows and the sound crackles.
    let quiet = quiet_level(format_float);
    let shared = Shared::new();
    let result = std::thread::scope(|scope| {
        let watcher = scope.spawn(|| watch_app(app, root, quiet, &shared, stop, status));
        let r = capture_loop(app, &client, &capture, event, format_float, quiet, &shared, stop, on_audio);
        shared.done.store(true, Ordering::Relaxed);
        let _ = watcher.join();
        r
    });
    unsafe { client.Stop() }.ok();
    result
}

/// Sends clock-paced silence when Spotify sends nothing (paused, closed, not
/// started yet), as a virtual cable would: without it, the output runs dry and
/// counts a dropout every 10 ms.
struct SilenceClock {
    since: Option<Instant>,
    sent: u64,
    buf: Vec<f32>,
}

impl SilenceClock {
    fn new() -> Self {
        Self { since: None, sent: 0, buf: Vec::new() }
    }

    fn feed(&mut self, on_audio: &mut dyn FnMut(&[f32])) {
        let since = *self.since.get_or_insert_with(Instant::now);
        let due = (since.elapsed().as_secs_f64() * RATE as f64) as u64;
        let frames = due.saturating_sub(self.sent).min(RATE as u64 / 10);
        if frames > 0 {
            self.sent += frames;
            self.buf.clear();
            self.buf.resize(frames as usize * 2, 0.0);
            on_audio(&self.buf);
        }
    }

    fn reset(&mut self) {
        self.since = None;
        self.sent = 0;
    }
}

/// State shared between the capture and the Spotify watcher.
struct Shared {
    start: Instant,
    /// Since when (ms since `start`) Spotify has been lowered and checked; u64::MAX
    /// if it isn't.
    lowered_since_ms: AtomicU64,
    /// The capture asks for an immediate check.
    recheck: AtomicBool,
    /// Spotify closed: the capture stops.
    gone: AtomicBool,
    /// The capture is over: the watcher stops.
    done: AtomicBool,
    /// Raw peak since the last status update (bits of an f32 ≥ 0).
    peak_bits: AtomicU32,
}

const NOT_LOWERED: u64 = u64::MAX;

impl Shared {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            lowered_since_ms: AtomicU64::new(NOT_LOWERED),
            recheck: AtomicBool::new(true),
            gone: AtomicBool::new(false),
            done: AtomicBool::new(false),
            peak_bits: AtomicU32::new(0),
        }
    }

    fn now_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
}

/// Drains the sound card continuously and applies the compensation.
#[allow(clippy::too_many_arguments)]
fn capture_loop(
    app: &MusicApp,
    client: &IAudioClient,
    capture: &IAudioCaptureClient,
    event: HANDLE,
    format_float: bool,
    quiet: f32,
    shared: &Shared,
    stop: &AtomicBool,
    on_audio: &mut dyn FnMut(&[f32]),
) -> Result<(), String> {
    let ceiling = quiet * 2.0;
    let gain = 1.0 / quiet;
    let mut buf: Vec<f32> = Vec::with_capacity(RATE as usize);
    let mut first_packet_logged = false;
    let mut last_data = Instant::now();
    let mut silence = SilenceClock::new();
    while !stop.load(Ordering::Relaxed) {
        if shared.gone.load(Ordering::Relaxed) {
            unsafe { client.Stop() }.ok();
            return Err(format!("{} was closed. Waiting for it to come back…", app.name));
        }
        // SAFETY: bounded wait on our own event.
        if unsafe { WaitForSingleObject(event, 20) } != WAIT_OBJECT_0 {
            // Spotify paused: Windows sends nothing at all anymore. Send silence,
            // but only after 50 ms without data: a slightly late packet must not
            // cause a gap in the middle of the music.
            if last_data.elapsed() >= Duration::from_millis(50) {
                silence.feed(on_audio);
            }
            continue;
        }
        last_data = Instant::now();
        silence.reset();
        loop {
            let frames_ready = unsafe { capture.GetNextPacketSize() }.map_err(|e| format!("Capture: {e}"))?;
            if frames_ready == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }.map_err(|e| format!("Capture: {e}"))?;
            buf.clear();
            let n = frames as usize * 2;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                buf.resize(n, 0.0);
            } else if format_float {
                // SAFETY: Windows guarantees `frames` f32 stereo frames at this address
                // until ReleaseBuffer.
                let samples = unsafe { std::slice::from_raw_parts(data as *const f32, n) };
                buf.extend_from_slice(samples);
            } else {
                // SAFETY: same, in 16-bit integers.
                let samples = unsafe { std::slice::from_raw_parts(data as *const i16, n) };
                buf.extend(samples.iter().map(|&s| s as f32 / 32_768.0));
            }
            unsafe { capture.ReleaseBuffer(frames) }.map_err(|e| format!("Capture: {e}"))?;
            if !first_packet_logged {
                first_packet_logged = true;
                log(&format!("first packet: {frames} frames, flags 0x{flags:X}"));
            }
            // Data lost by Windows (capture not drained in time).
            if flags & 1 != 0 {
                log("capture discontinuity (data lost)");
            }

            let block_peak = buf.iter().fold(0f32, |m, s| m.max(s.abs()));
            shared.peak_bits.fetch_max(block_peak.to_bits(), Ordering::Relaxed);
            // For the song display: the captured app is really playing.
            // Threshold relative to its slider: at low volume, it still plays.
            if block_peak > 1e-6 * crate::params::app_volume().max(0.001) {
                crate::media::note_app_sound();
            }
            let since = shared.lowered_since_ms.load(Ordering::Relaxed);
            // For 150 ms after the volume is lowered, earlier sound is still on
            // its way: the compensation isn't active yet, nothing to watch.
            let settled = since != NOT_LOWERED && shared.now_ms().saturating_sub(since) >= 150;
            if block_peak > ceiling && settled {
                // Louder than possible once lowered: Spotify isn't lowered anymore
                // (new session, volume raised…). No compensation.
                log(&format!("capture louder than expected ({:.0} dBFS): compensation off", 20.0 * block_peak.log10()));
                shared.lowered_since_ms.store(NOT_LOWERED, Ordering::Relaxed);
                shared.recheck.store(true, Ordering::Relaxed);
            } else if settled {
                for s in &mut buf {
                    *s *= gain;
                }
            }
            if SESSION_ENDING.load(Ordering::Relaxed) {
                buf.fill(0.0);
            }
            on_audio(&buf);
        }
    }
    Ok(())
}

/// Watches Spotify: still running, still lowered, and the displayed status.
fn watch_app(app: &'static MusicApp, root: u32, quiet: f32, shared: &Shared, stop: &AtomicBool, status: &Mutex<DirectStatus>) {
    // SAFETY: COM initialized for this thread, released at the end.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut lowered = Lowered::NoSession;
    let mut sessions: Vec<Session> = Vec::new();
    let mut last_check: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) && !shared.done.load(Ordering::Relaxed) && !SESSION_ENDING.load(Ordering::SeqCst) {
        // Spotify is closing: restore its volumes right away, on its sessions
        // that have just expired. Once Spotify is closed, Windows would keep the
        // lowered volume for next time.
        if sessions.iter().any(Session::expired) {
            restore_app_on(app, &sessions);
            sessions.clear();
        }
        // "Main volume" fallback: Spotify's slider can raise it again, so check
        // more often.
        let interval = if lowered == Lowered::Master { 250 } else { 1_000 };
        let due = last_check.is_none_or(|t| t.elapsed() >= Duration::from_millis(interval));
        if shared.recheck.swap(false, Ordering::Relaxed) || due {
            last_check = Some(Instant::now());
            let procs = app_processes(app, &process_snapshot());
            if !procs.pids.contains(&root) {
                shared.gone.store(true, Ordering::Relaxed);
                break;
            }
            let (now, current) = lower_app_volume(app, &procs.pids, quiet);
            sessions = current;
            if now != lowered {
                log(&format!("{} volume: {now:?}", app.name));
            }
            lowered = now;
            if lowered == Lowered::NoSession {
                shared.lowered_since_ms.store(NOT_LOWERED, Ordering::Relaxed);
            } else if shared.lowered_since_ms.load(Ordering::Relaxed) == NOT_LOWERED {
                shared.lowered_since_ms.store(shared.now_ms(), Ordering::Relaxed);
            }
            if due {
                let peak = f32::from_bits(shared.peak_bits.swap(0, Ordering::Relaxed));
                let peak_db = 20.0 * peak.max(1e-9).log10();
                let quiet_db = 20.0 * quiet.log10();
                set_status(status, |s| {
                    s.capturing = true;
                    s.raw_peak_db = peak_db;
                    s.text = match lowered {
                        Lowered::NoSession => format!("Capturing {}. Its volume isn't lowered yet (play a song).", app.name),
                        Lowered::Channels => format!(
                            "Capturing {0}, lowered by {1:.0} dB through its channel levels. {0}'s own volume works normally.",
                            app.name, -quiet_db
                        ),
                        Lowered::Master => format!(
                            "Capturing {0}, lowered by {1:.0} dB through its main volume: use the Windows volume, not {0}'s.",
                            app.name, -quiet_db
                        ),
                    };
                });
            }
        }
        // The app's volume slider (its main volume, left alone when lowering
        // through the channels).
        let volume = if lowered == Lowered::Channels { app_slider(&sessions) } else { 1.0 };
        crate::params::set_app_volume(volume);
        std::thread::sleep(Duration::from_millis(20));
    }
    crate::params::set_app_volume(1.0);
    unsafe { CoUninitialize() };
}

/// Position of the app's volume slider: its main Windows volume (0 if muted).
/// Several sessions: the loudest one. None: 1.
fn app_slider(sessions: &[Session]) -> f32 {
    sessions
        .iter()
        .filter(|s| !s.expired())
        .map(|s| {
            // SAFETY: valid interface, kept along with the session.
            unsafe {
                let muted = s.master.GetMute().map(|m| m.as_bool()).unwrap_or(false);
                if muted { 0.0 } else { s.master.GetMasterVolume().unwrap_or(1.0) }
            }
        })
        .reduce(f32::max)
        .unwrap_or(1.0)
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        // SAFETY: handle created by us, closed only once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Activates an IAudioClient that captures process `pid` (and its children).
///
/// # Safety
/// COM calls; the thread must have initialized COM.
unsafe fn open_loopback(pid: u32) -> Result<(IAudioClient, bool), String> {
    #[windows::core::implement(IActivateAudioInterfaceCompletionHandler)]
    struct Handler(std::sync::mpsc::Sender<()>);

    impl IActivateAudioInterfaceCompletionHandler_Impl for Handler_Impl {
        fn ActivateCompleted(&self, _op: windows::core::Ref<'_, IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
            let _ = self.0.send(());
            Ok(())
        }
    }

    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // ManuallyDrop: the `windows` PROPVARIANT calls PropVariantClear when dropped,
    // which would free `params` (on the stack) with CoTaskMemFree. The result: heap
    // corruption, and the app closes at once.
    let prop = std::mem::ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: &mut params as *mut _ as *mut u8,
                    },
                },
            }),
        },
    });
    let (tx, rx) = std::sync::mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Handler(tx).into();
    log("activating process loopback");
    let operation = unsafe {
        ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*prop), &handler)
    }
    .map_err(|e| format!("Direct capture unavailable (Windows 10 2004 or newer needed): {e}"))?;
    rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "Direct capture: no answer from Windows.".to_string())?;
    log("activation completed");
    let mut result = windows::core::HRESULT::default();
    let mut iface: Option<windows::core::IUnknown> = None;
    log("GetActivateResult…");
    unsafe { operation.GetActivateResult(&mut result, &mut iface) }.map_err(|e| format!("Direct capture: {e}"))?;
    log(&format!("GetActivateResult ok, result 0x{:08X}, interface {}", result.0 as u32, iface.is_some()));
    result.ok().map_err(|e| format!("Direct capture: {e}"))?;
    let client: IAudioClient = iface.ok_or("Direct capture: no audio client.")?.cast().map_err(|e| e.to_string())?;
    log("IAudioClient ok");

    // 32-bit float first: with Spotify lowered by 60 dB, 16-bit integers would only
    // keep ~36 dB above the noise. In 16 bits (fallback), Spotify is only lowered by
    // 30 dB (see `quiet_level`).
    let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
    for float in [true, false] {
        let bits: u16 = if float { 32 } else { 16 };
        let format = WAVEFORMATEX {
            wFormatTag: if float { 3 } else { 1 },
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 2 * bits as u32 / 8,
            nBlockAlign: 2 * bits / 8,
            wBitsPerSample: bits,
            cbSize: 0,
        };
        log(&format!("Initialize ({bits}-bit)…"));
        // 100 ms of buffer (in units of 100 ns): some headroom if the capture is
        // served late. In event mode, it adds no latency.
        match unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &format, None) } {
            Ok(()) => {
                log("Initialize ok");
                return Ok((client, float));
            }
            Err(e) => log(&format!("Initialize refused: {e}")),
        }
    }
    Err("Direct capture: Windows refused the audio format.".into())
}

/// Running processes: (lowercase executable name, pid, parent pid).
fn process_snapshot() -> Vec<(String, u32, u32)> {
    let mut all = Vec::new();
    // SAFETY: process snapshot, walked through then closed.
    unsafe {
        if let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let _guard = HandleGuard(snapshot);
            let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut ok = Process32FirstW(snapshot, &mut entry).is_ok();
            while ok {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
                all.push((name, entry.th32ProcessID, entry.th32ParentProcessID));
                ok = Process32NextW(snapshot, &mut entry).is_ok();
            }
        }
    }
    all
}

struct AppProcesses {
    pids: Vec<u32>,
    /// The main process (its parent isn't one of the app's processes).
    root: Option<u32>,
}

fn app_processes(app: &MusicApp, snapshot: &[(String, u32, u32)]) -> AppProcesses {
    let mine: Vec<(u32, u32)> = snapshot.iter().filter(|(n, _, _)| app.exes.contains(&n.as_str())).map(|(_, p, pp)| (*p, *pp)).collect();
    let pids: Vec<u32> = mine.iter().map(|p| p.0).collect();
    let root = mine.iter().find(|(_, parent)| !pids.contains(parent)).map(|p| p.0);
    AppProcesses { pids, root }
}

/// Spotify's audio sessions on the default output, with their two settings: the
/// main volume (the one Spotify's slider moves) and the per-channel volumes
/// (which Spotify leaves alone).
struct Session {
    control: IAudioSessionControl,
    master: ISimpleAudioVolume,
    channels: Option<IChannelAudioVolume>,
}

impl Session {
    /// The session has expired: its process has just closed.
    fn expired(&self) -> bool {
        // SAFETY: valid interface.
        unsafe { self.control.GetState() }.is_ok_and(|st| st == AudioSessionStateExpired)
    }
}

fn app_sessions(pids: &[u32]) -> Vec<Session> {
    let mut out = Vec::new();
    // SAFETY: standard COM calls on objects provided by Windows.
    unsafe {
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else { return out };
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return out };
        let Ok(sessions) = manager.GetSessionEnumerator() else { return out };
        for i in 0..sessions.GetCount().unwrap_or(0) {
            let Ok(control) = sessions.GetSession(i) else { continue };
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else { continue };
            if control2.GetProcessId().is_ok_and(|pid| pids.contains(&pid))
                && let Ok(master) = control.cast::<ISimpleAudioVolume>()
            {
                let channels = control.cast::<IChannelAudioVolume>().ok();
                out.push(Session { control, master, channels });
            }
        }
    }
    out
}

/// Result of a check of Spotify's volume.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Lowered {
    /// No Spotify session (nothing played yet).
    NoSession,
    /// Lowered through the per-channel volumes: Spotify's slider stays free.
    Channels,
    /// Fallback: lowered through the main volume (Spotify's slider is locked).
    Master,
}

/// Lowers Spotify to the `quiet` level (noting its previous volumes), through the
/// per-channel volumes if possible.
fn lower_app_volume(app: &MusicApp, pids: &[u32], quiet: f32) -> (Lowered, Vec<Session>) {
    let sessions = app_sessions(pids);
    if sessions.is_empty() {
        return (Lowered::NoSession, sessions);
    }
    let mut result = Lowered::Channels;
    for session in &sessions {
        // SAFETY: valid interfaces obtained just before.
        unsafe {
            if let Some(ch) = &session.channels
                && let Ok(count) = ch.GetChannelCount()
                && count > 0
            {
                let current: Vec<f32> = (0..count).map(|i| ch.GetChannelVolume(i).unwrap_or(1.0)).collect();
                if current.iter().any(|v| (v - quiet).abs() > 1e-5) {
                    save_restore_once(app.id, &format!("channels {}", join(&current)));
                    for i in 0..count {
                        let _ = ch.SetChannelVolume(i, quiet, std::ptr::null());
                    }
                }
                continue;
            }
            // No per-channel volumes: main volume, as before.
            result = Lowered::Master;
            let current = session.master.GetMasterVolume().unwrap_or(1.0);
            let muted = session.master.GetMute().map(|m| m.as_bool()).unwrap_or(false);
            if (current - quiet).abs() > 1e-5 {
                save_restore_once(app.id, &format!("master {current} {muted}"));
                let _ = session.master.SetMasterVolume(quiet, std::ptr::null());
            }
            if muted {
                let _ = session.master.SetMute(false, std::ptr::null());
            }
        }
    }
    (result, sessions)
}

fn join(values: &[f32]) -> String {
    values.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" ")
}

/// Original volumes to restore: one line per app, "id kind values…".
fn restore_path() -> Option<PathBuf> {
    crate::config::dir().map(|d| d.join("app_volumes.txt"))
}

/// Old file (Spotify only, without an id).
fn legacy_restore_path() -> Option<PathBuf> {
    crate::config::dir().map(|d| d.join("spotify_volume.txt"))
}

fn read_restore() -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = restore_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(id, rest)| (id.to_string(), rest.to_string())))
        .collect();
    if let Some(text) = legacy_restore_path().and_then(|p| std::fs::read_to_string(p).ok())
        && !entries.iter().any(|(id, _)| id == "spotify")
    {
        entries.push(("spotify".into(), text.trim().to_string()));
    }
    entries
}

fn write_restore(entries: &[(String, String)]) {
    if let Some(p) = legacy_restore_path() {
        let _ = std::fs::remove_file(p);
    }
    let Some(p) = restore_path() else { return };
    if entries.is_empty() {
        let _ = std::fs::remove_file(p);
        return;
    }
    let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
    let text: String = entries.iter().map(|(id, rest)| format!("{id} {rest}\n")).collect();
    let _ = std::fs::write(p, text);
}

/// Notes an app's original volumes, only once: never our own −60 dB.
fn save_restore_once(app_id: &str, line: &str) {
    let mut entries = read_restore();
    if !entries.iter().any(|(id, _)| id == app_id) {
        entries.push((app_id.to_string(), line.to_string()));
        write_restore(&entries);
    }
}

/// Restores each app's volumes as they were before the direct capture.
/// An app that is closed (or hasn't played yet) keeps its line for later.
/// Also called at launch, to recover from an abrupt stop.
pub fn restore_volumes() {
    let entries = read_restore();
    if entries.is_empty() {
        return;
    }
    let snapshot = process_snapshot();
    let remaining: Vec<(String, String)> = entries
        .into_iter()
        .filter(|(id, rest)| {
            let app = app_by_id(id);
            let sessions = app_sessions(&app_processes(app, &snapshot).pids);
            !apply_levels(app, rest, &sessions)
        })
        .collect();
    write_restore(&remaining);
}

/// Restores an app's noted volumes on these sessions (they have just expired: the
/// app is closing). The line stays noted, just in case.
fn restore_app_on(app: &MusicApp, sessions: &[Session]) {
    if let Some((_, rest)) = read_restore().into_iter().find(|(id, _)| id == app.id) {
        apply_levels(app, &rest, sessions);
    }
}

/// Applies a "kind values…" line to these sessions. False if there are none.
fn apply_levels(app: &MusicApp, line: &str, sessions: &[Session]) -> bool {
    let mut parts = line.split_whitespace();
    let kind = parts.next().unwrap_or("");
    let values: Vec<&str> = parts.collect();
    for session in sessions {
        // SAFETY: valid interfaces.
        unsafe {
            match kind {
                "channels" => {
                    if let Some(ch) = &session.channels {
                        for (i, v) in values.iter().enumerate() {
                            let level = v.parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0);
                            let _ = ch.SetChannelVolume(i as u32, level, std::ptr::null());
                        }
                    }
                }
                "master" => {
                    let level = values.first().and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0).clamp(0.0, 1.0);
                    let _ = session.master.SetMasterVolume(level, std::ptr::null());
                    let _ = session.master.SetMute(values.get(1) == Some(&"true"), std::ptr::null());
                }
                // Very old format ("volume mute"): main volume.
                _ => {
                    let level = kind.parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0);
                    let _ = session.master.SetMasterVolume(level, std::ptr::null());
                    let _ = session.master.SetMute(values.first() == Some(&"true"), std::ptr::null());
                }
            }
        }
    }
    if sessions.is_empty() {
        return false;
    }
    log(&format!("{} volume restored ({kind}, {} session(s))", app.name, sessions.len()));
    true
}

/// Helper process, started when HzFX quits while a captured app is closed and still
/// lowered (Windows remembers each app's volume): it waits for the app to come
/// back, restores its volumes, then stops. No window.
///
/// It must never run at the same time as HzFX: one restored the volume every 2 s,
/// the other lowered it again, and each round made a sound spike. If HzFX is back,
/// HzFX takes care of it.
pub fn restorer_main() {
    log("restorer: waiting for the music app to restore its volume");
    // SAFETY: COM initialized for this thread, released at the end.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let deadline = Instant::now() + Duration::from_secs(12 * 3600);
    let started = Instant::now();
    while restore_pending() && Instant::now() < deadline {
        match restorer_step(crate::platform::main_instance_running(), started.elapsed()) {
            RestorerStep::Wait => std::thread::sleep(Duration::from_millis(200)),
            RestorerStep::Stop => {
                log("restorer: Radio FX is running, it takes over");
                break;
            }
            RestorerStep::Restore => {
                restore_volumes();
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
    log("restorer: done");
    unsafe { CoUninitialize() };
}

#[derive(Debug, PartialEq)]
enum RestorerStep {
    Wait,
    Stop,
    Restore,
}

/// HzFX starts this process just before quitting: for the first few seconds, the
/// one we see is most likely shutting down.
fn restorer_step(app_running: bool, elapsed: Duration) -> RestorerStep {
    match app_running {
        false => RestorerStep::Restore,
        true if elapsed < Duration::from_secs(5) => RestorerStep::Wait,
        true => RestorerStep::Stop,
    }
}

/// Starts the helper process (see `restorer_main`).
pub fn spawn_restorer() {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if let Ok(exe) = std::env::current_exe() {
        let spawned = std::process::Command::new(exe)
            .arg("--restore-volumes")
            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
            .spawn();
        log(&format!("restorer spawned: {}", spawned.is_ok()));
    }
}

/// Is there still an app volume to restore?
pub fn restore_pending() -> bool {
    !read_restore().is_empty()
}

/// The PC is shutting down: nothing may lower the app anymore, and the capture goes
/// silent (it would compensate for a volume that has just been restored).
static SESSION_ENDING: AtomicBool = AtomicBool::new(false);

/// PC shutdown: restores the app's volume before Windows stops us. Otherwise, it
/// would stay almost silent at the next startup until HzFX is launched again.
pub fn on_session_end() {
    SESSION_ENDING.store(true, Ordering::SeqCst);
    let (tx, rx) = std::sync::mpsc::channel();
    // On another thread: COM refuses calls while a window is answering a message
    // sent by Windows.
    let _ = std::thread::Builder::new().name("session-end".into()).spawn(move || {
        // Time for the watcher to finish its round and stop.
        std::thread::sleep(Duration::from_millis(60));
        restore_volumes_now();
        let _ = tx.send(());
    });
    // Windows gives about 5 seconds.
    let done = rx.recv_timeout(Duration::from_secs(3)).is_ok();
    // Normal stop, not a crash of the capture.
    set_marker(false);
    log(&format!("Windows is shutting down: volumes restored: {}", done && !restore_pending()));
    crate::platform::exit_now();
}

/// Same as `restore_volumes`, from a thread that may not have initialized
/// COM.
pub fn restore_volumes_now() {
    // SAFETY: COM initialized then released around the call.
    unsafe {
        let ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        restore_volumes();
        if ok {
            CoUninitialize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restorer_never_fights_with_a_running_app() {
        let at = Duration::from_secs;
        // Update: the old version stops, the new one takes over.
        assert_eq!(restorer_step(true, at(0)), RestorerStep::Wait);
        assert_eq!(restorer_step(true, at(5)), RestorerStep::Stop);
        // HzFX launched again much later.
        assert_eq!(restorer_step(true, at(3600)), RestorerStep::Stop);
        // Closed for good: restore the volume.
        assert_eq!(restorer_step(false, at(1)), RestorerStep::Restore);
    }
}
