//! Morceau en cours (titre, artiste, pochette, position), contrôles de lecture et
//! paroles.
//!
//! - Windows : API média du système (celle du panneau de volume). Spotify y publie
//!   lui-même ses infos, pas besoin de l'API Spotify.
//! - macOS : AppleScript (`osascript`), que Spotify expose sur Mac.
//!
//! Tout se passe dans un thread de fond.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::lyrics::{self, Lyrics};

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
    /// Aller à cette position (secondes).
    Seek(f32),
}

pub struct Artwork {
    pub rgba: Vec<u8>,
    pub width: usize,
    pub height: usize,
    /// Couleur dominante (saturée), utilisée pour teinter le halo.
    pub dominant: [u8; 3],
    /// Trois couleurs prises dans différentes zones de la pochette (fond animé).
    pub palette: [[u8; 3]; 3],
}

pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub art: Option<Arc<Artwork>>,
    /// Change à chaque nouveau morceau (pour recharger pochette et paroles).
    pub version: u64,
    /// Position (s) au moment `position_at`.
    pub position_s: f32,
    pub position_at: Instant,
    pub duration_s: Option<f32>,
}

impl NowPlaying {
    /// Position estimée maintenant, entre deux relevés.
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
    Loading,
    NotFound,
    Found(Arc<Lyrics>),
}

/// Paroles du morceau `version`.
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

    /// Lit l'état courant (sans copier la pochette, partagée par `Arc`).
    pub fn with<R>(&self, f: impl FnOnce(Option<&NowPlaying>) -> R) -> R {
        f(lock(&self.state).as_ref())
    }

    /// Paroles du morceau `version`, si elles sont prêtes.
    pub fn lyrics_for(&self, version: u64) -> LyricsState {
        let guard = lock(&self.lyrics);
        if guard.0 == version {
            guard.1.clone()
        } else {
            LyricsState::Loading
        }
    }

    pub fn send(&self, cmd: MediaCommand) {
        let _ = self.commands.send(cmd);
    }
}

/// Couleur dominante : moyenne pondérée par la saturation, puis éclaircie.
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
    // Ramène le canal le plus fort vers 230 pour un halo lumineux.
    let max = avg.iter().copied().fold(1.0f64, f64::max);
    avg.map(|c| (c / max * 230.0).clamp(0.0, 255.0) as u8)
}

/// Couleur dominante d'une zone (fractions de largeur / hauteur) de l'image.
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

/// Décode une image (JPEG/PNG) en vignette RGBA.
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

/// Relevé brut d'un backend.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
struct RawTrack {
    title: String,
    artist: String,
    playing: bool,
    position_s: f32,
    duration_s: Option<f32>,
}

/// Logique commune : détecte les changements de morceau, garde la pochette,
/// lance la recherche des paroles.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
struct Tracker {
    state: Arc<Mutex<Option<NowPlaying>>>,
    lyrics: SharedLyrics,
    last_key: String,
    version: u64,
    art: Option<Arc<Artwork>>,
    art_tries: u32,
    fetch_lyrics: bool,
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
impl Tracker {
    fn new(state: Arc<Mutex<Option<NowPlaying>>>, lyrics: SharedLyrics) -> Self {
        Self { state, lyrics, last_key: String::new(), version: 0, art: None, art_tries: 0, fetch_lyrics: true }
    }

    /// `load_art` n'est appelé que si la pochette manque encore.
    fn update(&mut self, raw: Option<RawTrack>, load_art: impl FnOnce() -> Option<Artwork>) {
        let next = raw.filter(|r| !r.title.is_empty()).map(|r| {
            let key = format!("{}\u{1}{}", r.title, r.artist);
            if key != self.last_key {
                self.last_key = key;
                self.version += 1;
                self.art = None;
                self.art_tries = 0;
                self.start_lyrics_fetch(&r);
            }
            // La pochette arrive parfois un peu après le titre : quelques essais.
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

    fn start_lyrics_fetch(&self, r: &RawTrack) {
        let version = self.version;
        *lock(&self.lyrics) = (version, LyricsState::Loading);
        if !self.fetch_lyrics {
            return;
        }
        let shared = self.lyrics.clone();
        let (title, artist, duration) = (r.title.clone(), r.artist.clone(), r.duration_s);
        let _ = std::thread::Builder::new().name("lyrics".into()).spawn(move || {
            let found = lyrics::fetch(&title, &artist, duration);
            let mut guard = lock(&shared);
            // Le morceau a pu changer pendant la recherche.
            if guard.0 == version {
                guard.1 = found.map_or(LyricsState::NotFound, |l| LyricsState::Found(Arc::new(l)));
            }
        });
    }
}

/// Morceau d'identifiant du lecteur à préférer (l'app capturée par Radio FX).
static PREFERRED_APP: Mutex<String> = Mutex::new(String::new());

/// Préfère le lecteur dont l'identifiant contient `key` (ex. « spotify »).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn set_preferred_app(key: &str) {
    if let Ok(mut k) = PREFERRED_APP.lock() {
        *k = key.to_lowercase();
    }
}

#[cfg(windows)]
fn preferred_app() -> String {
    PREFERRED_APP.lock().map(|k| if k.is_empty() { "spotify".to_string() } else { k.clone() }).unwrap_or_default()
}

#[cfg(windows)]
mod backend {
    use super::{decode_artwork, MediaCommand, RawTrack, Tracker};
    use std::collections::HashMap;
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

    /// Écart entre l'époque Windows (1601) et l'époque Unix (1970), en ticks de 100 ns.
    const EPOCH_DIFF_TICKS: i64 = 116_444_736_000_000_000;

    /// Attend la fin d'une opération WinRT, au plus `secs` secondes. Sans limite,
    /// une réponse qui ne vient jamais figeait tout le suivi (affichage et boutons).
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

    /// Le lecteur à suivre, dans l'ordre :
    /// 1. l'app capturée (Spotify par défaut), si elle se nomme ainsi (l'app de
    ///    bureau Spotify n'a pas toujours un identifiant lisible) ;
    /// 2. un lecteur qui vient de se lancer (on lance Spotify pendant qu'une
    ///    vidéo joue : c'est Spotify qu'on veut voir) ;
    /// 3. celui qu'on suivait, s'il joue encore ;
    /// 4. un autre qui joue ;
    /// 5. celui qu'on suivait (en pause), même d'un lancement à l'autre ;
    /// 6. au tout premier lancement, celui que Windows désigne comme actuel.
    fn pick_session(manager: &Manager, last_id: &str, was_playing: &mut HashMap<String, bool>) -> Option<Session> {
        let sessions: Vec<Session> = manager.GetSessions().map(|v| v.into_iter().collect()).unwrap_or_default();
        let id = |s: &Session| s.SourceAppUserModelId().map(|h| h.to_string_lossy()).unwrap_or_default();
        let playing = |s: &Session| {
            s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|st| st == Status::Playing)
        };
        let states: Vec<(String, bool)> = sessions.iter().map(|s| (id(s), playing(s))).collect();
        // Lecteur qui joue et ne jouait pas au tour d'avant (ou qui vient
        // d'apparaître). Pas au premier tour : on ne sait pas encore qui jouait.
        let first_poll = was_playing.is_empty();
        let just_started = if first_poll {
            None
        } else {
            states.iter().position(|(i, p)| *p && was_playing.get(i) != Some(&true))
        };
        *was_playing = states.iter().cloned().collect();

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
        // Le dernier lecteur suivi (en pause), sinon rien : pas une vidéo en pause
        // dans le navigateur quand on ferme Spotify.
        states.iter().position(|(i, _)| i == last_id).map(|i| sessions[i].clone())
    }

    /// Dernier lecteur suivi, gardé d'un lancement à l'autre.
    fn remembered_path() -> Option<std::path::PathBuf> {
        crate::config::dir().map(|d| d.join("media_player.txt"))
    }

    /// Liste des lecteurs connus de Windows (pour le journal).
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
            // Windows donne la position au moment de la dernière mise à jour : on avance.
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
        // SAFETY : initialise WinRT pour ce thread (appartement multithread).
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        let manager = loop {
            let op = Manager::RequestAsync();
            match op.and_then(|op| if finished(&op, 5.0, "session manager") { op.join() } else { Err(windows::core::Error::empty()) }) {
                Ok(m) => break m,
                Err(_) => std::thread::sleep(Duration::from_secs(5)),
            }
        };
        let mut last_app = String::new();
        let mut last_seen = String::new();
        let mut was_playing: HashMap<String, bool> = HashMap::new();
        let mut remembered = remembered_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        loop {
            let session = pick_session(&manager, &remembered, &mut was_playing);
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
            // Diagnostic : ce que Windows renvoie, à chaque changement.
            let seen = raw.as_ref().map_or_else(
                || "nothing".to_string(),
                |r| format!("\"{}\" by \"{}\", playing {}", r.title, r.artist, r.playing),
            );
            if seen != last_seen {
                crate::crashlog::log(&format!("media: read {seen}"));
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
                            // Position en ticks de 100 ns.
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

    // « if application … is running » évite de lancer Spotify s'il est fermé.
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

    /// Les nombres AppleScript suivent la langue du système (« 12,5 » en français).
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
            // Spotify donne la durée en millisecondes.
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
        // Beaucoup de gris, un peu de rouge vif : le rouge doit l'emporter.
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
        // Image 2×2 : rouge en haut à gauche, bleu en bas à droite.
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
        t.fetch_lyrics = false;
        let raw = |title: &str| RawTrack { title: title.into(), artist: "A".into(), playing: true, position_s: 1.0, duration_s: None };
        t.update(Some(raw("Un")), || None);
        t.update(Some(raw("Un")), || None);
        assert_eq!(state.lock().unwrap().as_ref().unwrap().version, 1);
        t.update(Some(raw("Deux")), || None);
        assert_eq!(state.lock().unwrap().as_ref().unwrap().version, 2);
    }
}
