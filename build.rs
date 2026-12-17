//! Script de build : identifiant du commit (pour les mises à jour) et, pour
//! Windows, icône et infos de fichier intégrées à l'exe.

use std::process::Command;

fn main() {
    // Commit de ce build : fourni par GitHub Actions, sinon lu dans git, sinon « dev ».
    let commit = std::env::var("GITHUB_SHA")
        .ok()
        .or_else(|| {
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })
        .unwrap_or_else(|| "dev".into());
    println!("cargo:rustc-env=RADIO_FX_COMMIT={commit}");
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    // Release suivie par les mises à jour : « latest » (main) ou « experimental ».
    let channel = std::env::var("RADIO_FX_CHANNEL").unwrap_or_else(|_| "latest".into());
    println!("cargo:rustc-env=RADIO_FX_CHANNEL={channel}");
    println!("cargo:rerun-if-env-changed=RADIO_FX_CHANNEL");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico")
            .set("ProductName", "Radio FX")
            .set("FileDescription", "Radio FX — FM radio sound for Spotify")
            .set("LegalCopyright", "Radio FX");
        if let Err(e) = res.compile() {
            // Sans les outils de ressources Windows, l'exe reste valide, juste sans icône.
            println!("cargo:warning=Icon not embedded: {e}");
        }
    }
}
