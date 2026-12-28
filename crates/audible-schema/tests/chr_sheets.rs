//! Every mount decodes the CHR sheets: a sheet that is not a 128 x 256
//! 2-bit grayscale PNG, from an overlay or the root, is refused by both
//! `mount::load` and `mount::check`, naming the pack and the file to fix;
//! a valid art-only overlay mounts through both and keeps a base root's
//! saves vanilla.

use audible_schema::League;
use audible_schema::chr::{self, SHEET_HEIGHT, SHEET_WIDTH};
use audible_schema::ext::{PRESENTATION, chr_sheet};
use audible_schema::mount;
use kit_diag::SourceMap;
use kit_pack::loader::LoadOptions;
use kit_pack::saves::{SaveScope, save_plan};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn sandbox() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packs/sandbox")
}

fn write(dir: &Path, files: &[(&str, Vec<u8>)]) {
    for (path, bytes) in files {
        let target = dir.join(path);
        std::fs::create_dir_all(target.parent().expect("a parent")).expect("mkdir");
        std::fs::write(target, bytes).expect("writes");
    }
}

/// The sandbox's files copied into `dir` as a base root (whose saves stay
/// vanilla under art-only overlays), with `replace` written over them.
fn base_root(dir: &Path, replace: &[(&str, Vec<u8>)]) {
    let src = sandbox();
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(src.join("mod.json")).expect("reads")).expect("json");
    manifest["id"] = json!("base");
    manifest["kind"] = json!("base");
    let mut files = vec![(
        "mod.json".to_owned(),
        serde_json::to_vec_pretty(&manifest).expect("json"),
    )];
    for dir in [Path::new(""), Path::new("chr")] {
        for entry in std::fs::read_dir(src.join(dir)).expect("lists") {
            let path = entry.expect("entry").path();
            let name = dir.join(path.file_name().expect("a name"));
            if path.is_file() && name != Path::new("mod.json") {
                let rel = name.to_str().expect("utf-8").replace('\\', "/");
                files.push((rel, std::fs::read(&path).expect("reads")));
            }
        }
    }
    let mut refs: Vec<(&str, Vec<u8>)> =
        files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
    refs.extend(replace.iter().cloned());
    write(dir, &refs);
}

/// An overlay pack `id` whose only file is `assets/chr/bank_00.png`.
fn art_overlay(dir: &Path, id: &str, sheet: Vec<u8>) {
    let manifest =
        json!({"schema_version": 1, "id": id, "name": id, "version": "0.1.0", "kind": "overlay"});
    write(
        dir,
        &[
            (
                "mod.json",
                serde_json::to_vec_pretty(&manifest).expect("json"),
            ),
            ("assets/chr/bank_00.png", sheet),
        ],
    );
}

fn opened(
    dirs: &[&Path],
    sources: &mut SourceMap,
) -> Vec<kit_pack::discovery::OpenPack<audible_schema::AudibleExt>> {
    dirs.iter()
        .map(|d| mount::open_dir(d, sources).expect("opens"))
        .collect()
}

/// `mount::load` alone, on freshly opened packs.
fn load(dirs: &[&Path]) -> Result<mount::Mounted, String> {
    let mut sources = SourceMap::new();
    let packs = opened(dirs, &mut sources);
    let refs: Vec<_> = packs.iter().collect();
    mount::load(&refs, &LoadOptions::default(), &mut sources).map_err(|e| e.render(&sources))
}

/// `mount::check` alone, on freshly opened packs.
fn check(dirs: &[&Path]) -> Result<League, String> {
    let mut sources = SourceMap::new();
    let packs = opened(dirs, &mut sources);
    let refs: Vec<_> = packs.iter().collect();
    mount::check(&refs, &LoadOptions::default(), &mut sources).map_err(|e| e.render(&sources))
}

/// A `width` x `height` PNG of `color` at `depth`, every sample zero.
fn png(
    width: u32,
    height: u32,
    color: png::ColorType,
    depth: png::BitDepth,
    bytes: usize,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color);
    encoder.set_depth(depth);
    let mut writer = encoder.write_header().expect("header");
    writer.write_image_data(&vec![0; bytes]).expect("data");
    writer.finish().expect("finish");
    out
}

/// Sheet 0 of the sandbox, every color index inverted: a valid new sheet.
fn new_art() -> Vec<u8> {
    let sheet = std::fs::read(sandbox().join(chr_sheet(0))).expect("reads");
    let mut bank = chr::decode_sheet(&sheet).expect("the sandbox sheet decodes");
    bank.iter_mut().for_each(|b| *b = !*b);
    chr::encode_sheet(&bank).expect("encodes")
}

#[test]
fn undecodable_sheets_are_refused_by_load_and_check() {
    use png::{BitDepth, ColorType};
    let (w, h) = (SHEET_WIDTH as u32, SHEET_HEIGHT as u32);
    let pixels = SHEET_WIDTH * SHEET_HEIGHT;
    let valid = new_art();
    let cases: [(&str, Vec<u8>, &str); 5] = [
        ("text", b"not a sheet\n".to_vec(), "unreadable PNG"),
        (
            "gray8",
            png(w, h, ColorType::Grayscale, BitDepth::Eight, pixels),
            "found 128x256 Grayscale Eight",
        ),
        (
            "rgb",
            png(w, h, ColorType::Rgb, BitDepth::Eight, 3 * pixels),
            "found 128x256 Rgb Eight",
        ),
        (
            "small",
            png(64, 64, ColorType::Grayscale, BitDepth::Two, 64 * 64 / 4),
            "found 64x64 Grayscale Two",
        ),
        (
            "truncated",
            valid[..valid.len() / 2].to_vec(),
            "unreadable PNG",
        ),
    ];
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("base");
    base_root(&base, &[]);
    for (id, sheet, why) in cases {
        let dir = tmp.path().join(id);
        art_overlay(&dir, id, sheet);
        let named = format!(
            "chr#: chr/bank_00.png (`assets/chr/bank_00.png` in pack `{id}`) is not a CHR sheet"
        );
        for (entry, err) in [
            ("load", load(&[&base, &dir]).map(|_| ()).expect_err(id)),
            ("check", check(&[&base, &dir]).map(|_| ()).expect_err(id)),
        ] {
            assert!(err.contains(&named), "{entry} {id}: {err}");
            assert!(err.contains(why), "{entry} {id}: {why:?} in {err}");
        }
    }

    // A root's own sheet is read from the root.
    let broken = tmp.path().join("broken");
    base_root(&broken, &[("chr/bank_03.png", b"not a sheet\n".to_vec())]);
    let named = "chr/bank_03.png (`chr/bank_03.png` in pack `base`) is not a CHR sheet";
    let err = load(&[&broken]).map(|_| ()).expect_err("load");
    assert!(err.contains(named), "load: {err}");
    let err = check(&[&broken]).map(|_| ()).expect_err("check");
    assert!(err.contains(named), "check: {err}");
}

#[test]
fn valid_art_overlays_mount_through_load_and_check_and_keep_saves_vanilla() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("base");
    base_root(&base, &[]);
    let art = tmp.path().join("art");
    art_overlay(&art, "art", new_art());
    let alone = check(&[&base]).expect("the base root checks");
    assert_eq!(check(&[&base, &art]).expect("checks"), alone);
    let mounted = load(&[&base, &art]).expect("loads");
    assert_eq!(mounted.league, alone);
    let plan = save_plan(&mounted.content, &PRESENTATION);
    assert_eq!(plan.scope, SaveScope::Vanilla);
    assert_eq!(
        plan.art_only.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
        ["art"]
    );
}

#[test]
fn catalog_load_plan_and_check_plan_mount_and_validate() {
    use audible_schema::AudibleExt;
    use kit_pack::catalog::PackCatalog;
    use kit_pack::resolver::PlanStatus;

    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("base");
    base_root(&base, &[]);
    let art = tmp.path().join("art");
    art_overlay(&art, "art", new_art());

    let mut catalog =
        PackCatalog::<AudibleExt>::open_dirs([base.as_path(), art.as_path()]).expect("open_dirs");
    let plan = catalog.plan_in_order(&[]);
    assert_eq!(plan.status, PlanStatus::Ready);

    let loaded = mount::load_plan(&mut catalog, &plan, &LoadOptions::default()).expect("load_plan");
    let checked =
        mount::check_plan(&mut catalog, &plan, &LoadOptions::default()).expect("check_plan");
    assert_eq!(loaded.league, checked.league);
    assert_eq!(loaded.chr, checked.chr);
}

#[test]
fn stale_ready_plan_is_rejected_when_rescanned_overlay_adds_missing_dependency_or_conflict() {
    use audible_schema::AudibleExt;
    use kit_pack::catalog::PackCatalog;
    use kit_pack::resolver::PlanStatus;

    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("base");
    base_root(&base, &[]);
    let art = tmp.path().join("art");
    art_overlay(&art, "art", new_art());

    let catalog =
        PackCatalog::<AudibleExt>::open_dirs([base.as_path(), art.as_path()]).expect("open_dirs");
    let stale_plan = catalog.plan_in_order(&[]);
    assert_eq!(stale_plan.status, PlanStatus::Ready);

    // Mutate the overlay manifest on disk to require a missing pack, then rescan.
    let missing_dep = json!({
        "schema_version": 1,
        "id": "art",
        "name": "art",
        "version": "0.1.0",
        "kind": "overlay",
        "requires": { "missing-pack": "^1.0.0" }
    });
    std::fs::write(
        art.join("mod.json"),
        serde_json::to_vec_pretty(&missing_dep).expect("json"),
    )
    .expect("write missing-dep manifest");

    let mut rescanned_missing =
        PackCatalog::<AudibleExt>::open_dirs([base.as_path(), art.as_path()])
            .expect("rescan missing dep");
    assert!(
        mount::load_plan(&mut rescanned_missing, &stale_plan, &LoadOptions::default()).is_err(),
        "load_plan must reject stale plan after overlay introduces a missing dependency"
    );
    assert!(
        mount::check_plan(&mut rescanned_missing, &stale_plan, &LoadOptions::default()).is_err(),
        "check_plan must reject stale plan after overlay introduces a missing dependency"
    );

    // Mutate the overlay manifest on disk to conflict with the active root, then rescan.
    let conflict = json!({
        "schema_version": 1,
        "id": "art",
        "name": "art",
        "version": "0.1.0",
        "kind": "overlay",
        "conflicts": { "base": "*" }
    });
    std::fs::write(
        art.join("mod.json"),
        serde_json::to_vec_pretty(&conflict).expect("json"),
    )
    .expect("write conflict manifest");

    let mut rescanned_conflict =
        PackCatalog::<AudibleExt>::open_dirs([base.as_path(), art.as_path()])
            .expect("rescan conflict");
    assert!(
        mount::load_plan(
            &mut rescanned_conflict,
            &stale_plan,
            &LoadOptions::default()
        )
        .is_err(),
        "load_plan must reject stale plan after overlay introduces a conflict"
    );
    assert!(
        mount::check_plan(
            &mut rescanned_conflict,
            &stale_plan,
            &LoadOptions::default()
        )
        .is_err(),
        "check_plan must reject stale plan after overlay introduces a conflict"
    );
}
