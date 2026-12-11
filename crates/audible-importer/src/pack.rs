//! Writing a root pack: `mod.json`, the documents and the CHR sheets.

use crate::chr::{self, BANK, ChrError};
use audible_schema::League;
use audible_schema::ext::{CHR_BANKS, chr_sheet};
use serde_json::{Value, json};
use std::path::Path;

/// The manifest of a root pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Pack id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// `base` (imported from a cartridge, never shared) or `sandbox`.
    pub kind: &'static str,
    /// Version.
    pub version: String,
    /// Author credits.
    pub authors: Vec<String>,
    /// One-line description.
    pub description: String,
}

impl Manifest {
    /// The manifest of a base pack imported from the user's cartridge.
    #[must_use]
    pub fn base() -> Self {
        Self {
            id: "base".into(),
            name: "Base".into(),
            kind: "base",
            version: "1.0.0".into(),
            authors: Vec::new(),
            description: "Imported locally from the user's own cartridge; never shared.".into(),
        }
    }

    /// `mod.json`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut m = json!({
            "schema_version": 1,
            "id": self.id,
            "name": self.name,
            "version": self.version,
            "kind": self.kind,
            "description": self.description,
        });
        if !self.authors.is_empty() {
            m["authors"] = json!(self.authors);
        }
        m
    }
}

fn text(value: &Value) -> Vec<u8> {
    let mut out = serde_json::to_string_pretty(value).expect("values serialize");
    out.push('\n');
    out.into_bytes()
}

/// Every file of a root pack, by pack path.
///
/// # Errors
///
/// `chr` is not 16 banks of 8 KiB.
pub fn files(
    manifest: &Manifest,
    league: &League,
    chr: &[u8],
) -> Result<Vec<(String, Vec<u8>)>, ChrError> {
    if chr.len() != CHR_BANKS * BANK {
        return Err(ChrError::BankSize { found: chr.len() });
    }
    let mut out = vec![("mod.json".to_owned(), text(&manifest.to_value()))];
    out.extend(
        league
            .to_docs()
            .iter()
            .map(|(file, v)| ((*file).to_owned(), text(v))),
    );
    for (b, bank) in chr.as_chunks::<BANK>().0.iter().enumerate() {
        out.push((chr_sheet(b), chr::encode_sheet(bank)?));
    }
    Ok(out)
}

/// Writes `files` under `dir`, which must not exist yet or be empty (an
/// existing pack is never overwritten).
///
/// # Errors
///
/// `dir` holds files, or a write fails.
pub fn write(dir: &Path, files: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    if dir.exists() && std::fs::read_dir(dir)?.next().is_some() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "not empty; refusing to overwrite a pack",
        ));
    }
    for (path, bytes) in files {
        let target = dir.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(target, bytes)?;
    }
    Ok(())
}
