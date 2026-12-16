//! État de l'application qui survit à la fermeture de la fenêtre : moteur audio,
//! réglages, périphériques, intégration système.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::audio::{self, DeviceEntry, Engine};
use crate::config::Config;
use crate::media::Media;
use crate::params::{Meters, Params, Settings};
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
    /// Demande de fermeture complète (et pas seulement de la fenêtre).
    pub quit: bool,
    /// Morceau en cours, lu en tâche de fond.
    pub media: Media,
    /// Vérification et installation des mises à jour.
    pub updater: Updater,
    /// Fenêtre en mode compact (gardé si on ferme puis rouvre la fenêtre).
    pub mini: bool,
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
            quit: false,
            media: Media::start(),
            updater: Updater::start(),
            mini: false,
            saved,
            dirty_since: None,
        };
        if let Some(p) = &core.platform {
            p.set_radio_checked(settings.radio_on);
        }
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
        self.engine = None;
        self.inputs = audio::list_inputs();
        self.outputs = audio::list_outputs();
        let is_cable = |n: &str| n.to_lowercase().contains("cable");
        let find = |list: &[DeviceEntry], name: &Option<String>| {
            name.as_ref().and_then(|n| list.iter().position(|d| &d.name == n))
        };

        // D'abord les périphériques choisis la dernière fois, sinon on devine.
        self.sel_in = find(&self.inputs, &self.saved.input)
            .or_else(|| self.inputs.iter().position(|d| d.name.to_lowercase().contains("cable output")))
            .or_else(|| self.inputs.iter().position(|d| is_cable(&d.name)));

        let default_out = audio::default_output_name().filter(|n| !is_cable(n));
        self.sel_out = find(&self.outputs, &self.saved.output)
            .or_else(|| find(&self.outputs, &default_out))
            .or_else(|| self.outputs.iter().position(|d| !is_cable(&d.name)));

        self.status = if self.sel_in.is_none() {
            "Câble virtuel introuvable. Installe VB-CABLE (voir le README).".into()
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
    }

    /// Arrête le moteur si un périphérique a disparu.
    pub fn check_engine(&mut self) {
        if self.engine.as_ref().is_some_and(|e| e.failed.load(Ordering::Relaxed)) {
            self.engine = None;
            self.status = "Périphérique perdu. Relance avec le bouton marche.".into();
        }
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

    pub fn set_accent(&mut self, index: usize) {
        if self.accent != index {
            self.accent = index;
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
