use std::io::SeekFrom;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use russh::client;
use russh::keys::{PrivateKeyWithHashAlg, load_secret_key};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::host_key::KnownHostsHandler;
use crate::{Error, Result};

/// Sleutelbestanden die we proberen als er geen expliciete sleutel is opgegeven.
const DEFAULT_KEYS: &[&str] = &["id_ed25519", "id_ecdsa", "id_rsa"];

#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Privésleutel. Leeg = de standaardsleutels in `~/.ssh` proberen.
    pub identity: Option<PathBuf>,
    /// Wachtwoord voor een versleutelde privésleutel.
    pub key_passphrase: Option<String>,
    /// Onbekende hostsleutel accepteren en opslaan (alleen de eerste keer gebruiken).
    pub accept_new_host_key: bool,
    /// Eigen known_hosts-bestand; leeg = `~/.ssh/known_hosts`.
    pub known_hosts: Option<PathBuf>,
}

impl ConnectOptions {
    pub fn new(host: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            port: 22,
            user: user.into(),
            identity: None,
            key_passphrase: None,
            accept_new_host_key: false,
            known_hosts: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}

/// Informatie over een bestand of map op de Mac mini.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub readonly: bool,
}

impl Entry {
    fn from_attrs(name: String, attrs: &FileAttributes) -> Self {
        let file_type = attrs.file_type();
        let kind = if file_type.is_dir() {
            EntryKind::Dir
        } else if file_type.is_file() {
            EntryKind::File
        } else if file_type.is_symlink() {
            EntryKind::Symlink
        } else {
            EntryKind::Other
        };
        Self {
            name,
            kind,
            size: attrs.size.unwrap_or(0),
            modified: attrs.modified().ok(),
            accessed: attrs.accessed().ok(),
            readonly: attrs.permissions().is_readonly(),
        }
    }

    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    Read,
    ReadWrite,
    /// Nieuw bestand maken; mislukt als het al bestaat.
    CreateNew,
    /// Maken of leegmaken.
    Truncate,
}

impl OpenMode {
    fn flags(self) -> OpenFlags {
        match self {
            OpenMode::Read => OpenFlags::READ,
            OpenMode::ReadWrite => OpenFlags::READ | OpenFlags::WRITE,
            OpenMode::CreateNew => {
                OpenFlags::READ | OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE
            }
            OpenMode::Truncate => {
                OpenFlags::READ | OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE
            }
        }
    }
}

/// Eén SSH-verbinding met één SFTP-sessie. Goedkoop te delen via `Arc`.
pub struct Client {
    // Moet blijven leven zolang de SFTP-sessie bestaat.
    ssh: client::Handle<KnownHostsHandler>,
    sftp: SftpSession,
}

impl Client {
    pub async fn connect(opts: &ConnectOptions) -> Result<Self> {
        let config = Arc::new(client::Config {
            keepalive_interval: Some(Duration::from_secs(30)),
            ..Default::default()
        });
        let handler = KnownHostsHandler {
            host: opts.host.clone(),
            port: opts.port,
            accept_new: opts.accept_new_host_key,
            known_hosts: opts.known_hosts.clone(),
        };

        tracing::info!(host = %opts.host, port = opts.port, "verbinden");
        let mut ssh = client::connect(config, (opts.host.as_str(), opts.port), handler).await?;

        authenticate(&mut ssh, opts).await?;

        let channel = ssh.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        let sftp = SftpSession::new(channel.into_stream()).await?;
        tracing::info!("SFTP-sessie geopend");

        Ok(Self { ssh, sftp })
    }

    /// Absoluut pad van de thuismap van de ingelogde gebruiker.
    pub async fn home_dir(&self) -> Result<String> {
        Ok(self.sftp.canonicalize(".").await?)
    }

    pub async fn stat(&self, path: &str) -> Result<Entry> {
        let attrs = self.sftp.metadata(path).await?;
        Ok(Entry::from_attrs(file_name(path).to_owned(), &attrs))
    }

    /// Mapinhoud, zonder `.` en `..`.
    pub async fn list_dir(&self, path: &str) -> Result<Vec<Entry>> {
        let mut entries: Vec<Entry> = self
            .sftp
            .read_dir(path)
            .await?
            .map(|e| Entry::from_attrs(e.file_name(), &e.metadata()))
            .filter(|e| e.name != "." && e.name != "..")
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    pub async fn open(&self, path: &str, mode: OpenMode) -> Result<RemoteFile> {
        let file = self.sftp.open_with_flags(path, mode.flags()).await?;
        Ok(RemoteFile {
            inner: Mutex::new(file),
        })
    }

    pub async fn create_dir(&self, path: &str) -> Result<()> {
        Ok(self.sftp.create_dir(path).await?)
    }

    pub async fn remove_file(&self, path: &str) -> Result<()> {
        Ok(self.sftp.remove_file(path).await?)
    }

    pub async fn remove_dir(&self, path: &str) -> Result<()> {
        Ok(self.sftp.remove_dir(path).await?)
    }

    /// Hernoemen. Gebruikt `posix-rename@openssh.com` als dat kan, zodat een
    /// bestaand doel overschreven wordt zoals Windows bij "vervangen" verwacht.
    pub async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        if replace && self.sftp.posix_rename(from, to).await? {
            return Ok(());
        }
        Ok(self.sftp.rename(from, to).await?)
    }

    /// Bestandsgrootte aanpassen (afkappen of verlengen).
    pub async fn set_len(&self, path: &str, len: u64) -> Result<()> {
        let attrs = FileAttributes {
            size: Some(len),
            ..FileAttributes::empty()
        };
        Ok(self.sftp.set_metadata(path, attrs).await?)
    }

    /// Totale en vrije ruimte in bytes, als de server `statvfs@openssh.com` kent.
    pub async fn volume_info(&self, path: &str) -> Result<Option<(u64, u64)>> {
        Ok(self
            .sftp
            .fs_info(path)
            .await?
            .map(|s| (s.blocks * s.fragment_size, s.blocks_avail * s.fragment_size)))
    }

    pub async fn close(self) -> Result<()> {
        self.sftp.close().await?;
        self.ssh
            .disconnect(russh::Disconnect::ByApplication, "", "nl")
            .await?;
        Ok(())
    }
}

async fn authenticate(
    ssh: &mut client::Handle<KnownHostsHandler>,
    opts: &ConnectOptions,
) -> Result<()> {
    let candidates: Vec<PathBuf> = match &opts.identity {
        Some(path) => vec![path.clone()],
        None => {
            let ssh_dir = std::env::home_dir().ok_or(Error::NoKey)?.join(".ssh");
            DEFAULT_KEYS
                .iter()
                .map(|name| ssh_dir.join(name))
                .filter(|p| p.exists())
                .collect()
        }
    };
    if candidates.is_empty() {
        return Err(Error::NoKey);
    }

    let rsa_hash = ssh.best_supported_rsa_hash().await?.flatten();
    for path in &candidates {
        let key = match load_secret_key(path, opts.key_passphrase.as_deref()) {
            Ok(key) => key,
            Err(e) => {
                tracing::warn!(key = %path.display(), error = %e, "sleutel overgeslagen");
                continue;
            }
        };
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), rsa_hash);
        if ssh.authenticate_publickey(&opts.user, key).await?.success() {
            tracing::info!(key = %path.display(), user = %opts.user, "ingelogd");
            return Ok(());
        }
    }

    Err(Error::AuthFailed {
        user: opts.user.clone(),
        tried: candidates
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
    })
}

fn file_name(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

/// Een geopend bestand op de Mac mini. Lezen en schrijven gebeurt op een
/// expliciete positie, zoals WinFsp dat aanlevert.
pub struct RemoteFile {
    inner: Mutex<russh_sftp::client::fs::File>,
}

impl RemoteFile {
    /// Leest maximaal `len` bytes vanaf `offset`. Minder bytes = einde bestand.
    pub async fn read_at(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
        let mut file = self.inner.lock().await;
        file.seek(SeekFrom::Start(offset)).await?;
        let mut buf = vec![0u8; len];
        let mut filled = 0;
        while filled < len {
            let n = file.read(&mut buf[filled..]).await?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        buf.truncate(filled);
        Ok(buf)
    }

    pub async fn write_at(&self, offset: u64, data: &[u8]) -> Result<()> {
        let mut file = self.inner.lock().await;
        file.seek(SeekFrom::Start(offset)).await?;
        file.write_all(data).await?;
        file.flush().await?;
        Ok(())
    }

    pub async fn stat(&self) -> Result<Entry> {
        let file = self.inner.lock().await;
        let attrs = file.metadata().await?;
        Ok(Entry::from_attrs(String::new(), &attrs))
    }

    pub async fn sync(&self) -> Result<()> {
        Ok(self.inner.lock().await.sync_all().await?)
    }

    pub async fn close(self) -> Result<()> {
        Ok(self.inner.into_inner().close().await?)
    }
}
