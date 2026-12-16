// Pas de console noire derrière la fenêtre en version release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apo;
mod audio;
mod config;
mod dsp;
mod icon;
mod lyrics;
mod media;
mod params;
mod platform;
mod state;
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
            .with_inner_size([720.0, 820.0])
            .with_min_inner_size([720.0, 480.0])
            // Barre de titre dessinée par l'app ; fond transparent pour les coins arrondis.
            .with_decorations(false)
            .with_transparent(true),
        ..Default::default()
    }
}

fn main() {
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
            eprintln!("Zone de notification indisponible : {e}");
            None
        }
    };
    let mut core = Core::new(platform);

    loop {
        if show {
            let result = eframe::run_native(
                "Radio FX",
                native_options(),
                Box::new(|cc| Ok(Box::new(ui::RadioApp::new(cc, &mut core)))),
            );
            if let Err(e) = result {
                eprintln!("Impossible d'ouvrir la fenêtre : {e}");
                break;
            }
            core.save_now();
            // Sans zone de notification, fermer la fenêtre quitte l'app.
            if core.quit || core.platform.is_none() {
                break;
            }
        }

        // Fenêtre fermée : la fenêtre et son contexte graphique sont libérés,
        // seul le moteur audio continue de tourner.
        platform::trim_memory();
        let Some(event) = core.platform.as_ref().map(|p| p.wait()) else { break };
        match event {
            PlatformEvent::Show => show = true,
            PlatformEvent::ToggleRadio => {
                core.toggle_radio();
                core.save_now();
                show = false;
            }
            PlatformEvent::Quit => break,
        }
    }
    core.save_now();
}
