//! Draft 2020-12 schemas for every document, generated from the same type
//! model the loader uses. `cargo run -p audible-schema --bin gen-schemas`
//! writes them to `schemas/`; a test keeps the committed copies fresh.

use crate::spec::pack_spec;
use kit_pack::schema::{patch_schema, value_schema};
use serde_json::Value;
use std::collections::BTreeSet;

/// Repository directory holding the generated schemas.
pub const DIR: &str = "schemas";

/// Every schema file: `<doc>.schema.json` (a root pack's file) and
/// `<doc>.patch.schema.json` (an overlay's patch of it), by file name.
#[must_use]
pub fn generate() -> Vec<(String, Value)> {
    let spec = pack_spec();
    let no_caps = BTreeSet::new();
    let mut out = Vec::new();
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
