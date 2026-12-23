// No black console behind the window in release builds.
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

fn native_options(accent: usize) -> eframe::NativeOptions {
    // On macOS, the icon of the app bundle is sharper: keep it.
    let icon = if cfg!(target_os = "macos") {
        eframe::egui::IconData::default()
    } else {
        eframe::egui::IconData { rgba: icon::draw(32, ui::icon_colors(accent)), width: 32, height: 32 }
    };
    eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("HzFX")
            .with_icon(Arc::new(icon))
            .with_inner_size([720.0, 798.0])
            .with_min_inner_size([720.0, 480.0])
            // Title bar drawn by the app; transparent background for the rounded corners.
            .with_decorations(false)
            .with_transparent(true),
        ..Default::default()
    }
}

fn main() {
    crashlog::install();
    // Helper process: restores the captured app's volume when it comes back (see direct.rs).
    #[cfg(windows)]
    if std::env::args().any(|a| a == "--restore-volumes" || a == "--restore-spotify") {
        direct::restorer_main();
        return;
    }
    // Single instance: running the exe again just brings back the existing window.
    // After an update, the old version is still quitting: wait for it.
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
    config::rename_former_folder();
    platform::fix_autostart_path();
    // `--tray`: launched at Windows startup, stay in the system tray.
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
                "HzFX",
                native_options(core.accent),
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
            // The fullscreen visualizer must not come back when the window reopens.
            core.visualizer = false;
            // Without a system tray, closing the window quits the app.
            if core.quit || core.platform.is_none() {
                break;
            }
        }

        // Closed window: the window and its graphics context are freed, only the
        // audio engine keeps running.
        platform::trim_memory();
        let Some(platform) = core.platform.as_ref() else { break };
        // Wakes up at least every second: audio reconnection, output tracking.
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
    let dropouts = core.meters.underruns.load(std::sync::atomic::Ordering::Relaxed);
    crashlog::log(&format!("quit: settings saved ({dropouts} output dropouts since launch)"));
    // Stopping the direct capture restores Spotify's volume… if it is running.
    // Otherwise, a helper process waits for it to come back.
    drop(core);
    crashlog::log("quit: audio stopped");
    #[cfg(windows)]
    {
        if direct::restore_pending() {
            direct::spawn_restorer();
        }
        // Everything is saved and stopped. A normal exit unloads each library
        // (display, audio…), which took several seconds after opening the window:
        // end the process directly.
        crashlog::log("quit: exiting");
        platform::exit_now();
    }
}
