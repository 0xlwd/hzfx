//! Morceau en cours (titre, artiste, pochette) et contrôles de lecture, via l'API
//! média de Windows (la même que celle qu'utilise le panneau de volume de Windows).
//! Pas besoin de l'API Spotify : Spotify publie lui-même ces infos à Windows.
//!
//! Tout se passe dans un thread de fond qui interroge Windows deux fois par seconde.

use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
}

pub struct Artwork {
    pub rgba: Vec<u8>,
    pub width: usize,
    pub height: usize,
    /// Couleur dominante (saturée), utilisée pour teinter le halo.
    pub dominant: [u8; 3],
}

#[derive(Default)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub art: Option<Arc<Artwork>>,
    /// Change à chaque nouveau morceau (pour recharger la pochette).
    pub version: u64,
}

pub struct Media {
    state: Arc<Mutex<Option<NowPlaying>>>,
    #[cfg_attr(not(windows), allow(dead_code))]
    commands: std::sync::mpsc::Sender<MediaCommand>,
}

impl Media {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(None));
        let (tx, _rx) = std::sync::mpsc::channel();
        #[cfg(windows)]
        {
            let shared = state.clone();
            let _ = std::thread::Builder::new()
                .name("media".into())
                .spawn(move || windows_impl::run(shared, _rx));
        }
        Self { state, commands: tx }
    }

    /// Lit l'état courant (sans copier la pochette, partagée par `Arc`).
    pub fn with<R>(&self, f: impl FnOnce(Option<&NowPlaying>) -> R) -> R {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        f(guard.as_ref())
    }

    pub fn send(&self, cmd: MediaCommand) {
        let _ = self.commands.send(cmd);
    }
}

/// Couleur dominante : moyenne pondérée par la saturation, puis éclaircie.
#[cfg_attr(not(windows), allow(dead_code))]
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

#[cfg(windows)]
mod windows_impl {
    use super::{dominant_color, Artwork, MediaCommand, NowPlaying};
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    const ART_SIZE: u32 = 160;

    /// Session Spotify si elle existe, sinon la session active.
    fn pick_session(manager: &Manager) -> Option<Session> {
        if let Ok(sessions) = manager.GetSessions() {
            for s in sessions {
                let id = s.SourceAppUserModelId().map(|h| h.to_string_lossy()).unwrap_or_default();
                if id.to_lowercase().contains("spotify") {
                    return Some(s);
                }
            }
        }
        manager.GetCurrentSession().ok()
    }

    fn load_artwork(reference: &IRandomAccessStreamReference) -> windows::core::Result<Option<Artwork>> {
        let stream = reference.OpenReadAsync()?.join()?;
        let size = stream.Size()? as u32;
        if size == 0 {
            return Ok(None);
        }
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(size)?.join()?;
        let mut bytes = vec![0u8; size as usize];
        reader.ReadBytes(&mut bytes)?;
        let Ok(img) = image::load_from_memory(&bytes) else { return Ok(None) };
        let img = img.thumbnail(ART_SIZE, ART_SIZE).to_rgba8();
        let (width, height) = (img.width() as usize, img.height() as usize);
        let rgba = img.into_raw();
        let dominant = dominant_color(&rgba);
        Ok(Some(Artwork { rgba, width, height, dominant }))
    }

    pub fn run(state: Arc<Mutex<Option<NowPlaying>>>, commands: Receiver<MediaCommand>) {
        // SAFETY : initialise WinRT pour ce thread (appartement multithread).
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        let manager = loop {
            match Manager::RequestAsync().and_then(|op| op.join()) {
                Ok(m) => break m,
                Err(_) => std::thread::sleep(Duration::from_secs(5)),
            }
        };

        let mut last_key = String::new();
        let mut version = 0u64;
        let mut art: Option<Arc<Artwork>> = None;
        let mut art_tries = 0;
        loop {
            let session = pick_session(&manager);
            let info = session.as_ref().and_then(|s| {
                let props = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
                let title = props.Title().ok()?.to_string_lossy();
                let artist = props.Artist().map(|a| a.to_string_lossy()).unwrap_or_default();
                let playing = s
                    .GetPlaybackInfo()
                    .and_then(|i| i.PlaybackStatus())
                    .map(|st| st == Status::Playing)
                    .unwrap_or(false);
                Some((title, artist, playing, props.Thumbnail().ok()))
            });

            let next = info.and_then(|(title, artist, playing, thumb)| {
                if title.is_empty() {
                    return None;
                }
                let key = format!("{title}\u{1}{artist}");
                if key != last_key {
                    last_key = key;
                    art = None;
                    art_tries = 0;
                    version += 1;
                }
                // La pochette arrive parfois un peu après le titre : quelques essais.
                if art.is_none() && art_tries < 6 {
                    art_tries += 1;
                    art = thumb.and_then(|t| load_artwork(&t).ok().flatten()).map(Arc::new);
                    if art.is_some() {
                        version += 1;
                    }
                }
                Some(NowPlaying { title, artist, playing, art: art.clone(), version })
            });
            if next.is_none() {
                last_key.clear();
            }
            *state.lock().unwrap_or_else(|e| e.into_inner()) = next;

            // Attend la prochaine commande, ou 500 ms.
            match commands.recv_timeout(Duration::from_millis(500)) {
                Ok(cmd) => {
                    if let Some(s) = &session {
                        let op = match cmd {
                            MediaCommand::PlayPause => s.TryTogglePlayPauseAsync(),
                            MediaCommand::Next => s.TrySkipNextAsync(),
                            MediaCommand::Previous => s.TrySkipPreviousAsync(),
                        };
                        let _ = op.and_then(|o| o.join());
                    }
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
}
