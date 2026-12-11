//! Draft 2020-12 schemas for every document, `mod.json` and
//! `settings.json`, generated from the same type model and blocks the
//! loader uses. `cargo run -p audible-schema --bin gen-schemas` writes them
//! to `schemas/`; a test keeps the committed copies fresh.

use crate::ext::{AudibleExt, AudibleSettings};
use crate::spec::pack_spec;
use kit_pack::schema::{manifest_schema, patch_schema, value_schema};
use kit_settings::settings_schema;
use serde_json::Value;
use std::collections::BTreeSet;

/// Repository directory holding the generated schemas.
pub const DIR: &str = "schemas";

/// `mod.json`'s schema file.
pub const MANIFEST: &str = "mod.schema.json";
/// `settings.json`'s schema file.
pub const SETTINGS: &str = "settings.schema.json";

/// Every schema file, by file name: `<doc>.schema.json` (a root pack's
/// file), `<doc>.patch.schema.json` (an overlay's patch of it),
/// [`MANIFEST`] and [`SETTINGS`].
#[must_use]
pub fn generate() -> Vec<(String, Value)> {
    let spec = pack_spec();
    let no_caps = BTreeSet::new();
    let mut out = vec![
        (MANIFEST.to_owned(), manifest_schema::<AudibleExt>()),
        (SETTINGS.to_owned(), settings_schema::<AudibleSettings>()),
    ];
    for (name, doc) in &spec.docs {
        out.push((format!("{name}.schema.json"), value_schema(doc)));
        out.push((
            format!("{name}.patch.schema.json"),
            patch_schema(doc, &no_caps),
        ));
    }
    out
}

/// The committed text of a schema.
#[must_use]
pub fn render(schema: &Value) -> String {
    let mut text = serde_json::to_string_pretty(schema).expect("schemas serialize");
    text.push('\n');
    text
}
