//! Unified mod management CLI operations (`inspect`, `validate`, `scaffold`)
//! powered by [`kit_ui::cli`].

use std::path::{Path, PathBuf};

use audible_schema::ext::AudibleExt;
use audible_schema::mount::load_options_with_rules;
use audible_schema::{AudibleSettings, PRESENTATION, spec};
use kit_pack::catalog::PackCatalog;
use kit_pack::loader::LoadOptions;
use kit_pack::manifest::{GameExt, PackId, PackKind};
use kit_pack::resolver::ModEntry;
use kit_settings::{MigrationScan, Store};
use kit_ui::cli::{
    ModInspectReport, ModValidateReport, ScaffoldOptions, inspect_catalog, scaffold_mod_dir,
    validate_catalog,
};

use crate::league_load::{
    audible_reserved_roots, discover_default_catalog, invalid_installed_root_error,
    open_explicit_pack_catalog,
};
use crate::mod_runtime::audible_host_capabilities;

fn audible_load_options() -> LoadOptions {
    let base = LoadOptions {
        host_caps: audible_host_capabilities(),
        ..LoadOptions::default()
    };
    load_options_with_rules(&base)
}

struct SelectedCatalog {
    catalog: PackCatalog<AudibleExt>,
    root: Option<PackId>,
    entries: Vec<ModEntry>,
}

fn open_catalog_and_selection(
    packs: &[PathBuf],
    settings_path: &Path,
) -> Result<SelectedCatalog, String> {
    if packs.is_empty() {
        let catalog = discover_default_catalog();
        let scan = MigrationScan::from_catalog(&catalog);
        let store = Store::<AudibleSettings>::open(settings_path, &scan);
        if let Some(err) = invalid_installed_root_error(&catalog) {
            return Err(err);
        }
        let mods = &store.settings().mods;
        Ok(SelectedCatalog {
            catalog,
            root: mods.root.clone(),
            entries: mods.entries.clone(),
        })
    } else {
        let catalog = open_explicit_pack_catalog(packs)?;
        let reserved = audible_reserved_roots();
        let plan = catalog.plan_in_order(&reserved);
        let root = plan.root.clone();
        let entries: Vec<ModEntry> = plan
            .load_order
            .iter()
            .skip(usize::from(root.is_some()))
            .map(|id| ModEntry {
                id: id.clone(),
                enabled: true,
            })
            .collect();
        Ok(SelectedCatalog {
            catalog,
            root,
            entries,
        })
    }
}

/// Inspects discovered or explicitly supplied Audible content packs, computing
/// load order, save isolation scope, stack fingerprint, and mount diagnostics.
///
/// # Errors
///
/// Returns an error if an explicit pack directory fails to open or an installed
/// root is damaged.
pub fn inspect_mods(packs: &[PathBuf], settings_path: &Path) -> Result<ModInspectReport, String> {
    let mut selected = open_catalog_and_selection(packs, settings_path)?;
    let reserved = audible_reserved_roots();
    let options = audible_load_options();
    Ok(inspect_catalog(
        &mut selected.catalog,
        &spec::content_spec(),
        &PRESENTATION,
        &reserved,
        selected.root.as_ref(),
        &selected.entries,
        &options,
    ))
}

/// Strictly validates discovered or explicitly supplied Audible content packs
/// against Audible's league, `kit-expr`, and `kit-ui` schema rules.
///
/// # Errors
///
/// Returns an error if an explicit pack directory fails to open or an installed
/// root is damaged.
pub fn validate_mods(packs: &[PathBuf], settings_path: &Path) -> Result<ModValidateReport, String> {
    let mut selected = open_catalog_and_selection(packs, settings_path)?;
    let reserved = audible_reserved_roots();
    let options = audible_load_options();
    Ok(validate_catalog(
        &mut selected.catalog,
        &spec::content_spec(),
        &reserved,
        selected.root.as_ref(),
        &selected.entries,
        &options,
    ))
}

/// Scaffolds a starter Audible mod pack directory at `target_dir` containing a
/// valid `mod.json` (and `.vscode/settings.json` when schemas path is supplied).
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
