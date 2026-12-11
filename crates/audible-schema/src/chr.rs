//! CHR tile sheets: 2bpp NES tiles to and from lossless PNG.
//!
//! A bank is 8 KiB: 512 tiles of 16 bytes (8 rows of plane 0, then 8 rows
//! of plane 1; bit 7 is the leftmost pixel). A sheet shows a bank as 16 x
//! 32 tiles (128 x 256 pixels) in a 2-bit grayscale PNG whose sample is
//! the tile's color index `0..=3`. Palettes are applied at runtime, so the
//! sheet stores indices, not colors, and converts back byte for byte.

use std::fmt;
use std::io::Cursor;

/// Bytes of one bank.
pub const BANK: usize = 8 * 1024;
/// Bytes of one tile.
pub const TILE: usize = 16;
/// Tiles across a sheet.
pub const SHEET_TILES_WIDE: usize = 16;
/// Sheet width in pixels.
pub const SHEET_WIDTH: usize = SHEET_TILES_WIDE * 8;
/// Sheet height in pixels.
pub const SHEET_HEIGHT: usize = BANK / TILE / SHEET_TILES_WIDE * 8;

/// Why a sheet is not a CHR bank.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChrError {
    /// Not a readable PNG.
    Png(String),
    /// Not a 128 x 256, 2-bit grayscale, non-interlaced PNG.
    Format {
        /// What was found.
        found: String,
    },
    /// The bank is not 8 KiB.
    BankSize {
        /// Bytes found.
        found: usize,
    },
}

impl fmt::Display for ChrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Png(e) => write!(f, "unreadable PNG: {e}"),
            Self::Format { found } => write!(
                f,
                "a CHR sheet is a {SHEET_WIDTH}x{SHEET_HEIGHT} 2-bit grayscale non-interlaced PNG, found {found}"
            ),
            Self::BankSize { found } => write!(f, "a CHR bank is {BANK} bytes, found {found}"),
        }
    }
}

impl std::error::Error for ChrError {}

/// The color index of every pixel of a bank, row-major.
///
/// # Errors
///
/// The bank is not 8 KiB.
pub fn bank_to_pixels(bank: &[u8]) -> Result<Vec<u8>, ChrError> {
    if bank.len() != BANK {
        return Err(ChrError::BankSize { found: bank.len() });
    }
    let mut pixels = vec![0u8; SHEET_WIDTH * SHEET_HEIGHT];
    for (t, tile) in bank.as_chunks::<TILE>().0.iter().enumerate() {
        let (tx, ty) = (t % SHEET_TILES_WIDE * 8, t / SHEET_TILES_WIDE * 8);
        for y in 0..8 {
            for x in 0..8 {
                let bit = 7 - x;
                let v = (tile[y] >> bit & 1) | (tile[y + 8] >> bit & 1) << 1;
                pixels[(ty + y) * SHEET_WIDTH + tx + x] = v;
            }
        }
    }
    Ok(pixels)
}

/// The bank a sheet's pixels encode.
#[must_use]
pub fn pixels_to_bank(pixels: &[u8]) -> Vec<u8> {
    let mut bank = vec![0u8; BANK];
    for (t, tile) in bank.as_chunks_mut::<TILE>().0.iter_mut().enumerate() {
        let (tx, ty) = (t % SHEET_TILES_WIDE * 8, t / SHEET_TILES_WIDE * 8);
        for y in 0..8 {
            for x in 0..8 {
                let v = pixels[(ty + y) * SHEET_WIDTH + tx + x];
                tile[y] |= (v & 1) << (7 - x);
                tile[y + 8] |= (v >> 1 & 1) << (7 - x);
            }
        }
    }
    bank
}

/// A bank as a sheet PNG.
///
/// # Errors
///
/// The bank is not 8 KiB.
pub fn encode_sheet(bank: &[u8]) -> Result<Vec<u8>, ChrError> {
    let pixels = bank_to_pixels(bank)?;
    let packed: Vec<u8> = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|[a, b, c, d]| (a << 6) | (b << 4) | (c << 2) | d)
        .collect();
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, SHEET_WIDTH as u32, SHEET_HEIGHT as u32);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Two);
    let png_error = |e: png::EncodingError| ChrError::Png(e.to_string());
    let mut writer = encoder.write_header().map_err(png_error)?;
    writer.write_image_data(&packed).map_err(png_error)?;
    writer.finish().map_err(png_error)?;
    Ok(out)
}

/// The bank a sheet PNG encodes.
///
/// # Errors
///
/// The PNG is unreadable or not a 2-bit grayscale 128 x 256 sheet.
pub fn decode_sheet(bytes: &[u8]) -> Result<Vec<u8>, ChrError> {
    let png_error = |e: png::DecodingError| ChrError::Png(e.to_string());
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::IDENTITY);
    let mut reader = decoder.read_info().map_err(png_error)?;
    let info = reader.info();
    let shape = (
        info.width as usize,
        info.height as usize,
        info.color_type,
        info.bit_depth,
        info.interlaced,
    );
    if shape
        != (
            SHEET_WIDTH,
            SHEET_HEIGHT,
            png::ColorType::Grayscale,
            png::BitDepth::Two,
            false,
        )
    {
        return Err(ChrError::Format {
            found: format!(
                "{}x{} {:?} {:?}{}",
                shape.0,
                shape.1,
                shape.2,
                shape.3,
                if shape.4 { " interlaced" } else { "" }
            ),
        });
    }
    let mut packed = vec![0u8; SHEET_WIDTH * SHEET_HEIGHT / 4];
    let frame = reader.next_frame(&mut packed).map_err(png_error)?;
    if frame.line_size != SHEET_WIDTH / 4 {
        return Err(ChrError::Format {
            found: format!("{} bytes per row", frame.line_size),
        });
    }
    let pixels: Vec<u8> = packed
        .iter()
        .flat_map(|b| [b >> 6, b >> 4 & 3, b >> 2 & 3, b & 3])
        .collect();
    Ok(pixels_to_bank(&pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hand_made_tile_decodes_to_its_indices() {
        let mut bank = vec![0u8; BANK];
        // Tile 1, row 0: plane 0 = 1000_0001, plane 1 = 1100_0000
        // -> indices 3 2 0 0 0 0 0 1.
        bank[TILE] = 0b1000_0001;
        bank[TILE + 8] = 0b1100_0000;
        let pixels = bank_to_pixels(&bank).expect("a bank");
        assert_eq!(&pixels[8..16], &[3, 2, 0, 0, 0, 0, 0, 1]);
        // Tile 16 starts the second tile row.
        bank[16 * TILE + 7 + 8] = 0b0000_0001;
        let pixels = bank_to_pixels(&bank).expect("a bank");
        assert_eq!(pixels[(8 + 7) * SHEET_WIDTH + 7], 2);
        assert_eq!(pixels_to_bank(&pixels), bank);
    }

    #[test]
    fn sheets_round_trip_and_reject_other_formats() {
        let bank: Vec<u8> = (0..BANK).map(|i| (i * 37 % 251) as u8).collect();
        let png = encode_sheet(&bank).expect("encodes");
        assert_eq!(decode_sheet(&png).expect("decodes"), bank);
        assert!(matches!(decode_sheet(b"not a png"), Err(ChrError::Png(_))));
        let mut eight_bit = Vec::new();
        let mut e = png::Encoder::new(&mut eight_bit, 128, 256);
        e.set_color(png::ColorType::Grayscale);
        e.set_depth(png::BitDepth::Eight);
        let mut w = e.write_header().expect("header");
        w.write_image_data(&vec![0; 128 * 256]).expect("data");
        w.finish().expect("finish");
        assert!(matches!(
            decode_sheet(&eight_bit),
            Err(ChrError::Format { .. })
        ));
        assert_eq!(encode_sheet(&[0; 3]), Err(ChrError::BankSize { found: 3 }));
    }
}
