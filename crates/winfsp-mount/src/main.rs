//! Koppelt een map op de Mac mini als schijfletter in de Windows Verkenner.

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
    /// Map op de Mac die je wilt zien, bijvoorbeeld ~/claude (standaard: je thuismap)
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

impl Args {
    fn spec(&self) -> winfsp_mount::MountSpec {
        winfsp_mount::MountSpec {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            identity: self.identity.clone(),
            known_hosts: self.known_hosts.clone(),
            accept_new_host_key: self.accept_new_host_key,
            remote_root: self.remote_root.clone(),
            drive: self.mount.clone(),
            label: self.label.clone(),
            cache_ttl: self.cache_ttl,
        }
    }
}

#[cfg(windows)]
fn run(args: Args) -> anyhow::Result<()> {
    winfsp_mount::init_winfsp()?;
    let runtime = tokio::runtime::Runtime::new()?;
    let mounted = winfsp_mount::Mounted::start(&args.spec(), runtime.handle())?;
    println!(
        "{}@{}:{} is gekoppeld als '{}'. Druk op Ctrl+C om te ontkoppelen.",
        args.user,
        args.host,
        mounted.root,
        args.mount.as_deref().unwrap_or("eerste vrije schijfletter"),
    );
    runtime.block_on(tokio::signal::ctrl_c())?;
    println!("Ontkoppelen...");
    mounted.stop();
    Ok(())
}

#[cfg(not(windows))]
fn run(args: Args) -> anyhow::Result<()> {
    let _ = args.spec();
    anyhow::bail!(
        "winfsp-mount werkt alleen op Windows. Test de SFTP-laag op macOS met:\n  \
         cargo run -p sftp-core --example probe -- --host <mac> --user <naam> ls"
    )
}
