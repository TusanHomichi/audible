//! Mounting a pack set through the kit, reading its league and decoding
//! its CHR sheets.

use crate::chr;
use crate::ext::{AudibleExt, CHR_BANKS, CHR_DIR, chr_sheet};
use crate::finding::Finding;
use crate::model::{self, League};
use crate::{rules, spec};
use kit_diag::{JsonPointer, SourceMap};
use kit_pack::compose::DocWire;
use kit_pack::discovery::{OpenPack, open_pack};
use kit_pack::loader::{Content, LoadOptions};
use kit_pack::report::{KitPackError, Report};
use kit_pack::source::{DirectorySource, RelPath};
use std::path::Path;
use std::sync::Arc;

/// Why a pack set does not mount.
#[derive(Debug)]
pub enum MountError {
    /// The kit refused it: layout, manifests, syntax, shapes, conflicts,
    /// references.
    Kit(Report),
    /// The composed league breaks Audible's own rules.
    League(Vec<Finding>),
}

impl MountError {
    /// Every error, one per line.
    #[must_use]
    pub fn render(&self, sources: &SourceMap) -> String {
        match self {
            Self::Kit(report) => report.render(sources),
            Self::League(findings) => findings
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

/// A mounted pack set.
#[derive(Debug)]
pub struct Mounted {
    /// The kit's composed content (assets, provenance, files per pack).
    pub content: Content,
    /// The typed league, after every rule passed.
    pub league: League,
    /// The decoded character banks in order, including art replacements.
    pub chr: Vec<u8>,
}

/// Opens the pack in directory `path`.
///
/// # Errors
///
/// The directory cannot be listed, or its `mod.json` is missing or invalid.
pub fn open_dir(
    path: &Path,
    sources: &mut SourceMap,
) -> Result<OpenPack<AudibleExt>, KitPackError> {
    open_pack(Arc::new(DirectorySource::new(path)), sources)
}

/// The CHR sheets: all 16 present, nothing else under `chr/`, and each
/// one, read from the pack that supplies it (the root or the last overlay
/// replacing it), decoding to a bank.
fn read_chr(content: &Content, out: &mut Vec<Finding>) -> Vec<u8> {
    let mut image = Vec::with_capacity(CHR_BANKS * chr::BANK);
    let finding = |message: String| Finding::new(CHR_DIR, JsonPointer::root(), message);
    let want: Vec<String> = (0..CHR_BANKS).map(chr_sheet).collect();
    for sheet in &want {
        let Some(asset) = RelPath::parse(sheet).ok().and_then(|p| content.asset(&p)) else {
            out.push(finding(format!("{sheet} is missing")));
            continue;
        };
        let supplied = format!("{sheet} (`{}` in pack `{}`)", asset.file, asset.pack);
        match asset.read() {
            Ok(bytes) => match chr::decode_sheet(&bytes) {
                Ok(bank) => image.extend_from_slice(&bank),
                Err(e) => out.push(finding(format!("{supplied} is not a CHR sheet: {e}"))),
            },
            Err(e) => out.push(finding(format!("{supplied} cannot be read: {e}"))),
        }
    }
    for path in content.assets.keys() {
        if path.strip_dir(CHR_DIR).is_some() && !want.iter().any(|w| w == path.as_str()) {
            out.push(finding(format!(
                "{path} is not a CHR sheet (bank_00.png..bank_15.png)"
            )));
        }
    }
    image
}

/// Reads the league out of mounted `content` and runs every rule.
///
/// # Errors
///
/// Every document that does not decode, and every rule a composed
/// document breaks.
pub fn read_league(content: &Content) -> Result<League, Vec<Finding>> {
    decoded(content, rules::check).map(|(league, _)| league)
}

fn decoded(
    content: &Content,
    validate: fn(&League) -> Vec<Finding>,
) -> Result<(League, Vec<u8>), Vec<Finding>> {
    let league = League::from_docs(|file| match content.value(model::doc_name(file)) {
        Some(DocWire::File(v)) => Some(v),
        _ => None,
    })?;
    let mut findings = validate(&league);
    let chr = read_chr(content, &mut findings);
    if findings.is_empty() {
        Ok((league, chr))
    } else {
        Err(findings)
    }
}

/// Loads `packs` (the root first, then overlays in load order) and reads
/// the league.
///
/// # Errors
///
/// What the kit refuses, else what the league's rules refuse.
pub fn load(
    packs: &[&OpenPack<AudibleExt>],
    options: &LoadOptions,
    sources: &mut SourceMap,
) -> Result<Mounted, MountError> {
    let content =
        kit_pack::load(&spec::content_spec(), packs, options, sources).map_err(MountError::Kit)?;
    let (league, chr) = decoded(&content, rules::after_budget).map_err(MountError::League)?;
    Ok(Mounted {
        content,
        league,
        chr,
    })
}

/// The offline validator: the kit's [`kit_pack::check`] (every document,
/// every error), then the league's rules.
///
/// # Errors
///
/// As [`load`].
pub fn check(
    packs: &[&OpenPack<AudibleExt>],
    options: &LoadOptions,
    sources: &mut SourceMap,
) -> Result<League, MountError> {
    check_and_load(packs, options, sources).map(|m| m.league)
}

/// Runs the offline validator and retains its mounted documents and
/// decoded banks for callers verifying a round trip.
///
/// # Errors
///
/// As [`check`].
pub fn check_and_load(
    packs: &[&OpenPack<AudibleExt>],
    options: &LoadOptions,
    sources: &mut SourceMap,
) -> Result<Mounted, MountError> {
    let report = kit_pack::check(&spec::content_spec(), packs, options, sources);
    if !report.is_ok() {
        return Err(MountError::Kit(report));
    }
    load(packs, options, sources)
}
