//! WinFsp-bestandssysteem dat elke Verkenner-aanroep vertaalt naar SFTP.
//!
//! WinFsp roept deze methoden aan vanaf zijn eigen threads. Die mogen
//! blokkeren, dus we gebruiken `Handle::block_on` om de async SFTP-laag aan te
//! roepen.

use std::ffi::c_void;
use std::sync::Mutex;

use anyhow::Context;
use sftp_core::{CacheConfig, CachedClient, Client, Entry, OpenMode, RemoteFile};
use tokio::runtime::Handle;
use windows::Win32::Foundation::{
    NTSTATUS, STATUS_ACCESS_DENIED, STATUS_DIRECTORY_NOT_EMPTY, STATUS_END_OF_FILE,
    STATUS_FILE_IS_A_DIRECTORY, STATUS_NOT_A_DIRECTORY, STATUS_OBJECT_NAME_COLLISION,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_UNEXPECTED_IO_ERROR,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::PSECURITY_DESCRIPTOR;
use windows::core::w;
use winfsp::filesystem::{
    DirBuffer, DirInfo, DirMarker, FileInfo, FileSecurity, FileSystemContext, OpenFileInfo,
    VolumeInfo, WideNameInfo,
};
use winfsp::host::{FileSystemHost, MountPoint, VolumeParams};
use winfsp::{FspError, U16CStr};

use crate::convert::{attributes, to_filetime, to_remote};
use crate::{MountSpec, resolve_remote_root};

type FspResult<T> = winfsp::Result<T>;

// Uit ntifs.h / WinFsp; niet in de `windows`-crate.
const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
const FILE_WRITE_DATA: u32 = 0x0002;
const FILE_APPEND_DATA: u32 = 0x0004;
const FSP_CLEANUP_DELETE: u32 = 0x01;

/// Iedereen volledige rechten. De echte rechten bepaalt de Mac mini: wat de
/// SSH-gebruiker niet mag, geeft een "toegang geweigerd" van de server.
const SDDL: windows::core::PCWSTR = w!("O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;WD)");

/// Laadt winfsp-x64.dll uit de installatiemap van WinFsp. Die staat niet in
/// PATH, en zonder de feature `system` zoekt `winfsp_init` alleen op naam.
/// Is de DLL eenmaal geladen, dan vindt `winfsp_init` hem op naam terug.
fn load_installed_winfsp() {
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::{HSTRING, PCWSTR};

    for key in [w!("SOFTWARE\\WOW6432Node\\WinFsp"), w!("SOFTWARE\\WinFsp")] {
        let mut buf = [0u16; 260];
        let mut size = std::mem::size_of_val(&buf) as u32;
        let ok = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key,
                w!("InstallDir"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        }
        .is_ok();
        if !ok {
            continue;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let dir = String::from_utf16_lossy(&buf[..len]);
        let dll = HSTRING::from(format!(
            "{}\\bin\\winfsp-x64.dll",
            dir.trim_end_matches('\\')
        ));
        if unsafe { LoadLibraryW(PCWSTR(dll.as_ptr())) }.is_ok() {
            return;
        }
    }
}

/// Laadt en initialiseert WinFsp. Eén keer per proces aanroepen, vóór de
/// eerste koppeling.
pub fn init_winfsp() -> anyhow::Result<()> {
    load_installed_winfsp();
    winfsp::winfsp_init().context(
        "WinFsp niet gevonden. Installeer het via https://winfsp.dev/rel/ of 'winget install WinFsp.WinFsp'",
    )?;
    Ok(())
}

/// Eén actieve koppeling. Ontkoppelt bij `stop` of als hij wordt opgeruimd.
pub struct Mounted {
    host: Option<FileSystemHost<SftpFs>>,
    /// Map op de Mac die als schijf zichtbaar is.
    pub root: String,
}

impl Mounted {
    /// Verbindt met de server en koppelt de schijf. Blokkeert tot de schijf
    /// klaar is, dus niet aanroepen vanaf een UI-thread. `rt` moet een
    /// multi-thread runtime zijn die blijft draaien zolang de schijf bestaat.
    pub fn start(spec: &MountSpec, rt: &Handle) -> Result<Self, MountError> {
        let opts = spec.connect_options();
        let client = rt
            .block_on(Client::connect(&opts))
            .map_err(MountError::Connect)?;
        let home = rt
            .block_on(client.home_dir())
            .map_err(MountError::Connect)?;
        let root = resolve_remote_root(spec.remote_root.as_deref(), &home);
        tracing::info!(%root, "map op de Mac");
        let host = mount_client(client, &root, spec, rt).map_err(MountError::Mount)?;
        Ok(Self {
            host: Some(host),
            root,
        })
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(mut host) = self.host.take() {
            host.stop();
            host.unmount();
        }
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Waarom koppelen mislukte. Bij `Connect` kan de aanroeper de SFTP-fout
/// bekijken, bijvoorbeeld om een onbekende hostsleutel te laten bevestigen.
#[derive(Debug)]
pub enum MountError {
    Connect(sftp_core::Error),
    Mount(anyhow::Error),
}

impl std::fmt::Display for MountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MountError::Connect(e) => write!(f, "verbinden mislukt: {e}"),
            MountError::Mount(e) => write!(f, "koppelen mislukt: {e:#}"),
        }
    }
}

impl std::error::Error for MountError {}

fn mount_client(
    client: Client,
    root: &str,
    spec: &MountSpec,
    rt: &Handle,
) -> anyhow::Result<FileSystemHost<SftpFs>> {
    let fs = SftpFs {
        client: CachedClient::new(
            client,
            CacheConfig {
                ttl: std::time::Duration::from_secs(spec.cache_ttl),
            },
        ),
        root: root.to_string(),
        rt: rt.clone(),
        label: spec.label.clone(),
        security: security_descriptor()?,
    };

    let mut params = VolumeParams::new();
    params
        .filesystem_name("SFTP")
        .sector_size(4096)
        .sectors_per_allocation_unit(1)
        .max_component_length(255)
        .volume_creation_time(to_filetime(Some(std::time::SystemTime::now())))
        .volume_serial_number(spec.serial_number())
        .file_info_timeout(1000)
        // APFS is standaard hoofdletterongevoelig maar behoudt hoofdletters.
        .case_sensitive_search(false)
        .case_preserved_names(true)
        .unicode_on_disk(true)
        .persistent_acls(true)
        .post_cleanup_when_modified_only(true);

    // Standaard FineGuard: WinFsp mag aanroepen tegelijk uitvoeren.
    let mut host: FileSystemHost<SftpFs> = FileSystemHost::new(params, fs)?;
    match &spec.drive {
        Some(letter) => host
            .mount(letter.as_str())
            .with_context(|| format!("schijfletter {letter} is niet beschikbaar"))?,
        None => host.mount(MountPoint::NextFreeDrive)?,
    }
    host.start()?;
    Ok(host)
}

fn security_descriptor() -> anyhow::Result<Vec<u8>> {
    let mut psd = PSECURITY_DESCRIPTOR::default();
    let mut len = 0u32;
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            SDDL,
            SDDL_REVISION_1,
            &mut psd,
            Some(&mut len as *mut u32),
        )?;
        // Eenmalig bij het starten; het geheugen van Windows laten we lekken.
        Ok(std::slice::from_raw_parts(psd.0 as *const u8, len as usize).to_vec())
    }
}

pub struct SftpFs {
    client: CachedClient,
    root: String,
    rt: Handle,
    label: String,
    security: Vec<u8>,
}

/// Een geopend bestand of map, zoals de Verkenner het ziet.
pub struct FileHandle {
    /// Pad op de Mac.
    path: String,
    is_dir: bool,
    writable: bool,
    /// Het SFTP-bestand wordt pas geopend bij de eerste read of write. De
    /// Verkenner opent bestanden vaak alleen om eigenschappen op te vragen.
    file: Mutex<Option<RemoteFile>>,
    dir_buffer: DirBuffer,
}

fn status(s: NTSTATUS) -> FspError {
    s.into()
}

fn map_err(e: sftp_core::Error) -> FspError {
    if e.is_not_found() {
        status(STATUS_OBJECT_NAME_NOT_FOUND)
    } else if e.is_permission_denied() {
        status(STATUS_ACCESS_DENIED)
    } else {
        tracing::warn!(error = %e, "SFTP-fout");
        status(STATUS_UNEXPECTED_IO_ERROR)
    }
}

fn fill(info: &mut FileInfo, entry: &Entry) {
    info.file_attributes = attributes(entry);
    info.reparse_tag = 0;
    info.file_size = entry.size;
    info.allocation_size = entry.size.div_ceil(4096) * 4096;
    let modified = to_filetime(entry.modified);
    info.creation_time = modified;
    info.last_write_time = modified;
    info.change_time = modified;
    info.last_access_time = to_filetime(entry.accessed).max(modified);
    info.index_number = 0;
    info.hard_links = 0;
    info.ea_size = 0;
}

impl SftpFs {
    fn remote(&self, name: &U16CStr) -> String {
        to_remote(&self.root, &name.to_string_lossy())
    }

    fn block_on<F: std::future::Future>(&self, f: F) -> F::Output {
        self.rt.block_on(f)
    }

    fn stat(&self, path: &str) -> FspResult<Entry> {
        self.block_on(self.client.stat(path))
            .map_err(map_err)?
            .ok_or_else(|| status(STATUS_OBJECT_NAME_NOT_FOUND))
    }

    fn refresh(&self, path: &str, info: &mut FileInfo) -> FspResult<()> {
        self.block_on(self.client.invalidate(path));
        fill(info, &self.stat(path)?);
        Ok(())
    }

    fn copy_security(&self, buf: Option<&mut [c_void]>) -> u64 {
        if let Some(buf) = buf
            && buf.len() >= self.security.len()
        {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.security.as_ptr(),
                    buf.as_mut_ptr() as *mut u8,
                    self.security.len(),
                );
            }
        }
        self.security.len() as u64
    }

    /// Voert `f` uit op het SFTP-bestand en opent het zo nodig eerst.
    fn with_file<T>(
        &self,
        h: &FileHandle,
        f: impl AsyncFnOnce(&RemoteFile) -> sftp_core::Result<T>,
    ) -> FspResult<T> {
        if h.is_dir {
            return Err(status(STATUS_FILE_IS_A_DIRECTORY));
        }
        let mut slot = h.file.lock().unwrap();
        if slot.is_none() {
            let mode = if h.writable {
                OpenMode::ReadWrite
            } else {
                OpenMode::Read
            };
            *slot = Some(
                self.block_on(self.client.open(&h.path, mode))
                    .map_err(map_err)?,
            );
        }
        let file = slot.as_ref().unwrap();
        self.block_on(f(file)).map_err(map_err)
    }

    fn new_handle(&self, path: String, entry: &Entry, writable: bool) -> FileHandle {
        FileHandle {
            path,
            is_dir: entry.is_dir(),
            writable,
            file: Mutex::new(None),
            dir_buffer: DirBuffer::new(),
        }
    }
}

impl FileSystemContext for SftpFs {
    type FileContext = FileHandle;

    fn get_security_by_name(
        &self,
        file_name: &U16CStr,
        security_descriptor: Option<&mut [c_void]>,
        _reparse_point_resolver: impl FnOnce(&U16CStr) -> Option<FileSecurity>,
    ) -> FspResult<FileSecurity> {
        let entry = self.stat(&self.remote(file_name))?;
        Ok(FileSecurity {
            reparse: false,
            sz_security_descriptor: self.copy_security(security_descriptor),
            attributes: attributes(&entry),
        })
    }

    fn open(
        &self,
        file_name: &U16CStr,
        create_options: u32,
        granted_access: u32,
        file_info: &mut OpenFileInfo,
    ) -> FspResult<Self::FileContext> {
        let path = self.remote(file_name);
        let entry = self.stat(&path)?;
        if create_options & FILE_DIRECTORY_FILE != 0 && !entry.is_dir() {
            return Err(status(STATUS_NOT_A_DIRECTORY));
        }
        fill(file_info.as_mut(), &entry);
        let writable = granted_access & (FILE_WRITE_DATA | FILE_APPEND_DATA) != 0;
        Ok(self.new_handle(path, &entry, writable))
    }

    fn close(&self, context: Self::FileContext) {
        if let Some(file) = context.file.into_inner().unwrap()
            && let Err(e) = self.block_on(file.close())
        {
            tracing::warn!(path = %context.path, error = %e, "sluiten mislukt");
        }
    }

    fn create(
        &self,
        file_name: &U16CStr,
        create_options: u32,
        _granted_access: u32,
        _file_attributes: u32,
        _security_descriptor: Option<&[c_void]>,
        _allocation_size: u64,
        _extra_buffer: Option<&[u8]>,
        _extra_buffer_is_reparse_point: bool,
        file_info: &mut OpenFileInfo,
    ) -> FspResult<Self::FileContext> {
        let path = self.remote(file_name);
        if self
            .block_on(self.client.stat(&path))
            .map_err(map_err)?
            .is_some()
        {
            return Err(status(STATUS_OBJECT_NAME_COLLISION));
        }

        let handle = if create_options & FILE_DIRECTORY_FILE != 0 {
            self.block_on(self.client.create_dir(&path))
                .map_err(map_err)?;
            let entry = self.stat(&path)?;
            self.new_handle(path, &entry, false)
        } else {
            let file = self
                .block_on(self.client.open(&path, OpenMode::CreateNew))
                .map_err(map_err)?;
            let entry = self.stat(&path)?;
            let handle = self.new_handle(path, &entry, true);
            *handle.file.lock().unwrap() = Some(file);
            handle
        };
        self.refresh(&handle.path, file_info.as_mut())?;
        Ok(handle)
    }

    fn cleanup(&self, context: &Self::FileContext, _file_name: Option<&U16CStr>, flags: u32) {
        if flags & FSP_CLEANUP_DELETE == 0 {
            return;
        }
        // Eerst het eigen SFTP-handle sluiten; anders kan verwijderen mislukken.
        if let Some(file) = context.file.lock().unwrap().take() {
            let _ = self.block_on(file.close());
        }
        let result = if context.is_dir {
            self.block_on(self.client.remove_dir(&context.path))
        } else {
            self.block_on(self.client.remove_file(&context.path))
        };
        if let Err(e) = result {
            tracing::warn!(path = %context.path, error = %e, "verwijderen mislukt");
        }
    }

    fn flush(
        &self,
        context: Option<&Self::FileContext>,
        file_info: &mut FileInfo,
    ) -> FspResult<()> {
        let Some(h) = context else { return Ok(()) };
        if let Some(file) = h.file.lock().unwrap().as_ref()
            && let Err(e) = self.block_on(file.sync())
        {
            // Niet elke server kent fsync@openssh.com; geen reden om te falen.
            tracing::debug!(error = %e, "sync niet ondersteund");
        }
        self.refresh(&h.path, file_info)
    }

    fn get_file_info(
        &self,
        context: &Self::FileContext,
        file_info: &mut FileInfo,
    ) -> FspResult<()> {
        fill(file_info, &self.stat(&context.path)?);
        Ok(())
    }

    fn get_security(
        &self,
        _context: &Self::FileContext,
        security_descriptor: Option<&mut [c_void]>,
    ) -> FspResult<u64> {
        Ok(self.copy_security(security_descriptor))
    }

    fn overwrite(
        &self,
        context: &Self::FileContext,
        _file_attributes: u32,
        _replace_file_attributes: bool,
        _allocation_size: u64,
        _extra_buffer: Option<&[u8]>,
        file_info: &mut FileInfo,
    ) -> FspResult<()> {
        self.block_on(self.client.set_len(&context.path, 0))
            .map_err(map_err)?;
        self.refresh(&context.path, file_info)
    }

    fn read_directory(
        &self,
        context: &Self::FileContext,
        _pattern: Option<&U16CStr>,
        marker: DirMarker,
        buffer: &mut [u8],
    ) -> FspResult<u32> {
        // Zonder marker begint de Verkenner opnieuw: map opnieuw ophalen.
        if marker.is_none() {
            let entries = self
                .block_on(self.client.list_dir(&context.path))
                .map_err(map_err)?;
            let lock = context.dir_buffer.acquire(true, None)?;

            let mut dir_info: DirInfo = DirInfo::new();
            let is_root_dir = context.path == self.root.trim_end_matches('/')
                || (context.path == "/" && self.root == "/");
            if !is_root_dir {
                let me = self.stat(&context.path)?;
                for dot in [".", ".."] {
                    dir_info.reset();
                    dir_info.set_name(dot)?;
                    fill(dir_info.file_info_mut(), &me);
                    lock.write(&mut dir_info)?;
                }
            }

            for entry in entries.iter() {
                dir_info.reset();
                if dir_info.set_name(&entry.name).is_err() {
                    tracing::warn!(name = %entry.name, "naam te lang, overgeslagen");
                    continue;
                }
                fill(dir_info.file_info_mut(), entry);
                lock.write(&mut dir_info)?;
            }
        }
        Ok(context.dir_buffer.read(marker, buffer))
    }

    fn rename(
        &self,
        context: &Self::FileContext,
        _file_name: &U16CStr,
        new_file_name: &U16CStr,
        replace_if_exists: bool,
    ) -> FspResult<()> {
        let to = self.remote(new_file_name);
        tracing::debug!(from = %context.path, %to, replace_if_exists, "hernoemen");
        if !replace_if_exists
            && self
                .block_on(self.client.stat(&to))
                .map_err(map_err)?
                .is_some()
        {
            return Err(status(STATUS_OBJECT_NAME_COLLISION));
        }
        self.block_on(self.client.rename(&context.path, &to, replace_if_exists))
            .map_err(map_err)
    }

    fn set_basic_info(
        &self,
        context: &Self::FileContext,
        _file_attributes: u32,
        _creation_time: u64,
        _last_access_time: u64,
        _last_write_time: u64,
        _last_change_time: u64,
        file_info: &mut FileInfo,
    ) -> FspResult<()> {
        // Tijden en kenmerken doorzetten naar de Mac kan later; nu negeren we ze.
        fill(file_info, &self.stat(&context.path)?);
        Ok(())
    }

    fn set_delete(
        &self,
        context: &Self::FileContext,
        _file_name: &U16CStr,
        delete_file: bool,
    ) -> FspResult<()> {
        if delete_file && context.is_dir {
            let entries = self
                .block_on(self.client.list_dir(&context.path))
                .map_err(map_err)?;
            if !entries.is_empty() {
                return Err(status(STATUS_DIRECTORY_NOT_EMPTY));
            }
        }
        Ok(())
    }

    fn set_file_size(
        &self,
        context: &Self::FileContext,
        new_size: u64,
        set_allocation_size: bool,
        file_info: &mut FileInfo,
    ) -> FspResult<()> {
        if set_allocation_size {
            // Alleen afkappen als de toegewezen ruimte kleiner wordt dan het bestand.
            let entry = self.stat(&context.path)?;
            if new_size < entry.size {
                self.block_on(self.client.set_len(&context.path, new_size))
                    .map_err(map_err)?;
            }
        } else {
            self.block_on(self.client.set_len(&context.path, new_size))
                .map_err(map_err)?;
        }
        self.refresh(&context.path, file_info)
    }

    fn read(&self, context: &Self::FileContext, buffer: &mut [u8], offset: u64) -> FspResult<u32> {
        let len = buffer.len();
        let data = self.with_file(context, async |f| f.read_at(offset, len).await)?;
        if data.is_empty() && len > 0 {
            return Err(status(STATUS_END_OF_FILE));
        }
        buffer[..data.len()].copy_from_slice(&data);
        Ok(data.len() as u32)
    }

    fn write(
        &self,
        context: &Self::FileContext,
        buffer: &[u8],
        offset: u64,
        write_to_eof: bool,
        constrained_io: bool,
        file_info: &mut FileInfo,
    ) -> FspResult<u32> {
        let size = self
            .block_on(self.client.inner().stat(&context.path))
            .map_err(map_err)?
            .size;
        let offset = if write_to_eof { size } else { offset };
        let mut data = buffer;
        if constrained_io {
            // Paging-I/O mag het bestand niet groter maken.
            if offset >= size {
                fill(file_info, &self.stat(&context.path)?);
                return Ok(0);
            }
            data = &buffer[..buffer.len().min((size - offset) as usize)];
        }
        self.with_file(context, async |f| f.write_at(offset, data).await)?;
        self.refresh(&context.path, file_info)?;
        Ok(data.len() as u32)
    }

    fn get_volume_info(&self, out_volume_info: &mut VolumeInfo) -> FspResult<()> {
        let (total, free) = self
            .block_on(self.client.inner().volume_info(&self.root))
            .ok()
            .flatten()
            .unwrap_or((1 << 40, 1 << 39));
        out_volume_info.total_size = total;
        out_volume_info.free_size = free;
        out_volume_info.set_volume_label(&self.label);
        Ok(())
    }
}
