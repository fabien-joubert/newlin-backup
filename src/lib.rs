#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

pub use catalog::{SnapshotId, SnapshotInfo};
pub use disk::Disk;
pub use record::Snapshot;
pub use repository::{Repository, RepositoryWriter};
pub use unlock::Credentials;

/// Protocol specification implemented by this library.
/// The canonical CBOR record tag remains 3 for compatibility with 0.6.0.
///
/// ```
/// use steady_backup::{PROTOCOL, Snapshot};
/// assert_eq!(PROTOCOL, 4);
/// let position = Snapshot { repository: [0; 32], sequence: 1, digest: [0; 32] };
/// let mut bytes = position.to_bytes();
/// assert_eq!(&bytes[..3], &[0x85, 3, 1]);
/// assert_eq!(Snapshot::from_bytes(&bytes).unwrap(), position);
/// bytes[1] = PROTOCOL as u8;
/// assert!(Snapshot::from_bytes(&bytes).is_err());
/// ```
pub const PROTOCOL: u16 = 4;
/// A fixed-width opaque identifier.
pub type Id = [u8; 32];

pub mod access;
pub mod audit;
pub mod backup;
pub mod browse;
pub mod diff;
pub mod parity;
pub mod recovery;
pub mod restore;
#[cfg(feature = "s3")]
pub mod s3;
pub mod store;

mod anchor;
mod assembly;
mod catalog;
mod codec;
mod compact;
mod crypto;
mod disk;
mod file;
mod filesystem;
mod index;
mod namespace;
mod pack;
#[doc = include_str!("../PREVIEW.md")]
mod preview;
mod publication;
#[cfg(test)]
mod publication_races;
#[cfg(test)]
mod qualification;
mod record;
mod repository;
mod resume;
mod salvage;
mod session;
mod unlock;
mod verify;
mod virtual_file;

// Shared implementation vocabulary. Only the domain modules export these names.
use access::*;
use audit::*;
use backup::Source;
use backup::*;
use browse::*;
#[cfg(test)]
use diff::*;
use parity::*;
use recovery::*;
use restore::*;
use std::io::{self, Result};
use store::*;

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
