//! Typed iNES 1.0 / NES 2.0 header parsing.
//!
//! Only the facts the importer needs are read: the format, PRG and CHR
//! sizes, the mapper, the battery flag and the trainer flag. The header
//! itself is never part of the cartridge identity (dumps differ in it);
//! [`crate::cartridge`] hashes the headerless image.
//!
//! The dialect is told apart as the iNES format's documentation says:
//! byte 7 bits 2-3 `10` mark NES 2.0; `00` with bytes 12-15 zero is plain
//! iNES; anything else is an archaic header whose bytes 7-15 are not flags
//! (older dumps fill them with a dumper's tag such as `DiskDude!`), so only
//! bytes 4-6 are read. A tag that happens to carry the NES 2.0 mark reads
//! as NES 2.0: it then names its true layout or one the cartridge checks
//! refuse, never a payload sliced at the wrong place, since the file's
//! length must match the header exactly.

use std::fmt;

/// Header length in bytes.
pub const HEADER_LEN: usize = 16;
/// PRG ROM unit: 16 KiB.
pub const PRG_UNIT: usize = 16 * 1024;
/// CHR ROM unit: 8 KiB.
pub const CHR_UNIT: usize = 8 * 1024;
/// Trainer length, when present.
pub const TRAINER_LEN: usize = 512;

const MAGIC: [u8; 4] = *b"NES\x1A";

/// Which header dialect a file uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Plain iNES: byte 7 bits 2-3 are `00` and bytes 12-15 are zero.
    Ines1,
    /// iNES whose bytes 7-15 are not flags (a dumper's tag): only bytes
    /// 4-6 are read, so the mapper is byte 6's high nibble alone.
    Archaic,
    /// NES 2.0 (byte 7 bits 2-3 are `10`).
    Nes2,
}

/// A parsed header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Dialect.
    pub format: Format,
    /// PRG ROM size in 16 KiB units.
    pub prg_units: usize,
    /// CHR ROM size in 8 KiB units.
    pub chr_units: usize,
    /// Mapper number.
    pub mapper: u16,
    /// Battery-backed save RAM present.
    pub battery: bool,
    /// A 512-byte trainer precedes PRG.
    pub trainer: bool,
}

/// Why a header is unusable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum HeaderError {
    /// Fewer than 16 bytes.
    Truncated {
        /// Bytes present.
        len: usize,
    },
    /// The first four bytes are not `NES\x1A`.
    Magic,
    /// A NES 2.0 size uses the exponent-multiplier form, which no
    /// supported cartridge needs.
    ExponentSize,
}

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { len } => {
                write!(f, "file has {len} bytes, shorter than an iNES header")
            }
            Self::Magic => f.write_str("not an iNES file (no NES\\x1A signature)"),
            Self::ExponentSize => f.write_str("NES 2.0 exponent-form ROM sizes are not supported"),
        }
    }
}

impl std::error::Error for HeaderError {}

impl Header {
    /// Parses the first 16 bytes of `bytes`.
    ///
    /// # Errors
    ///
    /// See [`HeaderError`].
    pub fn parse(bytes: &[u8]) -> Result<Self, HeaderError> {
        let h: &[u8; HEADER_LEN] = bytes
            .get(..HEADER_LEN)
            .and_then(|h| h.try_into().ok())
            .ok_or(HeaderError::Truncated { len: bytes.len() })?;
        if h[..4] != MAGIC {
            return Err(HeaderError::Magic);
        }
        let format = match h[7] & 0x0C {
            0x08 => Format::Nes2,
            0x00 if h[12..] == [0; 4] => Format::Ines1,
            _ => Format::Archaic,
        };
        let mapper_low = u16::from(h[6] >> 4) | u16::from(h[7] & 0xF0);
        let (prg_units, chr_units, mapper) = match format {
            Format::Archaic => (usize::from(h[4]), usize::from(h[5]), u16::from(h[6] >> 4)),
            Format::Ines1 => (usize::from(h[4]), usize::from(h[5]), mapper_low),
            Format::Nes2 => {
                let (prg_msb, chr_msb) = (h[9] & 0x0F, h[9] >> 4);
                if prg_msb == 0x0F || chr_msb == 0x0F {
                    return Err(HeaderError::ExponentSize);
                }
                (
                    usize::from(h[4]) | usize::from(prg_msb) << 8,
                    usize::from(h[5]) | usize::from(chr_msb) << 8,
                    mapper_low | u16::from(h[8] & 0x0F) << 8,
                )
            }
        };
        Ok(Self {
            format,
            prg_units,
            chr_units,
            mapper,
            battery: h[6] & 0x02 != 0,
            trainer: h[6] & 0x04 != 0,
        })
    }

    /// A plain iNES 1.0 header for this layout (used to build test images).
    #[must_use]
    pub fn to_ines1(&self) -> [u8; HEADER_LEN] {
        let mut h = [0; HEADER_LEN];
        h[..4].copy_from_slice(&MAGIC);
        h[4] = u8::try_from(self.prg_units).unwrap_or(u8::MAX);
        h[5] = u8::try_from(self.chr_units).unwrap_or(u8::MAX);
        let mapper = self.mapper.to_le_bytes()[0];
        h[6] = (mapper & 0x0F) << 4 | u8::from(self.battery) << 1 | u8::from(self.trainer) << 2;
        h[7] = mapper & 0xF0;
        h
    }

    /// PRG bytes.
    #[must_use]
    pub const fn prg_len(&self) -> usize {
        self.prg_units * PRG_UNIT
    }

    /// CHR bytes.
    #[must_use]
    pub const fn chr_len(&self) -> usize {
        self.chr_units * CHR_UNIT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ines1(prg: u8, chr: u8, flags6: u8, flags7: u8) -> Vec<u8> {
        let mut h = b"NES\x1A".to_vec();
        h.extend([prg, chr, flags6, flags7]);
        h.extend([0; 8]);
        h
    }

    #[test]
    fn ines1_fields() {
        let h = Header::parse(&ines1(16, 16, 0x42, 0x00)).expect("parses");
        assert_eq!(
            h,
            Header {
                format: Format::Ines1,
                prg_units: 16,
                chr_units: 16,
                mapper: 4,
                battery: true,
                trainer: false,
            }
        );
        assert_eq!(h.prg_len(), 256 * 1024);
        assert_eq!(h.chr_len(), 128 * 1024);
        assert_eq!(Header::parse(&h.to_ines1()).expect("round trip"), h);
    }

    #[test]
    fn nes2_fields_and_high_mapper_bits() {
        let mut bytes = ines1(16, 16, 0x46, 0x18);
        bytes[8] = 0x01;
        let h = Header::parse(&bytes).expect("parses");
        assert_eq!(h.format, Format::Nes2);
        assert_eq!(h.mapper, 0x114);
        assert!(h.battery && h.trainer);
        bytes[9] = 0x0F;
        assert_eq!(Header::parse(&bytes), Err(HeaderError::ExponentSize));
    }

    #[test]
    fn tagged_bytes_7_to_15_are_not_flags() {
        let mut tagged = ines1(16, 16, 0x42, 0);
        tagged[7..].copy_from_slice(b"DiskDude!");
        let h = Header::parse(&tagged).expect("parses");
        assert_eq!((h.format, h.mapper), (Format::Archaic, 4));
        assert!(h.battery && !h.trainer);
        assert_eq!((h.prg_units, h.chr_units), (16, 16));
        // Junk in bytes 12-15 alone also voids byte 7's mapper bits.
        let mut late = ines1(16, 16, 0x42, 0x40);
        late[12..].copy_from_slice(b"ude!");
        assert_eq!(Header::parse(&late).expect("parses").mapper, 4);
        // A clean header's byte 7 still counts: this one names mapper 68.
        let clean = ines1(16, 16, 0x42, 0x40);
        let h = Header::parse(&clean).expect("parses");
        assert_eq!((h.format, h.mapper), (Format::Ines1, 0x44));
    }

    #[test]
    fn bad_headers_fail_closed() {
        assert_eq!(
            Header::parse(b"NES"),
            Err(HeaderError::Truncated { len: 3 })
        );
        let mut bytes = ines1(16, 16, 0x42, 0);
        bytes[3] = 0;
        assert_eq!(Header::parse(&bytes), Err(HeaderError::Magic));
    }
}
