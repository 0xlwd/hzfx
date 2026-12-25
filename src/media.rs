//! Current song (title, artist, cover, position), playback controls and lyrics.
//!
//! - Windows: the system media API (the one behind the volume panel). Spotify
//!   publishes its info there itself, so the Spotify API isn't needed.
//! - macOS: AppleScript (`osascript`), which Spotify supports on Mac.
//!
//! Everything happens in a background thread.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::lyrics::{self, Lyrics};

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
    /// Go to this position (seconds).
    Seek(f32),
}

pub struct Artwork {
    pub rgba: Vec<u8>,
    pub width: usize,
    pub height: usize,
    /// Dominant (saturated) color, used to tint the glow.
    pub dominant: [u8; 3],
    /// Three colors taken from different areas of the cover (animated background).
    pub palette: [[u8; 3]; 3],
}

pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub art: Option<Arc<Artwork>>,
    /// Changes with every new song (to reload the cover and lyrics).
    pub version: u64,
    /// Position (s) at the time of `position_at`.
    pub position_s: f32,
    pub position_at: Instant,
    pub duration_s: Option<f32>,
}

impl NowPlaying {
    /// Estimated position right now, between two readings.
    pub fn position_now(&self) -> f32 {
        let t = if self.playing {
            self.position_s + self.position_at.elapsed().as_secs_f32()
        } else {
            self.position_s
        };
        self.duration_s.map_or(t, |d| t.min(d))
    }
}

#[derive(Clone)]
pub enum LyricsState {
    /// Not requested yet: nothing is sent as long as nobody displays them.
    Idle,
    Loading,
    NotFound,
    Found(Arc<Lyrics>),
}

/// Lyrics of song `version`.
type SharedLyrics = Arc<Mutex<(u64, LyricsState)>>;

pub struct Media {
    state: Arc<Mutex<Option<NowPlaying>>>,
    lyrics: SharedLyrics,
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    commands: std::sync::mpsc::Sender<MediaCommand>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Returns the known lyrics, or starts a single search per song.
fn lyrics_or_fetch(
    state: &Mutex<Option<NowPlaying>>,
    lyrics: &SharedLyrics,
    version: u64,
    fetch: impl FnOnce(&str, &str, Option<f32>) -> Option<Lyrics> + Send + 'static,
) -> LyricsState {
    let track = lock(state).as_ref().filter(|n| n.version == version).map(|n| (n.title.clone(), n.artist.clone(), n.duration_s));
    let mut guard = lock(lyrics);
    if guard.0 != version {
        return LyricsState::Loading;
    }
    let (LyricsState::Idle, Some((title, artist, duration))) = (&guard.1, track) else { return guard.1.clone() };
    guard.1 = LyricsState::Loading;
    let shared = lyrics.clone();
    let _ = std::thread::Builder::new().name("lyrics".into()).spawn(move || {
        let found = fetch(&title, &artist, duration);
        let mut guard = lock(&shared);
        // The song may have changed during the search.
        if guard.0 == version {
            guard.1 = found.map_or(LyricsState::NotFound, |l| LyricsState::Found(Arc::new(l)));
        }
    });
    LyricsState::Loading
}

impl Media {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(None));
        let lyrics = Arc::new(Mutex::new((0, LyricsState::NotFound)));
        let (tx, _rx) = std::sync::mpsc::channel();
        #[cfg(any(windows, target_os = "macos"))]
        {
            let tracker = Tracker::new(state.clone(), lyrics.clone());
            let _ = std::thread::Builder::new()
                .name("media".into())
                .spawn(move || backend::run(tracker, _rx));
        }
        Self { state, lyrics, commands: tx }
    }

    /// Reads the current state (without copying the cover, shared through `Arc`).
    pub fn with<R>(&self, f: impl FnOnce(Option<&NowPlaying>) -> R) -> R {
        f(lock(&self.state).as_ref())
    }

    /// Lyrics of song `version`. Only call it to display them: the first request sends
    /// the title and artist to LRCLIB.
    pub fn lyrics_for(&self, version: u64) -> LyricsState {
        lyrics_or_fetch(&self.state, &self.lyrics, version, lyrics::fetch)
    }

    pub fn send(&self, cmd: MediaCommand) {
        let _ = self.commands.send(cmd);
    }
}

/// Dominant color: average weighted by saturation, then brightened.
pub fn dominant_color(rgba: &[u8]) -> [u8; 3] {
    let (mut sum, mut weight) = ([0f64; 3], 0f64);
    for px in rgba.chunks_exact(4) {
        let [r, g, b] = [px[0] as f64, px[1] as f64, px[2] as f64];
        let sat = r.max(g).max(b) - r.min(g).min(b);
        let w = 1.0 + sat * sat;
        sum[0] += r * w;
        sum[1] += g * w;
        sum[2] += b * w;
        weight += w;
    }
    if weight == 0.0 {
        return [200, 200, 200];
    }
    let avg = sum.map(|c| c / weight);
    // Bring the strongest channel to around 230 for a bright glow.
    let max = avg.iter().copied().fold(1.0f64, f64::max);
    avg.map(|c| (c / max * 230.0).clamp(0.0, 255.0) as u8)
}

/// Dominant color of an area (fractions of width / height) of the image.
pub fn region_color(rgba: &[u8], width: usize, height: usize, x: (f32, f32), y: (f32, f32)) -> [u8; 3] {
    let (x0, x1) = ((x.0 * width as f32) as usize, ((x.1 * width as f32) as usize).max(1));
    let (y0, y1) = ((y.0 * height as f32) as usize, ((y.1 * height as f32) as usize).max(1));
    let mut px = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
    for row in y0..y1.min(height) {
        let start = (row * width + x0) * 4;
        let end = (row * width + x1.min(width)) * 4;
        px.extend_from_slice(&rgba[start..end]);
    }
    dominant_color(&px)
}

/// Decodes an image (JPEG/PNG) into an RGBA thumbnail.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub fn decode_artwork(bytes: &[u8]) -> Option<Artwork> {
    let img = image::load_from_memory(bytes).ok()?.thumbnail(160, 160).to_rgba8();
    let (width, height) = (img.width() as usize, img.height() as usize);
    let rgba = img.into_raw();
    let dominant = dominant_color(&rgba);
    let palette = [
        region_color(&rgba, width, height, (0.0, 0.5), (0.0, 0.5)),
        region_color(&rgba, width, height, (0.5, 1.0), (0.5, 1.0)),
        region_color(&rgba, width, height, (0.25, 0.75), (0.25, 0.75)),
    ];
    Some(Artwork { rgba, width, height, dominant, palette })
}

/// Raw reading from a backend.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
struct RawTrack {
    title: String,
    artist: String,
    playing: bool,
    position_s: f32,
    duration_s: Option<f32>,
}

/// Shared logic: detects song changes, keeps the cover, starts the lyrics
/// search.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
struct Tracker {
    state: Arc<Mutex<Option<NowPlaying>>>,
    lyrics: SharedLyrics,
    last_key: String,
    version: u64,
    art: Option<Arc<Artwork>>,
    art_tries: u32,
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
impl Tracker {
    fn new(state: Arc<Mutex<Option<NowPlaying>>>, lyrics: SharedLyrics) -> Self {
        Self { state, lyrics, last_key: String::new(), version: 0, art: None, art_tries: 0 }
    }

    /// `load_art` is only called if the cover is still missing.
    fn update(&mut self, raw: Option<RawTrack>, load_art: impl FnOnce() -> Option<Artwork>) {
        let next = raw.filter(|r| !r.title.is_empty()).map(|r| {
            let key = format!("{}\u{1}{}", r.title, r.artist);
            if key != self.last_key {
                self.last_key = key;
                self.version += 1;
                self.art = None;
                self.art_tries = 0;
                *lock(&self.lyrics) = (self.version, LyricsState::Idle);
            }
            // The cover sometimes arrives a bit after the title: try a few times.
            if self.art.is_none() && self.art_tries < 6 {
                self.art_tries += 1;
                self.art = load_art().map(Arc::new);
            }
            NowPlaying {
                title: r.title,
                artist: r.artist,
                playing: r.playing,
                art: self.art.clone(),
                version: self.version,
                position_s: r.position_s,
                position_at: Instant::now(),
                duration_s: r.duration_s,
            }
        });
        if next.is_none() {
            self.last_key.clear();
        }
        *lock(&self.state) = next;
    }
}

/// Part of the id of the preferred player (the app captured by HzFX).
static PREFERRED_APP: Mutex<String> = Mutex::new(String::new());
/// Direct capture: only show the captured app, nothing else.
static ONLY_PREFERRED: AtomicBool = AtomicBool::new(false);
/// Last time (ms since 1970) the captured app made a sound.
static APP_SOUND_MS: AtomicU64 = AtomicU64::new(0);

/// Follows the player whose id contains `key` (e.g. "spotify").
/// With `only`, other players (browser, videos…) are ignored.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn set_followed_app(key: &str, only: bool) {
    if let Ok(mut k) = PREFERRED_APP.lock() {
        *k = key.to_lowercase();
    }
    ONLY_PREFERRED.store(only, Ordering::Relaxed);
}

/// Called by the direct capture when the captured app plays sound.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn note_app_sound() {
    APP_SOUND_MS.store(now_ms(), Ordering::Relaxed);
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(windows)]
fn preferred_app() -> String {
    PREFERRED_APP.lock().map(|k| if k.is_empty() { "spotify".to_string() } else { k.clone() }).unwrap_or_default()
}

/// The captured app made a sound less than a second ago.
#[cfg(windows)]
fn app_audible() -> bool {
    now_ms().saturating_sub(APP_SOUND_MS.load(Ordering::Relaxed)) < 1000
}

/// Is this the id of a web browser's player? Firefox and its relatives use 16
/// hexadecimal digits ("308046B0AF4A39CB").
#[cfg_attr(not(windows), allow(dead_code))]
fn is_browser(id: &str) -> bool {
    const NAMES: &[&str] = &["chrome", "msedge", "microsoftedge", "firefox", "mozilla", "brave", "opera", "vivaldi", "thebrowsercompany"];
    let low = id.to_lowercase();
    NAMES.iter().any(|n| low.contains(n)) || (id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Picks the player in direct capture. Windows doesn't say which process is behind a
/// player, and some ids are unreadable (Spotify: "Chromium.X6IA…"). So the app is
/// recognized:
/// - by its name in the id;
/// - otherwise, by a learned id: when the captured app makes sound and only one
///   player is playing (or a player starts at the same time as the sound), that
///   one is the app's. Never a browser: none of the captured apps is one.
///
/// Without a match: nothing ("Nothing playing"), rather than a video from the
/// browser.
#[derive(Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Pick {
    index: Option<usize>,
    learn: Option<usize>,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn pick_only_app(states: &[(String, bool)], key: &str, learned: Option<&str>, audible: bool, started_with_sound: Option<usize>) -> Pick {
    let named = |id: &str| id.to_lowercase().contains(key);
    let ours = |id: &str| named(id) || (learned == Some(id) && !is_browser(id));
    let mine: Vec<usize> = (0..states.len()).filter(|&i| ours(&states[i].0)).collect();
    if let Some(&i) = mine.iter().find(|&&i| states[i].1).or(mine.first()) {
        return Pick { index: Some(i), learn: None };
    }
    if audible {
        let playing: Vec<usize> = (0..states.len()).filter(|&i| states[i].1 && !is_browser(&states[i].0)).collect();
        let found = match playing[..] {
            [only] => Some(only),
            _ => started_with_sound.filter(|i| playing.contains(i)),
        };
        if let Some(i) = found {
            return Pick { index: Some(i), learn: Some(i) };
        }
    }
    Pick { index: None, learn: None }
}

/// The player that proves the learned id wrong: the app makes sound while the learned
/// player is stopped and this one, alone, is playing. Silence proves nothing: songs
/// have some, and forgetting the right player showed "Nothing playing".
#[cfg_attr(not(windows), allow(dead_code))]
fn better_match(states: &[(String, bool)], key: &str, learned: Option<&str>, audible: bool) -> Option<usize> {
    let learned = learned.filter(|_| audible)?;
    if states.iter().any(|(id, playing)| id.to_lowercase().contains(key) || (id == learned && *playing)) {
        return None;
    }
    let others: Vec<usize> = (0..states.len()).filter(|&i| states[i].1 && !is_browser(&states[i].0)).collect();
    match others[..] {
        [only] => Some(only),
        _ => None,
    }
}

#[cfg(test)]
mod pick_tests {
    use super::{better_match, is_browser, pick_only_app, Pick};

    const FIREFOX: &str = "308046B0AF4A39CB";
    const SPOTIFY: &str = "Chromium.ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const NOTHING: Pick = Pick { index: None, learn: None };

    fn s(v: &[(&str, bool)]) -> Vec<(String, bool)> {
        v.iter().map(|(i, p)| (i.to_string(), *p)).collect()
    }

    fn shown(index: usize) -> Pick {
        Pick { index: Some(index), learn: None }
    }

    fn learned(index: usize) -> Pick {
        Pick { index: Some(index), learn: Some(index) }
    }

    #[test]
    fn browsers_are_recognized() {
        for id in [FIREFOX, "Chrome", "Chrome._crx_abc", "MSEdge", "Brave", "Firefox", "Vivaldi.ABC"] {
            assert!(is_browser(id), "{id}");
        }
        for id in [SPOTIFY, "Spotify.exe", "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "TIDAL", "foobar2000.exe"] {
            assert!(!is_browser(id), "{id}");
        }
    }

    #[test]
    fn named_app_wins() {
        let st = s(&[("Firefox", true), ("Spotify.exe", false)]);
        assert_eq!(pick_only_app(&st, "spotify", None, false, None), shown(1));
    }

    #[test]
    fn a_browser_is_never_the_app() {
        // Alone, right after Spotify was paused (its sound still counts for a second).
        let st = s(&[(SPOTIFY, false), (FIREFOX, true)]);
        assert_eq!(pick_only_app(&st, "spotify", None, true, Some(1)), NOTHING);
        // Learned by mistake by an earlier version.
        assert_eq!(pick_only_app(&st, "spotify", Some(FIREFOX), true, None), NOTHING);
        assert_eq!(pick_only_app(&s(&[(FIREFOX, true)]), "spotify", None, false, None), NOTHING);
    }

    #[test]
    fn learns_the_app_even_during_a_video() {
        for st in [s(&[(FIREFOX, true), (SPOTIFY, true)]), s(&[(FIREFOX, false), (SPOTIFY, true)])] {
            assert_eq!(pick_only_app(&st, "spotify", None, true, None), learned(1));
        }
        let paused = s(&[(FIREFOX, true), (SPOTIFY, false)]);
        assert_eq!(pick_only_app(&paused, "spotify", Some(SPOTIFY), false, None), shown(1));
    }

    #[test]
    fn two_other_players_need_a_matching_start() {
        let st = s(&[("Player.A", true), (SPOTIFY, true)]);
        assert_eq!(pick_only_app(&st, "spotify", None, true, None), NOTHING);
        assert_eq!(pick_only_app(&st, "spotify", None, true, Some(1)), learned(1));
    }

    #[test]
    fn a_wrong_id_is_replaced_only_on_proof() {
        let st = s(&[("Player.A", false), (SPOTIFY, true), (FIREFOX, true)]);
        assert_eq!(better_match(&st, "spotify", Some("Player.A"), true), Some(1));
        // The right player, silent or during a video, is kept.
        assert_eq!(better_match(&st, "spotify", Some(SPOTIFY), false), None);
        assert_eq!(better_match(&st, "spotify", Some(SPOTIFY), true), None);
        let video = s(&[(SPOTIFY, false), (FIREFOX, true)]);
        assert_eq!(better_match(&video, "spotify", Some(SPOTIFY), true), None);
    }
}

#[cfg(windows)]
mod backend {
    use super::{app_audible, better_match, decode_artwork, is_browser, pick_only_app, MediaCommand, RawTrack, Tracker, ONLY_PREFERRED};
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use windows::core::Interface;
    use windows_future::{AsyncStatus, IAsyncInfo};
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    /// Gap between the Windows epoch (1601) and the Unix epoch (1970), in 100 ns ticks.
    const EPOCH_DIFF_TICKS: i64 = 116_444_736_000_000_000;

    /// Waits for a WinRT operation to finish, `secs` seconds at most. Without a limit, an
    /// answer that never comes froze all the tracking (display and buttons).
    fn finished<I: Interface>(op: &I, secs: f32, what: &str) -> bool {
        let Ok(info) = op.cast::<IAsyncInfo>() else { return true };
        let deadline = Instant::now() + Duration::from_secs_f32(secs);
        loop {
            if !matches!(info.Status(), Ok(AsyncStatus::Started)) {
                return true;
            }
            if Instant::now() >= deadline {
                crate::crashlog::log(&format!("media: {what} timed out"));
                let _ = info.Cancel();
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The player to follow, in this order:
    /// 1. the captured app (Spotify by default), if its id says so (the Spotify
    ///    desktop app doesn't always have a readable id);
    /// 2. a player that has just started (launching Spotify while a video plays:
    ///    Spotify is the one we want to see);
    /// 3. the one we were following, if it is still playing;
    /// 4. another one that is playing;
    /// 5. the one we were following (paused), even from one launch to the next;
    /// 6. on the very first launch, the one Windows reports as current.
    ///
    /// In direct capture, only the captured app counts: see `pick_only_app`.
    ///
    /// What the player choice remembers from one round to the next.
    #[derive(Default)]
    struct Follow {
        was_playing: HashMap<String, bool>,
        /// Ids learned per app ("key id" on each line).
        learned: Vec<(String, String)>,
        audible: bool,
        sound_started: Option<Instant>,
        /// Another player has been a better match than the learned one: since when.
        better_since: Option<Instant>,
    }

    fn learned_path() -> Option<std::path::PathBuf> {
        crate::config::dir().map(|d| d.join("media_ids.txt"))
    }

    impl Follow {
        fn load() -> Self {
            let learned = learned_path()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.split_once('\t'))
                // Earlier versions could learn a browser by mistake.
                .filter(|(_, i)| !is_browser(i))
                .map(|(k, i)| (k.to_string(), i.to_string()))
                .collect();
            Self { learned, ..Default::default() }
        }

        fn learned_for(&self, key: &str) -> Option<String> {
            self.learned.iter().rfind(|(k, _)| k == key).map(|(_, i)| i.clone())
        }

        /// Replaces what was learned for this app.
        fn learn(&mut self, key: &str, id: &str) {
            crate::crashlog::log(&format!("media: {key} plays as \"{id}\" (learned)"));
            self.learned.retain(|(k, _)| k != key);
            self.learned.push((key.to_string(), id.to_string()));
            if let Some(p) = learned_path() {
                let text: String = self.learned.iter().map(|(k, i)| format!("{k}\t{i}\n")).collect();
                let _ = std::fs::write(p, text);
            }
        }
    }

    fn pick_session(manager: &Manager, last_id: &str, follow: &mut Follow) -> Option<Session> {
        let sessions: Vec<Session> = manager.GetSessions().map(|v| v.into_iter().collect()).unwrap_or_default();
        let id = |s: &Session| s.SourceAppUserModelId().map(|h| h.to_string_lossy()).unwrap_or_default();
        let playing = |s: &Session| {
            s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|st| st == Status::Playing)
        };
        let states: Vec<(String, bool)> = sessions.iter().map(|s| (id(s), playing(s))).collect();
        // Player that is playing and wasn't in the previous round (or has just
        // appeared). Not in the first round: we don't know yet who was playing.
        let was_playing = &mut follow.was_playing;
        let first_poll = was_playing.is_empty();
        let just_started = if first_poll {
            None
        } else {
            states.iter().position(|(i, p)| *p && was_playing.get(i) != Some(&true))
        };
        *was_playing = states.iter().cloned().collect();

        if ONLY_PREFERRED.load(Ordering::Relaxed) {
            let key = super::preferred_app();
            let audible = app_audible();
            if audible && !follow.audible {
                follow.sound_started = Some(Instant::now());
            }
            follow.audible = audible;
            let sound_is_new = follow.sound_started.is_some_and(|t| t.elapsed() < Duration::from_millis(2500));
            // Learned by mistake: replaced once the proof has lasted a few seconds.
            match better_match(&states, &key, follow.learned_for(&key).as_deref(), audible) {
                Some(i) => {
                    if follow.better_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(3) {
                        follow.learn(&key, &states[i].0);
                        follow.better_since = None;
                    }
                }
                None => follow.better_since = None,
            }
            let learned = follow.learned_for(&key);
            let pick = pick_only_app(&states, &key, learned.as_deref(), audible, just_started.filter(|_| audible && sound_is_new));
            if let Some(i) = pick.learn {
                follow.learn(&key, &states[i].0);
            }
            return pick.index.map(|i| sessions[i].clone());
        }

        let preferred = super::preferred_app();
        if let Some(i) = states.iter().position(|(i, _)| i.to_lowercase().contains(&preferred)) {
            return Some(sessions[i].clone());
        }
        if let Some(i) = just_started {
            return Some(sessions[i].clone());
        }
        if let Some(i) = states.iter().position(|(i, p)| *p && i == last_id) {
            return Some(sessions[i].clone());
        }
        if let Some(i) = states.iter().position(|(_, p)| *p) {
            return Some(sessions[i].clone());
        }
        if last_id.is_empty() {
            return manager.GetCurrentSession().ok();
        }
        // The last player followed (paused), else nothing: not a paused video in the
        // browser when Spotify closes.
        states.iter().position(|(i, _)| i == last_id).map(|i| sessions[i].clone())
    }

    /// Last player followed, kept from one launch to the next.
    fn remembered_path() -> Option<std::path::PathBuf> {
        crate::config::dir().map(|d| d.join("media_player.txt"))
    }

    /// List of the players known to Windows (for the log).
    fn describe_sessions(manager: &Manager) -> String {
        let Ok(sessions) = manager.GetSessions() else { return "?".into() };
        sessions
            .into_iter()
            .map(|s| {
                let id = s.SourceAppUserModelId().map(|h| h.to_string_lossy()).unwrap_or_default();
                let playing = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|st| st == Status::Playing);
                format!("{id}{}", if playing { " (playing)" } else { "" })
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn load_artwork(reference: &IRandomAccessStreamReference) -> windows::core::Result<Option<super::Artwork>> {
        let op = reference.OpenReadAsync()?;
        if !finished(&op, 3.0, "artwork open") {
            return Ok(None);
        }
        let stream = op.join()?;
        let size = stream.Size()? as u32;
        if size == 0 {
            return Ok(None);
        }
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        let load = reader.LoadAsync(size)?;
        if !finished(&load, 3.0, "artwork load") {
            return Ok(None);
        }
        load.join()?;
        let mut bytes = vec![0u8; size as usize];
        reader.ReadBytes(&mut bytes)?;
        Ok(decode_artwork(&bytes))
    }

    fn read(s: &Session) -> Option<(RawTrack, Option<IRandomAccessStreamReference>)> {
        let op = s.TryGetMediaPropertiesAsync().ok()?;
        if !finished(&op, 3.0, "media properties") {
            return None;
        }
        let props = op.join().ok()?;
        let title = props.Title().ok()?.to_string_lossy();
        let artist = props.Artist().map(|a| a.to_string_lossy()).unwrap_or_default();
        let playing = s
            .GetPlaybackInfo()
            .and_then(|i| i.PlaybackStatus())
            .map(|st| st == Status::Playing)
            .unwrap_or(false);
        let (mut position_s, mut duration_s) = (0.0, None);
        if let Ok(tl) = s.GetTimelineProperties() {
            let secs = |ticks: i64| ticks as f32 / 1e7;
            position_s = tl.Position().map(|p| secs(p.Duration)).unwrap_or(0.0);
            duration_s = tl.EndTime().ok().map(|e| secs(e.Duration)).filter(|d| *d > 0.0);
            // Windows gives the position at the time of the last update: move it forward.
            if playing {
                if let (Ok(updated), Ok(now)) = (tl.LastUpdatedTime(), SystemTime::now().duration_since(UNIX_EPOCH)) {
                    let now_ticks = (now.as_nanos() / 100) as i64 + EPOCH_DIFF_TICKS;
                    let elapsed = secs(now_ticks - updated.UniversalTime);
                    if (0.0..3_600.0).contains(&elapsed) {
                        position_s += elapsed;
                    }
                }
            }
        }
        let track = RawTrack { title, artist, playing, position_s, duration_s };
        Some((track, props.Thumbnail().ok()))
    }

    pub fn run(mut tracker: Tracker, commands: Receiver<MediaCommand>) {
        // SAFETY: initializes WinRT for this thread (multithreaded apartment).
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        let manager = loop {
            let op = Manager::RequestAsync();
            match op.and_then(|op| if finished(&op, 5.0, "session manager") { op.join() } else { Err(windows::core::Error::empty()) }) {
                Ok(m) => break m,
                Err(_) => std::thread::sleep(Duration::from_secs(5)),
            }
        };
        let mut last_app = String::new();
        let mut last_seen: Option<(u64, bool)> = None;
        let mut follow = Follow::load();
        let mut remembered = remembered_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        loop {
            let session = pick_session(&manager, &remembered, &mut follow);
            let app = session.as_ref().and_then(|s| s.SourceAppUserModelId().ok()).map(|h| h.to_string_lossy()).unwrap_or_default();
            if app != last_app {
                crate::crashlog::log(&format!(
                    "media: following {} (all: {})",
                    if app.is_empty() { "none" } else { &app },
                    describe_sessions(&manager)
                ));
                if !app.is_empty() && app != remembered {
                    remembered = app.clone();
                    if let Some(p) = remembered_path() {
                        let _ = std::fs::write(p, &remembered);
                    }
                }
                last_app = app;
            }
            let (raw, thumb) = match session.as_ref().and_then(read) {
                Some((r, t)) => (Some(r), t),
                None => (None, None),
            };
            // Diagnostics: what Windows returns, on every change. Never the title:
            // the log can be attached to a public report.
            let seen = raw.as_ref().map(|r| (crate::tracks::track_key(&r.title, &r.artist), r.playing));
            if seen != last_seen {
                let what = match (seen, last_seen) {
                    (None, _) => "nothing".to_string(),
                    (Some((key, playing)), Some((old, _))) if key == old => format!("same song, playing {playing}"),
                    (Some((_, playing)), _) => format!("new song, playing {playing}"),
                };
                crate::crashlog::log(&format!("media: read {what}"));
                last_seen = seen;
            }
            tracker.update(raw, || thumb.and_then(|t| load_artwork(&t).ok().flatten()));

            match commands.recv_timeout(Duration::from_millis(500)) {
                Ok(cmd) => {
                    if let Some(s) = &session {
                        let op = match cmd {
                            MediaCommand::PlayPause => s.TryTogglePlayPauseAsync(),
                            MediaCommand::Next => s.TrySkipNextAsync(),
                            MediaCommand::Previous => s.TrySkipPreviousAsync(),
                            // Position in 100 ns ticks.
                            MediaCommand::Seek(t) => s.TryChangePlaybackPositionAsync((t.max(0.0) as f64 * 1e7) as i64),
                        };
                        let done = op.and_then(|o| if finished(&o, 3.0, "command") { o.join() } else { Ok(false) });
                        crate::crashlog::log(&format!("media: {cmd:?} -> {done:?}"));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod backend {
    use super::{decode_artwork, MediaCommand, RawTrack, Tracker};
    use std::process::Command;
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::time::Duration;

    // "if application … is running" avoids launching Spotify if it is closed.
    const QUERY: &str = r#"
if application "Spotify" is running then
    tell application "Spotify"
        set t to current track
        return (name of t) & tab & (artist of t) & tab & (player state as string) & tab & (player position as string) & tab & ((duration of t) as string) & tab & (artwork url of t)
    end tell
end if
return ""
"#;

    fn osascript(script: &str) -> Option<String> {
        let out = Command::new("osascript").arg("-e").arg(script).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// AppleScript numbers follow the system language ("12,5" in French).
    fn number(s: &str) -> Option<f32> {
        s.trim().replace(',', ".").parse().ok()
    }

    fn read() -> Option<(RawTrack, String)> {
        let out = osascript(QUERY)?;
        let fields: Vec<&str> = out.split('\t').collect();
        let [title, artist, state, position, duration, art_url] = fields[..] else { return None };
        let track = RawTrack {
            title: title.to_string(),
            artist: artist.to_string(),
            playing: state == "playing",
            position_s: number(position).unwrap_or(0.0),
            // Spotify gives the duration in milliseconds.
            duration_s: number(duration).map(|ms| ms / 1000.0).filter(|d| *d > 0.0),
        };
        Some((track, art_url.to_string()))
    }

    fn download(url: &str) -> Option<Vec<u8>> {
        let out = Command::new("curl").args(["-sSL", "--fail", "--max-time", "10", url]).output().ok()?;
        out.status.success().then_some(out.stdout)
    }

    pub fn run(mut tracker: Tracker, commands: Receiver<MediaCommand>) {
        loop {
            let (raw, url) = match read() {
                Some((r, u)) => (Some(r), u),
                None => (None, String::new()),
            };
            tracker.update(raw, || {
                if url.starts_with("http") {
                    download(&url).and_then(|b| decode_artwork(&b))
                } else {
                    None
                }
            });
            match commands.recv_timeout(Duration::from_millis(1_000)) {
                Ok(cmd) => {
                    let verb = match cmd {
                        MediaCommand::PlayPause => "playpause".to_string(),
                        MediaCommand::Next => "next track".to_string(),
                        MediaCommand::Previous => "previous track".to_string(),
                        MediaCommand::Seek(t) => format!("set player position to {:.1}", t.max(0.0)),
                    };
                    let _ = osascript(&format!("tell application \"Spotify\" to {verb}"));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dominant_color_prefers_saturated_pixels() {
        // Lots of gray, a bit of bright red: the red must win.
        let mut px = Vec::new();
        for _ in 0..90 {
            px.extend_from_slice(&[128, 128, 128, 255]);
        }
        for _ in 0..10 {
            px.extend_from_slice(&[230, 20, 20, 255]);
        }
        let [r, g, b] = dominant_color(&px);
        assert!(r > g + 60 && r > b + 60, "{r} {g} {b}");
    }

    #[test]
    fn region_color_reads_the_right_quarter() {
        // 2×2 image: red at the top left, blue at the bottom right.
        let px = [255, 0, 0, 255, 128, 128, 128, 255, 128, 128, 128, 255, 0, 0, 255, 255];
        let tl = region_color(&px, 2, 2, (0.0, 0.5), (0.0, 0.5));
        let br = region_color(&px, 2, 2, (0.5, 1.0), (0.5, 1.0));
        assert!(tl[0] > tl[2] && br[2] > br[0], "{tl:?} {br:?}");
    }

    #[test]
    fn tracker_bumps_version_on_new_track_only() {
        let state = Arc::new(Mutex::new(None));
        let lyrics = Arc::new(Mutex::new((0, LyricsState::NotFound)));
        let mut t = Tracker::new(state.clone(), lyrics);
        let raw = |title: &str| RawTrack { title: title.into(), artist: "A".into(), playing: true, position_s: 1.0, duration_s: None };
        t.update(Some(raw("Un")), || None);
        t.update(Some(raw("Un")), || None);
        assert_eq!(state.lock().unwrap().as_ref().unwrap().version, 1);
        t.update(Some(raw("Deux")), || None);
        assert_eq!(state.lock().unwrap().as_ref().unwrap().version, 2);
    }

    #[test]
    fn lyrics_are_fetched_only_when_shown_and_once_per_song() {
        use std::sync::atomic::AtomicU32;
        static CALLS: AtomicU32 = AtomicU32::new(0);
        let state = Arc::new(Mutex::new(None));
        let lyrics: SharedLyrics = Arc::new(Mutex::new((0, LyricsState::NotFound)));
        let mut t = Tracker::new(state.clone(), lyrics.clone());
        let raw = |title: &str| RawTrack { title: title.into(), artist: "A".into(), playing: true, position_s: 1.0, duration_s: None };
        let fetch = |title: &str, _: &str, _: Option<f32>| {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Some(Lyrics::Plain(vec![title.into()]))
        };
        // Nobody displays the lyrics: nothing is sent.
        t.update(Some(raw("Un")), || None);
        t.update(Some(raw("Deux")), || None);
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);
        // Displayed: a single search, even when requested on every frame.
        for _ in 0..200 {
            if let LyricsState::Found(l) = lyrics_or_fetch(&state, &lyrics, 2, fetch) {
                assert!(matches!(&*l, Lyrics::Plain(s) if s[0] == "Deux"));
                assert_eq!(CALLS.load(Ordering::SeqCst), 1);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the lyrics never arrived");
    }
}
