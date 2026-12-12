//! Instellingen van de tray-app: een lijst koppelingen in een TOML-bestand,
//! standaard `%APPDATA%\sftp-mount\config.toml`.
//!
//! Er staan geen wachtwoorden in: inloggen gaat met een SSH-sleutel.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::MountSpec;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, rename = "mount")]
    pub mounts: Vec<MountConfig>,
}

/// Eén koppeling zoals de gebruiker hem instelt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MountConfig {
    /// Naam in het menu en in de Verkenner.
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub user: String,
    /// Privésleutel. Leeg = de standaardsleutels in `~/.ssh`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<PathBuf>,
    /// Map op de server, bijvoorbeeld `~/claude`. Leeg = thuismap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_root: Option<String>,
    /// Schijfletter, bijvoorbeeld `M:`. Leeg = geen letter: de koppeling
    /// verschijnt dan als map, zie [`MountConfig::mount_point`].
    #[serde(default)]
    pub drive: String,
    /// Koppelen zodra de tray-app start.
    #[serde(default)]
    pub auto_connect: bool,
    /// Hoe lang bestandsinfo in de cache blijft (seconden).
    #[serde(default = "default_cache_ttl")]
    pub cache_ttl: u64,
}

fn default_port() -> u16 {
    22
}

fn default_cache_ttl() -> u64 {
    5
}

impl MountConfig {
    pub fn new() -> Self {
        Self {
            name: String::new(),
            host: String::new(),
            port: default_port(),
            user: String::new(),
            identity: None,
            remote_root: None,
            drive: String::new(),
            auto_connect: false,
            cache_ttl: default_cache_ttl(),
        }
    }

    /// Heeft deze koppeling een schijfletter?
    pub fn has_drive(&self) -> bool {
        !self.drive.trim().is_empty()
    }

    /// Waar de koppeling verschijnt: de schijfletter, of anders een map
    /// met de naam van de koppeling in `folder_base`.
    pub fn mount_point(&self, folder_base: &Path) -> String {
        match normalize_drive(&self.drive) {
            Some(drive) => drive,
            None => folder_base
                .join(folder_name(&self.name))
                .display()
                .to_string(),
        }
    }

    pub fn to_spec(&self) -> MountSpec {
        MountSpec {
            host: self.host.trim().to_string(),
            port: self.port,
            user: self.user.trim().to_string(),
            identity: self.identity.clone(),
            known_hosts: None,
            accept_new_host_key: false,
            remote_root: self.remote_root.clone(),
            drive: normalize_drive(&self.drive),
            label: self.name.clone(),
            cache_ttl: self.cache_ttl,
        }
    }
}

impl Default for MountConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// Maakt van een naam een geldige mapnaam in Windows.
pub fn folder_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim_end_matches(['.', ' ']).trim();
    if cleaned.is_empty() {
        "Koppeling".to_string()
    } else {
        cleaned.to_string()
    }
}

/// Schrijft een schijfletter als `M:`. Geeft `None` als het geen letter is.
pub fn normalize_drive(input: &str) -> Option<String> {
    let s = input.trim().trim_end_matches(['\\', '/']);
    let s = s.strip_suffix(':').unwrap_or(s);
    let mut chars = s.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => Some(format!("{}:", c.to_ascii_uppercase())),
        _ => None,
    }
}

impl Config {
    /// `%APPDATA%\sftp-mount\config.toml` (of `~/.config/...` buiten Windows).
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("sftp-mount").join("config.toml")
    }

    /// Leest de config. Bestaat het bestand niet, dan is de lijst leeg.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text)
                .with_context(|| format!("{} is geen geldige config", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("{} niet te lezen", path.display())),
        }
    }

    /// Schrijft de config via een tijdelijk bestand, zodat een half
    /// geschreven bestand nooit de oude vervangt.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("map {} niet te maken", dir.display()))?;
        }
        let text = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)
            .with_context(|| format!("{} niet te schrijven", tmp.display()))?;
        std::fs::rename(&tmp, path)
            .with_context(|| format!("{} niet te vervangen", path.display()))?;
        Ok(())
    }

    /// Controleert de hele lijst. Geeft de eerste fout in gewone taal.
    pub fn validate(&self) -> Result<(), String> {
        for (i, m) in self.mounts.iter().enumerate() {
            m.validate()?;
            for other in &self.mounts[..i] {
                if other.name.trim().eq_ignore_ascii_case(m.name.trim()) {
                    return Err(format!("De naam '{}' komt twee keer voor.", m.name.trim()));
                }
                if folder_name(&other.name).eq_ignore_ascii_case(&folder_name(&m.name)) {
                    return Err(format!(
                        "De namen '{}' en '{}' geven dezelfde map in de Verkenner.",
                        other.name.trim(),
                        m.name.trim()
                    ));
                }
                let drive = normalize_drive(&m.drive);
                if drive.is_some() && normalize_drive(&other.drive) == drive {
                    return Err(format!(
                        "Schijfletter {} is al in gebruik door '{}'.",
                        drive.unwrap_or_default(),
                        other.name.trim()
                    ));
                }
            }
        }
        Ok(())
    }
}

impl MountConfig {
    pub fn validate(&self) -> Result<(), String> {
        let name = if self.name.trim().is_empty() {
            return Err("Geef de koppeling een naam.".into());
        } else {
            self.name.trim()
        };
        if self.host.trim().is_empty() {
            return Err(format!("Vul bij '{name}' de server in."));
        }
        if self.user.trim().is_empty() {
            return Err(format!("Vul bij '{name}' de gebruikersnaam in."));
        }
        if self.port == 0 {
            return Err(format!("De poort bij '{name}' is ongeldig."));
        }
        if self.has_drive() && normalize_drive(&self.drive).is_none() {
            return Err(format!(
                "De schijfletter bij '{name}' is ongeldig. Kies er een als M:, of geen."
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac(name: &str, drive: &str) -> MountConfig {
        MountConfig {
            name: name.into(),
            host: "10.50.20.177".into(),
            user: "addy".into(),
            drive: drive.into(),
            remote_root: Some("~/claude/".into()),
            ..MountConfig::new()
        }
    }

    #[test]
    fn schijfletter_normaliseren() {
        assert_eq!(normalize_drive("m"), Some("M:".into()));
        assert_eq!(normalize_drive(" n: "), Some("N:".into()));
        assert_eq!(normalize_drive("Z:\\"), Some("Z:".into()));
        assert_eq!(normalize_drive("MN"), None);
        assert_eq!(normalize_drive("1:"), None);
        assert_eq!(normalize_drive(""), None);
    }

    #[test]
    fn opslaan_en_lezen() {
        let dir = std::env::temp_dir().join(format!("sftp-mount-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let config = Config {
            mounts: vec![mac("Mac mini", "M:"), mac("Claude", "N:")],
        };
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ontbrekend_bestand_is_lege_lijst() {
        let path = std::env::temp_dir().join("bestaat-niet-sftp-mount.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
    }

    #[test]
    fn minimale_config_krijgt_standaardwaarden() {
        let config: Config = toml::from_str(
            "[[mount]]\nname = \"Mac\"\nhost = \"mac\"\nuser = \"addy\"\ndrive = \"M:\"\n",
        )
        .unwrap();
        assert_eq!(config.mounts[0].port, 22);
        assert_eq!(config.mounts[0].cache_ttl, 5);
        assert!(!config.mounts[0].auto_connect);
    }

    #[test]
    fn dubbele_letter_of_naam_geweigerd() {
        let ok = Config {
            mounts: vec![mac("A", "M:"), mac("B", "N:")],
        };
        assert!(ok.validate().is_ok());
        let letter = Config {
            mounts: vec![mac("A", "M:"), mac("B", "m")],
        };
        assert!(letter.validate().unwrap_err().contains("M"));
        let naam = Config {
            mounts: vec![mac("A", "M:"), mac("a", "N:")],
        };
        assert!(naam.validate().is_err());
    }

    #[test]
    fn zonder_schijfletter_wordt_map() {
        let base = Path::new("C:\\Users\\addy\\SFTP");
        let mut m = mac("Mac: mini?", "");
        assert!(m.validate().is_ok());
        assert_eq!(m.to_spec().drive, None);
        // Via join, zodat de test ook op macOS (met /) klopt.
        assert_eq!(
            m.mount_point(base),
            base.join("Mac_ mini_").display().to_string()
        );
        m.drive = "m".into();
        assert_eq!(m.mount_point(base), "M:");
        assert_eq!(m.to_spec().drive, Some("M:".into()));
        let twee = Config {
            mounts: vec![mac("A", ""), mac("B", "")],
        };
        assert!(twee.validate().is_ok());
    }

    #[test]
    fn mapnaam_opschonen() {
        assert_eq!(folder_name(" Mac mini. "), "Mac mini");
        assert_eq!(folder_name("a/b\\c"), "a_b_c");
        assert_eq!(folder_name("..."), "Koppeling");
    }

    #[test]
    fn lege_velden_geweigerd() {
        assert!(MountConfig::new().validate().is_err());
        let mut m = mac("A", "M:");
        m.host.clear();
        assert!(m.validate().is_err());
    }
}
