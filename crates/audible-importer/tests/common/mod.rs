//! Helpers shared by the integration tests.
#![allow(dead_code, reason = "each test binary uses part of the helpers")]

pub mod sandbox;

use audible_importer::cartridge::Cartridge;
use audible_importer::pack;
use audible_schema::{League, mount};
use kit_diag::SourceMap;
use kit_pack::loader::LoadOptions;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The repository root.
pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The committed sandbox pack.
pub fn sandbox_dir() -> PathBuf {
    repo().join("packs/sandbox")
}

/// A synthetic cartridge holding `league` (with invented script
/// addresses) and `chr`.
pub fn cartridge(league: &League, chr: &[u8]) -> Cartridge {
    let mut cart = Cartridge::blank();
    audible_importer::encode(
        &sandbox::with_synthetic_scripts(league.clone()),
        chr,
        &mut cart,
    )
    .expect("encodes");
    cart
}

/// Checks then loads the packs in `dirs` (root first), rendering any
/// refusal with its locations.
pub fn mount_dirs(dirs: &[&Path]) -> Result<mount::Mounted, String> {
    mount(dirs, true)
}

/// Exercise the client's load path with fresh sources and no earlier check.
pub fn load_dirs(dirs: &[&Path]) -> Result<mount::Mounted, String> {
    mount(dirs, false)
}

fn mount(dirs: &[&Path], check: bool) -> Result<mount::Mounted, String> {
    let mut sources = SourceMap::new();
    let packs: Vec<_> = dirs
        .iter()
        .map(|d| mount::open_dir(d, &mut sources))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{e:?}"))?;
    let refs: Vec<_> = packs.iter().collect();
    if check {
        mount::check(&refs, &LoadOptions::default(), &mut sources)
            .map_err(|e| e.render(&sources))?;
    }
    mount::load(&refs, &LoadOptions::default(), &mut sources).map_err(|e| e.render(&sources))
}

/// Writes an overlay pack `id` holding `files` into `dir`.
pub fn overlay(dir: &Path, id: &str, files: &[(&str, Vec<u8>)]) {
    let manifest =
        json!({"schema_version": 1, "id": id, "name": id, "version": "0.1.0", "kind": "overlay"});
    let mut all = vec![(
        "mod.json".to_owned(),
        serde_json::to_vec_pretty(&manifest).expect("json"),
    )];
    all.extend(files.iter().map(|(p, b)| ((*p).to_owned(), b.clone())));
    pack::write(dir, &all).expect("writes");
}

/// A JSON file's bytes.
pub fn json_file(v: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(v).expect("json")
}

/// `league`'s documents by file name.
pub fn docs(league: &League) -> BTreeMap<&'static str, Value> {
    league.to_docs().into_iter().collect()
}
