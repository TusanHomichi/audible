//! Draft 2020-12 schemas for every document, `mod.json` and
//! `settings.json`, generated from the same type model and blocks the
//! loader uses. `cargo run -p audible-schema --bin gen-schemas` writes them
//! to `schemas/`; a test keeps the committed copies fresh.

use crate::ext::{AudibleExt, AudibleSettings};
use crate::spec::pack_spec;
use kit_pack::schema::{SchemaSet, manifest_schema, render_schema};
use kit_settings::settings_schema;
use serde_json::Value;
use std::collections::BTreeSet;

/// Repository directory holding the generated schemas.
pub const DIR: &str = "schemas";

/// `mod.json`'s schema file.
pub const MANIFEST: &str = "mod.schema.json";
/// `settings.json`'s schema file.
pub const SETTINGS: &str = "settings.schema.json";

/// Builds the [`SchemaSet`] containing every schema file: `<doc>.schema.json`,
/// `<doc>.patch.schema.json`, [`MANIFEST`], and [`SETTINGS`].
#[must_use]
pub fn schema_set() -> SchemaSet {
    let spec = pack_spec();
    let no_caps = BTreeSet::new();
    let mut set = SchemaSet::new();
    set.insert(MANIFEST, manifest_schema::<AudibleExt>());
    set.insert(SETTINGS, settings_schema::<AudibleSettings>());
    set.insert_pack_docs(&spec, &no_caps)
        .expect("Audible pack document schema names are unique");
    set
}

/// Every schema file, by file name: `<doc>.schema.json` (a root pack's
/// file), `<doc>.patch.schema.json` (an overlay's patch of it),
/// [`MANIFEST`] and [`SETTINGS`].
#[must_use]
pub fn generate() -> Vec<(String, Value)> {
    schema_set()
        .entries()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// The committed text of a schema.
#[must_use]
pub fn render(schema: &Value) -> String {
    render_schema(schema)
}
