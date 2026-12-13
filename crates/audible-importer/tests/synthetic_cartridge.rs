//! The importer end to end on synthetic cartridges built by the encoder
//! from the sandbox league: the same `import` path the retail cartridge
//! takes (only the expected identity differs), the base pack it writes,
//! where saves go over a base root, and every guard failing closed.

mod common;

use audible_importer::cartridge::{Cartridge, CartridgeError, RETAIL_US, hex};
use audible_importer::layout::NAME_POINTERS;
use audible_importer::pack::{self, Manifest, STAGING_PREFIX, WriteError};
use audible_importer::{ImportError, Problem, import};
use audible_schema::chr;
use audible_schema::ext::PRESENTATION;
use audible_schema::model;
use common::{cartridge, json_file, mount_dirs, overlay, sandbox};
use kit_pack::saves::{SaveScope, save_plan};
use serde_json::json;
use std::path::Path;
use std::process::Command;

struct Fixture {
    file: Vec<u8>,
    cart: Cartridge,
    league: audible_schema::League,
    chr: Vec<u8>,
}

fn fixture() -> Fixture {
    let chr = sandbox::chr();
    let cart = cartridge(&sandbox::league(), &chr);
    Fixture {
        file: cart.to_file(),
        league: sandbox::with_synthetic_scripts(sandbox::league()),
        cart,
        chr,
    }
}

#[test]
fn a_synthetic_cartridge_imports_through_the_retail_path() {
    let f = fixture();
    let import = import(&f.file, &f.cart.identity()).expect("imports");
    assert_eq!(import.league, f.league);
    assert_eq!(import.chr, f.chr);
}

/// Older dumps fill header bytes 7-15 with a dumper's tag. Those bytes are
/// not flags (read as flags, `D` names mapper 68), and the headerless image
/// is what the identity covers, so a tagged dump imports.
#[test]
fn a_dumper_tag_in_the_header_still_imports() {
    let f = fixture();
    let mut tagged = f.file.clone();
    tagged[7..16].copy_from_slice(b"DiskDude!");
    let import = import(&tagged, &f.cart.identity()).expect("imports");
    assert_eq!(import.league, f.league);
    assert_eq!(import.chr, f.chr);
}

/// Names of `dir`'s entries.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("lists")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A pack is written whole or not at all: the staging directory never
/// outlives the write, the target is created (with missing parents) or
/// filled when empty, and every failure leaves it as it was.
#[test]
fn pack_writes_are_staged_and_leave_nothing_behind_on_failure() {
    let f = fixture();
    let import = import(&f.file, &f.cart.identity()).expect("imports");
    let files = pack::files(&Manifest::base(), &import.league, &import.chr).expect("files");
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let staged = |dir: &Path| entries(dir).iter().any(|n| n.starts_with(STAGING_PREFIX));

    // Absent, below parents that do not exist yet.
    let nested = root.join("a/b/base");
    pack::write_verified(&nested, &files, &import).expect("writes");
    assert_eq!(
        mount_dirs(&[&nested]).expect("mounts").league,
        import.league
    );
    assert_eq!(entries(&root.join("a/b")), ["base"]);

    // An existing empty directory is filled.
    let empty = root.join("empty");
    std::fs::create_dir(&empty).expect("mkdir");
    pack::write_verified(&empty, &files, &import).expect("writes");
    assert!(entries(&empty).contains(&"mod.json".to_owned()));

    // Anything else in the way is refused and left alone.
    let full = root.join("full");
    std::fs::create_dir(&full).expect("mkdir");
    std::fs::write(full.join("notes.txt"), b"mine").expect("writes");
    let file = root.join("file");
    std::fs::write(&file, b"mine").expect("writes");
    for occupied in [&full, &file, &nested] {
        let err = pack::write_verified(occupied, &files, &import).expect_err("occupied");
        assert!(matches!(err, WriteError::Occupied), "{err}");
    }
    assert_eq!(entries(&full), ["notes.txt"]);
    assert_eq!(std::fs::read(&file).expect("reads"), b"mine");
    #[cfg(unix)]
    {
        let link = root.join("link");
        let target = root.join("target");
        std::fs::create_dir(&target).expect("mkdir");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        for dest in [link.clone(), link.join("."), link.join("")] {
            let err = pack::write(&dest, &files).expect_err("a link");
            assert!(matches!(err, WriteError::Occupied), "{err}");
        }
        assert!(entries(&target).is_empty());
    }

    // A pack that reads back differently, or does not check, is never
    // moved into place: an absent target stays absent, an empty one empty.
    let mut other = import.clone();
    other.league.playbooks[0][0] = (other.league.playbooks[0][0] + 1) % 8;
    let mut bad_sheet = files.clone();
    let sheet = bad_sheet
        .iter_mut()
        .find(|(p, _)| p == "chr/bank_00.png")
        .expect("a sheet");
    sheet.1 = b"not a sheet".to_vec();
    let failures = root.join("failures");
    std::fs::create_dir(&failures).expect("mkdir");
    let absent = failures.join("absent");
    let still_empty = failures.join("still_empty");
    std::fs::create_dir(&still_empty).expect("mkdir");
    for out in [&absent, &still_empty] {
        let err = pack::write_verified(out, &files, &other).expect_err("differs");
        assert!(
            matches!(&err, WriteError::Invalid(why) if why.contains("different league")),
            "{err}"
        );
        let err = pack::write_verified(out, &bad_sheet, &import).expect_err("bad sheet");
        assert!(
            matches!(&err, WriteError::Invalid(why) if why.contains("is not a CHR sheet")),
            "{err}"
        );
        // A write that fails midway: `x` is a file, so `x/y` cannot be.
        let err = pack::write(out, &[("x".into(), vec![1]), ("x/y".into(), vec![2])])
            .expect_err("write fails");
        assert!(matches!(err, WriteError::Io(_)), "{err}");
    }
    assert!(!absent.exists());
    assert!(entries(&still_empty).is_empty());
    assert_eq!(entries(&failures), ["still_empty"]);
    for dir in [root, &root.join("a/b")] {
        assert!(!staged(dir), "{} holds a staging directory", dir.display());
    }
}

/// The written base pack mounts through the kit and reads back as the
/// import; alone, with an art-only overlay, and with a data overlay.
#[test]
fn the_base_pack_mounts_and_saves_stay_vanilla_until_data_changes() {
    let f = fixture();
    let import = import(&f.file, &f.cart.identity()).expect("imports");
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("base");
    let files = pack::files(&Manifest::base(), &import.league, &import.chr).expect("files");
    pack::write(&base, &files).expect("writes");
    assert!(
        pack::write(&base, &files).is_err(),
        "an existing pack is never overwritten"
    );

    let mounted = mount_dirs(&[&base]).expect("mounts");
    assert_eq!(mounted.league, import.league);
    assert_eq!(
        save_plan(&mounted.content, &PRESENTATION).scope,
        SaveScope::Vanilla
    );

    let art = tmp.path().join("art");
    let mut bank = f.chr[..chr::BANK].to_vec();
    bank.reverse();
    overlay(
        &art,
        "art",
        &[(
            "assets/chr/bank_00.png",
            chr::encode_sheet(&bank).expect("sheet"),
        )],
    );
    let mounted = mount_dirs(&[&base, &art]).expect("mounts");
    let plan = save_plan(&mounted.content, &PRESENTATION);
    assert_eq!(plan.scope, SaveScope::Vanilla);
    assert_eq!(
        plan.art_only.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
        ["art"]
    );

    let data = tmp.path().join("data");
    overlay(
        &data,
        "data",
        &[(
            &format!("patches/{}", model::PLAYBOOKS),
            json_file(&json!({"0": {"0": 7}})),
        )],
    );
    let mounted = mount_dirs(&[&base, &art, &data]).expect("mounts");
    assert_eq!(mounted.league.playbooks[0][0], 7);
    let plan = save_plan(&mounted.content, &PRESENTATION);
    assert!(matches!(plan.scope, SaveScope::Profile { .. }));
    assert_eq!(
        plan.affecting
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        ["data"]
    );
}

#[test]
fn every_guard_fails_closed() {
    let f = fixture();
    let id = f.cart.identity();

    let err = import(&f.file, &RETAIL_US).expect_err("not the retail dump");
    assert!(
        matches!(err, ImportError::Cartridge(CartridgeError::Identity { .. })),
        "{err}"
    );

    let mut mapper = f.file.clone();
    mapper[6] = (mapper[6] & 0x0F) | 0x10;
    let err = import(&mapper, &id).expect_err("mapper 1");
    assert!(
        matches!(
            err,
            ImportError::Cartridge(CartridgeError::Mapper { found: 1 })
        ),
        "{err}"
    );

    let mut trailing = f.file.clone();
    trailing.push(0);
    assert!(matches!(
        import(&trailing, &id),
        Err(ImportError::Cartridge(CartridgeError::TrailingBytes { .. }))
    ));
    assert!(matches!(
        import(&f.file[..f.file.len() - 1], &id),
        Err(ImportError::Cartridge(CartridgeError::Truncated { .. }))
    ));

    // Two name pointers swapped, so one runs backwards; the image's own
    // identity, so only the layout check can refuse it.
    let mut cart = f.cart.clone();
    let (a, b) = (NAME_POINTERS + 2, NAME_POINTERS + 4);
    for i in 0..2 {
        cart.prg.swap(a + i, b + i);
    }
    let err = import(&cart.to_file(), &cart.identity()).expect_err("layout");
    let ImportError::Layout(layout) = &err else {
        panic!("{err}")
    };
    assert_eq!(layout.table, "player names");
    assert!(
        matches!(layout.problem, Problem::NotIncreasing { .. }),
        "{err}"
    );

    // A schedule the format and the rules allow but the retail cartridge
    // does not: one team plays 17 games, another 15.
    let mut league = sandbox::league();
    let (first, second) = (league.schedule[0][0], league.schedule[0][1]);
    league.schedule[0][0].home = second.home;
    let cart = cartridge(&league, &f.chr);
    let err = import(&cart.to_file(), &cart.identity()).expect_err("not retail");
    let ImportError::Retail(found) = &err else {
        panic!("{err}")
    };
    let says = |text: String| found.iter().any(|d| d.contains(&text));
    assert!(says(format!("team {} plays 15 games", first.home)), "{err}");
    assert!(
        says(format!("team {} plays 17 games", second.home)),
        "{err}"
    );
}

#[test]
fn the_command_line_refuses_anything_but_the_supported_cartridge() {
    let exe = env!("CARGO_BIN_EXE_audible-import");
    let usage = Command::new(exe).output().expect("runs");
    assert_eq!(usage.status.code(), Some(2));

    let f = fixture();
    let tmp = tempfile::tempdir().expect("tempdir");
    let rom = tmp.path().join("synthetic.nes");
    std::fs::write(&rom, &f.file).expect("writes");
    let out = tmp.path().join("out");
    let run = Command::new(exe)
        .arg(&rom)
        .arg(&out)
        .output()
        .expect("runs");
    assert_eq!(run.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains(&hex(&f.cart.identity().sha1)), "{stderr}");
    assert!(stderr.contains(&hex(&RETAIL_US.sha1)), "{stderr}");
    assert!(!out.exists(), "nothing is written for a refused cartridge");
    assert_eq!(entries(tmp.path()), ["synthetic.nes"]);
}

#[cfg(unix)]
#[test]
fn an_existing_directory_keeps_its_identity_owner_and_mode() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let root = tempfile::tempdir().unwrap();
    for mode in [0o700, 0o750] {
        let out = root.path().join(format!("target-{mode}"));
        std::fs::create_dir(&out).unwrap();
        std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode)).unwrap();
        let identity = || {
            let m = out.metadata().unwrap();
            (m.dev(), m.ino(), m.uid(), m.gid(), m.mode() & 0o7777)
        };
        let before = identity();
        pack::write(
            &out,
            &[
                ("meta/data".into(), vec![1, 2]),
                ("mod.json".into(), vec![3]),
            ],
        )
        .unwrap();
        assert_eq!(identity(), before);
        assert_eq!(std::fs::read(out.join("meta/data")).unwrap(), [1, 2]);
        assert_eq!(entries(&out), ["meta", "mod.json"]);
    }
}

#[test]
fn an_empty_current_directory_can_receive_a_pack() {
    const CHILD: &str = "AUDIBLE_TEST_EMPTY_CWD";
    if let Some(expected) = std::env::var_os(CHILD) {
        assert_eq!(
            std::env::current_dir().unwrap().canonicalize().unwrap(),
            Path::new(&expected).canonicalize().unwrap()
        );
        pack::write(Path::new("."), &[("data".into(), vec![5])]).expect("fill current dir");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "an_empty_current_directory_can_receive_a_pack"])
        .env(CHILD, dir.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert_eq!(entries(dir.path()), ["data"]);
}

#[test]
fn a_valid_but_different_sheet_fails_readback() {
    let f = fixture();
    let import = import(&f.file, &f.cart.identity()).unwrap();
    let mut other = import.chr.clone();
    *other.last_mut().unwrap() ^= 1;
    let files = pack::files(&Manifest::base(), &import.league, &other).unwrap();
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("base");
    let err = pack::write_verified(&out, &files, &import).expect_err("wrong CHR");
    assert!(
        matches!(&err,WriteError::Invalid(why) if why.contains("CHR")),
        "{err}"
    );
    assert!(entries(root.path()).is_empty());
}
