//! Audible's `mod.json` block, its save presentation policy, and its
//! `settings.json` block.

use kit_pack::manifest::GameExt;
use kit_pack::saves::{AssetPattern, PresentationPolicy};
use kit_settings::{Chain, GameSettings, Settings};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The schema of a block that defines no members yet and refuses unknown
/// ones (both blocks below).
fn empty_block() -> Value {
    json!({"type": "object", "additionalProperties": false})
}

/// `"game": {"audible": {...}}` in `mod.json`. Nothing is defined yet;
/// unknown members are refused.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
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

/// CHR banks of 8 KiB, one sheet each.
pub const CHR_BANKS: usize = 16;

/// Pack path of CHR bank `bank`'s sheet.
#[must_use]
pub fn chr_sheet(bank: usize) -> String {
    format!("{CHR_DIR}/bank_{bank:02}.png")
}

/// Assets that cannot change game state: the CHR tile sheets. An overlay
/// that only replaces these keeps the save folder its root uses.
pub const PRESENTATION: PresentationPolicy = PresentationPolicy {
    patterns: &[AssetPattern {
        dir: CHR_DIR,
        extensions: &["png"],
    }],
};

/// Audible's block of `settings.json`. Nothing is defined yet; the shared
/// mod list lives beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudibleSettings {}

impl GameSettings for AudibleSettings {
    fn migrations() -> Chain<Settings<Self>> {
        // The first layout is the unified one: no legacy files to migrate.
        Chain::start(1, kit_diag::DecodeMode::Strict)
    }

    fn schema() -> Value {
        empty_block()
    }
}
