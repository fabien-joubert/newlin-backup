use crate::{Id, invalid};
use minicbor::{Decoder, Encoder};
use std::io::{self, Result};

// Part of the authenticated bytes, including key derivation inputs.
// Protocol V4 keeps the canonical encoding used since 0.6.0.
const RECORD_TAG: u16 = 3;

/// A journal position. User backups have a separate SnapshotId.
/// The repository identity is its Ed25519 verification key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub repository: Id,
    pub sequence: u64,
    pub digest: Id,
}

impl Snapshot {
    pub(crate) fn next_sequence(&self) -> Result<u64> {
        crate::publication::next(self.sequence).ok_or_else(|| invalid("sequence exhausted"))
    }
    /// Encode identity, position and digest as a fixed-size V4 CBOR record. O(1). Protect the
    /// record’s provenance separately.
    pub fn to_bytes(self) -> Vec<u8> {
        encode(
            1,
            &[&self.repository, &self.sequence.to_be_bytes(), &self.digest],
        )
    }
    /// Check canonical CBOR and field sizes in O(1) for this fixed record. Parsing alone cannot
    /// establish trust in the position.
    pub fn from_bytes(raw: &[u8]) -> Result<Self> {
        let [repo, n, digest] = decode(raw, 1)?;
        Ok(Self {
            repository: array(repo)?,
            sequence: u64::from_be_bytes(array(n)?),
            digest: array(digest)?,
        })
    }
}

pub(crate) fn array<const N: usize>(data: &[u8]) -> Result<[u8; N]> {
    data.try_into()
        .map_err(|_| invalid("incorrect field length"))
}

// An array of definite-length byte strings following two unsigned discriminants.
// No maps, recursive values or variable-width platform integers.
pub(crate) fn encode(kind: u16, fields: &[&[u8]]) -> Vec<u8> {
    let mut enc = Encoder::new(Vec::new());
    enc.array(fields.len() as u64 + 2)
        .unwrap()
        .u16(RECORD_TAG)
        .unwrap()
        .u16(kind)
        .unwrap();
    for field in fields {
        enc.bytes(field).unwrap();
    }
    enc.into_writer()
}

// All supported CBOR items have unsigned arguments and definite length.
// Checking header widths avoids re-encoding (and copying) the payload.
fn width(n: usize) -> usize {
    match n {
        0..=23 => 1,
        24..=255 => 2,
        256..=65535 => 3,
        _ => 5,
    }
}
pub(crate) fn decode<const N: usize>(bytes: &[u8], kind: u16) -> Result<[&[u8]; N]> {
    if bytes.len() > crate::MAX_OBJECT {
        return Err(invalid("oversized record"));
    }
    let err = |_: minicbor::decode::Error| invalid("invalid CBOR");
    let mut dec = Decoder::new(bytes);
    if dec.array().map_err(err)? != Some(N as u64 + 2)
        || dec.u16().map_err(err)? != RECORD_TAG
        || dec.u16().map_err(err)? != kind
        || dec.position() != width(N + 2) + width(RECORD_TAG as usize) + width(kind as usize)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected record type or format",
        ));
    }
    let mut fields = [&[][..]; N];
    for field in &mut fields {
        let start = dec.position();
        *field = dec.bytes().map_err(err)?;
        if dec.position() - start != field.len() + width(field.len()) {
            return Err(invalid("noncanonical byte length"));
        }
    }
    if dec.position() != bytes.len() {
        return Err(invalid("trailing or noncanonical record"));
    }
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical() {
        assert_eq!(encode(4, &[b"ab"]), [0x83, 3, 4, 0x42, 97, 98]);
        for bad in [
            &[0x83, 3, 4, 0x58, 0][..],
            &[0x83, 0x18, 3, 4, 0x40][..],
            &[0x83, 1, 4, 0x40],
            &[0x83, 3, 4, 0x40, 0],
            &[0x9f, 3, 4, 0x40, 0xff],
            &[0x83, 3, 4, 0x5b, 255, 255, 255, 255, 255, 255, 255, 255],
        ] {
            assert!(decode::<1>(bad, 4).is_err());
        }
    }
    #[test]
    fn large_sequence() {
        let s = Snapshot {
            repository: [5; 32],
            sequence: u64::MAX,
            digest: [12; 32],
        };
        let b = s.to_bytes();
        assert_eq!(Snapshot::from_bytes(&b).unwrap(), s);
        for n in 0..b.len() {
            assert!(Snapshot::from_bytes(&b[..n]).is_err());
        }
    }
}
