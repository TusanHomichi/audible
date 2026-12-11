//! Mounting a pack set through the kit and reading its league.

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

/// The root's CHR sheets: all 16 present, nothing else under `chr/`.
fn chr_findings(content: &Content) -> Vec<Finding> {
    let mut out = Vec::new();
    let want: Vec<String> = (0..CHR_BANKS).map(chr_sheet).collect();
    for sheet in &want {
        let present = RelPath::parse(sheet).is_ok_and(|p| content.assets.contains_key(&p));
        if !present {
            out.push(Finding::new(
                CHR_DIR,
                JsonPointer::root(),
                format!("{sheet} is missing"),
            ));
        }
    }
    for path in content.assets.keys() {
        if path.strip_dir(CHR_DIR).is_some() && !want.iter().any(|w| w == path.as_str()) {
            out.push(Finding::new(
                CHR_DIR,
                JsonPointer::root(),
                format!("{path} is not a CHR sheet (bank_00.png..bank_15.png)"),
            ));
        }
    }
    out
}

/// Reads the league out of mounted `content` and runs every rule.
///
/// # Errors
///
/// Every document that does not decode, and every rule a composed
/// document breaks.
pub fn read_league(content: &Content) -> Result<League, Vec<Finding>> {
    let league = League::from_docs(|file| match content.value(model::doc_name(file)) {
        Some(DocWire::File(v)) => Some(v),
        _ => None,
    })?;
    let mut findings = rules::check(&league);
    findings.extend(chr_findings(content));
    if findings.is_empty() {
        Ok(league)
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
    let league = read_league(&content).map_err(MountError::League)?;
    Ok(Mounted { content, league })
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
    let report = kit_pack::check(&spec::content_spec(), packs, options, sources);
    if !report.is_ok() {
        return Err(MountError::Kit(report));
    }
    load(packs, options, sources).map(|m| m.league)
}
