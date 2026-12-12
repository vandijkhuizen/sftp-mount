//! Test-CLI om de SFTP-laag te proberen zonder Windows.
//!
//! cargo run -p sftp-core --example probe -- --host macmini.local --user addy ls
//! cargo run -p sftp-core --example probe -- --host macmini.local --user addy cat Documents/x.txt

use std::io::Write;
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use sftp_core::{Client, ConnectOptions, OpenMode};

#[derive(Parser)]
struct Cli {
    #[arg(long, env = "SFTP_HOST")]
    host: String,
    #[arg(long, default_value_t = 22)]
    port: u16,
    #[arg(long, env = "SFTP_USER")]
    user: String,
    /// Privésleutel (standaard: ~/.ssh/id_ed25519, id_ecdsa, id_rsa)
    #[arg(long, short = 'i')]
    identity: Option<PathBuf>,
    /// Onbekende hostsleutel opslaan in ~/.ssh/known_hosts
    #[arg(long)]
    accept_new_host_key: bool,
    /// Eigen known_hosts-bestand
    #[arg(long)]
    known_hosts: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Mapinhoud tonen (standaard de thuismap)
    Ls { path: Option<String> },
    /// Bestandsinfo tonen
    Stat { path: String },
    /// Bestand naar stdout schrijven
    Cat { path: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let mut opts = ConnectOptions::new(cli.host, cli.user);
    opts.port = cli.port;
    opts.identity = cli.identity;
    opts.accept_new_host_key = cli.accept_new_host_key;
    opts.known_hosts = cli.known_hosts;

    let client = Client::connect(&opts).await?;

    match cli.cmd {
        Cmd::Ls { path } => {
            let path = match path {
                Some(p) => p,
                None => client.home_dir().await?,
            };
            for e in client.list_dir(&path).await? {
                let marker = if e.is_dir() { "/" } else { "" };
                println!("{:>12}  {}{}", e.size, e.name, marker);
            }
        }
        Cmd::Stat { path } => println!("{:#?}", client.stat(&path).await?),
        Cmd::Cat { path } => {
            let file = client.open(&path, OpenMode::Read).await?;
            let mut out = std::io::stdout().lock();
            let mut offset = 0;
            loop {
                let chunk = file.read_at(offset, 64 * 1024).await?;
                if chunk.is_empty() {
                    break;
                }
                offset += chunk.len() as u64;
                out.write_all(&chunk)?;
            }
            file.close().await?;
        }
    }

    client.close().await?;
    Ok(())
}
