//! The importer end to end on synthetic cartridges built by the encoder
//! from the sandbox league: the same `import` path the retail cartridge
//! takes (only the expected identity differs), the base pack it writes,
//! where saves go over a base root, and every guard failing closed.

mod common;

use audible_importer::cartridge::{Cartridge, CartridgeError, RETAIL_US, hex};
use audible_importer::layout::NAME_POINTERS;
use audible_importer::pack::{self, Manifest};
use audible_importer::{ImportError, Problem, chr, import};
use audible_schema::ext::PRESENTATION;
use audible_schema::model;
use common::{cartridge, json_file, mount_dirs, overlay, sandbox};
use kit_pack::saves::{SaveScope, save_plan};
use serde_json::json;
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
}
