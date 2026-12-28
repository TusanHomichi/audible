//! Mounting a pack set through the kit, reading its league and decoding
//! its CHR sheets.

use crate::chr;
use crate::expr_decl::MAX_WASM_MODULE_BYTES;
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
use kit_pack::manifest::PackKind;
use kit_pack::report::{KitPackError, KitPackErrorKind, Report};
use kit_pack::resolver::ResolvedPlan;
use kit_pack::source::{DirectorySource, PackSource, RelPath, SourceError, SourceErrorKind};
use kit_ui::ShaderLimits;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

/// Maximum byte size allowed for non-WASM, non-WGSL pack assets read through
/// [`BoundedPackSource`] (16 MiB).
pub const MAX_GENERAL_ASSET_BYTES: usize = 16 * 1024 * 1024;

/// [`PackSource`] wrapper enforcing descriptor-relative root confinement
/// (`kit_io::open_regular_under_root`, rejecting symlinks and non-regular files)
/// and strict per-extension byte limits on a single open file descriptor (zero
/// TOCTOU reopen) across mount, conflict checks, asset reads, and stack
/// fingerprinting:
///
/// - `.wasm` modules: [`MAX_WASM_MODULE_BYTES`] (2 MiB)
/// - `.wgsl` shaders: [`ShaderLimits::max_wgsl_bytes`] (64 KiB)
/// - all other files: [`MAX_GENERAL_ASSET_BYTES`] (16 MiB)
#[derive(Clone)]
pub struct BoundedPackSource {
    inner: Arc<dyn PackSource>,
}

impl BoundedPackSource {
    /// Wraps `inner` with per-extension byte limits and root-confined reads.
    #[must_use]
    pub fn new(inner: Arc<dyn PackSource>) -> Self {
        Self { inner }
    }

    /// Returns the maximum permitted byte size for `path`.
    #[must_use]
    pub fn max_bytes_for(path: &RelPath) -> usize {
        match path.extension() {
            Some(ext) if ext.eq_ignore_ascii_case("wasm") => MAX_WASM_MODULE_BYTES,
            Some(ext) if ext.eq_ignore_ascii_case("wgsl") => ShaderLimits::default().max_wgsl_bytes,
            _ => MAX_GENERAL_ASSET_BYTES,
        }
    }

    fn source_err(&self, path: &RelPath, kind: SourceErrorKind) -> SourceError {
        SourceError {
            source_label: self.inner.label().to_owned(),
            path: Some(path.as_str().to_owned()),
            kind,
        }
    }
}

impl PackSource for BoundedPackSource {
    fn label(&self) -> &str {
        self.inner.label()
    }

    fn path(&self) -> Option<&Path> {
        self.inner.path()
    }

    fn list(&self) -> Result<Vec<RelPath>, SourceError> {
        self.inner.list()
    }

    fn read(&self, path: &RelPath) -> Result<Vec<u8>, SourceError> {
        let cap = Self::max_bytes_for(path);
        if let Some(root) = self.inner.path()
            && root.is_dir()
        {
            let segments: Vec<&str> = path.segments().collect();
            let file = kit_io::open_regular_under_root(root, &segments).map_err(|err| {
                let kind = match err {
                    kit_io::RegularOpenError::NotFound => SourceErrorKind::NotFound,
                    kit_io::RegularOpenError::Symlink => SourceErrorKind::Symlink,
                    kit_io::RegularOpenError::NotRegularFile => SourceErrorKind::NotRegularFile,
                    kit_io::RegularOpenError::Io(e) => SourceErrorKind::Io(e.kind()),
                };
                self.source_err(path, kind)
            })?;
            if let Ok(meta) = file.metadata()
                && meta.len() > cap as u64
            {
                return Err(self.source_err(path, SourceErrorKind::Io(io::ErrorKind::FileTooLarge)));
            }
            let read_cap = (cap as u64).saturating_add(1);
            let mut buf = Vec::new();
            file.take(read_cap)
                .read_to_end(&mut buf)
                .map_err(|e| self.source_err(path, SourceErrorKind::Io(e.kind())))?;
            if buf.len() > cap {
                return Err(self.source_err(path, SourceErrorKind::Io(io::ErrorKind::FileTooLarge)));
            }
            return Ok(buf);
        }

        let bytes = self.inner.read(path)?;
        if bytes.len() > cap {
            return Err(self.source_err(path, SourceErrorKind::Io(io::ErrorKind::FileTooLarge)));
        }
        Ok(bytes)
    }
}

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

/// Opens the pack in directory `path` wrapped in [`BoundedPackSource`].
///
/// # Errors
///
/// The directory cannot be listed, or its `mod.json` is missing or invalid.
pub fn open_dir(
    path: &Path,
    sources: &mut SourceMap,
) -> Result<OpenPack<AudibleExt>, KitPackError> {
    let bounded: Arc<dyn PackSource> =
        Arc::new(BoundedPackSource::new(Arc::new(DirectorySource::new(path))));
    open_pack(bounded, sources)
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

fn wrap_bounded_sources(
    pack_sources: Vec<Arc<dyn PackSource>>,
    sources: &mut SourceMap,
) -> Result<Vec<OpenPack<AudibleExt>>, MountError> {
    let mut wrapped = Vec::with_capacity(pack_sources.len());
    for source in pack_sources {
        let bounded: Arc<dyn PackSource> = Arc::new(BoundedPackSource::new(source));
        // Open against a scratch SourceMap so already-opened packs do not
        // double-count `mod.json` in the caller's SourceMap. If reopening
        // fails (for example `mod.json` was tampered with post-discovery),
        // re-open against `sources` so rendered spans resolve accurately.
        let mut scratch = SourceMap::new();
        let pack = match open_pack(Arc::clone(&bounded), &mut scratch) {
            Ok(pack) => pack,
            Err(_) => open_pack(bounded, sources)
                .map_err(|err| MountError::Kit(Report { errors: vec![err] }))?,
        };
        wrapped.push(pack);
    }
    Ok(wrapped)
}

fn finish_mount(content: Content) -> Result<Mounted, MountError> {
    let league = decode_league(&content).map_err(MountError::League)?;
    let chr = read_chr(&content, Vec::new()).map_err(MountError::League)?;
    let rules = CompiledRules::compile_from_content(&content).map_err(MountError::League)?;
    let presentation = CompiledPresentation::from_content(&content).map_err(MountError::League)?;
    Ok(Mounted {
        content,
        league,
        chr,
        rules,
        presentation,
    })
}

/// Loads `packs` (the root first, then overlays in load order) through
/// [`BoundedPackSource`] and reads the league.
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
    let raw_sources: Vec<Arc<dyn PackSource>> =
        packs.iter().map(|p| Arc::clone(&p.source)).collect();
    let bounded = wrap_bounded_sources(raw_sources, sources)?;
    let refs: Vec<&OpenPack<AudibleExt>> = bounded.iter().collect();
    let content =
        kit_pack::load(&spec::content_spec(), &refs, &options, sources).map_err(MountError::Kit)?;
    finish_mount(content)
}

/// Loads a [`ResolvedPlan`] from `catalog` using the catalog's own
/// [`SourceMap`], wrapping every active pack in [`BoundedPackSource`], running
/// Audible's league rules, and decoding the league and CHR banks.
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
    let Some(matched) = catalog.packs_for_plan(plan) else {
        return Err(MountError::Kit(Report {
            errors: vec![KitPackError::from(KitPackErrorKind::BadLoadOrder {
                index: 0,
                kind: PackKind::Overlay,
            })],
        }));
    };
    let raw_sources: Vec<Arc<dyn PackSource>> =
        matched.iter().map(|p| Arc::clone(&p.source)).collect();
    let bounded = wrap_bounded_sources(raw_sources, catalog.sources_mut())?;
    let refs: Vec<&OpenPack<AudibleExt>> = bounded.iter().collect();
    let content = kit_pack::load(
        &spec::content_spec(),
        &refs,
        &options,
        catalog.sources_mut(),
    )
    .map_err(MountError::Kit)?;
    finish_mount(content)
}

/// Runs the offline validator on a [`ResolvedPlan`] from `catalog` using the
/// catalog's own [`SourceMap`] through [`BoundedPackSource`], retaining the
/// mounted league and decoded CHR banks.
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
    let Some(matched) = catalog.packs_for_plan(plan) else {
        return Err(MountError::Kit(Report {
            errors: vec![KitPackError::from(KitPackErrorKind::BadLoadOrder {
                index: 0,
                kind: PackKind::Overlay,
            })],
        }));
    };
    let raw_sources: Vec<Arc<dyn PackSource>> =
        matched.iter().map(|p| Arc::clone(&p.source)).collect();
    let bounded = wrap_bounded_sources(raw_sources, catalog.sources_mut())?;
    let refs: Vec<&OpenPack<AudibleExt>> = bounded.iter().collect();
    let content = kit_pack::load_checked(
        &spec::content_spec(),
        &refs,
        &options,
        catalog.sources_mut(),
    )
    .map_err(MountError::Kit)?;
    finish_mount(content)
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
    let mut mounted = load(packs, options, sources)?;
    mounted
        .content
        .compose_all(sources)
        .map_err(MountError::Kit)?;
    Ok(mounted)
}
