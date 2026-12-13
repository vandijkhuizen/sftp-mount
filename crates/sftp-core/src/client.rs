use std::io::SeekFrom;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use russh::client;
use russh::keys::{PrivateKeyWithHashAlg, load_secret_key};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{Mutex, RwLock};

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

/// Hoe lang opnieuw verbinden mag duren.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Zo lang mag vooruitgelezen data hergebruikt worden. Een schrijver op de
/// server zelf zien we niet; dit begrenst hoe lang een lezer oude bytes kan
/// krijgen. Opeenvolgende leesacties volgen elkaar binnen milliseconden op.
const READ_AHEAD_MAX_AGE: Duration = Duration::from_secs(1);
/// Na een mislukte poging zo lang meteen een fout geven, zodat de Verkenner
/// niet bij elke klik opnieuw op een time-out wacht.
const RETRY_PAUSE: Duration = Duration::from_secs(5);

/// Eén SSH-verbinding met één SFTP-sessie.
struct Conn {
    // Moet blijven leven zolang de SFTP-sessie bestaat.
    ssh: client::Handle<KnownHostsHandler>,
    sftp: SftpSession,
    /// Telt op bij elke nieuwe verbinding.
    generation: u64,
}

struct Shared {
    opts: ConnectOptions,
    conn: RwLock<Arc<Conn>>,
    /// Tijdstip van de laatste mislukte poging; ook het slot dat zorgt dat
    /// maar één aanroep tegelijk opnieuw verbindt.
    reconnect: Mutex<Option<Instant>>,
    /// Telt elke wijziging aan bestandsinhoud via deze verbinding. Verandert
    /// hij, dan is vooruitgelezen data van alle open bestanden verdacht.
    write_epoch: AtomicU64,
}

/// Verbinding met de server. Valt de verbinding weg (slaapstand, ander
/// netwerk, herstarte server), dan verbindt de eerstvolgende aanroep
/// opnieuw en probeert het nog één keer. Goedkoop te klonen.
#[derive(Clone)]
pub struct Client {
    shared: Arc<Shared>,
}

/// Voert `$body` uit met verbinding `$c`. Gaat het mis door een verbroken
/// verbinding, dan opnieuw verbinden en `$body` nog één keer uitvoeren.
macro_rules! retry {
    ($self:ident, $c:ident => $body:block) => {{
        let $c = $self.current().await?;
        let generation = $c.generation;
        let first: Result<_> = async { $body }.await;
        match first {
            Err(e) if e.is_connection_lost() => {
                tracing::warn!(error = %e, "verbinding verbroken");
                let $c = $self.reconnect(generation).await?;
                async { $body }.await
            }
            other => other,
        }
    }};
}

impl Client {
    pub async fn connect(opts: &ConnectOptions) -> Result<Self> {
        let conn = open_conn(opts, 0).await?;
        // De hostsleutel staat nu in known_hosts; bij opnieuw verbinden
        // moet hij daar ook mee overeenkomen.
        let mut opts = opts.clone();
        opts.accept_new_host_key = false;
        Ok(Self {
            shared: Arc::new(Shared {
                opts,
                conn: RwLock::new(Arc::new(conn)),
                reconnect: Mutex::new(None),
                write_epoch: AtomicU64::new(0),
            }),
        })
    }

    /// De huidige verbinding. Weet russh al dat hij dicht is, dan meteen
    /// opnieuw verbinden in plaats van op een time-out te wachten.
    async fn current(&self) -> Result<Arc<Conn>> {
        let conn = self.shared.conn.read().await.clone();
        if conn.ssh.is_closed() {
            return self.reconnect(conn.generation).await;
        }
        Ok(conn)
    }

    /// Vervangt verbinding `failed` door een nieuwe. Heeft een andere
    /// aanroep dat al gedaan, dan krijg je die nieuwe verbinding.
    async fn reconnect(&self, failed: u64) -> Result<Arc<Conn>> {
        let mut last_failure = self.shared.reconnect.lock().await;
        let conn = self.shared.conn.read().await.clone();
        if conn.generation != failed {
            return Ok(conn);
        }
        if last_failure.is_some_and(|t| t.elapsed() < RETRY_PAUSE) {
            return Err(Error::Disconnected);
        }
        tracing::info!(host = %self.shared.opts.host, "opnieuw verbinden");
        let result =
            tokio::time::timeout(CONNECT_TIMEOUT, open_conn(&self.shared.opts, failed + 1))
                .await
                .unwrap_or(Err(Error::Disconnected));
        match result {
            Ok(new) => {
                *last_failure = None;
                let new = Arc::new(new);
                *self.shared.conn.write().await = new.clone();
                tracing::info!(generation = new.generation, "opnieuw verbonden");
                // De oude verbinding netjes sluiten mag mislukken.
                let _ = conn
                    .ssh
                    .disconnect(russh::Disconnect::ByApplication, "", "nl")
                    .await;
                Ok(new)
            }
            Err(e) => {
                tracing::warn!(error = %e, "opnieuw verbinden mislukt");
                *last_failure = Some(Instant::now());
                Err(e)
            }
        }
    }

    fn write_epoch(&self) -> u64 {
        self.shared.write_epoch.load(Ordering::SeqCst)
    }

    /// Meldt dat bestandsinhoud verandert, zodat andere open bestanden niet
    /// op hun vooruitgelezen data vertrouwen.
    fn bump_write_epoch(&self) {
        self.shared.write_epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// Volgnummer van de huidige verbinding.
    async fn generation(&self) -> u64 {
        self.shared.conn.read().await.generation
    }

    /// Absoluut pad van de thuismap van de ingelogde gebruiker.
    pub async fn home_dir(&self) -> Result<String> {
        retry!(self, c => { Ok(c.sftp.canonicalize(".").await?) })
    }

    pub async fn stat(&self, path: &str) -> Result<Entry> {
        retry!(self, c => {
            let attrs = c.sftp.metadata(path).await?;
            Ok(Entry::from_attrs(file_name(path).to_owned(), &attrs))
        })
    }

    /// Mapinhoud, zonder `.` en `..`.
    pub async fn list_dir(&self, path: &str) -> Result<Vec<Entry>> {
        retry!(self, c => {
            let mut entries: Vec<Entry> = c
                .sftp
                .read_dir(path)
                .await?
                .map(|e| Entry::from_attrs(e.file_name(), &e.metadata()))
                .filter(|e| e.name != "." && e.name != "..")
                .collect();
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(entries)
        })
    }

    pub async fn open(&self, path: &str, mode: OpenMode) -> Result<RemoteFile> {
        if mode == OpenMode::Truncate {
            self.bump_write_epoch();
        }
        let (file, generation) = retry!(self, c => {
            let file = c.sftp.open_with_flags(path, mode.flags()).await?;
            Ok((file, c.generation))
        })?;
        Ok(RemoteFile {
            client: self.clone(),
            path: path.to_string(),
            mode,
            state: Mutex::new(FileState {
                file: Some(file),
                generation,
                read_pos: None,
            }),
        })
    }

    pub async fn create_dir(&self, path: &str) -> Result<()> {
        retry!(self, c => { Ok(c.sftp.create_dir(path).await?) })
    }

    pub async fn remove_file(&self, path: &str) -> Result<()> {
        self.bump_write_epoch();
        retry!(self, c => { Ok(c.sftp.remove_file(path).await?) })
    }

    pub async fn remove_dir(&self, path: &str) -> Result<()> {
        retry!(self, c => { Ok(c.sftp.remove_dir(path).await?) })
    }

    /// Hernoemen. Gebruikt `posix-rename@openssh.com` als dat kan, zodat een
    /// bestaand doel overschreven wordt zoals Windows bij "vervangen" verwacht.
    pub async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        self.bump_write_epoch();
        retry!(self, c => {
            if replace && c.sftp.posix_rename(from, to).await? {
                return Ok(());
            }
            Ok(c.sftp.rename(from, to).await?)
        })
    }

    /// Bestandsgrootte aanpassen (afkappen of verlengen).
    pub async fn set_len(&self, path: &str, len: u64) -> Result<()> {
        self.bump_write_epoch();
        let result = retry!(self, c => {
            let attrs = FileAttributes {
                size: Some(len),
                ..FileAttributes::empty()
            };
            Ok(c.sftp.set_metadata(path, attrs).await?)
        });
        // Ook ná de wijziging: een lezer kan intussen vooruitgelezen hebben.
        self.bump_write_epoch();
        result
    }

    /// Totale en vrije ruimte in bytes, als de server `statvfs@openssh.com` kent.
    pub async fn volume_info(&self, path: &str) -> Result<Option<(u64, u64)>> {
        retry!(self, c => {
            Ok(c
                .sftp
                .fs_info(path)
                .await?
                .map(|s| (s.blocks * s.fragment_size, s.blocks_avail * s.fragment_size)))
        })
    }

    pub async fn close(self) -> Result<()> {
        let conn = self.shared.conn.read().await.clone();
        conn.sftp.close().await?;
        conn.ssh
            .disconnect(russh::Disconnect::ByApplication, "", "nl")
            .await?;
        Ok(())
    }
}

async fn open_conn(opts: &ConnectOptions, generation: u64) -> Result<Conn> {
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

    Ok(Conn {
        ssh,
        sftp,
        generation,
    })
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

/// Een geopend bestand op de server. Lezen en schrijven gebeurt op een
/// expliciete positie, zoals WinFsp dat aanlevert. Na opnieuw verbinden
/// wordt het bestand vanzelf opnieuw geopend op hetzelfde pad.
pub struct RemoteFile {
    client: Client,
    path: String,
    mode: OpenMode,
    state: Mutex<FileState>,
}

struct FileState {
    /// `None` als het bestand bij een verbroken verbinding hoorde.
    file: Option<russh_sftp::client::fs::File>,
    /// Verbinding waarop `file` geopend is.
    generation: u64,
    /// Waar de vorige leesactie ophield. Leest de volgende actie precies
    /// daar verder, dan slaan we de `seek` over: die gooit de vooruitgelezen
    /// data van russh-sftp weg en begint de pijplijn opnieuw.
    /// `None` na een schrijfactie, fout of einde bestand.
    read_pos: Option<ReadMark>,
}

#[derive(Clone, Copy)]
struct ReadMark {
    /// Positie waar de vorige leesactie ophield.
    pos: u64,
    /// `write_epoch` van de client toen die leesactie begon.
    epoch: u64,
    /// Wanneer die leesactie klaar was.
    at: Instant,
}

/// Voert `$body` uit met het open bestand `$f`, en opent het zo nodig
/// opnieuw. Bij een verbroken verbinding: opnieuw verbinden, opnieuw
/// openen en `$body` nog één keer uitvoeren.
macro_rules! with_file {
    ($self:ident, $f:ident, $pos:ident => $body:block) => {{
        let mut state = $self.state.lock().await;
        $self.ensure_open(&mut state).await?;
        let generation = state.generation;
        let first: Result<_> = {
            let FileState { file, read_pos, .. } = &mut *state;
            let $f = file.as_mut().expect("net geopend");
            let $pos = read_pos;
            async { $body }.await
        };
        match first {
            Err(e) if e.is_connection_lost() => {
                tracing::warn!(path = %$self.path, error = %e, "bestand kwijt door verbroken verbinding");
                state.file = None;
                $self.client.reconnect(generation).await?;
                $self.ensure_open(&mut state).await?;
                let FileState { file, read_pos, .. } = &mut *state;
                let $f = file.as_mut().expect("net geopend");
                let $pos = read_pos;
                async { $body }.await
            }
            other => other,
        }
    }};
}

/// Leest in `buf` vanaf `filled` tot hij vol is of het bestand op is.
/// Geeft het nieuwe aantal gevulde bytes.
async fn read_into(
    file: &mut russh_sftp::client::fs::File,
    buf: &mut [u8],
    mut filled: usize,
) -> Result<usize> {
    while filled < buf.len() {
        let n = file.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

impl RemoteFile {
    /// Opent het bestand opnieuw als het bij een oude verbinding hoort.
    async fn ensure_open(&self, state: &mut FileState) -> Result<()> {
        let current = self.client.current().await?;
        if state.file.is_some() && state.generation == current.generation {
            return Ok(());
        }
        // Opnieuw openen mag het bestand niet opnieuw maken of leegmaken.
        let flags = match self.mode {
            OpenMode::Read => OpenFlags::READ,
            _ => OpenFlags::READ | OpenFlags::WRITE,
        };
        tracing::info!(path = %self.path, "bestand opnieuw openen");
        let (file, current) = match current.sftp.open_with_flags(&self.path, flags).await {
            Ok(file) => (file, current),
            Err(e) if Error::from(e.clone()).is_connection_lost() => {
                let current = self.client.reconnect(current.generation).await?;
                (
                    current.sftp.open_with_flags(&self.path, flags).await?,
                    current,
                )
            }
            Err(e) => return Err(e.into()),
        };
        state.file = Some(file);
        state.generation = current.generation;
        state.read_pos = None;
        Ok(())
    }

    /// Leest maximaal `len` bytes vanaf `offset`. Minder bytes = einde bestand.
    pub async fn read_at(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
        with_file!(self, file, read_pos => {
            let epoch = self.client.write_epoch();
            // Eerst wissen (take): bij een fout halverwege moet de volgende
            // keer wel weer gezocht worden.
            let reuse = read_pos.take().is_some_and(|m| {
                m.pos == offset && m.epoch == epoch && m.at.elapsed() < READ_AHEAD_MAX_AGE
            });
            if !reuse {
                file.seek(SeekFrom::Start(offset)).await?;
            }
            let mut buf = vec![0u8; len];
            let mut filled = read_into(file, &mut buf, 0).await?;
            if reuse && filled < len {
                // Te kort zonder seek: misschien een "eof" uit vooruitlezen
                // terwijl het bestand intussen gegroeid is. Een seek wist dat;
                // lees de rest dan alsnog. Zo verandert het overslaan van de
                // seek nooit welke bytes je krijgt.
                file.seek(SeekFrom::Start(offset + filled as u64)).await?;
                filled = read_into(file, &mut buf, filled).await?;
            }
            buf.truncate(filled);
            // Bij het einde van het bestand onthoudt russh-sftp "eof"; dan
            // de volgende keer weer zoeken, voor als het bestand groeit.
            if filled == len {
                *read_pos = Some(ReadMark {
                    pos: offset + filled as u64,
                    epoch,
                    at: Instant::now(),
                });
            }
            Ok(buf)
        })
    }

    pub async fn write_at(&self, offset: u64, data: &[u8]) -> Result<()> {
        // Vooruitgelezen data van alle open bestanden kan nu verouderd zijn;
        // ook ná het schrijven, voor een lezer die intussen vooruitlas.
        self.client.bump_write_epoch();
        let result = with_file!(self, file, read_pos => {
            *read_pos = None;
            file.seek(SeekFrom::Start(offset)).await?;
            file.write_all(data).await?;
            file.flush().await?;
            Ok(())
        });
        self.client.bump_write_epoch();
        result
    }

    pub async fn stat(&self) -> Result<Entry> {
        with_file!(self, file, _read_pos => {
            let attrs = file.metadata().await?;
            Ok(Entry::from_attrs(String::new(), &attrs))
        })
    }

    pub async fn sync(&self) -> Result<()> {
        with_file!(self, file, _read_pos => { Ok(file.sync_all().await?) })
    }

    pub async fn close(self) -> Result<()> {
        let state = self.state.into_inner();
        let Some(file) = state.file else {
            return Ok(());
        };
        // Een bestand van een oude verbinding is al weg.
        if state.generation != self.client.generation().await {
            return Ok(());
        }
        Ok(file.close().await?)
    }
}
