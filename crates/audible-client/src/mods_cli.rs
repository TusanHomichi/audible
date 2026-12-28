//! Unified mod management CLI operations (`inspect`, `validate`, `scaffold`)
//! powered by [`kit_ui::cli`], augmented with Audible's full mount, league,
//! `kit-expr`, `kit-runtime`, `kit-script`, `kit-wasm`, and `kit-ui` theme
//! staging validation so `mods validate` never approves a stack that `play`
//! would reject.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use audible_schema::ext::AudibleExt;
use audible_schema::mount::{self, load_options_with_rules};
use audible_schema::{AudibleSettings, PRESENTATION, spec};
use kit_pack::catalog::PackCatalog;
use kit_pack::loader::LoadOptions;
use kit_pack::manifest::{GameExt, PackId, PackKind};
use kit_pack::resolver::{PlanStatus, ResolvedPlan};
use kit_pack::saves::{SaveScope, save_plan};
use kit_runtime::CapabilitySet;
use kit_settings::{MigrationScan, Store};
use kit_ui::cli::{
    IgnoredPackSummary, InvalidPackSummary, ModInspectReport, ModPackSummary, ModValidateReport,
    ScaffoldOptions, inspect_catalog, scaffold_mod_dir, validate_catalog,
};

use crate::league_load::{
    audible_reserved_roots, bounded_stack_fingerprint, discover_default_catalog,
    invalid_installed_root_error, mounted_to_league_data, open_explicit_pack_catalog,
    precheck_plan_bounded_assets,
};
use crate::mod_runtime::{AudibleModRuntime, audible_host_capabilities};
use crate::presentation::build_theme_palette;

fn raw_load_options() -> LoadOptions {
    LoadOptions {
        host_caps: audible_host_capabilities(),
        ..LoadOptions::default()
    }
}

fn kit_cli_load_options() -> LoadOptions {
    load_options_with_rules(&raw_load_options())
}

fn pack_paths_for_plan(catalog: &PackCatalog<AudibleExt>, plan: &ResolvedPlan) -> Vec<PathBuf> {
    plan.load_order
        .iter()
        .filter_map(|id| {
            catalog.get(id).map(|found| {
                found
                    .path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(&found.label))
            })
        })
        .collect()
}

fn grants_for_plan(
    catalog: &PackCatalog<AudibleExt>,
    plan: &ResolvedPlan,
) -> BTreeMap<PackId, CapabilitySet> {
    let host_caps = audible_host_capabilities();
    let mut grants = BTreeMap::new();
    for id in &plan.load_order {
        if let Some(found) = catalog.get(id) {
            grants.insert(
                id.clone(),
                CapabilitySet::granted(&host_caps, &found.pack.manifest.capabilities),
            );
        }
    }
    grants
}

/// Runs Audible's complete mount + runtime staging validation (league decode,
/// CHR sheets, `CompiledRules`, `CompiledPresentation`, atomic
/// `AudibleModRuntime::install_declared_rules` including WASM capability/ABI
/// verification, and `ThemePalette` overlay validation), returning the mounted
/// content on success or all located error lines on failure.
fn validate_full_audible_stack(
    catalog: &mut PackCatalog<AudibleExt>,
    plan: &ResolvedPlan,
    options: &LoadOptions,
    strict_check: bool,
) -> Result<mount::Mounted, Vec<String>> {
    precheck_plan_bounded_assets(catalog, plan)?;
    let mounted = if strict_check {
        mount::check_plan(catalog, plan, options)
    } else {
        mount::load_plan(catalog, plan, options)
    }
    .map_err(|err| {
        err.render(catalog.sources())
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    })?;

    let pack_name = plan
        .root
        .as_ref()
        .and_then(|id| catalog.get(id))
        .map_or_else(
            || "Audible League".to_owned(),
            |p| p.pack.manifest.name.clone(),
        );
    let _ = mounted_to_league_data(&mounted, pack_name).map_err(|err| vec![err])?;

    let grants = grants_for_plan(catalog, plan);
    let mut runtime = AudibleModRuntime::from_content(&mounted.content, grants)
        .map_err(|err| vec![format!("mod runtime order graph failed: {err}")])?;
    runtime
        .install_declared_rules(&mounted.rules)
        .map_err(|err| {
            vec![format!(
                "failed to install declarative pack hooks/scripts/wasm: {err}"
            )]
        })?;

    build_theme_palette(mounted.presentation.theme.as_ref()).map_err(|errs| {
        errs.into_iter()
            .map(|err| format!("theme validation failed: {err}"))
            .collect::<Vec<_>>()
    })?;

    Ok(mounted)
}

fn summarize_catalog_entries(
    catalog: &PackCatalog<AudibleExt>,
    plan: &ResolvedPlan,
) -> (
    Vec<ModPackSummary>,
    Vec<InvalidPackSummary>,
    Vec<IgnoredPackSummary>,
) {
    let active_set: BTreeSet<&str> = plan.load_order.iter().map(PackId::as_str).collect();
    let packs = catalog
        .found()
        .iter()
        .map(|fp| ModPackSummary {
            id: fp.pack.manifest.id.as_str().to_owned(),
            name: fp.pack.manifest.name.clone(),
            version: fp.pack.manifest.version.to_string(),
            kind: fp.pack.manifest.kind.as_str().to_owned(),
            path: fp.path.as_ref().map(|p| p.display().to_string()),
            active: active_set.contains(fp.pack.manifest.id.as_str()),
        })
        .collect();
    let invalid = catalog
        .invalid()
        .iter()
        .map(|inv| InvalidPackSummary {
            label: inv.source.clone(),
            id: inv.id.as_ref().map(|id| id.as_str().to_owned()),
            error: inv.error.to_string(),
        })
        .collect();
    let ignored = catalog
        .ignored()
        .iter()
        .map(|ign| IgnoredPackSummary {
            label: ign.label.clone(),
            reason: format!("{:?}", ign.reason),
        })
        .collect();
    (packs, invalid, ignored)
}

/// Inspects discovered or explicitly supplied Audible content packs, computing
/// load order, save isolation scope, stack fingerprint, and full Audible
/// mount + runtime staging diagnostics.
///
/// For explicit pack paths, uses [`PackCatalog::plan_in_order`] directly so
/// out-of-order stacks (`NeedsReorder`) and standalone total conversions are
/// preserved faithfully.
///
/// # Errors
///
/// Returns an error if an explicit pack directory fails to open or an installed
/// root is damaged.
pub fn inspect_mods(packs: &[PathBuf], settings_path: &Path) -> Result<ModInspectReport, String> {
    let reserved = audible_reserved_roots();
    let raw_options = raw_load_options();

    if packs.is_empty() {
        let mut catalog = discover_default_catalog();
        let scan = MigrationScan::from_catalog(&catalog);
        let store = Store::<AudibleSettings>::open(settings_path, &scan);
        if let Some(err) = invalid_installed_root_error(&catalog) {
            return Err(err);
        }
        let mods = &store.settings().mods;
        let plan = catalog.plan(&reserved, mods.root.as_ref(), &mods.entries);
        if plan.status == PlanStatus::Ready
            && let Err(errs) = precheck_plan_bounded_assets(&catalog, &plan)
        {
            let (pack_summaries, invalid, ignored) = summarize_catalog_entries(&catalog, &plan);
            return Ok(ModInspectReport {
                ready: true,
                plan_summary: plan.describe_plan(),
                load_order: plan
                    .load_order
                    .iter()
                    .map(|id| id.as_str().to_owned())
                    .collect(),
                save_scope: None,
                stack_fingerprint: None,
                stack_fingerprint_error: None,
                incomplete_scan: catalog.incomplete().is_some(),
                packs: pack_summaries,
                invalid,
                ignored,
                mount_errors: errs,
            });
        }
        let kit_options = kit_cli_load_options();
        let mut report = inspect_catalog(
            &mut catalog,
            &spec::content_spec(),
            &PRESENTATION,
            &reserved,
            mods.root.as_ref(),
            &mods.entries,
            &kit_options,
        );
        if report.ready
            && report.mount_errors.is_empty()
            && let Err(errs) = validate_full_audible_stack(&mut catalog, &plan, &raw_options, false)
        {
            report.mount_errors.extend(errs);
        }
        return Ok(report);
    }

    let mut catalog = open_explicit_pack_catalog(packs)?;
    let plan = catalog.plan_in_order(&reserved);
    let ready = plan.status == PlanStatus::Ready;
    let plan_summary = plan.describe_plan();
    let load_order: Vec<String> = plan
        .load_order
        .iter()
        .map(|id| id.as_str().to_owned())
        .collect();
    let (pack_summaries, invalid, ignored) = summarize_catalog_entries(&catalog, &plan);
    let incomplete_scan = catalog.incomplete().is_some();

    let mut save_scope = None;
    let mut stack_fingerprint = None;
    let mut stack_fingerprint_error = None;
    let mut mount_errors = Vec::new();

    if ready {
        match validate_full_audible_stack(&mut catalog, &plan, &raw_options, false) {
            Ok(mounted) => {
                let sp = save_plan(&mounted.content, &PRESENTATION);
                save_scope = Some(match sp.scope {
                    SaveScope::Vanilla => "vanilla".to_owned(),
                    SaveScope::Profile { slug } => slug,
                });
                let pack_paths = pack_paths_for_plan(&catalog, &plan);
                match bounded_stack_fingerprint(&mounted.content, &pack_paths) {
                    Ok(fp) => stack_fingerprint = Some(fp.sha256),
                    Err(err) => stack_fingerprint_error = Some(err),
                }
            }
            Err(errs) => mount_errors = errs,
        }
    }

    Ok(ModInspectReport {
        ready,
        plan_summary,
        load_order,
        save_scope,
        stack_fingerprint,
        stack_fingerprint_error,
        incomplete_scan,
        packs: pack_summaries,
        invalid,
        ignored,
        mount_errors,
    })
}

/// Strictly validates discovered or explicitly supplied Audible content packs
/// against Audible's complete mount, league, CHR, `kit-expr`, `kit-runtime`,
/// `kit-script`, `kit-wasm`, and `kit-ui` rules so validation matches `play`.
///
/// # Errors
///
/// Returns an error if an explicit pack directory fails to open or an installed
/// root is damaged.
pub fn validate_mods(packs: &[PathBuf], settings_path: &Path) -> Result<ModValidateReport, String> {
    let reserved = audible_reserved_roots();
    let raw_options = raw_load_options();

    if packs.is_empty() {
        let mut catalog = discover_default_catalog();
        let scan = MigrationScan::from_catalog(&catalog);
        let store = Store::<AudibleSettings>::open(settings_path, &scan);
        if let Some(err) = invalid_installed_root_error(&catalog) {
            return Err(err);
        }
        let mods = &store.settings().mods;
        let plan = catalog.plan(&reserved, mods.root.as_ref(), &mods.entries);
        if plan.status == PlanStatus::Ready
            && let Err(errs) = precheck_plan_bounded_assets(&catalog, &plan)
        {
            return Ok(ModValidateReport {
                ok: false,
                plan_summary: plan.describe_plan(),
                load_order: plan
                    .load_order
                    .iter()
                    .map(|id| id.as_str().to_owned())
                    .collect(),
                errors: errs,
            });
        }
        let kit_options = kit_cli_load_options();
        let mut report = validate_catalog(
            &mut catalog,
            &spec::content_spec(),
            &reserved,
            mods.root.as_ref(),
            &mods.entries,
            &kit_options,
        );
        if report.ok
            && let Err(errs) = validate_full_audible_stack(&mut catalog, &plan, &raw_options, true)
        {
            report.errors.extend(errs);
            report.ok = false;
        }
        return Ok(report);
    }

    let mut catalog = open_explicit_pack_catalog(packs)?;
    let plan = catalog.plan_in_order(&reserved);
    let plan_summary = plan.describe_plan();
    let load_order: Vec<String> = plan
        .load_order
        .iter()
        .map(|id| id.as_str().to_owned())
        .collect();
    let mut errors: Vec<String> = catalog
        .invalid()
        .iter()
        .map(|inv| format!("{}: {}", inv.source, inv.error))
        .collect();

    if plan.status != PlanStatus::Ready {
        errors.push(plan_summary.clone());
    } else if let Err(errs) = validate_full_audible_stack(&mut catalog, &plan, &raw_options, true) {
        errors.extend(errs);
    }

    Ok(ModValidateReport {
        ok: errors.is_empty(),
        plan_summary,
        load_order,
        errors,
    })
}

/// Scaffolds a starter Audible mod pack directory at `target_dir` containing a
/// valid `mod.json`.
///
/// # Errors
///
/// Returns a diagnostic if `id`, `base_id`, or `kind` is invalid, or if
/// `target_dir` already exists or cannot be written.
pub fn scaffold_mod(
    target_dir: &Path,
    id: &str,
    name: &str,
    kind: PackKind,
    base_id: Option<&str>,
) -> Result<Vec<String>, String> {
    let pack_id = PackId::new(id).map_err(|err| format!("invalid pack id `{id}`: {err}"))?;
    let base_pack_id = match base_id {
        Some(raw) => {
            Some(PackId::new(raw).map_err(|err| format!("invalid base id `{raw}`: {err}"))?)
        }
        None => None,
    };
    let opts = ScaffoldOptions {
        id: pack_id,
        name: name.to_owned(),
        game_namespace: Some(AudibleExt::NAMESPACE.to_owned()),
        base_id: base_pack_id,
        base_version_req: None,
        kind,
        schemas_rel_path: None,
        schema_mappings: Vec::new(),
    };
    scaffold_mod_dir(target_dir, &opts)
        .map_err(|err| format!("failed to scaffold mod at {}: {err}", target_dir.display()))
}
