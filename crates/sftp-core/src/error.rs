use russh_sftp::protocol::StatusCode;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("SSH-fout: {0}")]
    Ssh(#[from] russh::Error),

    #[error("SSH-sleutel: {0}")]
    Key(#[from] russh::keys::Error),

    #[error("SFTP-fout: {0}")]
    Sftp(#[from] russh_sftp::client::error::Error),

    #[error("I/O-fout: {0}")]
    Io(#[from] std::io::Error),

    #[error("inloggen als {user} is geweigerd (geprobeerde sleutels: {tried})")]
    AuthFailed { user: String, tried: String },

    #[error("geen SSH-sleutel gevonden; geef er een op of zet er een in ~/.ssh")]
    NoKey,

    #[error(
        "hostsleutel van {host} is onbekend ({fingerprint}); \
         controleer hem en verbind eenmalig met 'accept_new_host_key'"
    )]
    UnknownHostKey { host: String, fingerprint: String },

    #[error("hostsleutel van {host} is GEWIJZIGD (known_hosts regel {line}); verbinding geweigerd")]
    HostKeyChanged { host: String, line: usize },

    #[error("hostcertificaten worden nog niet ondersteund")]
    HostCertificate,

    #[error("verbinding met de server is verbroken; opnieuw verbinden lukt nog niet")]
    Disconnected,
}

impl Error {
    /// SFTP-statuscode, als de server een fout teruggaf.
    pub fn sftp_status(&self) -> Option<StatusCode> {
        match self {
            Error::Sftp(russh_sftp::client::error::Error::Status(s)) => Some(s.status_code),
            _ => None,
        }
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self.sftp_status(), Some(StatusCode::NoSuchFile))
    }

    pub fn is_permission_denied(&self) -> bool {
        matches!(self.sftp_status(), Some(StatusCode::PermissionDenied))
    }

    /// Wijst de fout op een verbroken verbinding (en niet op een antwoord
    /// van de server)? Dan helpt opnieuw verbinden.
    pub fn is_connection_lost(&self) -> bool {
        match self {
            Error::Sftp(russh_sftp::client::error::Error::Status(_)) => false,
            Error::Sftp(_) | Error::Ssh(_) | Error::Io(_) | Error::Disconnected => true,
            _ => false,
        }
    }
}
