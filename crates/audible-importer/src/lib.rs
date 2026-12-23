//! Verifies a user-supplied US NES cartridge image and extracts Audible's
//! base pack from it, in pure Rust.
//!
//! - [`ines`] and [`cartridge`]: the typed header and the headerless
//!   identity check;
//! - [`layout`]: where each table lives (documented file offsets) and the
//!   bank windows pointers are read through;
//! - [`decode`] / [`encode`]: every table to and from typed records
//!   ([`audible_schema::League`]); the encoder writes a blank image and
//!   is what the decoder is tested against;
//! - [`pack`]: writing a root pack (CHR banks become sheets through
//!   [`audible_schema::chr`]); [`retail`]: the retail shape checks.
//!
//! No cartridge bytes live in this crate: tests build synthetic images.

pub mod cartridge;
pub mod error;
pub mod ines;
pub mod layout;
pub mod pack;
pub mod retail;
pub mod retail_assets;
mod tables;

use audible_schema::League;
use cartridge::{Cartridge, CartridgeError, Identity};
pub use error::{LayoutError, Problem};
use std::fmt;
use tables::{formation, plays, roster, season, teams};

/// Decodes every table of `cart`.
///
/// # Errors
///
/// The first table that breaks its layout.
pub fn decode(cart: &Cartridge) -> Result<League, LayoutError> {
    let prg = &cart.prg;
    let (rosters, sims) = roster::decode(prg)?;
    let formations = formation::decode(prg)?;
    Ok(League {
        teams: teams::decode(prg, &formations, &sims)?,
        rosters,
        playbooks: plays::decode_playbooks(prg)?,
        plays: plays::decode_plays(prg)?,
        all_stars: season::decode_all_stars(prg)?,
        schedule: season::decode_schedule(prg)?,
        season: season::decode_season(prg)?,
    })
}

/// Writes `league` and the CHR image `chr` into `cart` (meant for a
/// [`Cartridge::blank`] image: code-encoded fields are written as fresh
/// code, not patched in place).
///
/// # Errors
///
/// The first value the layout cannot store.
pub fn encode(league: &League, chr: &[u8], cart: &mut Cartridge) -> Result<(), LayoutError> {
    let prg = &mut cart.prg;
    let sims = teams::encode(prg, &league.teams)?;
    let formations: Vec<_> = league.teams.iter().map(|t| t.base_formation).collect();
    formation::encode(prg, &formations)?;
    roster::encode(prg, &league.rosters, &sims)?;
    plays::encode_playbooks(prg, &league.playbooks)?;
    plays::encode_plays(prg, &league.plays)?;
    season::encode_all_stars(prg, &league.all_stars)?;
    season::encode_schedule(prg, &league.schedule)?;
    season::encode_season(prg, &league.season)?;
    if chr.len() != cart.chr.len() {
        return Err(LayoutError::new(
            "CHR",
            0,
            Problem::Overflow {
                needed: chr.len(),
                available: cart.chr.len(),
            },
        ));
    }
    cart.chr.copy_from_slice(chr);
    Ok(())
}

/// A verified, decoded cartridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    /// Every table.
    pub league: League,
    /// The CHR image (16 banks).
    pub chr: Vec<u8>,
}

/// Why an import failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// Not the cartridge (layout or identity).
    Cartridge(CartridgeError),
    /// A table breaks its layout.
    Layout(LayoutError),
    /// The decoded league is not the retail shape.
    Retail(Vec<String>),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cartridge(e) => e.fmt(f),
            Self::Layout(e) => e.fmt(f),
            Self::Retail(d) => write!(f, "not the retail shape: {}", d.join("; ")),
        }
    }
}

impl std::error::Error for ImportError {}

/// Parses `file` (a whole `.nes` file), checks it is `identity`, decodes
/// every table and checks the retail shape. The command line passes
/// [`cartridge::RETAIL_US`]; tests pass a synthetic image's own identity
/// through the same path.
///
/// # Errors
///
/// See [`ImportError`].
pub fn import(file: &[u8], identity: &Identity) -> Result<Import, ImportError> {
    let cart = Cartridge::parse(file).map_err(ImportError::Cartridge)?;
    cart.verify(identity).map_err(ImportError::Cartridge)?;
    let league = decode(&cart).map_err(ImportError::Layout)?;
    let deviations = retail::deviations(&league);
    if !deviations.is_empty() {
        return Err(ImportError::Retail(deviations));
    }
    Ok(Import {
        league,
        chr: cart.chr,
    })
}
