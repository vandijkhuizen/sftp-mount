//! Kleine Windows-functies: starten bij aanmelden, één exemplaar,
//! meldingsvensters en de Verkenner openen.

use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};

use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_SZ,
    RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    MB_YESNO, MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::core::{HSTRING, PCWSTR, w};

const RUN_KEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: windows::core::PCWSTR = w!("sftp-tray");

/// Staat de app in de lijst van programma's die starten bij aanmelden?
pub fn autostart_enabled() -> bool {
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
    }
    .is_ok()
}

/// Zet starten bij aanmelden aan of uit voor deze exe.
pub fn set_autostart(on: bool) -> anyhow::Result<()> {
    if on {
        let exe = std::env::current_exe()?;
        let command: Vec<u16> = format!("\"{}\"", exe.display())
            .encode_utf16()
            .chain(Some(0))
            .collect();
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_VALUE,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                (command.len() * 2) as u32,
            )
        }
        .ok()?;
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE) }.ok()?;
    }
    Ok(())
}

/// Naam van het item in de zijbalk van de Verkenner.
pub const EXPLORER_NAME: &str = "SFTP-schijven";
/// Vaste CLSID van dat item, alleen voor deze app.
const EXPLORER_CLSID: &str = "{660D44AE-B884-456D-B9FA-925253C257AC}";
const NAMESPACE_KEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Desktop\\NameSpace";
const HIDE_DESKTOP_KEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\HideDesktopIcons\\NewStartPanel";

/// Map waarin koppelingen zonder schijfletter verschijnen: `%USERPROFILE%\SFTP`.
pub fn folder_base() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\"))
        .join("SFTP")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn set_value(
    key: &str,
    name: Option<&str>,
    kind: REG_VALUE_TYPE,
    data: &[u8],
) -> anyhow::Result<()> {
    let key = wide(key);
    let name = name.map(wide);
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())),
            kind.0,
            Some(data.as_ptr().cast()),
            data.len() as u32,
        )
    }
    .ok()?;
    Ok(())
}

fn set_text(key: &str, name: Option<&str>, value: &str, expand: bool) -> anyhow::Result<()> {
    let bytes: Vec<u8> = wide(value).iter().flat_map(|c| c.to_le_bytes()).collect();
    set_value(
        key,
        name,
        if expand { REG_EXPAND_SZ } else { REG_SZ },
        &bytes,
    )
}

fn set_dword(key: &str, name: &str, value: u32) -> anyhow::Result<()> {
    set_value(key, Some(name), REG_DWORD, &value.to_le_bytes())
}

/// Zet "SFTP-schijven" in de zijbalk van de Verkenner, zoals OneDrive, met
/// `target` als inhoud. Alleen voor deze gebruiker; geen beheerdersrechten
/// nodig. Zie "Integrate a Cloud Storage Provider" in de Windows-documentatie.
pub fn register_explorer_entry(target: &Path) -> anyhow::Result<()> {
    let clsid = format!("Software\\Classes\\CLSID\\{EXPLORER_CLSID}");
    set_text(&clsid, None, EXPLORER_NAME, false)?;
    set_dword(&clsid, "System.IsPinnedToNameSpaceTree", 1)?;
    set_dword(&clsid, "SortOrderIndex", 0x42)?;
    // Icoon van een netwerkschijf uit Windows zelf.
    set_text(
        &format!("{clsid}\\DefaultIcon"),
        None,
        "%SystemRoot%\\System32\\imageres.dll,-33",
        true,
    )?;
    set_text(
        &format!("{clsid}\\InProcServer32"),
        None,
        "%SystemRoot%\\System32\\shell32.dll",
        true,
    )?;
    // Gewone map die naar `target` wijst.
    set_text(
        &format!("{clsid}\\Instance"),
        Some("CLSID"),
        "{0E5AAE11-A475-4c5b-AB00-C66DE400274E}",
        false,
    )?;
    let bag = format!("{clsid}\\Instance\\InitPropertyBag");
    set_dword(&bag, "Attributes", 0x11)?;
    set_text(
        &bag,
        Some("TargetFolderPath"),
        &target.display().to_string(),
        true,
    )?;
    let shell_folder = format!("{clsid}\\ShellFolder");
    set_dword(&shell_folder, "FolderValueFlags", 0x28)?;
    set_dword(&shell_folder, "Attributes", 0xF080_004D)?;
    set_text(
        &format!("{NAMESPACE_KEY}\\{EXPLORER_CLSID}"),
        None,
        EXPLORER_NAME,
        false,
    )?;
    // Niet ook op het bureaublad tonen.
    set_dword(HIDE_DESKTOP_KEY, EXPLORER_CLSID, 1)?;
    notify_explorer();
    Ok(())
}

/// Haalt het item weer uit de zijbalk.
pub fn unregister_explorer_entry() {
    let clsid = wide(&format!("Software\\Classes\\CLSID\\{EXPLORER_CLSID}"));
    let namespace = wide(&format!("{NAMESPACE_KEY}\\{EXPLORER_CLSID}"));
    let hide = wide(HIDE_DESKTOP_KEY);
    let name = wide(EXPLORER_CLSID);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(namespace.as_ptr()));
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(clsid.as_ptr()));
        let _ = RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(hide.as_ptr()),
            PCWSTR(name.as_ptr()),
        );
    }
    notify_explorer();
}

/// Is het item er al?
pub fn explorer_entry_registered() -> bool {
    let key = wide(&format!("{NAMESPACE_KEY}\\{EXPLORER_CLSID}"));
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
    }
    .is_ok()
}

fn notify_explorer() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// Houdt een benoemde mutex vast. Geeft `false` als de app al draait.
pub fn claim_single_instance() -> bool {
    match unsafe { CreateMutexW(None, true, w!("Local\\sftp-tray")) } {
        // De handle blijft open tot de app stopt.
        Ok(_handle) => (unsafe { GetLastError() }) != ERROR_ALREADY_EXISTS,
        Err(_) => true,
    }
}

fn message_box(title: &str, text: &str, style: MESSAGEBOX_STYLE) -> bool {
    let result = unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            style | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
    result == IDYES
}

pub fn error_box(title: &str, text: &str) {
    message_box(title, text, MB_OK | MB_ICONERROR);
}

pub fn info_box(title: &str, text: &str) {
    message_box(title, text, MB_OK | MB_ICONINFORMATION);
}

/// Ja/nee-vraag met een waarschuwingsicoon. Geeft `true` bij Ja.
pub fn confirm_box(title: &str, text: &str) -> bool {
    message_box(title, text, MB_YESNO | MB_ICONWARNING)
}

/// Opent een schijf (`M:`) of map in de Verkenner.
pub fn open_in_explorer(mount_point: &str) {
    let target = if mount_point.len() == 2 {
        format!("{mount_point}\\")
    } else {
        mount_point.to_string()
    };
    if let Err(e) = std::process::Command::new("explorer.exe")
        .arg(&target)
        .spawn()
    {
        tracing::warn!(%target, "Verkenner openen mislukt: {e}");
    }
}

/// Bestaat deze schijfletter al in Windows (een andere schijf of koppeling)?
pub fn drive_in_use(drive: &str) -> bool {
    std::path::Path::new(&format!("{}\\", drive.trim_end_matches('\\'))).exists()
}
