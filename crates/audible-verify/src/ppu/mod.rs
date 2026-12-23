//! Hardware-state (`VideoInspect`), 6-bit palette-indexed, and `Rgb24` (`Video`)
//! lockstep verification for Audible's NES 2C02 PPU compositor.
//!
//! Comparing `PpuSnapshot` directly against a cycle-accurate NES emulator (such
//! as an out-of-tree `jgenesis` adapter implementing [`VideoInspect`]) reports
//! exact nametable, attribute, palette RAM, OAM, scroll, and MMC3 scanline-band
//! differences independent of NTSC RGB master-palette choices. Comparing
//! [`IndexedFrame`] (6-bit `0x00..=0x3F` 2C02 output color indices) or
//! [`kit_oracle::Rgb24`] with a shared 64-entry palette proves pixel-exact 1:1
//! visual parity.

mod frame;

pub use frame::{
    GameSessionCandidate, IndexedFrame, IndexedFrameError, IndexedObserveError,
    IndexedPixelMismatch, IndexedVerified, IndexedVerifyError, IndexedVideo, SessionCandidateError,
    VideoObserveError, VideoVerified, VideoVerifyError, verify_indexed_frames, verify_video_frames,
};

use std::fmt;
use std::num::NonZeroU32;

use audible_core::{Ppu2C02, ScanlineBand};
use kit_oracle::backend::VideoInspect;
use kit_oracle::lockstep::{self, Position, RunError};

/// How OAM sprite tables (`256` bytes = `64` entries) are compared between
/// reference and candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OamCompareMode {
    /// Require all 256 OAM bytes to match identically, including trailing bytes
    /// of hidden sprites (`y >= 0xEF`).
    ExactBytes,
    /// Compare every OAM slot `0..64` in slot order, treating any pair of hidden
    /// sprites (`expected.y >= 0xEF && actual.y >= 0xEF`) as equivalent.
    #[default]
    ExactSlots,
    /// Compare the sorted multiset of visible sprites (`y < 0xEF`) as
    /// `[y, tile, attr, x]`, ignoring slot permutation (useful when an engine
    /// does not mirror OAM flicker-shuffling order).
    VisibleCanonical,
}

/// Which nametables (`$2000..$23FF` and `$2400..$27FF`) are compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NametableScope {
    /// Compare both vertically mirrored nametables (`0` and `1`).
    #[default]
    Both,
    /// Compare only nametables referenced by `ppu_ctrl & 1` or any scanline
    /// band (checking both whenever horizontal scroll is non-zero).
    ActiveOnly,
}

/// Options governing structural [`PpuSnapshot`] comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PpuDiffOptions {
    /// How to compare OAM sprite entries.
    pub oam: OamCompareMode,
    /// Which nametables to inspect.
    pub nametables: NametableScope,
    /// Whether to compare top-of-frame MMC3 1 KiB CHR slot mappings.
    pub compare_chr_slots: bool,
    /// Whether to compare mid-frame MMC3 scanline split bands.
    pub compare_bands: bool,
    /// Mask palette RAM bytes to 6-bit 2C02 values (`& 0x3F`) and treat
    /// sprite backdrop mirrors (`$3F10/$3F14/$3F18/$3F1C`) as `$3F00`.
    pub normalize_palette: bool,
}

impl Default for PpuDiffOptions {
    fn default() -> Self {
        Self {
            oam: OamCompareMode::ExactSlots,
            nametables: NametableScope::Both,
            compare_chr_slots: true,
            compare_bands: true,
            normalize_palette: true,
        }
    }
}

/// Complete NES 2C02 PPU hardware state snapshot at one frame boundary.
///
/// Designed for use as [`VideoInspect::State`] on both reference emulators and
/// native [`GameSessionCandidate`] instances.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PpuSnapshot {
    /// Active 8 × 1 KiB MMC3 CHR bank indices (`$0000..$1FFF`).
    pub chr_slots: [u8; 8],
    /// `PPUCTRL` (`$2000`).
    pub ppu_ctrl: u8,
    /// `PPUMASK` (`$2001`).
    pub ppu_mask: u8,
    /// Two 1 KiB nametables (`960` tiles + `64` attribute bytes each).
    pub nametables: [[u8; 1024]; 2],
    /// Horizontal scroll (`0..512`).
    pub scroll_x: u16,
    /// Vertical scroll (`0..240`).
    pub scroll_y: u8,
    /// 32-byte 2C02 palette RAM (`0..16` BG, `16..32` sprites).
    pub palette_ram: [u8; 32],
    /// 64 hardware OAM sprite entries (`y_minus_1, tile, attr, x`).
    pub oam: [u8; 256],
    /// Sorted mid-frame MMC3 scanline split bands.
    pub bands: Vec<ScanlineBand>,
}

impl From<&Ppu2C02> for PpuSnapshot {
    fn from(ppu: &Ppu2C02) -> Self {
        Self {
            chr_slots: ppu.chr_slots,
            ppu_ctrl: ppu.ppu_ctrl,
            ppu_mask: ppu.ppu_mask,
            nametables: ppu.nametables,
            scroll_x: ppu.scroll_x,
            scroll_y: ppu.scroll_y,
            palette_ram: ppu.palette_ram,
            oam: ppu.oam,
            bands: ppu.bands.clone(),
        }
    }
}

impl From<Ppu2C02> for PpuSnapshot {
    fn from(ppu: Ppu2C02) -> Self {
        Self {
            chr_slots: ppu.chr_slots,
            ppu_ctrl: ppu.ppu_ctrl,
            ppu_mask: ppu.ppu_mask,
            nametables: ppu.nametables,
            scroll_x: ppu.scroll_x,
            scroll_y: ppu.scroll_y,
            palette_ram: ppu.palette_ram,
            oam: ppu.oam,
            bands: ppu.bands,
        }
    }
}

impl PpuSnapshot {
    /// Returns the first structural difference where `actual` (candidate)
    /// diverges from `self` (`expected`, reference), or `None` if identical
    /// under `opts`.
    #[must_use]
    pub fn first_mismatch(&self, actual: &Self, opts: PpuDiffOptions) -> Option<PpuMismatch> {
        if self.ppu_ctrl != actual.ppu_ctrl {
            return Some(PpuMismatch::PpuCtrl {
                expected: self.ppu_ctrl,
                actual: actual.ppu_ctrl,
            });
        }
        if self.ppu_mask != actual.ppu_mask {
            return Some(PpuMismatch::PpuMask {
                expected: self.ppu_mask,
                actual: actual.ppu_mask,
            });
        }
        if (self.scroll_x, self.scroll_y) != (actual.scroll_x, actual.scroll_y) {
            return Some(PpuMismatch::Scroll {
                expected: (self.scroll_x, self.scroll_y),
                actual: (actual.scroll_x, actual.scroll_y),
            });
        }
        if opts.compare_chr_slots {
            for slot in 0..8 {
                if self.chr_slots[slot] != actual.chr_slots[slot] {
                    return Some(PpuMismatch::ChrSlot {
                        slot,
                        expected: self.chr_slots[slot],
                        actual: actual.chr_slots[slot],
                    });
                }
            }
        }
        if opts.compare_bands {
            if self.bands.len() != actual.bands.len() {
                return Some(PpuMismatch::ScanlineBandCount {
                    expected: self.bands.len(),
                    actual: actual.bands.len(),
                });
            }
            for (index, (&exp, &act)) in self.bands.iter().zip(&actual.bands).enumerate() {
                if exp != act {
                    return Some(PpuMismatch::ScanlineBand {
                        index,
                        expected: exp,
                        actual: act,
                    });
                }
            }
        }
        for index in 0..32 {
            let (exp, act) = if opts.normalize_palette {
                (
                    normalized_palette_byte(&self.palette_ram, index),
                    normalized_palette_byte(&actual.palette_ram, index),
                )
            } else {
                (self.palette_ram[index], actual.palette_ram[index])
            };
            if exp != act {
                return Some(PpuMismatch::PaletteRam {
                    index,
                    expected: exp,
                    actual: act,
                });
            }
        }
        let check_nt = active_nametables(self, opts.nametables);
        for (nt, &active) in check_nt.iter().enumerate() {
            if !active {
                continue;
            }
            let exp_nt = &self.nametables[nt];
            let act_nt = &actual.nametables[nt];
            for idx in 0..960 {
                if exp_nt[idx] != act_nt[idx] {
                    return Some(PpuMismatch::NametableTile {
                        nt,
                        col: idx % 32,
                        row: idx / 32,
                        expected: exp_nt[idx],
                        actual: act_nt[idx],
                    });
                }
            }
            for attr_idx in 0..64 {
                if exp_nt[960 + attr_idx] != act_nt[960 + attr_idx] {
                    return Some(PpuMismatch::NametableAttr {
                        nt,
                        index: attr_idx,
                        expected: exp_nt[960 + attr_idx],
                        actual: act_nt[960 + attr_idx],
                    });
                }
            }
        }
        compare_oam(&self.oam, &actual.oam, opts.oam)
    }
}

fn normalized_palette_byte(ram: &[u8; 32], index: usize) -> u8 {
    // On real 2C02 hardware, sprite indices `$3F10/$3F14/$3F18/$3F1C` mirror
    // BG indices `$3F00/$3F04/$3F08/$3F0C`, while `$3F04/$3F08/$3F0C` remain
    // distinct hardware palette RAM cells.
    let effective = if index >= 16 && index.is_multiple_of(4) {
        index - 16
    } else {
        index
    };
    ram[effective] & 0x3F
}

fn active_nametables(ppu: &PpuSnapshot, scope: NametableScope) -> [bool; 2] {
    match scope {
        NametableScope::Both => [true, true],
        NametableScope::ActiveOnly => {
            if ppu.scroll_x != 0 || ppu.bands.iter().any(|b| b.scroll_x != 0) {
                return [true, true];
            }
            let mut active = [false, false];
            active[usize::from(ppu.ppu_ctrl & 1)] = true;
            for band in &ppu.bands {
                active[usize::from(band.ppu_ctrl & 1)] = true;
            }
            active
        }
    }
}

fn compare_oam(
    expected: &[u8; 256],
    actual: &[u8; 256],
    mode: OamCompareMode,
) -> Option<PpuMismatch> {
    match mode {
        OamCompareMode::ExactBytes => {
            for slot in 0..64 {
                let off = slot * 4;
                let exp = [
                    expected[off],
                    expected[off + 1],
                    expected[off + 2],
                    expected[off + 3],
                ];
                let act = [
                    actual[off],
                    actual[off + 1],
                    actual[off + 2],
                    actual[off + 3],
                ];
                if exp != act {
                    return Some(PpuMismatch::OamEntry {
                        slot,
                        expected: exp,
                        actual: act,
                    });
                }
            }
            None
        }
        OamCompareMode::ExactSlots => {
            for slot in 0..64 {
                let off = slot * 4;
                let exp = [
                    expected[off],
                    expected[off + 1],
                    expected[off + 2],
                    expected[off + 3],
                ];
                let act = [
                    actual[off],
                    actual[off + 1],
                    actual[off + 2],
                    actual[off + 3],
                ];
                if exp[0] >= 0xEF && act[0] >= 0xEF {
                    continue;
                }
                if exp != act {
                    return Some(PpuMismatch::OamEntry {
                        slot,
                        expected: exp,
                        actual: act,
                    });
                }
            }
            None
        }
        OamCompareMode::VisibleCanonical => {
            let mut exp_vis: Vec<[u8; 4]> = expected
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .filter(|s| s[0] < 0xEF)
                .collect();
            let mut act_vis: Vec<[u8; 4]> = actual
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .filter(|s| s[0] < 0xEF)
                .collect();
            exp_vis.sort_unstable();
            act_vis.sort_unstable();
            if exp_vis != act_vis {
                return Some(PpuMismatch::OamVisibleSet {
                    expected: exp_vis,
                    actual: act_vis,
                });
            }
            None
        }
    }
}

/// First structural difference between reference (`expected`) and candidate
/// (`actual`) [`PpuSnapshot`] state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PpuMismatch {
    /// `PPUCTRL` (`$2000`) differed.
    PpuCtrl {
        /// Reference `PPUCTRL`.
        expected: u8,
        /// Candidate `PPUCTRL`.
        actual: u8,
    },
    /// `PPUMASK` (`$2001`) differed.
    PpuMask {
        /// Reference `PPUMASK`.
        expected: u8,
        /// Candidate `PPUMASK`.
        actual: u8,
    },
    /// Scroll position `(scroll_x, scroll_y)` differed.
    Scroll {
        /// Reference `(scroll_x, scroll_y)`.
        expected: (u16, u8),
        /// Candidate `(scroll_x, scroll_y)`.
        actual: (u16, u8),
    },
    /// One 1 KiB MMC3 CHR slot differed.
    ChrSlot {
        /// Slot index (`0..8`).
        slot: usize,
        /// Reference 1 KiB bank index.
        expected: u8,
        /// Candidate 1 KiB bank index.
        actual: u8,
    },
    /// Number of mid-frame scanline split bands differed.
    ScanlineBandCount {
        /// Reference band count.
        expected: usize,
        /// Candidate band count.
        actual: usize,
    },
    /// One mid-frame scanline split band differed.
    ScanlineBand {
        /// Band index.
        index: usize,
        /// Reference scanline band.
        expected: ScanlineBand,
        /// Candidate scanline band.
        actual: ScanlineBand,
    },
    /// One 2C02 palette RAM byte (`0..32`) differed.
    PaletteRam {
        /// Palette RAM offset (`0..16` BG, `16..32` sprites).
        index: usize,
        /// Reference palette byte.
        expected: u8,
        /// Candidate palette byte.
        actual: u8,
    },
    /// One nametable tile byte differed.
    NametableTile {
        /// Nametable index (`0` or `1`).
        nt: usize,
        /// Tile column (`0..32`).
        col: usize,
        /// Tile row (`0..30`).
        row: usize,
        /// Reference tile ID.
        expected: u8,
        /// Candidate tile ID.
        actual: u8,
    },
    /// One nametable attribute byte (`0..64`) differed.
    NametableAttr {
        /// Nametable index (`0` or `1`).
        nt: usize,
        /// Attribute byte index (`0..64`, corresponding to `$23C0 + index`).
        index: usize,
        /// Reference attribute byte.
        expected: u8,
        /// Candidate attribute byte.
        actual: u8,
    },
    /// One OAM slot (`0..64`) differed.
    OamEntry {
        /// OAM slot index (`0..64`).
        slot: usize,
        /// Reference `[y, tile, attr, x]`.
        expected: [u8; 4],
        /// Candidate `[y, tile, attr, x]`.
        actual: [u8; 4],
    },
    /// Canonicalized visible sprite multisets differed.
    OamVisibleSet {
        /// Sorted visible reference sprites `[y, tile, attr, x]`.
        expected: Vec<[u8; 4]>,
        /// Sorted visible candidate sprites `[y, tile, attr, x]`.
        actual: Vec<[u8; 4]>,
    },
}

impl PpuMismatch {
    /// Short field identifier for diagnostics and telemetry.
    #[must_use]
    pub const fn field(&self) -> &'static str {
        match self {
            Self::PpuCtrl { .. } => "ppu_ctrl",
            Self::PpuMask { .. } => "ppu_mask",
            Self::Scroll { .. } => "scroll",
            Self::ChrSlot { .. } => "chr_slot",
            Self::ScanlineBandCount { .. } => "scanline_band_count",
            Self::ScanlineBand { .. } => "scanline_band",
            Self::PaletteRam { .. } => "palette_ram",
            Self::NametableTile { .. } => "nametable_tile",
            Self::NametableAttr { .. } => "nametable_attr",
            Self::OamEntry { .. } => "oam_entry",
            Self::OamVisibleSet { .. } => "oam_visible_set",
        }
    }
}

impl fmt::Display for PpuMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PpuCtrl { expected, actual } => {
                write!(
                    f,
                    "ppu_ctrl mismatch: expected {expected:#04x}, actual {actual:#04x}"
                )
            }
            Self::PpuMask { expected, actual } => {
                write!(
                    f,
                    "ppu_mask mismatch: expected {expected:#04x}, actual {actual:#04x}"
                )
            }
            Self::Scroll { expected, actual } => {
                write!(
                    f,
                    "scroll mismatch: expected {expected:?}, actual {actual:?}"
                )
            }
            Self::ChrSlot {
                slot,
                expected,
                actual,
            } => write!(
                f,
                "chr_slots[{slot}] mismatch: expected {expected}, actual {actual}"
            ),
            Self::ScanlineBandCount { expected, actual } => write!(
                f,
                "scanline band count mismatch: expected {expected}, actual {actual}"
            ),
            Self::ScanlineBand {
                index,
                expected,
                actual,
            } => write!(
                f,
                "scanline band[{index}] mismatch: expected {expected:?}, actual {actual:?}"
            ),
            Self::PaletteRam {
                index,
                expected,
                actual,
            } => write!(
                f,
                "palette_ram[{index}] mismatch: expected {expected:#04x}, actual {actual:#04x}"
            ),
            Self::NametableTile {
                nt,
                col,
                row,
                expected,
                actual,
            } => write!(
                f,
                "nametable[{nt}] tile ({col}, {row}) mismatch: expected {expected:#04x}, actual {actual:#04x}"
            ),
            Self::NametableAttr {
                nt,
                index,
                expected,
                actual,
            } => write!(
                f,
                "nametable[{nt}] attr[{index}] mismatch: expected {expected:#04x}, actual {actual:#04x}"
            ),
            Self::OamEntry {
                slot,
                expected,
                actual,
            } => write!(
                f,
                "oam[{slot}] mismatch: expected {expected:02x?}, actual {actual:02x?}"
            ),
            Self::OamVisibleSet { expected, actual } => write!(
                f,
                "visible OAM set mismatch: expected {} sprites, actual {} sprites",
                expected.len(),
                actual.len()
            ),
        }
    }
}

/// Failure during PPU hardware-state observation or comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PpuObserveError<RE, CE> {
    /// Reading reference [`VideoInspect`] state failed.
    ReferenceState(RE),
    /// Reading candidate [`VideoInspect`] state failed.
    CandidateState(CE),
    /// First structural PPU difference at this boundary.
    Mismatch(PpuMismatch),
}

impl<RE: fmt::Display, CE: fmt::Display> fmt::Display for PpuObserveError<RE, CE> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReferenceState(err) => write!(f, "reference video_state failed: {err}"),
            Self::CandidateState(err) => write!(f, "candidate video_state failed: {err}"),
            Self::Mismatch(mismatch) => mismatch.fmt(f),
        }
    }
}

impl<RE: std::error::Error, CE: std::error::Error> std::error::Error for PpuObserveError<RE, CE> {}

/// Error returned by [`verify_ppu_state`].
pub type PpuVerifyError<RE, CE> = RunError<RE, CE, PpuObserveError<RE, CE>>;

/// Verifies structural [`PpuSnapshot`] equality between `reference` and
/// `candidate` at every host frame boundary in `inputs`.
///
/// # Errors
///
/// Stops immediately on the first mismatch or backend error and returns
/// [`PpuVerifyError`].
pub fn verify_ppu_state<R, C>(
    reference: &mut R,
    candidate: &mut C,
    inputs: impl IntoIterator<Item = R::Input>,
    opts: PpuDiffOptions,
) -> Result<Position, PpuVerifyError<R::Error, C::Error>>
where
    R: VideoInspect<State = PpuSnapshot>,
    C: VideoInspect<Input = R::Input, State = PpuSnapshot>,
{
    lockstep::run_with_setup(
        lockstep::by_boundary(reference),
        lockstep::by_boundary(candidate),
        inputs,
        NonZeroU32::MIN,
        |_, _, _, _| Ok(()),
        |_, reference, candidate| {
            let expected = reference
                .video_state()
                .map_err(PpuObserveError::ReferenceState)?;
            let actual = candidate
                .video_state()
                .map_err(PpuObserveError::CandidateState)?;
            if let Some(mismatch) = expected.first_mismatch(&actual, opts) {
                return Err(PpuObserveError::Mismatch(mismatch));
            }
            Ok(())
        },
    )
}
