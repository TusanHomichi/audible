//! Mounting a pack set through the kit, reading its league and decoding
//! its CHR sheets.

use crate::chr;
use crate::expr_rules::{CompiledRules, RulesExprValidator};
use crate::ext::{AudibleExt, CHR_BANKS, CHR_DIR, chr_sheet};
use crate::finding::Finding;
use crate::model::{self, League};
use crate::presentation::{CompiledPresentation, PresentationValidator};
use crate::{rules, spec};
use kit_diag::{JsonPointer, SourceMap};
use kit_pack::catalog::PackCatalog;
use kit_pack::compose::DocWire;
use kit_pack::discovery::{OpenPack, open_pack};
use kit_pack::loader::{Content, LoadOptions};
use kit_pack::report::{KitPackError, Report};
use kit_pack::resolver::ResolvedPlan;
use kit_pack::source::{DirectorySource, RelPath};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Why a pack set does not mount.
#[derive(Debug)]
pub enum MountError {
    /// The kit refused it: layout, manifests, syntax, shapes, conflicts,
    /// references or the rules over its composed documents.
    Kit(Report),
    /// The typed league or a CHR bank failed to decode.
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
    /// Compiled `kit-expr` gameplay formulas and rule tables (empty when unoverridden).
    pub rules: CompiledRules,
    /// Validated `kit-ui` presentation themes and logical audio cue routing tables.
    pub presentation: CompiledPresentation,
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
fn read_chr(content: &Content, mut out: Vec<Finding>) -> Result<Vec<u8>, Vec<Finding>> {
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
    if out.is_empty() { Ok(image) } else { Err(out) }
}

/// Reads the league out of mounted `content` and runs every rule.
///
/// # Errors
///
/// Every document that does not decode, and every rule a composed
/// document breaks.
pub fn read_league(content: &Content) -> Result<League, Vec<Finding>> {
    let league = decode_league(content)?;
    read_chr(content, rules::check(&league))?;
    Ok(league)
}

fn decode_league(content: &Content) -> Result<League, Vec<Finding>> {
    League::from_docs(|file| match content.value(model::doc_name(file)) {
        Some(DocWire::File(v)) => Some(v),
        _ => None,
    })
}

/// Returns a copy of `options` with Audible's built-in mount-time validation
/// rules (`LeagueRules`, `RulesExprValidator`, and `PresentationValidator`)
/// attached.
#[must_use]
pub fn load_options_with_rules(options: &LoadOptions) -> LoadOptions {
    let mut options = options.clone();
    options.rules.push(Arc::new(rules::LeagueRules));
    options.rules.push(Arc::new(RulesExprValidator));
    options.rules.push(Arc::new(PresentationValidator));
    options
}

fn finish_mount(content: Content, pack_roots: &[Option<PathBuf>]) -> Result<Mounted, MountError> {
    let league = decode_league(&content).map_err(MountError::League)?;
    let chr = read_chr(&content, Vec::new()).map_err(MountError::League)?;
    let rules = CompiledRules::compile_from_content_with_roots(&content, pack_roots)
        .map_err(MountError::League)?;
    let presentation = CompiledPresentation::from_content(&content).map_err(MountError::League)?;
    Ok(Mounted {
        content,
        league,
        chr,
        rules,
        presentation,
    })
}

fn plan_pack_roots(catalog: &PackCatalog<AudibleExt>, plan: &ResolvedPlan) -> Vec<Option<PathBuf>> {
    plan.load_order
        .iter()
        .map(|id| catalog.get(id).and_then(|found| found.path.clone()))
        .collect()
}

/// Loads `packs` (the root first, then overlays in load order) and reads
/// the league.
///
/// # Errors
///
/// Every error reported at mount, or errors decoding the league and CHR banks.
pub fn load(
    packs: &[&OpenPack<AudibleExt>],
    options: &LoadOptions,
    sources: &mut SourceMap,
) -> Result<Mounted, MountError> {
    let options = load_options_with_rules(options);
    let pack_roots: Vec<Option<PathBuf>> = packs
        .iter()
        .map(|p| p.source.path().map(Path::to_path_buf))
        .collect();
    let content =
        kit_pack::load(&spec::content_spec(), packs, &options, sources).map_err(MountError::Kit)?;
    finish_mount(content, &pack_roots)
}

/// Loads a [`ResolvedPlan`] from `catalog` using the catalog's own
/// [`SourceMap`], running Audible's league rules and decoding the league and
/// CHR banks.
///
/// # Errors
///
/// Every error reported at mount (including non-ready or mismatched plans),
/// or errors decoding the league and CHR banks.
pub fn load_plan(
    catalog: &mut PackCatalog<AudibleExt>,
    plan: &ResolvedPlan,
    options: &LoadOptions,
) -> Result<Mounted, MountError> {
    let options = load_options_with_rules(options);
    let pack_roots = plan_pack_roots(catalog, plan);
    let content = catalog
        .load_plan(&spec::content_spec(), plan, &options)
        .map_err(MountError::Kit)?;
    finish_mount(content, &pack_roots)
}

/// Runs the offline validator on a [`ResolvedPlan`] from `catalog` using the
/// catalog's own [`SourceMap`], retaining the mounted league and decoded CHR
/// banks.
///
/// # Errors
///
/// As [`load_plan`].
pub fn check_plan(
    catalog: &mut PackCatalog<AudibleExt>,
    plan: &ResolvedPlan,
    options: &LoadOptions,
) -> Result<Mounted, MountError> {
    let options = load_options_with_rules(options);
    let pack_roots = plan_pack_roots(catalog, plan);
    let content = catalog
        .check_plan(&spec::content_spec(), plan, &options)
        .map_err(MountError::Kit)?;
    finish_mount(content, &pack_roots)
}

/// The offline validator checks every document, including the league's rules.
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
    // All league documents are eager. Retain the checked mount instead
    // of reading the files again and returning a different set of bytes.
    let mut mounted = load(packs, options, sources)?;
    mounted
        .content
        .compose_all(sources)
        .map_err(MountError::Kit)?;
    Ok(mounted)
}
