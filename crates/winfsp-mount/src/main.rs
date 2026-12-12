//! Koppelt een map op de Mac mini als schijfletter in de Windows Verkenner.

mod convert;
#[cfg(windows)]
mod fs;

use std::path::PathBuf;

use clap::Parser;

#[derive(Parser, Debug)]
#[command(version, about)]
pub struct Args {
    /// Hostnaam of IP-adres van de Mac mini
    #[arg(long, env = "SFTP_HOST")]
    pub host: String,
    #[arg(long, default_value_t = 22)]
    pub port: u16,
    /// Gebruikersnaam op de Mac mini
    #[arg(long, env = "SFTP_USER")]
    pub user: String,
    /// Privésleutel (standaard: %USERPROFILE%\.ssh\id_ed25519, id_ecdsa, id_rsa)
    #[arg(long, short = 'i')]
    pub identity: Option<PathBuf>,
    /// Eigen known_hosts-bestand (standaard: %USERPROFILE%\.ssh\known_hosts)
    #[arg(long)]
    pub known_hosts: Option<PathBuf>,
    /// Onbekende hostsleutel opslaan (alleen de eerste keer, na controle)
    #[arg(long)]
    pub accept_new_host_key: bool,
    /// Map op de Mac die je wilt zien (standaard: je thuismap)
    #[arg(long)]
    pub remote_root: Option<String>,
    /// Schijfletter, bijvoorbeeld M:. Leeg = eerste vrije letter vanaf Z:
    #[arg(long)]
    pub mount: Option<String>,
    /// Naam van de schijf in de Verkenner
    #[arg(long, default_value = "Mac mini")]
    pub label: String,
    /// Hoe lang bestandsinfo in de cache blijft (seconden)
    #[arg(long, default_value_t = 5)]
    pub cache_ttl: u64,
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let args = Args::parse();
    run(args)
}

#[cfg(windows)]
fn run(args: Args) -> anyhow::Result<()> {
    fs::run(args)
}

#[cfg(not(windows))]
fn run(_args: Args) -> anyhow::Result<()> {
    anyhow::bail!(
        "winfsp-mount werkt alleen op Windows. Test de SFTP-laag op macOS met:\n  \
         cargo run -p sftp-core --example probe -- --host <mac> --user <naam> ls"
    )
}
