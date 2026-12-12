//! Platformonafhankelijke SFTP-laag voor het koppelen van de Mac mini.
//!
//! Deze crate weet niets van Windows. Hij praat SSH/SFTP met de Mac mini en
//! biedt een kleine, async API die de WinFsp-laag (of een test-CLI) kan
//! gebruiken: mappen lezen, bestandsinfo opvragen en bestanden lezen/schrijven
//! op een willekeurige positie.

mod cache;
mod client;
mod error;
mod host_key;

pub use cache::{CacheConfig, CachedClient};
pub use client::{Client, ConnectOptions, Entry, EntryKind, OpenMode, RemoteFile};
pub use error::{Error, Result};
