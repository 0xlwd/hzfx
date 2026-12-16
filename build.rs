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
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico")
            .set("ProductName", "Radio FX")
            .set("FileDescription", "Radio FX — son radio FM pour Spotify")
            .set("LegalCopyright", "Radio FX");
        if let Err(e) = res.compile() {
            // Sans les outils de ressources Windows, l'exe reste valide, juste sans icône.
            println!("cargo:warning=Icône non intégrée : {e}");
        }
    }
}
