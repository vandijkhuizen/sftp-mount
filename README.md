# sftp-mount

De Mac mini als schijfletter in de Windows Verkenner, via SFTP (SSH). Geschreven in Rust.

```
Windows Verkenner ──► WinFsp ──► winfsp-mount ──► sftp-core ──SSH/SFTP──► Mac mini
```

## Onderdelen

| Crate | Platform | Wat |
|---|---|---|
| `crates/sftp-core` | overal | SSH-verbinding, controle van de hostsleutel via `known_hosts`, inloggen met sleutel, SFTP-bewerkingen en een korte cache voor bestandsinfo |
| `crates/winfsp-mount` | Windows | WinFsp-bestandssysteem dat de aanroepen van de Verkenner vertaalt naar SFTP |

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

Opties: `--remote-root /Volumes/Data` om een andere map te koppelen, `-i <sleutel>`, `--label`, `--cache-ttl`. Met `RUST_LOG=debug` zie je meer logregels.

## Op macOS testen (zonder Windows)

```sh
cargo test
cargo run -p sftp-core --example probe -- --host macmini.local --user addy ls
cargo run -p sftp-core --example probe -- --host macmini.local --user addy cat Documents/notitie.txt
```

## Status en beperkingen

- Lezen, schrijven, aanmaken, hernoemen en verwijderen zijn gebouwd. De SFTP-laag is getest tegen OpenSSH op macOS. De WinFsp-laag moet nog op Windows getest worden.
- Gebruikt `ring` als crypto-backend in plaats van `aws-lc-rs`, zodat bouwen op Windows geen NASM of CMake nodig heeft.
- Nog niet gebouwd: opnieuw verbinden na een verbroken verbinding, inloggen via de SSH-agent, tijdstempels doorzetten naar de Mac (`set_basic_info`), en een programma in het systeemvak.
- Alle bestanden krijgen in Windows volledige rechten. De echte rechten bepaalt de Mac mini.
