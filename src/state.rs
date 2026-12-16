//! État de l'application qui survit à la fermeture de la fenêtre : moteur audio,
//! réglages, périphériques, intégration système.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::audio::{self, DeviceEntry, Engine};
use crate::config::{Config, OutputProfile};
use crate::media::Media;
use crate::params::{CustomPreset, FilterSet, Meters, Params, Settings};
use crate::platform::{self, Platform};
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
            saved,
            dirty_since: None,
        };
        if let Some(p) = &core.platform {
            p.set_radio_checked(settings.radio_on);
        }
        platform::spawn_volume_watcher(core.params.clone());
        core.params.user_eq.set(core.user_eq.clone());
        core.params.headphone.set(core.headphone.clone());
        core.refresh_devices();
        if core.sel_in.is_some() && core.sel_out.is_some() {
            core.start();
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

        let default_out = audio::default_output_name().filter(|n| !is_cable(n));
        self.sel_out = find(&self.outputs, &want_out)
            .or_else(|| find(&self.outputs, &default_out))
            .or_else(|| self.outputs.iter().position(|d| !is_cable(&d.name)));

        self.status = if self.sel_in.is_none() {
            if cfg!(target_os = "macos") {
                "BlackHole introuvable. Installe BlackHole 2ch (voir le README).".into()
            } else {
                "Câble virtuel introuvable. Installe VB-CABLE (voir le README).".into()
            }
        } else {
            String::new()
        };
    }

    pub fn start(&mut self) {
        self.engine = None;
        let (Some(i), Some(o)) = (self.sel_in, self.sel_out) else {
            self.status = "Choisis une entrée et une sortie.".into();
            return;
        };
        match audio::start(
            &self.inputs[i].device,
            &self.outputs[o].device,
            self.params.clone(),
            self.meters.clone(),
        ) {
            Ok(engine) => {
                self.status = String::new();
                self.engine = Some(engine);
            }
            Err(e) => self.status = e,
        }
        self.mark_dirty();
    }

    pub fn stop(&mut self) {
        self.engine = None;
        self.reconnect_at = None;
    }

    /// Arrête le moteur si un périphérique a disparu, et prévoit une reconnexion.
    pub fn check_engine(&mut self) {
        if self.engine.as_ref().is_some_and(|e| e.failed.load(Ordering::Relaxed)) {
            self.engine = None;
            self.status = "Périphérique perdu : reconnexion en cours…".into();
            self.reconnect_at = Some(Instant::now() + Duration::from_secs(2));
        }
    }

    /// À appeler régulièrement (UI ou zone de notification).
    pub fn tick(&mut self) {
        self.check_engine();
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
        if self.per_output {
            self.store_profile();
        }
        self.sel_out = Some(index);
        if self.per_output {
            self.load_profile();
        }
        self.start();
    }

    fn store_profile(&mut self) {
        let Some(output) = self.current_output_name() else { return };
        let profile = OutputProfile {
            output: output.clone(),
            tone: self.settings.tone(),
            user_eq: self.user_eq.clone(),
            headphone: self.headphone.clone(),
            headphone_source: self.headphone_source.clone(),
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
            let s = self.settings.with_tone(p.tone);
            self.set_settings(s);
            self.set_user_eq(p.user_eq);
            self.set_headphone(p.headphone, p.headphone_source);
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
            Err(e) => self.status = format!("Démarrage automatique : {e}"),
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
                eprintln!("Sauvegarde impossible : {e}");
            }
            self.saved = config;
        }
    }
}
