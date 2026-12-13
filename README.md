# sftp-mount

[![CI](https://github.com/vandijkhuizen/sftp-mount/actions/workflows/ci.yml/badge.svg)](https://github.com/vandijkhuizen/sftp-mount/actions/workflows/ci.yml) [![Licentie: MIT](https://img.shields.io/badge/licentie-MIT-blue.svg)](LICENSE)

De Mac mini als schijfletter in de Windows Verkenner, via SFTP (SSH). Geschreven in Rust.

```
Windows Verkenner ──► WinFsp ──► winfsp-mount ──► sftp-core ──SSH/SFTP──► Mac mini
```

## Onderdelen

| Crate | Platform | Wat |
|---|---|---|
| `crates/sftp-core` | overal | SSH-verbinding, controle van de hostsleutel via `known_hosts`, inloggen met sleutel, SFTP-bewerkingen en een korte cache voor bestandsinfo |
| `crates/winfsp-mount` | Windows | WinFsp-bestandssysteem dat de aanroepen van de Verkenner vertaalt naar SFTP, plus de CLI `winfsp-mount` |
| `crates/sftp-tray` | Windows | App in het systeemvak: meerdere koppelingen instellen, koppelen en ontkoppelen |

## Installeren

Download van de [releases](../../releases):

- `sftp-mount-<versie>-setup.exe`: installeert WinFsp als dat nog ontbreekt en daarna sftp-mount. Voor handmatig installeren.
- `sftp-mount-<versie>.msi`: alleen sftp-mount, bijvoorbeeld voor uitrol via Intune. WinFsp moet er dan al zijn.

Beide zetten `sftp-tray.exe` en `winfsp-mount.exe` in `C:\Program Files\SEVENP\sftp-mount` en maken de snelkoppeling *SFTP-schijven* in het startmenu. Zelf bouwen: `.\installer\build.ps1` (vereist ook de .NET SDK). Signeren en releases: zie [installer/SIGNEREN.md](installer/SIGNEREN.md).

## Mac mini voorbereiden

1. *Systeeminstellingen → Algemeen → Delen → Extern inloggen* aanzetten.
2. De publieke sleutel van de Windows-machine toevoegen aan `~/.ssh/authorized_keys` op de Mac mini.

## Op Windows gebruiken

Vereisten: [WinFsp](https://winfsp.dev/rel/) (`winget install WinFsp.WinFsp`) en, om zelf te bouwen, Rust met de MSVC-buildtools.

```powershell
cargo build --release -p winfsp-mount

# Eerste keer: hostsleutel controleren en opslaan
.\target\release\winfsp-mount.exe --host macmini.local --user addy --mount M: --accept-new-host-key

# Daarna
.\target\release\winfsp-mount.exe --host macmini.local --user addy --mount M:
```

Opties: `--remote-root ~/claude` of `--remote-root /Volumes/Data` om een andere map te koppelen (`~/` telt vanaf je thuismap), `-i <sleutel>`, `--label`, `--cache-ttl`. Met `RUST_LOG=debug` zie je meer logregels.

## App in het systeemvak

```powershell
cargo build --release -p sftp-tray
.\target\release\sftp-tray.exe
```

- Het icoon rechtsonder toont de toestand: grijs (niets gekoppeld), blauw met groen lampje (gekoppeld), oranje (bezig) of rood (fout).
- Klik op het icoon voor het menu. Per koppeling kun je koppelen, ontkoppelen en openen in de Verkenner. Verder: *Alles ontkoppelen*, *Instellingen...*, *Starten bij aanmelden* en *Afsluiten*.
- In *Instellingen* beheer je de koppelingen: naam, server, poort, gebruiker, map op de server (bijvoorbeeld `~/claude`), schijfletter, SSH-sleutel en *Koppelen zodra de app start*.
- **Zonder schijfletter** (de standaard) verschijnt een koppeling als map in `%USERPROFILE%\SFTP\<naam>`. Die map staat, net als OneDrive, als *SFTP-schijven* in de zijbalk van de Verkenner. Dat item wordt per gebruiker in `HKCU` gezet en verdwijnt weer als geen enkele koppeling het nog nodig heeft.
- Een onbekende server toont eerst de vingerafdruk van de hostsleutel. Pas na *Ja* wordt die opgeslagen in `known_hosts`.
- De instellingen staan in `%APPDATA%\sftp-mount\config.toml` en de logregels in `sftp-tray.log` in dezelfde map. Met `--config <pad>` gebruik je een ander bestand. Er worden geen wachtwoorden opgeslagen.
- *Starten bij aanmelden* zet de exe in `HKCU\...\Run`. Let op: blokkeert een Defender ASR-regel onbekende programma's (*Uw organisatie heeft deze app geblokkeerd*), dan moet de map met de exe daar een uitzondering voor hebben, bijvoorbeeld `C:\Program Files\SEVENP\*`. Zie [installer/SIGNEREN.md](installer/SIGNEREN.md).

## Op macOS testen (zonder Windows)

```sh
cargo test
cargo run -p sftp-core --example probe -- --host macmini.local --user addy ls
cargo run -p sftp-core --example probe -- --host macmini.local --user addy cat Documents/notitie.txt
```

## Status en beperkingen

- Lezen, schrijven, aanmaken, hernoemen en verwijderen zijn gebouwd. De SFTP-laag is getest tegen OpenSSH op macOS. De WinFsp-laag en de tray-app zijn getest op Windows 11 met WinFsp 2.2.
- Gebruikt `ring` als crypto-backend in plaats van `aws-lc-rs`, zodat bouwen op Windows geen NASM of CMake nodig heeft.
- Valt de verbinding weg (slaapstand, ander netwerk, herstarte server), dan verbindt de eerstvolgende bewerking vanzelf opnieuw. Open bestanden worden daarna opnieuw geopend. Na een slaapstand kan de eerste bewerking ongeveer 10 seconden duren: zo lang wacht SFTP op een antwoord van de oude verbinding.
- Nog niet gebouwd: inloggen via de SSH-agent, tijdstempels doorzetten naar de Mac (`set_basic_info`).
- Alle bestanden krijgen in Windows volledige rechten. De echte rechten bepaalt de Mac mini.

## Licentie

[MIT](LICENSE)

De exe's bevatten code van andere projecten: de Rust-standaardbibliotheek en de gebruikte crates. Elk daarvan heeft een eigen licentie. [WinFsp](https://winfsp.dev) zit niet in de exe's en installeer je zelf.
