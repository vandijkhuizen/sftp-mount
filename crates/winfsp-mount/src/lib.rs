//! Koppelt een map op een SFTP-server (zoals de Mac mini) als schijfletter in
//! de Windows Verkenner. Gedeeld door de CLI (`winfsp-mount`) en de
//! tray-app (`sftp-tray`).

pub mod config;
mod convert;
#[cfg(windows)]
mod fs;

use std::path::PathBuf;

use sftp_core::ConnectOptions;

#[cfg(windows)]
pub use fs::{MountError, Mounted, init_winfsp};

/// Alles wat nodig is om één schijf te koppelen.
#[derive(Debug, Clone)]
pub struct MountSpec {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Privésleutel. Leeg = de standaardsleutels in `~/.ssh`.
    pub identity: Option<PathBuf>,
    /// Eigen known_hosts-bestand. Leeg = `~/.ssh/known_hosts`.
    pub known_hosts: Option<PathBuf>,
    /// Onbekende hostsleutel opslaan. Alleen na controle van de vingerafdruk.
    pub accept_new_host_key: bool,
    /// Map op de server. Leeg = thuismap; `~/...` = vanaf de thuismap.
    pub remote_root: Option<String>,
    /// Schijfletter, bijvoorbeeld `M:`. Leeg = eerste vrije letter.
    pub drive: Option<String>,
    /// Naam van de schijf in de Verkenner.
    pub label: String,
    /// Hoe lang bestandsinfo in de cache blijft (seconden).
    pub cache_ttl: u64,
}

impl MountSpec {
    pub fn connect_options(&self) -> ConnectOptions {
        let mut opts = ConnectOptions::new(&self.host, &self.user);
        opts.port = self.port;
        opts.identity = self.identity.clone();
        opts.known_hosts = self.known_hosts.clone();
        opts.accept_new_host_key = self.accept_new_host_key;
        opts
    }

    /// Volumeserienummer, verschillend per koppeling zodat Windows twee
    /// schijven niet voor dezelfde aanziet.
    pub fn serial_number(&self) -> u32 {
        // FNV-1a: stabiel tussen versies, in tegenstelling tot DefaultHasher.
        let key = format!(
            "{}@{}:{}|{}|{}",
            self.user,
            self.host,
            self.port,
            self.remote_root.as_deref().unwrap_or(""),
            self.drive.as_deref().unwrap_or("")
        );
        key.bytes().fold(0x811c_9dc5u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        })
    }
}

/// Bepaalt de map op de server. Leeg of `~` is de thuismap, `~/x` is `x`
/// in de thuismap, een relatief pad telt ook vanaf de thuismap.
/// Een `/` aan het eind valt weg.
pub fn resolve_remote_root(remote_root: Option<&str>, home: &str) -> String {
    let home = home.trim_end_matches('/');
    let path = remote_root.map(str::trim).unwrap_or("");
    let joined = match path {
        "" | "~" | "~/" => return home_or_slash(home),
        p if p.starts_with('/') => p.to_string(),
        p => {
            let rel = p.strip_prefix("~/").unwrap_or(p);
            format!("{home}/{rel}")
        }
    };
    let trimmed = joined.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn home_or_slash(home: &str) -> String {
    if home.is_empty() {
        "/".to_string()
    } else {
        home.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/Users/addy";

    #[test]
    fn remote_root_thuismap() {
        assert_eq!(resolve_remote_root(None, HOME), HOME);
        assert_eq!(resolve_remote_root(Some(""), HOME), HOME);
        assert_eq!(resolve_remote_root(Some("~"), HOME), HOME);
        assert_eq!(resolve_remote_root(Some("~/"), "/Users/addy/"), HOME);
    }

    #[test]
    fn remote_root_vanaf_thuismap() {
        assert_eq!(
            resolve_remote_root(Some("~/claude/"), HOME),
            "/Users/addy/claude"
        );
        assert_eq!(
            resolve_remote_root(Some("Documents"), HOME),
            "/Users/addy/Documents"
        );
    }

    #[test]
    fn remote_root_absoluut() {
        assert_eq!(
            resolve_remote_root(Some("/Volumes/Data/"), HOME),
            "/Volumes/Data"
        );
        assert_eq!(resolve_remote_root(Some("/"), HOME), "/");
    }

    #[test]
    fn serienummer_verschilt_per_koppeling() {
        let a = MountSpec {
            host: "mac".into(),
            port: 22,
            user: "addy".into(),
            identity: None,
            known_hosts: None,
            accept_new_host_key: false,
            remote_root: None,
            drive: Some("M:".into()),
            label: "Mac".into(),
            cache_ttl: 5,
        };
        let mut b = a.clone();
        b.drive = Some("N:".into());
        assert_ne!(a.serial_number(), b.serial_number());
        assert_eq!(a.serial_number(), a.clone().serial_number());
    }
}
