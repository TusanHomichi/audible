//! 6-bit 2C02 palette-indexed (`IndexedFrame` / `IndexedVideo`) and `Rgb24`
//! (`Video`) frame verification and [`GameSessionCandidate`].

use std::fmt;
use std::num::NonZeroU32;

use audible_core::{
    FrameBuffer, GameSession, NES_HEIGHT, NES_PALETTE, NES_PIXEL_COUNT, NES_WIDTH, Pad, Ppu2C02,
};
use kit_oracle::backend::{EmulatorBackend, Identity, Video, VideoInspect};
use kit_oracle::lockstep::{self, Position, RunError};
use kit_oracle::{FrameReceipt, Mismatch as PixelMismatch, Region, Rgb24, sha256};

use super::PpuSnapshot;

/// Invalid input when constructing an [`IndexedFrame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexedFrameError {
    /// Buffer length was not [`NES_PIXEL_COUNT`].
    Length {
        /// Expected byte count (`61_440`).
        expected: usize,
        /// Provided byte count.
        actual: usize,
    },
    /// An index byte exceeded the 6-bit 2C02 palette range (`0x00..=0x3F`).
    InvalidColorIndex {
        /// Zero-based pixel offset in row-major order.
        pixel: usize,
        /// Invalid byte value (`> 0x3F`).
        value: u8,
    },
}

impl fmt::Display for IndexedFrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Length { expected, actual } => {
                write!(f, "expected {expected} indexed pixels, found {actual}")
            }
            Self::InvalidColorIndex { pixel, value } => write!(
                f,
                "pixel {pixel} has out-of-range 2C02 palette index {value:#04x} (must be <= 0x3f)"
            ),
        }
    }
}

impl std::error::Error for IndexedFrameError {}

/// First 6-bit 2C02 palette-index pixel difference inside a frame or region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedPixelMismatch {
    /// Zero-based column (`0..256`).
    pub x: usize,
    /// Zero-based row (`0..240`).
    pub y: usize,
    /// Reference 6-bit 2C02 palette index (`0x00..=0x3F`).
    pub expected: u8,
    /// Candidate 6-bit 2C02 palette index (`0x00..=0x3F`).
    pub actual: u8,
}

impl fmt::Display for IndexedPixelMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "first indexed pixel mismatch at ({}, {}): expected {:#04x}, actual {:#04x}",
            self.x, self.y, self.expected, self.actual
        )
    }
}

/// Complete `256 x 240` frame of raw 6-bit NES 2C02 color indices (`0x00..=0x3F`),
/// independent of NTSC RGB master palette tuning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedFrame {
    indices: Box<[u8; NES_PIXEL_COUNT]>,
}

impl IndexedFrame {
    /// Renders `ppu` directly into a validated 6-bit [`IndexedFrame`].
    #[must_use]
    pub fn from_ppu(ppu: &Ppu2C02, chr_banks: &[u8]) -> Self {
        let mut indices = Box::new([0u8; NES_PIXEL_COUNT]);
        ppu.render_indexed(&mut indices, chr_banks);
        Self { indices }
    }

    /// Validates a slice of exact 6-bit 2C02 color indices (`0x00..=0x3F`).
    ///
    /// # Errors
    ///
    /// Fails closed if `bytes.len() != NES_PIXEL_COUNT` or any byte exceeds `0x3F`.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, IndexedFrameError> {
        if bytes.len() != NES_PIXEL_COUNT {
            return Err(IndexedFrameError::Length {
                expected: NES_PIXEL_COUNT,
                actual: bytes.len(),
            });
        }
        if let Some((pixel, &value)) = bytes.iter().enumerate().find(|&(_, &v)| v > 0x3F) {
            return Err(IndexedFrameError::InvalidColorIndex { pixel, value });
        }
        let mut indices = Box::new([0u8; NES_PIXEL_COUNT]);
        indices.copy_from_slice(bytes);
        Ok(Self { indices })
    }

    /// Returns the full `256 x 240` native region.
    #[must_use]
    pub const fn full_region() -> Region {
        Region {
            x: 0,
            y: 0,
            width: NES_WIDTH,
            height: NES_HEIGHT,
        }
    }

    /// Borrows the row-major 6-bit color index array.
    #[must_use]
    pub fn as_slice(&self) -> &[u8; NES_PIXEL_COUNT] {
        &self.indices
    }

    /// Lowercase SHA-256 digest of the canonical 6-bit color-index bytes.
    #[must_use]
    pub fn sha256(&self) -> String {
        sha256(self.indices.as_slice())
    }

    /// Returns the first mismatched 2C02 palette index in `region` (raster order).
    ///
    /// # Errors
    ///
    /// Returns [`kit_oracle::Error::OutsideFrame`] if `region` is empty or leaves
    /// the `256 x 240` frame.
    pub fn first_mismatch(
        &self,
        actual: &Self,
        region: Region,
    ) -> Result<Option<IndexedPixelMismatch>, kit_oracle::Error> {
        region.check(NES_WIDTH, NES_HEIGHT)?;
        for y in region.y..region.y + region.height {
            let row = y * NES_WIDTH;
            let exp_row = &self.indices[row + region.x..row + region.x + region.width];
            let act_row = &actual.indices[row + region.x..row + region.x + region.width];
            if exp_row == act_row {
                continue;
            }
            if let Some(dx) = exp_row.iter().zip(act_row).position(|(a, b)| a != b) {
                return Ok(Some(IndexedPixelMismatch {
                    x: region.x + dx,
                    y,
                    expected: exp_row[dx],
                    actual: act_row[dx],
                }));
            }
        }
        Ok(None)
    }

    /// Counts how many pixels in `region` differ between `self` and `actual`.
    ///
    /// # Errors
    ///
    /// Returns [`kit_oracle::Error::OutsideFrame`] if `region` is invalid.
    pub fn mismatch_count(
        &self,
        actual: &Self,
        region: Region,
    ) -> Result<usize, kit_oracle::Error> {
        region.check(NES_WIDTH, NES_HEIGHT)?;
        let mut count = 0usize;
        for y in region.y..region.y + region.height {
            let row = y * NES_WIDTH;
            let exp_row = &self.indices[row + region.x..row + region.x + region.width];
            let act_row = &actual.indices[row + region.x..row + region.x + region.width];
            count += exp_row.iter().zip(act_row).filter(|(a, b)| a != b).count();
        }
        Ok(count)
    }

    /// Converts this 6-bit indexed frame to packed RGB24 bytes using `palette`.
    #[must_use]
    pub fn to_rgb24(&self, palette: &[[u8; 3]; 64]) -> Vec<u8> {
        let mut rgb = Vec::with_capacity(NES_PIXEL_COUNT * 3);
        for &idx in self.indices.iter() {
            rgb.extend_from_slice(&palette[(idx & 0x3F) as usize]);
        }
        rgb
    }

    /// Encodes a `768 x 240` binary P6 PPM side-by-side diagnostic image:
    /// left = `self` (reference), center = `actual` (candidate), right = diff
    /// (matching pixels dimmed grayscale, mismatched pixels highlighted magenta).
    #[must_use]
    pub fn render_diff_ppm(&self, actual: &Self, palette: &[[u8; 3]; 64]) -> Vec<u8> {
        let width = NES_WIDTH * 3;
        let mut rgb = Vec::with_capacity(width * NES_HEIGHT * 3);
        for y in 0..NES_HEIGHT {
            let row = y * NES_WIDTH;
            for x in 0..NES_WIDTH {
                rgb.extend_from_slice(&palette[(self.indices[row + x] & 0x3F) as usize]);
            }
            for x in 0..NES_WIDTH {
                rgb.extend_from_slice(&palette[(actual.indices[row + x] & 0x3F) as usize]);
            }
            for x in 0..NES_WIDTH {
                let e = self.indices[row + x] & 0x3F;
                let a = actual.indices[row + x] & 0x3F;
                if e == a {
                    let [r, g, b] = palette[e as usize];
                    let luma = ((u16::from(r) + u16::from(g) + u16::from(b)) / 12) as u8;
                    rgb.extend_from_slice(&[luma, luma, luma]);
                } else {
                    rgb.extend_from_slice(&[0xFF, 0x00, 0xFF]);
                }
            }
        }
        kit_oracle::encode_ppm(
            kit_oracle::Rgb24::new(width, NES_HEIGHT, &rgb)
                .expect("side-by-side diff buffer matches width * height * 3"),
        )
    }
}

/// Access to the raw 6-bit NES 2C02 palette-index frame (`256 x 240`, values
/// `0x00..=0x3F`) at the most recent host boundary.
pub trait IndexedVideo: EmulatorBackend {
    /// Populate `out` with the completed 6-bit 2C02 color-index frame.
    fn indexed_video(&self, out: &mut [u8; NES_PIXEL_COUNT]) -> Result<(), Self::Error>;
}

/// Error returned by [`GameSessionCandidate`] when an observation is requested
/// on a screen that does not compose via [`Ppu2C02`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCandidateError {
    /// Current screen uses the fallback renderer rather than `Ppu2C02` (for
    /// example, power-on/boot/intro or a pack without `retail/presentation.json`).
    Non2C02Screen,
}

impl fmt::Display for SessionCandidateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Non2C02Screen => {
                f.write_str("current GameSession screen does not compose via Ppu2C02")
            }
        }
    }
}

impl std::error::Error for SessionCandidateError {}

/// Lockstep [`EmulatorBackend`] wrapping [`GameSession`] with [`Video`],
/// [`VideoInspect`], and [`IndexedVideo`] support.
///
/// By default ([`Self::new`] / [`Self::with_palette`]), `Video` produces the
/// raw 2C02 PPU RGB frame converted from `IndexedVideo` so hardware PPU
/// comparisons are never masked by host-drawn match overlays. Call
/// [`Self::with_display_overlays`] when verifying the final display composite
/// produced by [`GameSession::render`].
#[derive(Debug, Clone)]
pub struct GameSessionCandidate {
    session: GameSession,
    host_frame: u64,
    palette: [[u8; 3]; 64],
    include_display_overlays: bool,
    last_ppu: Option<Ppu2C02>,
    last_indexed: Box<[u8; NES_PIXEL_COUNT]>,
    last_fb: FrameBuffer,
}

impl GameSessionCandidate {
    /// Creates a candidate wrapping `session` using Audible's default NTSC
    /// [`NES_PALETTE`].
    #[must_use]
    pub fn new(session: GameSession) -> Self {
        Self::with_palette(session, NES_PALETTE)
    }

    /// Creates a candidate wrapping `session` with a custom 64-entry master
    /// RGB palette (for example, matching a reference emulator's `.pal` table).
    #[must_use]
    pub fn with_palette(session: GameSession, palette: [[u8; 3]; 64]) -> Self {
        let mut this = Self {
            session,
            host_frame: 0,
            palette,
            include_display_overlays: false,
            last_ppu: None,
            last_indexed: Box::new([0u8; NES_PIXEL_COUNT]),
            last_fb: FrameBuffer::new(),
        };
        this.refresh_frame();
        this
    }

    /// Configures whether [`Video::video_frame`] renders through
    /// [`GameSession::render`] (including pause, defensive-read, and banner
    /// display overlays) rather than the raw 2C02 PPU indexed frame.
    #[must_use]
    pub fn with_display_overlays(mut self, enabled: bool) -> Self {
        self.include_display_overlays = enabled;
        self.refresh_frame();
        self
    }

    /// Borrows the wrapped [`GameSession`].
    #[must_use]
    pub const fn session(&self) -> &GameSession {
        &self.session
    }

    /// Mutably borrows the wrapped [`GameSession`].
    pub fn session_mut(&mut self) -> &mut GameSession {
        &mut self.session
    }

    fn refresh_frame(&mut self) {
        self.last_ppu = self.session.compose_ppu();
        if let Some(ppu) = &self.last_ppu {
            ppu.render_indexed(&mut self.last_indexed, &self.session.league().chr_banks);
            if self.include_display_overlays {
                self.session.render(&mut self.last_fb);
            } else {
                self.last_fb
                    .fill_from_indexed(&self.last_indexed, &self.palette);
            }
        } else {
            self.session.render(&mut self.last_fb);
        }
    }
}

impl EmulatorBackend for GameSessionCandidate {
    type Input = Pad;
    type Error = SessionCandidateError;

    fn identity(&self) -> Identity<'_> {
        Identity {
            producer: "audible-core::GameSession",
            boundary: "host frame",
        }
    }

    fn host_frame(&self) -> u64 {
        self.host_frame
    }

    fn advance(&mut self, input: &Self::Input) -> Result<(), Self::Error> {
        self.session.step(*input);
        self.host_frame = self.host_frame.wrapping_add(1);
        self.refresh_frame();
        Ok(())
    }
}

impl Video for GameSessionCandidate {
    fn video(&self) -> Result<Rgb24<'_>, Self::Error> {
        Ok(Rgb24::new(NES_WIDTH, NES_HEIGHT, self.last_fb.as_rgb24())
            .expect("FrameBuffer is always 256x240 RGB24"))
    }
}

impl VideoInspect for GameSessionCandidate {
    type State = PpuSnapshot;

    fn video_state(&mut self) -> Result<Self::State, Self::Error> {
        self.last_ppu
            .as_ref()
            .map(PpuSnapshot::from)
            .ok_or(SessionCandidateError::Non2C02Screen)
    }
}

impl IndexedVideo for GameSessionCandidate {
    fn indexed_video(&self, out: &mut [u8; NES_PIXEL_COUNT]) -> Result<(), Self::Error> {
        if self.last_ppu.is_none() {
            return Err(SessionCandidateError::Non2C02Screen);
        }
        out.copy_from_slice(&*self.last_indexed);
        Ok(())
    }
}

/// Failure during 6-bit indexed frame observation or comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexedObserveError<RE, CE> {
    /// Reading reference indexed video failed.
    ReferenceVideo(RE),
    /// Reading candidate indexed video failed.
    CandidateVideo(CE),
    /// Reference returned an invalid 2C02 color index (`> 0x3F`).
    InvalidReferenceFrame(IndexedFrameError),
    /// Candidate returned an invalid 2C02 color index (`> 0x3F`).
    InvalidCandidateFrame(IndexedFrameError),
    /// The requested comparison [`Region`] is invalid.
    Region(kit_oracle::Error),
    /// First mismatched 6-bit 2C02 color index in the frame.
    Mismatch {
        /// First differing pixel and its 6-bit indices.
        first: IndexedPixelMismatch,
        /// Total mismatched pixels inside the checked region.
        mismatch_count: usize,
        /// SHA-256 of the reference indexed frame.
        expected_sha256: String,
        /// SHA-256 of the candidate indexed frame.
        actual_sha256: String,
    },
}

impl<RE: fmt::Display, CE: fmt::Display> fmt::Display for IndexedObserveError<RE, CE> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReferenceVideo(err) => write!(f, "reference indexed_video failed: {err}"),
            Self::CandidateVideo(err) => write!(f, "candidate indexed_video failed: {err}"),
            Self::InvalidReferenceFrame(err) => write!(f, "invalid reference indexed frame: {err}"),
            Self::InvalidCandidateFrame(err) => write!(f, "invalid candidate indexed frame: {err}"),
            Self::Region(err) => write!(f, "invalid comparison region: {err}"),
            Self::Mismatch {
                first,
                mismatch_count,
                expected_sha256,
                actual_sha256,
            } => write!(
                f,
                "{first} ({mismatch_count} differing pixels; expected sha256={expected_sha256}, actual sha256={actual_sha256})"
            ),
        }
    }
}

impl<RE: std::error::Error, CE: std::error::Error> std::error::Error
    for IndexedObserveError<RE, CE>
{
}

/// Error returned by [`verify_indexed_frames`].
pub type IndexedVerifyError<RE, CE> = RunError<RE, CE, IndexedObserveError<RE, CE>>;

/// Summary returned when every 6-bit indexed frame matches across a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedVerified {
    /// Final verified lockstep position.
    pub position: Position,
    /// Lowercase SHA-256 of the final verified 6-bit indexed frame.
    pub final_sha256: String,
}

/// Verifies exact 6-bit 2C02 palette-index equality across `region` at every
/// host frame boundary in `inputs`.
///
/// # Errors
///
/// Stops immediately on the first differing pixel or invalid index and returns
/// [`IndexedVerifyError`].
pub fn verify_indexed_frames<R, C>(
    reference: &mut R,
    candidate: &mut C,
    inputs: impl IntoIterator<Item = R::Input>,
    region: Region,
) -> Result<IndexedVerified, IndexedVerifyError<R::Error, C::Error>>
where
    R: IndexedVideo,
    C: IndexedVideo<Input = R::Input>,
{
    let mut ref_buf = Box::new([0u8; NES_PIXEL_COUNT]);
    let mut cand_buf = Box::new([0u8; NES_PIXEL_COUNT]);
    let mut final_sha256 = String::new();
    let position = lockstep::run(
        lockstep::by_boundary(reference),
        lockstep::by_boundary(candidate),
        inputs,
        NonZeroU32::MIN,
        |_, reference, candidate| {
            reference
                .indexed_video(&mut ref_buf)
                .map_err(IndexedObserveError::ReferenceVideo)?;
            candidate
                .indexed_video(&mut cand_buf)
                .map_err(IndexedObserveError::CandidateVideo)?;
            let expected = IndexedFrame::from_slice(ref_buf.as_slice())
                .map_err(IndexedObserveError::InvalidReferenceFrame)?;
            let actual = IndexedFrame::from_slice(cand_buf.as_slice())
                .map_err(IndexedObserveError::InvalidCandidateFrame)?;
            if let Some(first) = expected
                .first_mismatch(&actual, region)
                .map_err(IndexedObserveError::Region)?
            {
                let mismatch_count = expected
                    .mismatch_count(&actual, region)
                    .map_err(IndexedObserveError::Region)?;
                return Err(IndexedObserveError::Mismatch {
                    first,
                    mismatch_count,
                    expected_sha256: expected.sha256(),
                    actual_sha256: actual.sha256(),
                });
            }
            final_sha256 = actual.sha256();
            Ok(())
        },
    )?;

    Ok(IndexedVerified {
        position,
        final_sha256,
    })
}

/// Failure during `Rgb24` (`kit_oracle::backend::Video`) observation or comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoObserveError<RE, CE> {
    /// Reading reference [`Video`] failed.
    ReferenceVideo(RE),
    /// Reading candidate [`Video`] failed.
    CandidateVideo(CE),
    /// Frame comparison or receipt error (shape mismatch or invalid region).
    Frame(kit_oracle::Error),
    /// First differing RGB24 pixel in `region`.
    Mismatch(PixelMismatch),
}

impl<RE: fmt::Display, CE: fmt::Display> fmt::Display for VideoObserveError<RE, CE> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReferenceVideo(err) => write!(f, "reference video failed: {err}"),
            Self::CandidateVideo(err) => write!(f, "candidate video failed: {err}"),
            Self::Frame(err) => write!(f, "frame comparison failed: {err}"),
            Self::Mismatch(mismatch) => mismatch.fmt(f),
        }
    }
}

impl<RE: std::error::Error, CE: std::error::Error> std::error::Error for VideoObserveError<RE, CE> {}

/// Error returned by [`verify_video_frames`].
pub type VideoVerifyError<RE, CE> = RunError<RE, CE, VideoObserveError<RE, CE>>;

/// Summary returned when every `Rgb24` frame matches across a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoVerified {
    /// Final verified lockstep position.
    pub position: Position,
    /// Cryptographic [`FrameReceipt`] pinning the final verified full frame.
    pub final_receipt: FrameReceipt,
}

/// Verifies exact `Rgb24` pixel equality across `region` at every host frame
/// boundary in `inputs`, pinning the final full frame with a [`FrameReceipt`].
///
/// # Errors
///
/// Stops immediately on the first differing pixel or backend error and returns
/// [`VideoVerifyError`].
pub fn verify_video_frames<R, C>(
    reference: &mut R,
    candidate: &mut C,
    inputs: impl IntoIterator<Item = R::Input>,
    region: Region,
) -> Result<VideoVerified, VideoVerifyError<R::Error, C::Error>>
where
    R: Video,
    C: Video<Input = R::Input>,
{
    let mut final_receipt: Option<FrameReceipt> = None;
    let position = lockstep::run(
        lockstep::by_boundary(reference),
        lockstep::by_boundary(candidate),
        inputs,
        NonZeroU32::MIN,
        |pos, reference, candidate| {
            let expected = reference
                .video()
                .map_err(VideoObserveError::ReferenceVideo)?;
            let actual = candidate
                .video()
                .map_err(VideoObserveError::CandidateVideo)?;
            if let Some(mismatch) = expected
                .first_mismatch(actual, region)
                .map_err(VideoObserveError::Frame)?
            {
                return Err(VideoObserveError::Mismatch(mismatch));
            }
            final_receipt =
                Some(FrameReceipt::capture(pos.input, actual).map_err(VideoObserveError::Frame)?);
            Ok(())
        },
    )?;

    Ok(VideoVerified {
        position,
        final_receipt: final_receipt.expect("lockstep::run requires at least one observation"),
    })
}
