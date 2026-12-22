// Pas de console noire derrière la fenêtre en version release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apo;
mod audio;
mod config;
mod crashlog;
#[cfg(windows)]
mod direct;
mod dsp;
mod icon;
mod lyrics;
mod media;
mod params;
mod platform;
mod state;
mod tracks;
mod ui;
mod updater;

use std::sync::Arc;

use platform::PlatformEvent;
use state::Core;

fn native_options() -> eframe::NativeOptions {
    let (rgba, size) = icon::rgba(64);
    eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Radio FX")
            .with_icon(Arc::new(eframe::egui::IconData { rgba, width: size, height: size }))
            .with_inner_size([720.0, 798.0])
            .with_min_inner_size([720.0, 480.0])
            // Barre de titre dessinée par l'app ; fond transparent pour les coins arrondis.
            .with_decorations(false)
            .with_transparent(true),
        ..Default::default()
    }
}

fn main() {
    crashlog::install();
    // Processus de secours : remet le volume de l'app capturée à son retour (voir direct.rs).
    #[cfg(windows)]
    if std::env::args().any(|a| a == "--restore-volumes" || a == "--restore-spotify") {
        direct::restorer_main();
        return;
    }
    // Une seule instance : relancer l'exe ramène simplement la fenêtre existante.
    // Après une mise à jour, l'ancienne version est en train de quitter : on attend.
    let updated = std::env::args().any(|a| a == "--updated");
    let claimed = if updated {
        (0..50).any(|_| {
            let ok = platform::claim_single_instance(false);
            if !ok {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            ok
        })
    } else {
        platform::claim_single_instance(true)
    };
    if !claimed {
        return;
    }
    // `--tray` : lancé au démarrage de Windows, on reste dans la zone de notification.
    let mut show = !(platform::SUPPORTS_TRAY && std::env::args().any(|a| a == "--tray"));

    let platform = match platform::Platform::new(true) {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("System tray unavailable: {e}");
            None
        }
    };
    #[cfg(windows)]
    if platform::spawn_shutdown_watcher(direct::on_session_end) == 0 {
        crashlog::log("shutdown watcher unavailable");
    }
    let mut core = Core::new(platform);

    loop {
        if show {
            let result = eframe::run_native(
                "Radio FX",
                native_options(),
                Box::new(|cc| Ok(Box::new(ui::RadioApp::new(cc, &mut core)))),
            );
            if let Err(e) = result {
                eprintln!("Can't open the window: {e}");
                break;
            }
            if core.quit {
                crashlog::log("quit: window closed");
            }
            core.save_now();
            // Le visualiseur plein écran ne doit pas revenir à la réouverture.
            core.visualizer = false;
            // Sans zone de notification, fermer la fenêtre quitte l'app.
            if core.quit || core.platform.is_none() {
                break;
            }
        }

        // Fenêtre fermée : la fenêtre et son contexte graphique sont libérés,
        // seul le moteur audio continue de tourner.
        platform::trim_memory();
        let Some(platform) = core.platform.as_ref() else { break };
        // Réveil au moins toutes les secondes : reconnexion audio, suivi de la sortie.
        let event = platform.wait(1_000);
        core.tick();
        core.save_if_due();
        show = false;
        match event {
            Some(PlatformEvent::Show) => show = true,
            Some(PlatformEvent::ToggleRadio) => core.toggle_radio(),
            Some(PlatformEvent::Quit) => break,
            None => {}
        }
    }
    core.finish_track();
    core.save_now();
    crashlog::log("quit: settings saved");
    // Arrêter la capture directe remet le volume de Spotify… s'il est lancé.
    // Sinon, un processus de secours attend son retour.
    drop(core);
    crashlog::log("quit: audio stopped");
    #[cfg(windows)]
    {
        if direct::restore_pending() {
            direct::spawn_restorer();
        }
        // Tout est sauvé et arrêté. Une sortie normale fait décharger chaque
        // bibliothèque (affichage, audio…), ce qui prenait plusieurs secondes après
        // avoir ouvert la fenêtre : on termine le processus directement.
        crashlog::log("quit: exiting");
        platform::exit_now();
    }
}
