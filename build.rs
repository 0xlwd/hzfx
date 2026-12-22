//! Build script: commit id (for updates) and, on Windows, the icon and file
//! details embedded in the exe.

use std::process::Command;

fn main() {
    // Commit of this build: given by GitHub Actions, else read from git, else "dev".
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
    // Release followed by updates: "latest" (main) or "experimental".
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
            // Without the Windows resource tools, the exe is still valid, just without an icon.
            println!("cargo:warning=Icon not embedded: {e}");
        }
    }
}
