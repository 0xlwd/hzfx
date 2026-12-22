//! État de l'application qui survit à la fermeture de la fenêtre : moteur audio,
//! réglages, périphériques, intégration système.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::audio::{self, DeviceEntry, Engine};
use crate::config::{Config, OutputProfile};
use crate::media::Media;
use crate::params::{CustomPreset, FilterSet, Meters, Params, Settings, Tone, NIGHT_PRESET, PRESETS};
use crate::platform::{self, Platform};
use crate::tracks::{track_key, TrackLevels};
use crate::updater::Updater;

/// Délai entre le dernier changement de réglage et l'écriture sur disque.
const SAVE_DELAY: Duration = Duration::from_secs(1);

pub struct Core {
    pub params: Arc<Params>,
    pub meters: Arc<Meters>,
    pub settings: Settings,
    pub inputs: Vec<DeviceEntry>,
    pub outputs: Vec<DeviceEntry>,
    pub sel_in: Option<usize>,
    pub sel_out: Option<usize>,
    pub engine: Option<Engine>,
    pub status: String,
    pub platform: Option<Platform>,
    pub autostart: bool,
    /// Index de la couleur d'accent (voir `ui::ACCENTS`).
    pub accent: usize,
    pub user_eq: FilterSet,
    pub headphone: FilterSet,
    pub headphone_source: Option<String>,
    /// Remarques du dernier import APO (lignes non reprises…).
    pub import_notes: Vec<String>,
    pub custom_presets: Vec<CustomPreset>,
    /// Fond transparent flou demandé (Windows).
    pub translucent: bool,
    pub follow_default: bool,
    pub per_output: bool,
    profiles: Vec<OutputProfile>,
    /// Prochaine tentative de reconnexion après la perte d'un périphérique.
    reconnect_at: Option<Instant>,
    last_default: Option<String>,
    last_default_check: Instant,
    /// Demande de fermeture complète (et pas seulement de la fenêtre).
    pub quit: bool,
    /// Morceau en cours, lu en tâche de fond.
    pub media: Media,
    /// Vérification et installation des mises à jour.
    pub updater: Updater,
    /// Fenêtre en mode compact (gardé si on ferme puis rouvre la fenêtre).
    pub mini: bool,
    /// Panneau latéral ouvert, et onglet affiché.
    pub panel_open: bool,
    pub panel_tab: usize,
    /// Visualiseur plein écran.
    pub visualizer: bool,
    /// Preset Night automatique : réglages à remettre le matin, état actuel
    /// (None = pas encore décidé depuis le lancement) et dernière vérification.
    night_restore: Option<Tone>,
    /// Derniers réglages perso, pour la station « Custom » du cadran.
    pub custom_tone: Option<Tone>,
    night_active: Option<bool>,
    night_check: Option<Instant>,
    /// Capture directe d'une app de musique au lieu du câble virtuel (Windows).
    pub direct: bool,
    /// App capturée (identifiant de `direct::MUSIC_APPS`).
    pub direct_app: String,
    /// Apps proposées dans la liste des entrées : (identifiant, nom).
    pub direct_choices: Vec<(&'static str, &'static str)>,
    #[cfg_attr(not(windows), allow(dead_code))]
    restore_check: Instant,
    /// Volume retenu de chaque morceau, et morceau en cours (empreinte).
    levels: TrackLevels,
    track: Option<u64>,
    saved: Config,
    dirty_since: Option<Instant>,
}

impl Core {
    pub fn new(platform: Option<Platform>) -> Self {
        let saved = Config::load();
        let settings = saved.settings;
        let mut core = Self {
            params: Arc::new(Params::new(&settings)),
            meters: Arc::new(Meters::default()),
            settings,
            inputs: Vec::new(),
            outputs: Vec::new(),
            sel_in: None,
            sel_out: None,
            engine: None,
            status: String::new(),
            platform,
            autostart: platform::autostart_enabled(),
            accent: saved.accent,
            user_eq: saved.user_eq.clone(),
            headphone: saved.headphone.clone(),
            headphone_source: saved.headphone_source.clone(),
            import_notes: Vec::new(),
            custom_presets: saved.custom_presets.clone(),
            translucent: saved.translucent,
            follow_default: saved.follow_default,
            per_output: saved.per_output,
            profiles: saved.profiles.clone(),
            reconnect_at: None,
            last_default: None,
            last_default_check: Instant::now(),
            quit: false,
            media: Media::start(),
            updater: Updater::start(),
            mini: false,
            panel_open: false,
            panel_tab: 0,
            visualizer: false,
            night_restore: saved.night_restore,
            custom_tone: saved.custom_tone,
            night_active: None,
            night_check: None,
            direct: cfg!(windows) && saved.direct_capture,
            direct_app: saved.direct_app.clone(),
            direct_choices: Vec::new(),
            restore_check: Instant::now(),
            levels: TrackLevels::load(),
            track: None,
            saved,
            dirty_since: None,
        };
        if let Some(p) = &core.platform {
            p.set_radio_checked(settings.radio_on);
        }
        platform::spawn_volume_watcher(core.params.clone());
        // Fermeture brutale pendant la capture directe : on repasse au câble pour
        // ne pas replanter à chaque lancement.
        #[cfg(windows)]
        let fell_back = crate::direct::crashed_last_time() && core.direct;
        #[cfg(not(windows))]
        let fell_back = false;
        if fell_back {
            core.direct = false;
            crate::crashlog::log("direct capture crashed last time: back to the cable");
        }
        // Un arrêt brutal pendant la capture directe a pu laisser Spotify très bas.
        #[cfg(windows)]
        if !core.direct {
            crate::direct::restore_volumes_now();
        }
        crate::media::set_followed_app(&core.direct_media_key(), core.direct);
        core.params.user_eq.set(core.user_eq.clone());
        core.params.headphone.set(core.headphone.clone());
        core.refresh_devices();
        if (core.sel_in.is_some() || core.direct) && core.sel_out.is_some() {
            core.start();
        }
        if fell_back {
            core.status = "Direct capture closed the app last time, so Radio FX went back to the cable.".into();
        }
        core
    }

    pub fn running(&self) -> bool {
        self.engine.is_some()
    }

    pub fn refresh_devices(&mut self) {
        // Garde la sélection actuelle si elle existe encore, sinon la dernière sauvée.
        let want_in = self.sel_in.map(|i| self.inputs[i].name.clone()).or(self.saved.input.clone());
        let want_out = self.sel_out.map(|i| self.outputs[i].name.clone()).or(self.saved.output.clone());
        self.engine = None;
        self.inputs = audio::list_inputs();
        self.outputs = audio::list_outputs();
        // Câble virtuel : VB-CABLE sur Windows, BlackHole sur Mac.
        let is_cable = |n: &str| {
            let n = n.to_lowercase();
            n.contains("cable") || n.contains("blackhole")
        };
        let find = |list: &[DeviceEntry], name: &Option<String>| {
            name.as_ref().and_then(|n| list.iter().position(|d| &d.name == n))
        };

        // D'abord les périphériques choisis la dernière fois, sinon on devine.
        self.sel_in = find(&self.inputs, &want_in)
            .or_else(|| self.inputs.iter().position(|d| d.name.to_lowercase().contains("cable output")))
            .or_else(|| self.inputs.iter().position(|d| d.name.to_lowercase().contains("blackhole")))
            .or_else(|| self.inputs.iter().position(|d| is_cable(&d.name)));

        // Windows sans câble virtuel : capture directe, rien à installer.
        #[cfg(windows)]
        if self.sel_in.is_none() && !self.direct {
            self.direct = true;
            crate::crashlog::log("no virtual cable: direct capture");
        }
        // Apps de musique proposées : Spotify, celle choisie, et celles lancées.
        #[cfg(windows)]
        {
            use crate::direct::{app_by_id, running_apps, MUSIC_APPS};
            let mut ids = vec![MUSIC_APPS[0].id, app_by_id(&self.direct_app).id];
            ids.extend(running_apps().iter().map(|a| a.id));
            self.direct_choices = MUSIC_APPS.iter().filter(|a| ids.contains(&a.id)).map(|a| (a.id, a.name)).collect();
        }

        let default_out = audio::default_output_name().filter(|n| !is_cable(n));
        self.sel_out = find(&self.outputs, &want_out)
            .or_else(|| find(&self.outputs, &default_out))
            .or_else(|| self.outputs.iter().position(|d| !is_cable(&d.name)));

        // Casque débranché : une autre sortie prend le relais. Avec les réglages
        // par sortie, elle ne doit pas garder ceux du casque.
        if self.per_output
            && let (Some(old), Some(new)) = (want_out, self.current_output_name())
            && old != new
        {
            crate::crashlog::log("output changed: switching to its own settings");
            self.store_profile(old);
            self.load_profile();
        }

        self.status = if self.sel_in.is_none() && !self.direct {
            if cfg!(target_os = "macos") {
                "BlackHole not found. Install BlackHole 2ch (see the README).".into()
            } else {
                "Virtual cable not found. Install VB-CABLE (see the README).".into()
            }
        } else {
            String::new()
        };
    }

    pub fn start(&mut self) {
        self.engine = None;
        let input = match self.sel_in {
            #[cfg(windows)]
            _ if self.direct => Some(audio::Input::App(crate::direct::app_by_id(&self.direct_app))),
            Some(i) => Some(audio::Input::Device(&self.inputs[i].device)),
            None => None,
        };
        let (Some(input), Some(o)) = (input, self.sel_out) else {
            self.status = "Pick an input and an output.".into();
            return;
        };
        match audio::start(input, &self.outputs[o].device, self.params.clone(), self.meters.clone()) {
            Ok(engine) => {
                crate::crashlog::log(&format!("engine started ({} -> {} Hz)", engine.in_rate, engine.out_rate));
                self.status = String::new();
                self.engine = Some(engine);
                self.reconnect_at = None;
            }
            Err(e) => {
                crate::crashlog::log(&format!("engine failed: {e}"));
                self.status = e;
            }
        }
        self.mark_dirty();
    }

    pub fn stop(&mut self) {
        self.engine = None;
        self.reconnect_at = None;
    }

    /// Arrête le moteur si un périphérique a disparu, et prévoit une reconnexion.
    pub fn check_engine(&mut self) {
        let Some(engine) = &self.engine else { return };
        let output_lost = engine.output_failed.load(Ordering::Relaxed);
        if output_lost || engine.failed.load(Ordering::Relaxed) {
            self.status = if output_lost {
                let name = self.current_output_name().unwrap_or_else(|| "The output".into());
                format!("{name} was disconnected. Reconnecting…")
            } else if self.direct {
                self.direct_failure()
            } else {
                "Input lost, reconnecting…".into()
            };
            crate::crashlog::log(&format!("engine stopped: {}", self.status));
            self.engine = None;
            self.reconnect_at = Some(Instant::now() + Duration::from_secs(2));
        }
    }

    /// Pourquoi la capture directe s'est arrêtée (presque toujours : app fermée).
    fn direct_failure(&self) -> String {
        #[cfg(windows)]
        if let Some(st) = self.direct_status() {
            return st.text;
        }
        format!("{} was closed. Waiting for it to come back…", self.direct_app_name())
    }

    /// Retient le volume du morceau qui se termine.
    pub fn finish_track(&mut self) {
        let Some(key) = self.track.take() else { return };
        // La mesure doit être celle de ce morceau, pas du précédent.
        if self.meters.track_epoch.load(Ordering::Acquire) == self.params.track().0 {
            self.levels.remember(key, self.meters.track_lufs.get(), self.meters.track_secs.get());
        }
    }

    /// Suit les changements de morceau, pour l'auto volume. En capture directe
    /// seulement : avec le câble, le lecteur affiché n'est pas toujours ce qu'on entend.
    fn follow_track(&mut self) {
        let now = self.media.with(|np| np.map(|n| track_key(&n.title, &n.artist)));
        // Rien à l'écran (app fermée, lecture qui charge) : on garde le morceau.
        let Some(key) = now.filter(|_| self.direct) else {
            if !self.direct && self.track.take().is_some() {
                self.params.set_track(None);
            }
            return;
        };
        if self.track != Some(key) {
            self.finish_track();
            self.params.set_track(self.levels.get(key));
            self.track = Some(key);
        }
    }

    /// À appeler régulièrement (UI ou zone de notification).
    pub fn tick(&mut self) {
        self.check_engine();
        self.follow_track();
        let now = Instant::now();
        if self.reconnect_at.is_some_and(|at| now >= at) {
            self.refresh_devices();
            self.start();
            self.reconnect_at = (!self.running()).then(|| now + Duration::from_secs(3));
        }
        if self.follow_default && now.duration_since(self.last_default_check) >= Duration::from_secs(2) {
            self.last_default_check = now;
            self.follow_default_output();
        }
        // Volume de Spotify à remettre (capture directe arrêtée, ou Spotify qui
        // n'était pas lancé au moment de l'arrêt).
        #[cfg(windows)]
        if !self.direct && now.duration_since(self.restore_check) >= Duration::from_secs(5) {
            self.restore_check = now;
            if crate::direct::restore_pending() {
                crate::direct::restore_volumes_now();
            }
        }
        if self.night_check.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(15)) {
            self.night_check = Some(now);
            self.update_night_mode();
        }
    }

    /// Preset Night automatique. On n'agit qu'aux changements (début et fin de la
    /// nuit) : si l'utilisateur choisit un autre preset pendant la nuit, on le
    /// laisse, et on ne remet pas les réglages de la veille le matin.
    fn update_night_mode(&mut self) {
        let s = self.settings;
        let night_tone = PRESETS[NIGHT_PRESET].tone;
        let in_window = s.night_auto && platform::local_hour().is_some_and(|h| is_night(h, s.night_start, s.night_end));
        match (in_window, self.night_active) {
            (true, Some(true)) | (false, Some(false)) => return,
            (true, _) => {
                if !s.tone().close_to(&night_tone) {
                    self.night_restore = Some(s.tone());
                    self.set_settings(s.with_tone(night_tone));
                }
            }
            (false, _) => {
                // Matin (ou mode coupé) : on remet les réglages d'avant, seulement
                // si le preset Night est toujours en place.
                if let Some(tone) = self.night_restore.take()
                    && s.tone().close_to(&night_tone) {
                        self.set_settings(s.with_tone(tone));
                    }
                self.mark_dirty();
            }
        }
        self.night_active = Some(in_window);
    }

    /// Capture directe de l'app `id`, ou câble virtuel (None).
    pub fn set_direct(&mut self, app: Option<&str>) {
        crate::crashlog::log(&format!("direct capture: {}", app.unwrap_or("off")));
        self.direct = app.is_some() && cfg!(windows);
        if let Some(id) = app {
            self.direct_app = id.to_string();
        }
        crate::media::set_followed_app(&self.direct_media_key(), self.direct);
        self.engine = None;
        self.start();
        self.mark_dirty();
    }

    /// Nom de l'app capturée.
    pub fn direct_app_name(&self) -> String {
        #[cfg(windows)]
        return crate::direct::app_by_id(&self.direct_app).name.to_string();
        #[cfg(not(windows))]
        return self.direct_app.clone();
    }

    /// Morceau d'identifiant du lecteur Windows de l'app capturée.
    fn direct_media_key(&self) -> String {
        #[cfg(windows)]
        return crate::direct::app_by_id(&self.direct_app).media_key.to_string();
        #[cfg(not(windows))]
        return self.direct_app.clone();
    }

    /// État de la capture directe, à afficher.
    #[cfg(windows)]
    pub fn direct_status(&self) -> Option<crate::direct::DirectStatus> {
        let capture = self.engine.as_ref()?.direct.as_ref()?;
        capture.status.lock().ok().map(|s| s.clone())
    }

    /// À appeler quand on change les réglages du mode nuit : réévalue tout de suite.
    pub fn night_settings_changed(&mut self) {
        self.night_check = None;
    }

    /// Si la sortie par défaut du système change (casque → enceintes…), on suit.
    fn follow_default_output(&mut self) {
        let Some(name) = audio::default_output_name() else { return };
        let lower = name.to_lowercase();
        if lower.contains("cable") || lower.contains("blackhole") || self.last_default.as_deref() == Some(name.as_str()) {
            return;
        }
        let first = self.last_default.is_none();
        self.last_default = Some(name.clone());
        // Au démarrage, on garde la sortie choisie dans l'app.
        if first || self.current_output_name().as_deref() == Some(name.as_str()) {
            return;
        }
        let mut index = self.outputs.iter().position(|d| d.name == name);
        if index.is_none() {
            self.outputs = audio::list_outputs();
            index = self.outputs.iter().position(|d| d.name == name);
        }
        if let Some(i) = index {
            self.switch_output(i);
        }
    }

    pub fn current_output_name(&self) -> Option<String> {
        self.sel_out.and_then(|i| self.outputs.get(i)).map(|d| d.name.clone())
    }

    /// Change de sortie ; avec les réglages par sortie, range ceux de l'ancienne
    /// et reprend ceux de la nouvelle.
    pub fn switch_output(&mut self, index: usize) {
        if self.per_output
            && let Some(old) = self.current_output_name()
        {
            self.store_profile(old);
        }
        self.sel_out = Some(index);
        if self.per_output {
            self.load_profile();
        }
        self.start();
    }

    /// Range les réglages actuels comme ceux de la sortie `output`.
    fn store_profile(&mut self, output: String) {
        let profile = OutputProfile {
            output: output.clone(),
            tone: self.settings.tone(),
            user_eq: self.user_eq.clone(),
            headphone: self.headphone.clone(),
            headphone_source: self.headphone_source.clone(),
            crossfeed: self.settings.crossfeed,
        };
        match self.profiles.iter_mut().find(|p| p.output == output) {
            Some(p) => *p = profile,
            None => self.profiles.push(profile),
        }
        self.mark_dirty();
    }

    fn load_profile(&mut self) {
        let Some(output) = self.current_output_name() else { return };
        if let Some(p) = self.profiles.iter().find(|p| p.output == output).cloned() {
            let mut s = self.settings.with_tone(p.tone);
            s.crossfeed = p.crossfeed;
            self.set_settings(s);
            self.set_user_eq(p.user_eq);
            self.set_headphone(p.headphone, p.headphone_source);
        } else if self.headphone.enabled && !self.headphone.bands.is_empty() {
            // Première fois sur cette sortie : la correction d'un casque n'a pas de
            // sens ailleurs. Elle reste importée, il suffit de la réactiver.
            let mut set = self.headphone.clone();
            set.enabled = false;
            let source = self.headphone_source.clone();
            self.set_headphone(set, source);
        }
    }

    pub fn set_follow_default(&mut self, on: bool) {
        self.follow_default = on;
        self.last_default = None;
        self.mark_dirty();
    }

    pub fn set_per_output(&mut self, on: bool) {
        self.per_output = on;
        self.mark_dirty();
    }

    pub fn set_settings(&mut self, s: Settings) {
        if s == self.settings {
            return;
        }
        self.settings = s;
        if s.matching_preset().is_none() {
            self.custom_tone = Some(s.tone());
        }
        self.params.apply(&s);
        if let Some(p) = &self.platform {
            p.set_radio_checked(s.radio_on);
        }
        self.mark_dirty();
    }

    pub fn set_translucent(&mut self, on: bool) {
        if self.translucent != on {
            self.translucent = on;
            self.mark_dirty();
        }
    }

    pub fn set_accent(&mut self, index: usize) {
        if self.accent != index {
            self.accent = index;
            self.mark_dirty();
        }
    }

    pub fn set_user_eq(&mut self, eq: FilterSet) {
        if eq != self.user_eq {
            self.params.user_eq.set(eq.clone());
            self.user_eq = eq;
            self.mark_dirty();
        }
    }

    pub fn set_headphone(&mut self, set: FilterSet, source: Option<String>) {
        self.params.headphone.set(set.clone());
        self.headphone = set;
        self.headphone_source = source;
        self.mark_dirty();
    }

    /// Importe une config Equalizer APO comme correction casque.
    pub fn import_apo(&mut self, path: &std::path::Path) {
        match crate::apo::import_file(path) {
            Ok(import) => {
                self.import_notes = import.warnings;
                self.set_headphone(import.set, Some(path.display().to_string()));
            }
            Err(e) => self.import_notes = vec![e],
        }
    }

    pub fn save_custom_preset(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let tone = self.settings.tone();
        match self.custom_presets.iter_mut().find(|p| p.name == name) {
            Some(p) => p.tone = tone,
            None => self.custom_presets.push(CustomPreset { name: name.to_string(), tone }),
        }
        self.mark_dirty();
    }

    pub fn delete_custom_preset(&mut self, index: usize) {
        if index < self.custom_presets.len() {
            self.custom_presets.remove(index);
            self.mark_dirty();
        }
    }

    pub fn toggle_radio(&mut self) {
        let mut s = self.settings;
        s.radio_on = !s.radio_on;
        self.set_settings(s);
    }

    pub fn set_autostart(&mut self, on: bool) {
        match platform::set_autostart(on) {
            Ok(()) => self.autostart = on,
            Err(e) => self.status = format!("Launch at startup: {e}"),
        }
    }

    fn mark_dirty(&mut self) {
        self.dirty_since = Some(Instant::now());
    }

    fn current_config(&self) -> Config {
        Config {
            settings: self.settings,
            input: self.sel_in.map(|i| self.inputs[i].name.clone()).or(self.saved.input.clone()),
            output: self.sel_out.map(|i| self.outputs[i].name.clone()).or(self.saved.output.clone()),
            accent: self.accent,
            user_eq: self.user_eq.clone(),
            headphone: self.headphone.clone(),
            headphone_source: self.headphone_source.clone(),
            custom_presets: self.custom_presets.clone(),
            translucent: self.translucent,
            follow_default: self.follow_default,
            per_output: self.per_output,
            profiles: self.profiles.clone(),
            night_restore: self.night_restore,
            custom_tone: self.custom_tone,
            direct_capture: self.direct,
            direct_app: self.direct_app.clone(),
        }
    }

    /// Écrit la config si elle a changé, au plus tôt une seconde après le dernier changement.
    pub fn save_if_due(&mut self) {
        if self.dirty_since.is_some_and(|t| t.elapsed() >= SAVE_DELAY) {
            self.save_now();
        }
    }

    pub fn save_now(&mut self) {
        self.dirty_since = None;
        let config = self.current_config();
        if config != self.saved {
            if let Err(e) = config.save() {
                eprintln!("Can't save settings: {e}");
            }
            self.saved = config;
        }
    }
}

/// Heure `hour` dans la plage [start, end[, qui peut passer minuit (23 h → 7 h).
fn is_night(hour: u8, start: u8, end: u8) -> bool {
    match start.cmp(&end) {
        std::cmp::Ordering::Less => hour >= start && hour < end,
        std::cmp::Ordering::Greater => hour >= start || hour < end,
        std::cmp::Ordering::Equal => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_night;

    #[test]
    fn night_window_wraps_around_midnight() {
        assert!(is_night(23, 23, 7) && is_night(2, 23, 7) && !is_night(7, 23, 7) && !is_night(12, 23, 7));
        assert!(is_night(1, 0, 6) && !is_night(6, 0, 6));
        assert!(!is_night(5, 5, 5));
    }
}
