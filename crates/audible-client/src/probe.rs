//! Original synthetic `24 x 16` RGB24 telemetry probe for startup input and
//! readback diagnostics.
//!
//! All observed clock, pad, and cursor state flows through
//! [`audible_verify::Observation`] and [`audible_verify::CursorObservation`]
//! rather than rederiving startup observations.
//!
//! Layout (`24 x 16`, 96 RGBA8 bytes/row so wgpu staging rows pad to 256 bytes):
//! - `y = 0..4`: six `4x4` lossless telemetry header tiles (condition/stage/step,
//!   NMI clock & host frame low 16 bits, held/pressed pad & polled ticks low 8,
//!   cursor register triplet, error badge, XOR corner sentinel).
//! - `y = 4..16, x = 2..16`: four `12x3` spatial choice lanes (`0..=3`) with
//!   `2x3` repeat-timer indicator cells at `x = 14..16`.
//! - `y = 4..12, x = 16..24`: eight-row pad bit-bar (`x = 16..20` held,
//!   `x = 20..24` rising-edge pressed, MSB `A` down to LSB `Right`).
//! - `y = 12..16, x = 16..24`: bottom-right sentinel covering `(23, 15)`.

use std::num::NonZeroU32;

use audible_core::{
    CHOICE_COUNT, CURSOR_SPRITE_Y_BASE, CURSOR_SPRITE_Y_HIDDEN, CURSOR_SPRITE_Y_STEP, ClockStep,
    Pad, StartMachine, StartStage, StartStep, StartupCondition,
};
use audible_verify::{CursorObservation, Observation};

use crate::ClientError;

/// Probe width in pixels (`24 * 4 = 96` RGBA8 bytes/row, non-256-byte-aligned).
pub const PROBE_WIDTH: u32 = 24;

/// Probe height in pixels.
pub const PROBE_HEIGHT: u32 = 16;

/// Packed RGB24 byte length of one probe image (`24 * 16 * 3 = 1152`).
pub const PROBE_RGB_LEN: usize = (PROBE_WIDTH as usize) * (PROBE_HEIGHT as usize) * 3;

const BG_COLOR: [u8; 3] = [16, 20, 28];
const CURSOR_NONE_TILE: [u8; 3] = [28, 32, 44];
const LANE_PRE_MENU: [u8; 3] = [32, 38, 48];
const LANE_MENU_IDLE: [u8; 3] = [40, 48, 60];
const LANE_MENU_ACTIVE: [u8; 3] = [48, 224, 144];
const LANE_EXIT_IDLE: [u8; 3] = [24, 28, 36];
const LANE_EXIT_SELECTED: [u8; 3] = [240, 176, 40];
const BIT_OFF: [u8; 3] = [24, 28, 36];
const BIT_HELD_ON: [u8; 3] = [80, 180, 255];
const BIT_PRESSED_ON: [u8; 3] = [255, 96, 128];

/// Returns the non-zero `(width, height)` dimensions of the synthetic probe.
#[must_use]
pub const fn probe_size() -> (NonZeroU32, NonZeroU32) {
    (
        NonZeroU32::new(PROBE_WIDTH).expect("PROBE_WIDTH is non-zero"),
        NonZeroU32::new(PROBE_HEIGHT).expect("PROBE_HEIGHT is non-zero"),
    )
}

/// Step status encoded in header tile 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProbeStepKind {
    /// No `FixedUpdate` step has completed yet (`host_frame == 0`).
    PreTick,
    /// Most recent completed host frame stalled.
    Stall,
    /// Most recent completed host frame polled the controller.
    Poll,
}

/// Decoded telemetry extracted from a synthetic RGB24 probe frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProbeTelemetry {
    /// Startup observation decoded from the probe matching [`audible_verify::Observation`].
    pub observation: Observation,
    /// Startup save condition.
    pub condition: StartupCondition,
    /// Coarse startup stage (with `selected` populated on [`StartStage::Selected`]).
    pub stage: StartStage,
    /// Whether the probe represents pre-tick, stalled, or polled state.
    pub step_kind: ProbeStepKind,
    /// Low 16 bits of `PadClock::host_frame()`.
    pub host_frame_low16: u16,
    /// Low 8 bits of `PadClock::polled_ticks()`.
    pub polled_ticks_low8: u8,
    /// Whether the host currently holds a latched [`audible_core::StartError`].
    pub has_error: bool,
    /// Spatial lane currently lit as active cursor (`0..=3`), if any.
    pub active_lane: Option<u8>,
    /// Spatial lane currently lit as confirmed selection (`0..=3`), if any.
    pub selected_lane: Option<u8>,
}

/// Renders an original `24 x 16` packed RGB24 telemetry probe image for `machine`,
/// projecting clock, pad, and cursor registers via [`Observation::from_machine`].
#[must_use]
pub(crate) fn render_probe(
    machine: &StartMachine,
    last_step: Option<StartStep>,
    has_error: bool,
) -> Vec<u8> {
    let mut rgb = vec![0u8; PROBE_RGB_LEN];
    fill_rect(
        &mut rgb,
        0,
        0,
        PROBE_WIDTH as usize,
        PROBE_HEIGHT as usize,
        BG_COLOR,
    );

    let observation = Observation::from_machine(machine);
    let stage = machine.stage();
    let clock = machine.clock();
    let step_kind = match last_step {
        None => ProbeStepKind::PreTick,
        Some(step) => match step.sample.step {
            ClockStep::Stall => ProbeStepKind::Stall,
            ClockStep::Poll => ProbeStepKind::Poll,
        },
    };
    let tile0 = [
        encode_condition(machine.startup_condition()),
        encode_stage(stage),
        encode_step_kind(step_kind),
    ];
    let frame_lo_hi = (clock.host_frame() as u16).to_le_bytes();
    let tile1 = [observation.nmi_clock, frame_lo_hi[0], frame_lo_hi[1]];
    let held_bits = observation.held.to_serial_bits();
    let pressed_bits = observation.pressed.to_serial_bits();
    let tile2 = [held_bits, pressed_bits, clock.polled_ticks() as u8];
    let tile3 = match (stage, observation.cursor) {
        (_, None) => CURSOR_NONE_TILE,
        (
            _,
            Some(CursorObservation::Active {
                index,
                repeat_timer,
                sprite_y,
            }),
        ) => [index, repeat_timer, sprite_y],
        (StartStage::Selected { selected }, Some(CursorObservation::Exited { sprite_y })) => {
            [0x80 | selected, 0, sprite_y]
        }
        (_, Some(CursorObservation::Exited { sprite_y })) => [0x80, 0, sprite_y],
    };
    let tile4 = [0, 0, if has_error { 255 } else { 0 }];
    let tile5 = corner_sentinel([tile0, tile1, tile2, tile3, tile4]);

    for (idx, color) in [tile0, tile1, tile2, tile3, tile4, tile5]
        .into_iter()
        .enumerate()
    {
        fill_rect(&mut rgb, idx * 4, 0, 4, 4, color);
    }

    for lane in 0..CHOICE_COUNT {
        let y0 = 4 + usize::from(lane) * 3;
        let (bar_color, timer_color) = lane_colors(stage, observation.cursor, lane);
        fill_rect(&mut rgb, 2, y0, 12, 3, bar_color);
        fill_rect(&mut rgb, 14, y0, 2, 3, timer_color);
    }

    for bit in 0..8usize {
        let mask = 0x80u8 >> bit;
        let held_color = if (held_bits & mask) != 0 {
            BIT_HELD_ON
        } else {
            BIT_OFF
        };
        let pressed_color = if (pressed_bits & mask) != 0 {
            BIT_PRESSED_ON
        } else {
            BIT_OFF
        };
        fill_rect(&mut rgb, 16, 4 + bit, 4, 1, held_color);
        fill_rect(&mut rgb, 20, 4 + bit, 4, 1, pressed_color);
    }

    fill_rect(
        &mut rgb,
        16,
        12,
        8,
        4,
        bottom_sentinel(observation.nmi_clock, held_bits, observation.cursor),
    );
    rgb
}

/// Decodes and cross-validates every region of a `24 x 16` synthetic RGB24 probe
/// into a [`ProbeTelemetry`] carrying an [`audible_verify::Observation`].
///
/// # Errors
///
/// Returns [`ClientError::ProbeDecode`] if the buffer length is wrong, any block
/// is non-uniform, any tag or sentinel is invalid, or the spatial cursor lanes
/// or pad bit-bar disagree with the telemetry header.
pub fn decode_probe(rgb24: &[u8]) -> Result<ProbeTelemetry, ClientError> {
    if rgb24.len() != PROBE_RGB_LEN {
        return Err(ClientError::ProbeDecode(format!(
            "probe RGB24 length {} does not match expected {PROBE_RGB_LEN}",
            rgb24.len()
        )));
    }

    let mut tiles = [[0u8; 3]; 6];
    for (idx, tile) in tiles.iter_mut().enumerate() {
        *tile = read_solid_rect(rgb24, idx * 4, 0, 4, 4, "header tile")?;
    }
    let [tile0, tile1, tile2, tile3, tile4, tile5] = tiles;

    let expected_corner = corner_sentinel([tile0, tile1, tile2, tile3, tile4]);
    if tile5 != expected_corner {
        return Err(ClientError::ProbeDecode(format!(
            "corner sentinel mismatch: expected {expected_corner:?}, got {tile5:?}"
        )));
    }

    let condition = decode_condition(tile0[0])?;
    let step_kind = decode_step_kind(tile0[2])?;
    let nmi_clock = tile1[0];
    let host_frame_low16 = u16::from_le_bytes([tile1[1], tile1[2]]);
    let held = Pad::from_serial_bits(tile2[0]);
    let pressed = Pad::from_serial_bits(tile2[1]);
    let polled_ticks_low8 = tile2[2];
    let (cursor, exited_selected) = decode_cursor(tile3)?;
    let stage = decode_stage(tile0[1], cursor, exited_selected)?;

    if tile4[0] != 0 || tile4[1] != 0 {
        return Err(ClientError::ProbeDecode(format!(
            "invalid reserved header bytes in tile 4: {tile4:?}"
        )));
    }
    let has_error = match tile4[2] {
        0 => false,
        255 => true,
        other => {
            return Err(ClientError::ProbeDecode(format!(
                "invalid error flag byte {other}"
            )));
        }
    };

    let left_margin = read_solid_rect(rgb24, 0, 4, 2, 12, "left margin")?;
    if left_margin != BG_COLOR {
        return Err(ClientError::ProbeDecode(format!(
            "unexpected left margin color {left_margin:?}"
        )));
    }

    for lane in 0..CHOICE_COUNT {
        let y0 = 4 + usize::from(lane) * 3;
        let bar = read_solid_rect(rgb24, 2, y0, 12, 3, "cursor lane bar")?;
        let timer = read_solid_rect(rgb24, 14, y0, 2, 3, "cursor timer cell")?;
        let (exp_bar, exp_timer) = lane_colors(stage, cursor, lane);
        if bar != exp_bar || timer != exp_timer {
            return Err(ClientError::ProbeDecode(format!(
                "lane {lane} mismatch: expected ({exp_bar:?}, {exp_timer:?}), got ({bar:?}, {timer:?})"
            )));
        }
    }

    let bar_held = decode_bit_column(rgb24, 16, BIT_HELD_ON, "held bit-bar row")?;
    let bar_pressed = decode_bit_column(rgb24, 20, BIT_PRESSED_ON, "pressed bit-bar row")?;
    if bar_held != tile2[0] || bar_pressed != tile2[1] {
        return Err(ClientError::ProbeDecode(format!(
            "pad bit-bar ({bar_held:#04x}, {bar_pressed:#04x}) disagrees with header ({:#04x}, {:#04x})",
            tile2[0], tile2[1]
        )));
    }

    let expected_bottom = bottom_sentinel(nmi_clock, tile2[0], cursor);
    let bottom = read_solid_rect(rgb24, 16, 12, 8, 4, "bottom-right sentinel")?;
    if bottom != expected_bottom {
        return Err(ClientError::ProbeDecode(format!(
            "bottom-right sentinel mismatch: expected {expected_bottom:?}, got {bottom:?}"
        )));
    }

    let active_lane = match cursor {
        Some(CursorObservation::Active { index, .. }) => Some(index),
        _ => None,
    };
    let selected_lane = match stage {
        StartStage::Selected { selected } => Some(selected),
        _ => None,
    };

    Ok(ProbeTelemetry {
        observation: Observation {
            nmi_clock,
            held,
            pressed,
            cursor,
        },
        condition,
        stage,
        step_kind,
        host_frame_low16,
        polled_ticks_low8,
        has_error,
        active_lane,
        selected_lane,
    })
}

/// Verifies two `24 x 16` packed RGB24 probe frames match every channel byte.
///
/// # Errors
///
/// Returns [`ClientError::ProbeDecode`] if either slice length is not
/// [`PROBE_RGB_LEN`], or [`ClientError::ProbeMismatch`] naming the first
/// differing `(x, y)` pixel and RGB triples.
pub fn verify_rgb24_exact(expected: &[u8], actual: &[u8]) -> Result<(), ClientError> {
    fn frame(bytes: &[u8]) -> Result<kit_oracle::Rgb24<'_>, ClientError> {
        kit_oracle::Rgb24::new(PROBE_WIDTH as usize, PROBE_HEIGHT as usize, bytes)
            .map_err(|error| ClientError::ProbeDecode(error.to_string()))
    }

    let expected = frame(expected)?;
    if let Some(pixel) = expected
        .first_mismatch(frame(actual)?, expected.bounds())
        .map_err(|error| ClientError::ProbeDecode(error.to_string()))?
    {
        return Err(ClientError::ProbeMismatch {
            x: pixel.x,
            y: pixel.y,
            expected: pixel.left,
            actual: pixel.right,
        });
    }
    Ok(())
}

/// Decodes `rgb24` and verifies its [`Observation`] matches `expected` through
/// [`Observation::first_mismatch`].
///
/// # Errors
///
/// Returns [`ClientError::ProbeDecode`] if `rgb24` is malformed or
/// [`ClientError::ObservationMismatch`] if any observed field differs.
pub fn verify_probe_observation(
    expected: Observation,
    rgb24: &[u8],
) -> Result<ProbeTelemetry, ClientError> {
    let telemetry = decode_probe(rgb24)?;
    if let Some(mismatch) = expected.first_mismatch(telemetry.observation) {
        return Err(ClientError::ObservationMismatch(mismatch));
    }
    Ok(telemetry)
}

/// Encodes a `24 x 16` packed RGB24 probe as a lossless binary PPM (`P6`) image.
///
/// # Errors
///
/// Returns [`ClientError::ProbeDecode`] if `rgb24.len() != PROBE_RGB_LEN`.
pub fn encode_ppm(rgb24: &[u8]) -> Result<Vec<u8>, ClientError> {
    if rgb24.len() != PROBE_RGB_LEN {
        return Err(ClientError::ProbeDecode(format!(
            "probe RGB24 length {} does not match expected {PROBE_RGB_LEN}",
            rgb24.len()
        )));
    }
    let header = format!("P6\n{PROBE_WIDTH} {PROBE_HEIGHT}\n255\n");
    let mut out = Vec::with_capacity(header.len() + rgb24.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(rgb24);
    Ok(out)
}

const fn lane_colors(
    stage: StartStage,
    cursor: Option<CursorObservation>,
    lane: u8,
) -> ([u8; 3], [u8; 3]) {
    match (stage, cursor) {
        (_, None) => (LANE_PRE_MENU, BG_COLOR),
        (
            _,
            Some(CursorObservation::Active {
                index,
                repeat_timer,
                ..
            }),
        ) => {
            if lane == index {
                (LANE_MENU_ACTIVE, [255, repeat_timer.saturating_mul(10), 64])
            } else {
                (LANE_MENU_IDLE, BG_COLOR)
            }
        }
        (StartStage::Selected { selected }, Some(CursorObservation::Exited { .. })) => {
            if lane == selected {
                (LANE_EXIT_SELECTED, BG_COLOR)
            } else {
                (LANE_EXIT_IDLE, BG_COLOR)
            }
        }
        (_, Some(CursorObservation::Exited { .. })) => (LANE_EXIT_IDLE, BG_COLOR),
    }
}

const fn bottom_sentinel(
    nmi_clock: u8,
    held_bits: u8,
    cursor: Option<CursorObservation>,
) -> [u8; 3] {
    let sprite_y = match cursor {
        None => 0,
        Some(
            CursorObservation::Active { sprite_y, .. } | CursorObservation::Exited { sprite_y },
        ) => sprite_y,
    };
    [nmi_clock ^ 0xA5, held_bits ^ 0x5A, sprite_y ^ 0x3C]
}

fn fill_rect(rgb: &mut [u8], x0: usize, y0: usize, w: usize, h: usize, color: [u8; 3]) {
    let width = PROBE_WIDTH as usize;
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let offset = (y * width + x) * 3;
            rgb[offset..offset + 3].copy_from_slice(&color);
        }
    }
}

fn pixel(rgb: &[u8], x: usize, y: usize) -> [u8; 3] {
    let offset = (y * PROBE_WIDTH as usize + x) * 3;
    [rgb[offset], rgb[offset + 1], rgb[offset + 2]]
}

fn decode_bit_column(
    rgb24: &[u8],
    x0: usize,
    on_color: [u8; 3],
    label: &str,
) -> Result<u8, ClientError> {
    let mut bits = 0u8;
    for bit in 0..8usize {
        let px = read_solid_rect(rgb24, x0, 4 + bit, 4, 1, label)?;
        if px == on_color {
            bits |= 0x80u8 >> bit;
        } else if px != BIT_OFF {
            return Err(ClientError::ProbeDecode(format!(
                "invalid {label} color {px:?} at bit {bit}"
            )));
        }
    }
    Ok(bits)
}

fn read_solid_rect(
    rgb: &[u8],
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    label: &str,
) -> Result<[u8; 3], ClientError> {
    let first = pixel(rgb, x0, y0);
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let px = pixel(rgb, x, y);
            if px != first {
                return Err(ClientError::ProbeDecode(format!(
                    "{label} not uniform at ({x}, {y}): expected {first:?}, got {px:?}"
                )));
            }
        }
    }
    Ok(first)
}

const fn corner_sentinel(tiles: [[u8; 3]; 5]) -> [u8; 3] {
    let mut r = 0x55u8;
    let mut g = 0xAAu8;
    let mut b = 0x33u8;
    let mut i = 0;
    while i < 5 {
        r ^= tiles[i][0];
        g ^= tiles[i][1];
        b ^= tiles[i][2];
        i += 1;
    }
    [r, g, b]
}

const fn encode_condition(condition: StartupCondition) -> u8 {
    match condition {
        StartupCondition::InitialOrBadHeader => 40,
        StartupCondition::CorruptedPayload => 120,
        StartupCondition::ValidExisting => 200,
    }
}

fn decode_condition(byte: u8) -> Result<StartupCondition, ClientError> {
    match byte {
        40 => Ok(StartupCondition::InitialOrBadHeader),
        120 => Ok(StartupCondition::CorruptedPayload),
        200 => Ok(StartupCondition::ValidExisting),
        other => Err(ClientError::ProbeDecode(format!(
            "invalid condition tag {other}"
        ))),
    }
}

const fn encode_stage(stage: StartStage) -> u8 {
    match stage {
        StartStage::PowerOn => 24,
        StartStage::Boot => 56,
        StartStage::Intro => 88,
        StartStage::IntroToTitle => 120,
        StartStage::Title => 152,
        StartStage::TitleToMenu => 184,
        StartStage::Menu => 216,
        StartStage::Selected { .. } => 248,
    }
}

fn decode_stage(
    byte: u8,
    cursor: Option<CursorObservation>,
    exited_selected: Option<u8>,
) -> Result<StartStage, ClientError> {
    let stage = match byte {
        24 => StartStage::PowerOn,
        56 => StartStage::Boot,
        88 => StartStage::Intro,
        120 => StartStage::IntroToTitle,
        152 => StartStage::Title,
        184 => StartStage::TitleToMenu,
        216 => match cursor {
            Some(CursorObservation::Active { .. }) => return Ok(StartStage::Menu),
            other => {
                return Err(ClientError::ProbeDecode(format!(
                    "Menu stage requires active cursor observation, got {other:?}"
                )));
            }
        },
        248 => match (cursor, exited_selected) {
            (Some(CursorObservation::Exited { .. }), Some(selected)) => {
                return Ok(StartStage::Selected { selected });
            }
            other => {
                return Err(ClientError::ProbeDecode(format!(
                    "Selected stage requires exited cursor observation, got {other:?}"
                )));
            }
        },
        other => {
            return Err(ClientError::ProbeDecode(format!(
                "invalid stage tag {other}"
            )));
        }
    };
    if cursor.is_some() {
        return Err(ClientError::ProbeDecode(format!(
            "pre-menu stage {stage:?} cannot carry cursor observation {cursor:?}"
        )));
    }
    Ok(stage)
}

const fn encode_step_kind(kind: ProbeStepKind) -> u8 {
    match kind {
        ProbeStepKind::PreTick => 32,
        ProbeStepKind::Stall => 112,
        ProbeStepKind::Poll => 224,
    }
}

fn decode_step_kind(byte: u8) -> Result<ProbeStepKind, ClientError> {
    match byte {
        32 => Ok(ProbeStepKind::PreTick),
        112 => Ok(ProbeStepKind::Stall),
        224 => Ok(ProbeStepKind::Poll),
        other => Err(ClientError::ProbeDecode(format!(
            "invalid step kind tag {other}"
        ))),
    }
}

fn decode_cursor(tile: [u8; 3]) -> Result<(Option<CursorObservation>, Option<u8>), ClientError> {
    if tile == CURSOR_NONE_TILE {
        return Ok((None, None));
    }
    let [tag, repeat_timer, sprite_y] = tile;
    if tag < CHOICE_COUNT {
        let expected_y = CURSOR_SPRITE_Y_BASE + CURSOR_SPRITE_Y_STEP * tag;
        if sprite_y != expected_y {
            return Err(ClientError::ProbeDecode(format!(
                "active cursor row {tag} expected sprite_y {expected_y:#04x}, got {sprite_y:#04x}"
            )));
        }
        return Ok((
            Some(CursorObservation::Active {
                index: tag,
                repeat_timer,
                sprite_y,
            }),
            None,
        ));
    }
    if (tag & 0x80) != 0 && (tag & 0x7F) < CHOICE_COUNT && repeat_timer == 0 {
        if sprite_y != CURSOR_SPRITE_Y_HIDDEN {
            return Err(ClientError::ProbeDecode(format!(
                "exited cursor expected sprite_y {CURSOR_SPRITE_Y_HIDDEN:#04x}, got {sprite_y:#04x}"
            )));
        }
        return Ok((
            Some(CursorObservation::Exited { sprite_y }),
            Some(tag & 0x7F),
        ));
    }
    Err(ClientError::ProbeDecode(format!(
        "invalid cursor telemetry tile {tile:?}"
    )))
}
