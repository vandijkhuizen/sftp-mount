//! Controle van de hostsleutel tegen `~/.ssh/known_hosts`.

use russh::client;
use std::path::PathBuf;

use russh::keys::known_hosts::{learn_known_hosts, learn_known_hosts_path};
use russh::keys::{HashAlg, PublicKeyOrCertificate, check_known_hosts, check_known_hosts_path};

use crate::Error;

/// SSH-handler die alleen de hostsleutel controleert.
pub(crate) struct KnownHostsHandler {
    pub host: String,
    pub port: u16,
    /// Een nog onbekende hostsleutel opslaan in plaats van weigeren.
    pub accept_new: bool,
    /// Eigen known_hosts-bestand; leeg = `~/.ssh/known_hosts`.
    pub known_hosts: Option<PathBuf>,
}

impl client::Handler for KnownHostsHandler {
    type Error = Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = server_public_key else {
            return Err(Error::HostCertificate);
        };

        let known = match &self.known_hosts {
            Some(path) => check_known_hosts_path(&self.host, self.port, key, path),
            None => check_known_hosts(&self.host, self.port, key),
        };
        match known {
            Ok(true) => Ok(true),
            Ok(false) if self.accept_new => {
                tracing::warn!(host = %self.host, "nieuwe hostsleutel opgeslagen in known_hosts");
                match &self.known_hosts {
                    Some(path) => learn_known_hosts_path(&self.host, self.port, key, path)?,
                    None => learn_known_hosts(&self.host, self.port, key)?,
                }
                Ok(true)
            }
            Ok(false) => Err(Error::UnknownHostKey {
                host: self.host.clone(),
                fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
            }),
            Err(russh::keys::Error::KeyChanged { line }) => Err(Error::HostKeyChanged {
                host: self.host.clone(),
                line,
            }),
            Err(e) => Err(e.into()),
        }
    }
}
