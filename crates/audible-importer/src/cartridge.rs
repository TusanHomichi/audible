//! The cartridge image: header checks and identity.
//!
//! Audible reads one cartridge: 16 x 16 KiB PRG, 16 x 8 KiB CHR, mapper 4
//! (MMC3), battery-backed. Dumps of it carry different headers, so its
//! identity is the SHA-1 of the headerless PRG + CHR image.
//!
//! The header is still checked first, on purpose: once read in its own
//! dialect ([`crate::ines`], which tolerates dumpers' tags), it must
//! describe that board (mapper, sizes, battery, no trainer) and the file's
//! length must match it exactly. A header that names another board is
//! refused with what it names, before any hashing: a mislabelled or
//! hand-edited file is not trusted on the strength of its payload.

use crate::ines::{HEADER_LEN, Header, HeaderError};
use sha1::{Digest, Sha1};
use std::fmt;

/// PRG units the layout needs.
pub const PRG_UNITS: usize = 16;
/// CHR units the layout needs.
pub const CHR_UNITS: usize = 16;
/// The MMC3 mapper number.
pub const MAPPER: u16 = 4;

/// The identity of a headerless image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    /// SHA-1 of PRG followed by CHR.
    pub sha1: [u8; 20],
    /// PRG + CHR bytes.
    pub len: usize,
}

/// The US retail cartridge: the SHA-1 of its headerless PRG and CHR.
pub const RETAIL_US: Identity = Identity {
    sha1: [
        0x0a, 0x49, 0x1b, 0x12, 0x5c, 0xa1, 0xd8, 0xbc, 0xeb, 0xfd, 0x19, 0x17, 0x45, 0x27, 0xd9,
        0xee, 0xc1, 0x38, 0x20, 0xd0,
    ],
    len: 393_216,
};

/// Lowercase hex of `bytes`.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Why a file is not the cartridge.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CartridgeError {
    /// The header is unreadable.
    Header(HeaderError),
    /// Not mapper 4.
    Mapper {
        /// Mapper the header names.
        found: u16,
    },
    /// PRG or CHR size differs from 16 x 16 KiB / 16 x 8 KiB.
    Size {
        /// PRG units the header names.
        prg_units: usize,
        /// CHR units the header names.
        chr_units: usize,
    },
    /// No battery flag.
    NoBattery,
    /// A trainer is present.
    Trainer,
    /// The file is shorter than its header says.
    Truncated {
        /// Bytes the header implies.
        expected: usize,
        /// Bytes present.
        found: usize,
    },
    /// The file has bytes past the CHR image.
    TrailingBytes {
        /// Bytes the header implies.
        expected: usize,
        /// Bytes present.
        found: usize,
    },
    /// The headerless image is a different dump or a modified cartridge.
    Identity {
        /// Expected SHA-1 (hex).
        expected: String,
        /// SHA-1 found (hex).
        found: String,
    },
}

impl fmt::Display for CartridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Header(e) => e.fmt(f),
            Self::Mapper { found } => write!(f, "mapper {found}, expected {MAPPER} (MMC3)"),
            Self::Size {
                prg_units,
                chr_units,
            } => write!(
                f,
                "{prg_units} x 16 KiB PRG and {chr_units} x 8 KiB CHR, expected {PRG_UNITS} and {CHR_UNITS}"
            ),
            Self::NoBattery => f.write_str("the header has no battery flag"),
            Self::Trainer => f.write_str("the image has a trainer"),
            Self::Truncated { expected, found } => {
                write!(
                    f,
                    "truncated image: {found} bytes, the header implies {expected}"
                )
            }
            Self::TrailingBytes { expected, found } => {
                write!(
                    f,
                    "{found} bytes, the header implies {expected}: trailing data"
                )
            }
            Self::Identity { expected, found } => write!(
                f,
                "headerless SHA-1 {found} is not the supported cartridge ({expected}); \
                 modified or different dumps are refused"
            ),
        }
    }
}

impl std::error::Error for CartridgeError {}

impl From<HeaderError> for CartridgeError {
    fn from(e: HeaderError) -> Self {
        Self::Header(e)
    }
}

/// A cartridge image whose header matches the layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cartridge {
    /// The parsed header.
    pub header: Header,
    /// PRG ROM.
    pub prg: Vec<u8>,
    /// CHR ROM.
    pub chr: Vec<u8>,
}

impl Cartridge {
    /// Parses a whole `.nes` file and checks its layout (not its identity).
    ///
    /// # Errors
    ///
    /// The header is unreadable, names another layout, or the file's
    /// length disagrees with it.
    pub fn parse(bytes: &[u8]) -> Result<Self, CartridgeError> {
        let header = Header::parse(bytes)?;
        if header.mapper != MAPPER {
            return Err(CartridgeError::Mapper {
                found: header.mapper,
            });
        }
        if header.prg_units != PRG_UNITS || header.chr_units != CHR_UNITS {
            return Err(CartridgeError::Size {
                prg_units: header.prg_units,
                chr_units: header.chr_units,
            });
        }
        if !header.battery {
            return Err(CartridgeError::NoBattery);
        }
        if header.trainer {
            return Err(CartridgeError::Trainer);
        }
        let expected = HEADER_LEN + header.prg_len() + header.chr_len();
        if bytes.len() < expected {
            return Err(CartridgeError::Truncated {
                expected,
                found: bytes.len(),
            });
        }
        if bytes.len() > expected {
            return Err(CartridgeError::TrailingBytes {
                expected,
                found: bytes.len(),
            });
        }
        let (prg, chr) = bytes[HEADER_LEN..].split_at(header.prg_len());
        Ok(Self {
            header,
            prg: prg.to_vec(),
            chr: chr.to_vec(),
        })
    }

    /// The identity of the headerless image.
    #[must_use]
    pub fn identity(&self) -> Identity {
        let mut h = Sha1::new();
        h.update(&self.prg);
        h.update(&self.chr);
        Identity {
            sha1: h.finalize().into(),
            len: self.prg.len() + self.chr.len(),
        }
    }

    /// Checks the image is `expected`.
    ///
    /// # Errors
    ///
    /// [`CartridgeError::Identity`] when it is not.
    pub fn verify(&self, expected: &Identity) -> Result<(), CartridgeError> {
        let found = self.identity();
        if found == *expected {
            Ok(())
        } else {
            Err(CartridgeError::Identity {
                expected: hex(&expected.sha1),
                found: hex(&found.sha1),
            })
        }
    }

    /// The whole `.nes` file, with a plain iNES 1.0 header.
    #[must_use]
    pub fn to_file(&self) -> Vec<u8> {
        let mut out = self.header.to_ines1().to_vec();
        out.extend_from_slice(&self.prg);
        out.extend_from_slice(&self.chr);
        out
    }

    /// A blank image of the layout (every byte `0xFF`), for building
    /// synthetic cartridges.
    #[must_use]
    pub fn blank() -> Self {
        let header = Header {
            format: crate::ines::Format::Ines1,
            prg_units: PRG_UNITS,
            chr_units: CHR_UNITS,
            mapper: MAPPER,
            battery: true,
            trainer: false,
        };
        Self {
            prg: vec![0xFF; header.prg_len()],
            chr: vec![0xFF; header.chr_len()],
            header,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_header(edit: impl FnOnce(&mut [u8])) -> Vec<u8> {
        let mut file = Cartridge::blank().to_file();
        edit(&mut file);
        file
    }

    #[test]
    fn the_retail_identity_is_the_documented_headerless_digest() {
        assert_eq!(
            hex(&RETAIL_US.sha1),
            "0a491b125ca1d8bcebfd19174527d9eec13820d0"
        );
        assert_eq!(RETAIL_US.len, (PRG_UNITS * 16 + CHR_UNITS * 8) * 1024);
    }

    #[test]
    fn layout_guards_fail_closed() {
        let ok = Cartridge::blank().to_file();
        Cartridge::parse(&ok).expect("blank parses");
        let mapper = with_header(|h| h[6] = 0x12);
        assert_eq!(
            Cartridge::parse(&mapper),
            Err(CartridgeError::Mapper { found: 1 })
        );
        let size = with_header(|h| h[4] = 8);
        assert!(matches!(
            Cartridge::parse(&size),
            Err(CartridgeError::Size { prg_units: 8, .. })
        ));
        let battery = with_header(|h| h[6] = 0x40);
        assert_eq!(Cartridge::parse(&battery), Err(CartridgeError::NoBattery));
        let trainer = with_header(|h| h[6] = 0x46);
        assert_eq!(Cartridge::parse(&trainer), Err(CartridgeError::Trainer));
        let short = &ok[..ok.len() - 1];
        assert!(matches!(
            Cartridge::parse(short),
            Err(CartridgeError::Truncated { .. })
        ));
        let mut long = ok.clone();
        long.push(0);
        assert!(matches!(
            Cartridge::parse(&long),
            Err(CartridgeError::TrailingBytes { .. })
        ));
    }

    #[test]
    fn identity_mismatch_is_typed_and_names_both_digests() {
        let blank = Cartridge::blank();
        let err = blank
            .verify(&RETAIL_US)
            .expect_err("a blank image is not retail");
        let CartridgeError::Identity { expected, found } = &err else {
            panic!("identity error expected: {err:?}");
        };
        assert_eq!(expected, "0a491b125ca1d8bcebfd19174527d9eec13820d0");
        assert_eq!(found.len(), 40);
        blank.verify(&blank.identity()).expect("matches itself");
        assert_eq!(blank.identity().len, RETAIL_US.len);
    }
}
