//! Systeemvak-app voor SFTP-schijven: koppelen en ontkoppelen vanuit het
//! menu, en koppelingen instellen in een venster.
//!
//! De koppelingen staan in `%APPDATA%\sftp-mount\config.toml`; logregels in
//! `%APPDATA%\sftp-mount\sftp-tray.log`.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod icon;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod system;

#[cfg(windows)]
fn main() {
    if let Err(e) = app::run() {
        tracing::error!("{e:#}");
        system::error_box(
            "SFTP-schijven",
            &format!("De app kon niet starten:\n\n{e:#}"),
        );
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("sftp-tray werkt alleen op Windows")
}
