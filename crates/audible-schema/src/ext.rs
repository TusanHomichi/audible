//! Audible's `mod.json` block, its save presentation policy, and its
//! `settings.json` block (1:1 NES defaults for unmodded playback).

use kit_pack::manifest::GameExt;
use kit_pack::saves::{AssetPattern, PresentationPolicy};
use kit_settings::{Chain, GameSettings, Settings};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The schema of a block that defines no members yet and refuses unknown ones.
fn empty_block() -> Value {
    json!({"type": "object", "additionalProperties": false})
}

/// `"game": {"audible": {...}}` in `mod.json`. Nothing is defined yet;
/// unknown members are refused.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudibleExt {}

impl GameExt for AudibleExt {
    const NAMESPACE: &'static str = "audible";

    fn schema() -> Value {
        empty_block()
    }
}

/// Directory of the CHR tile sheets in a root pack (an overlay replaces
/// one under `assets/chr/`).
pub const CHR_DIR: &str = "chr";

/// Directory of optional audio tracks and sound effects in a pack.
pub const AUDIO_DIR: &str = "audio";

/// Directory of optional retail presentation assets extracted from a user ROM.
pub const RETAIL_DIR: &str = "retail";

/// Directory of optional `.wgsl` presentation shader overrides (`assets/shaders/<slot>.wgsl`).
pub const SHADERS_DIR: &str = "shaders";

/// Directory of optional moddable UI font assets (`assets/fonts/<stem>.ttf|otf`).
pub const FONTS_DIR: &str = "fonts";

/// Directory of optional sandboxed WebAssembly subsystem modules (`assets/wasm/*.wasm`).
///
/// Intentionally excluded from [`PRESENTATION`] so packs providing WASM gameplay
/// logic always isolate into a dedicated save profile.
pub const WASM_DIR: &str = "wasm";

/// CHR banks of 8 KiB, one sheet each.
pub const CHR_BANKS: usize = 16;

/// Pack path of CHR bank `bank`'s sheet.
#[must_use]
pub fn chr_sheet(bank: usize) -> String {
    format!("{CHR_DIR}/bank_{bank:02}.png")
}

/// Assets that cannot change game state: the CHR tile sheets, audio
/// overrides, WGSL presentation shaders, and moddable UI fonts. An overlay
/// that only replaces these keeps the save folder its root uses.
pub const PRESENTATION: PresentationPolicy = PresentationPolicy {
    patterns: &[
        AssetPattern {
            dir: CHR_DIR,
            extensions: &["png"],
        },
        AssetPattern {
            dir: AUDIO_DIR,
            extensions: &["nsf", "nsfe", "ogg", "wav"],
        },
        AssetPattern {
            dir: RETAIL_DIR,
            extensions: &["json"],
        },
        AssetPattern {
            dir: SHADERS_DIR,
            extensions: &["wgsl"],
        },
        AssetPattern {
            dir: FONTS_DIR,
            extensions: &["ttf", "otf"],
        },
    ],
};

/// Display aspect ratio policy. Defaults to 1:1 square NES pixels (`256x240`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AspectMode {
    /// Native `256x240` with 1:1 square pixels (1:1 pixel-exact default).
    #[default]
    SquarePixels,
    /// Authentic NTSC NES CRT `8:7` pixel aspect ratio (`4:3` display frame).
    NtscCrt,
}

impl AspectMode {
    /// Cycles to the next display aspect mode.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::SquarePixels => Self::NtscCrt,
            Self::NtscCrt => Self::SquarePixels,
        }
    }

    /// Horizontal pixel aspect ratio passed to `kit-viewport`.
    #[must_use]
    pub const fn pixel_aspect_x(self) -> f32 {
        match self {
            Self::SquarePixels => 1.0,
            Self::NtscCrt => 8.0 / 7.0,
        }
    }

    /// Short human-readable label for overlays.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SquarePixels => "1:1 Square Pixels",
            Self::NtscCrt => "4:3 NTSC CRT (8:7 PAR)",
        }
    }
}

/// Window upscaling filter. Defaults to exact integer scaling.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScalingFilter {
    /// Exact whole-number integer scaling centered in pure black bars.
    #[default]
    Integer,
    /// Continuous aspect-preserving fit inside the window.
    Fit,
}

impl ScalingFilter {
    /// Cycles to the next scaling mode.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Integer => Self::Fit,
            Self::Fit => Self::Integer,
        }
    }

    /// Short human-readable label for overlays.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Integer => "Integer Sharp",
            Self::Fit => "Aspect Fit",
        }
    }
}

/// Audio source preference. Defaults to authentic RP2A03 NES hardware synthesis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AudioSource {
    /// Authentic Ricoh RP2A03 APU hardware synthesis (and `.nsf`/`.nsfe` if present).
    #[default]
    AuthenticRp2a03,
    /// Prefer external `.ogg`/`.wav` mod overrides when present in mounted packs.
    ModOverride,
}

impl AudioSource {
    /// Cycles to the next audio source policy.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::AuthenticRp2a03 => Self::ModOverride,
            Self::ModOverride => Self::AuthenticRp2a03,
        }
    }

    /// Short human-readable label for overlays.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::AuthenticRp2a03 => "Authentic RP2A03",
            Self::ModOverride => "Mod Override",
        }
    }
}

/// Ricoh RP2A03 output analog filter stage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NesAudioFilter {
    /// Authentic NES hardware 90 Hz / 440 Hz HPF + 14 kHz LPF analog output stage.
    #[default]
    NesAnalog,
    /// Clean DC-blocking high-pass filter only.
    DcBlock,
    /// Raw unfiltered DAC output.
    Off,
}

impl NesAudioFilter {
    /// Cycles to the next analog filter mode.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::NesAnalog => Self::DcBlock,
            Self::DcBlock => Self::Off,
            Self::Off => Self::NesAnalog,
        }
    }

    /// Short human-readable label for overlays.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NesAnalog => "NES Hardware Analog",
            Self::DcBlock => "DC Block",
            Self::Off => "Raw DAC",
        }
    }
}

/// Display presentation preferences (1:1 NES pixel-exact defaults).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphicsSettings {
    /// Aspect ratio mode (`square_pixels` by default for 1:1 output).
    #[serde(default)]
    pub aspect_mode: AspectMode,
    /// Scaling filter (`integer` by default for 1:1 sharp pixels).
    #[serde(default)]
    pub scaling: ScalingFilter,
    /// Initial integer window scale multiplier (`1..=8`, default `3` -> `768x720`).
    #[serde(default = "default_window_scale")]
    pub window_scale: u8,
    /// Start in borderless fullscreen.
    #[serde(default)]
    pub fullscreen: bool,
    /// Synchronize presentation to vertical blank.
    #[serde(default = "default_true")]
    pub vsync: bool,
}

impl Default for GraphicsSettings {
    fn default() -> Self {
        Self {
            aspect_mode: AspectMode::default(),
            scaling: ScalingFilter::default(),
            window_scale: default_window_scale(),
            fullscreen: false,
            vsync: true,
        }
    }
}

/// Audio synthesis and mixer preferences (1:1 authentic RP2A03 defaults).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioSettings {
    /// Preferred audio source (`authentic_rp2a03` by default).
    #[serde(default)]
    pub source: AudioSource,
    /// RP2A03 analog output filter stage (`nes_analog` by default).
    #[serde(default)]
    pub output_filter: NesAudioFilter,
    /// Master volume percentage (`0..=100`).
    #[serde(default = "default_volume")]
    pub master_volume: u8,
    /// Music volume percentage (`0..=100`).
    #[serde(default = "default_volume")]
    pub music_volume: u8,
    /// Sound-effect volume percentage (`0..=100`).
    #[serde(default = "default_sfx_volume")]
    pub sfx_volume: u8,
    /// Silence audio while the primary window is unfocused.
    #[serde(default = "default_true")]
    pub mute_on_unfocus: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            source: AudioSource::default(),
            output_filter: NesAudioFilter::default(),
            master_volume: default_volume(),
            music_volume: default_volume(),
            sfx_volume: default_sfx_volume(),
            mute_on_unfocus: true,
        }
    }
}

/// Audible's block (`"game"`) of `settings.json`; the shared mod list lives
/// beside it. Defaults target 1:1 authentic unmodded NES presentation and
/// RP2A03 hardware audio.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudibleSettings {
    /// Display and viewport settings.
    #[serde(default)]
    pub graphics: GraphicsSettings,
    /// RP2A03 audio and mixer settings.
    #[serde(default)]
    pub audio: AudioSettings,
}

impl GameSettings for AudibleSettings {
    fn migrations() -> Chain<Settings<Self>> {
        // The first layout is the unified one: no legacy files to migrate.
        Chain::start(1, kit_diag::DecodeMode::Strict)
    }

    fn schema() -> Value {
        kit_settings::inline_game_schema::<Self>()
    }
}

const fn default_true() -> bool {
    true
}

const fn default_window_scale() -> u8 {
    3
}

const fn default_volume() -> u8 {
    80
}

const fn default_sfx_volume() -> u8 {
    90
}
