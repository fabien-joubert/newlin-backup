use crate::{
    crypto::Plain,
    invalid,
    record::{array, decode, encode},
};
use fastcdc::v2020::{Normalization, StreamCDC};
use std::io::{Read, Result};
use zeroize::Zeroizing;
use zstd_native::{Compressor, Decompressor, FrameHeader, frame_compressed_size};
const MIN: usize = 256 * 1024;
pub(crate) const MAX: usize = 4 * 1024 * 1024;

/// Store raw blocks or try a supported Zstandard level. The default level is 1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Compression {
    Raw,
    Zstd(i32),
}
impl Default for Compression {
    /// Choose Zstandard level 1 in O(1). The encoder keeps compressed data only when smaller.
    fn default() -> Self {
        Self::Zstd(1)
    }
}
impl Compression {
    pub(crate) fn validate(self) -> Result<()> {
        match self {
            Self::Raw | Self::Zstd(-5..=-1 | 1..=9) => Ok(()),
            _ => Err(invalid("unsupported compression level")),
        }
    }
    pub(crate) fn level(self) -> i32 {
        match self {
            Self::Raw => 0,
            Self::Zstd(n) => n,
        }
    }
    pub(crate) fn compressor(self) -> Result<Option<Compressor>> {
        self.validate()?;
        match self {
            Self::Raw => Ok(None),
            Self::Zstd(level) => Ok(Some(Compressor::new(level))),
        }
    }
}

pub(crate) fn split(
    mut input: impl Read,
    seed: u64,
    mut visit: impl FnMut(Plain) -> Result<()>,
) -> Result<()> {
    // A small file does not need a full CDC window.
    let mut prefix = Zeroizing::new(Vec::new());
    input.by_ref().take(MIN as u64).read_to_end(&mut prefix)?;
    if prefix.len() < MIN {
        return if prefix.is_empty() {
            Ok(())
        } else {
            visit(prefix)
        };
    }
    let reader = prefix.as_slice().chain(input);
    for chunk in
        StreamCDC::with_level_and_seed(reader, MIN, 1024 * 1024, MAX, Normalization::Level1, seed)
    {
        visit(Zeroizing::new(
            chunk.map_err(|_| invalid("source read failed"))?.data,
        ))?;
    }
    Ok(())
}

pub(crate) fn compress(c: &mut Option<Compressor>, raw: &[u8]) -> Result<Plain> {
    let size = (raw.len() as u64).to_be_bytes();
    if let Some(c) = c
        && raw.len() > 8
    {
        let frame = Zeroizing::new(c.compress(raw).map_err(|_| invalid("compression failed"))?);
        if frame.len() < raw.len() {
            return Ok(Zeroizing::new(encode(10, &[&[1], &size, &frame])));
        }
    }
    Ok(Zeroizing::new(encode(10, &[&[0], &size, raw])))
}

pub(crate) fn decompress(input: &[u8]) -> Result<Plain> {
    decompress_with(input, &mut None)
}
pub(crate) fn decompress_with(input: &[u8], decoder: &mut Option<Decompressor>) -> Result<Plain> {
    let [codec, len, body] = decode(input, 10)?;
    let len = u64::from_be_bytes(array(len)?);
    if !(1..=MAX as u64).contains(&len) || body.len() > MAX {
        return Err(invalid("invalid block length"));
    }
    match codec {
        [0] if body.len() == len as usize => Ok(Zeroizing::new(body.to_vec())),
        [1] => {
            let header = FrameHeader::parse(body).map_err(|_| invalid("invalid frame"))?;
            if header.dict_id != 0
                || header.window_size > MAX as u64
                || header.content_size.is_some_and(|n| n != len)
                || frame_compressed_size(body).ok() != Some(body.len())
            {
                return Err(invalid("unsupported frame"));
            }
            let d = decoder.get_or_insert_with(Decompressor::new);
            d.set_max_output_size(Some(len as usize));
            let out = Zeroizing::new(
                d.decompress(body)
                    .map_err(|_| invalid("invalid compressed data"))?,
            );
            if out.len() != len as usize {
                return Err(invalid("decoded length mismatch"));
            }
            Ok(out)
        }
        _ => Err(invalid("unknown codec or invalid size")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codecs() -> Result<()> {
        let bytes = b"synthetic-data".repeat(30000);
        for level in [-5, -3, -1, 1, 3, 9] {
            let record = compress(&mut Compression::Zstd(level).compressor()?, &bytes)?;
            let [codec, n, frame] = decode(&record, 10)?;
            assert_eq!(codec, [1]);
            assert_eq!(zstd::bulk::decompress(frame, bytes.len())?, bytes);
            let reference = zstd::bulk::compress(&bytes, level)?;
            assert_eq!(*decompress(&encode(10, &[codec, n, &reference]))?, bytes);
            for bad in [&frame[..frame.len() - 1], &[frame, frame].concat()] {
                assert!(decompress(&encode(10, &[codec, n, bad])).is_err());
            }
            assert!(
                decompress(&encode(
                    10,
                    &[codec, &(MAX as u64 + 1).to_be_bytes(), frame]
                ))
                .is_err()
            );
        }
        assert!(Compression::Zstd(0).compressor().is_err());
        let mut random = vec![0; 10000];
        crate::crypto::init()?;
        libsodium_rs::random::fill_bytes(&mut random);
        assert_eq!(
            decode::<3>(
                &compress(&mut Compression::default().compressor()?, &random)?,
                10
            )?[0],
            [0]
        );
        Ok(())
    }
    #[test]
    fn read_sizes() -> Result<()> {
        struct Short<R>(R);
        impl<R: Read> Read for Short<R> {
            fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
                let n = buf.len().min(301);
                self.0.read(&mut buf[..n])
            }
        }
        let input = vec![51; MAX * 2 + 12345];
        let parts = |r: &mut dyn Read| {
            let mut sizes = Vec::new();
            split(r, 45, |b| {
                sizes.push(b.len());
                Ok(())
            })?;
            Ok::<_, std::io::Error>(sizes)
        };
        assert_eq!(
            parts(&mut input.as_slice())?,
            parts(&mut Short(input.as_slice()))?
        );
        Ok(())
    }
}
