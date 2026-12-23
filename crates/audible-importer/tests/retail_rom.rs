//! Checks against the user's own cartridge, which never enters the repo.
//! Ignored by default; run them with
//! `AUDIBLE_ROM=/path/to/cartridge.nes cargo test -p audible-importer --test retail_rom -- --ignored`.
//! They assert counts and invariants and print no cartridge content.

mod common;

use audible_importer::cartridge::{Cartridge, RETAIL_US};
use audible_importer::pack::{self, Manifest};
use audible_importer::{decode, encode, import};
use audible_schema::chr;
use audible_schema::ext::PRESENTATION;
use audible_schema::model::{self, Game};
use common::{json_file, mount_dirs, overlay};
use kit_pack::saves::{SaveScope, save_plan};
use serde_json::json;

fn cartridge_file() -> Vec<u8> {
    let path = std::env::var_os("AUDIBLE_ROM").expect("set AUDIBLE_ROM to the cartridge path");
    std::fs::read(path).expect("the cartridge reads")
}

#[test]
#[ignore = "needs the user's cartridge in AUDIBLE_ROM"]
fn the_retail_cartridge_imports_with_the_documented_counts() {
    let import = import(&cartridge_file(), &RETAIL_US).expect("imports");
    let l = &import.league;
    assert_eq!(l.teams.len(), 28);
    assert_eq!(l.rosters.iter().map(|r| r.0.len()).sum::<usize>(), 840);
    assert_eq!(l.plays.menu.iter().map(Vec::len).sum::<usize>(), 64);
    assert_eq!(l.all_stars.iter().map(Vec::len).sum::<usize>(), 60);
    assert_eq!(l.schedule.len(), 17);
    assert_eq!(l.schedule.iter().map(Vec::len).sum::<usize>(), 224);
    assert!(l.schedule.iter().all(|w| w.len() <= 14));
    assert_eq!(import.chr.len(), 16 * 8192);
    assert!(audible_schema::rules::check(l).is_empty());
}

/// Encoding the decoded league into two blank images, one filled with
/// `0x00` and one with `0xFF`, marks every byte the encoder writes (the
/// two agree there). Each of those bytes must equal the cartridge's: the
/// encoder reproduces the retail layout, not just something that decodes
/// back.
#[test]
#[ignore = "needs the user's cartridge in AUDIBLE_ROM"]
fn every_byte_the_encoder_writes_is_the_retail_byte() {
    let file = cartridge_file();
    let retail = Cartridge::parse(&file).expect("parses");
    let import = import(&file, &RETAIL_US).expect("imports");
    let mut zeros = Cartridge::blank();
    zeros.prg.fill(0x00);
    let mut ones = Cartridge::blank();
    encode(&import.league, &import.chr, &mut zeros).expect("encodes");
    encode(&import.league, &import.chr, &mut ones).expect("encodes");
    let written: Vec<usize> = (0..retail.prg.len())
        .filter(|&i| zeros.prg[i] == ones.prg[i])
        .collect();
    let differing: Vec<usize> = written
        .iter()
        .copied()
        .filter(|&i| ones.prg[i] != retail.prg[i])
        .collect();
    assert!(
        differing.is_empty(),
        "{} of {} encoded bytes differ from the cartridge, first at file offset {:#x}",
        differing.len(),
        written.len(),
        differing[0] + 16
    );
    assert_eq!(ones.chr, retail.chr);
    assert_eq!(decode(&ones).expect("decodes"), import.league);
    eprintln!(
        "{} PRG bytes encoded, all equal to the cartridge",
        written.len()
    );
}

/// The written base pack mounts through the kit (check, then load) and
/// composes a data overlay (a rating, a playbook slot, a uniform color, a
/// matchup) and an art-only overlay; saves stay vanilla until data changes.
/// Everything is written to a temporary directory.
#[test]
#[ignore = "needs the user's cartridge in AUDIBLE_ROM"]
fn the_base_pack_mounts_and_composes_overlays() {
    let import = import(&cartridge_file(), &RETAIL_US).expect("imports");
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("base");
    let files = pack::files(&Manifest::base(), &import.league, &import.chr).expect("files");
    pack::write_verified(&base, &files, &import).expect("writes and checks");
    let mounted = mount_dirs(&[&base]).expect("mounts");
    assert_eq!(mounted.league, import.league);
    assert_eq!(
        save_plan(&mounted.content, &PRESENTATION).scope,
        SaveScope::Vanilla
    );
    for (b, bank) in import.chr.chunks(chr::BANK).enumerate() {
        let png = std::fs::read(base.join(audible_schema::ext::chr_sheet(b))).expect("sheet");
        assert_eq!(
            chr::decode_sheet(&png).expect("decodes"),
            bank,
            "sheet {b} is lossless"
        );
    }

    let art = tmp.path().join("art");
    let mut bank = import.chr[..chr::BANK].to_vec();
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
    assert_eq!(mounted.league, import.league);
    assert_eq!(
        save_plan(&mounted.content, &PRESENTATION).scope,
        SaveScope::Vanilla
    );

    let mut want = import.league.clone();
    want.rosters[0].0[0].profile.max_speed =
        audible_schema::rating::Rating::from_value(100).expect("ladder");
    let play = (want.playbooks[1][0] + 1) % 8;
    want.playbooks[1][0] = play;
    want.teams[2].uniform.away.jersey = 0x2A;
    let g = want.schedule[0][0];
    want.schedule[0][0] = Game {
        away: g.home,
        home: g.away,
    };
    let data = tmp.path().join("data");
    let patches = [
        (model::ROSTERS, json!({"0": {"0": {"max_speed": 100}}})),
        (model::PLAYBOOKS, json!({"1": {"0": play}})),
        (
            model::TEAMS,
            json!({"2": {"uniform": {"away": {"jersey": 0x2A}}}}),
        ),
        (
            model::SCHEDULE,
            json!({"0": {"0": {"away": g.home, "home": g.away}}}),
        ),
    ];
    let files: Vec<(String, Vec<u8>)> = patches
        .iter()
        .map(|(f, p)| (format!("patches/{f}"), json_file(p)))
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
    overlay(&data, "data", &refs);
    let mounted = mount_dirs(&[&base, &art, &data]).expect("mounts");
    assert_eq!(mounted.league, want);
    assert!(matches!(
        save_plan(&mounted.content, &PRESENTATION).scope,
        SaveScope::Profile { .. }
    ));
}

/// Verifies every byte extracted into `audio/soundtrack.nsf` and
/// `retail/presentation.json` against the user's cartridge and confirms
/// `pack::write_verified` publishes and reads them back identically.
#[test]
#[ignore = "needs the user's cartridge in AUDIBLE_ROM"]
fn retail_presentation_and_nsf_match_every_extracted_prg_byte() {
    let file = cartridge_file();
    let cart = Cartridge::parse(&file).expect("parses");
    let import = import(&file, &RETAIL_US).expect("imports");

    let nsf = audible_importer::retail_assets::extract_nsf(&cart.prg).expect("extracts NSF");
    let pres = audible_importer::retail_assets::extract_retail_presentation(&cart.prg)
        .expect("extracts presentation");
    let nsf_bytes = audible_importer::retail_assets::verify_extracted_nsf(&cart.prg, &nsf)
        .expect("NSF matches PRG");
    let pres_bytes =
        audible_importer::retail_assets::verify_extracted_presentation(&cart.prg, &pres)
            .expect("presentation matches PRG");
    assert_eq!(nsf_bytes, 4 * 0x2000 - 12);
    assert!(pres_bytes > 1000);

    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("base");
    let mut files = pack::files(&Manifest::base(), &import.league, &import.chr).expect("files");
    files.extend(
        audible_importer::retail_assets::extract_pack_files(&cart.prg)
            .expect("extracts retail pack files"),
    );
    pack::write_verified(&base, &files, &import).expect("writes and verifies full base pack");
    eprintln!(
        "{nsf_bytes} NSF PRG bytes and {pres_bytes} presentation PRG bytes verified against cartridge"
    );
}

/// Executes `NsfRegisterTracer` over all 69 extracted retail tracks (`0..69`)
/// for 30 frames each, proving every track initializes and plays within cycle
/// budgets and emits valid `$4000..=$4017` RP2A03 register writes.
#[test]
#[ignore = "needs the user's cartridge in AUDIBLE_ROM"]
fn extracted_retail_nsf_traces_all_69_tracks_within_cycle_budgets() {
    let file = cartridge_file();
    let cart = Cartridge::parse(&file).expect("parses");
    let nsf = audible_importer::retail_assets::extract_nsf(&cart.prg).expect("extracts NSF");
    let mut tracer = audible_audio::NsfRegisterTracer::from_bytes(&nsf).expect("parses NSF");
    assert_eq!(tracer.file().total_songs, 69);

    let mut total_writes = 0usize;
    let mut silent_tracks = Vec::new();
    for track in 0..69u8 {
        let frames = tracer
            .trace_track(track, 30)
            .unwrap_or_else(|err| panic!("track {} failed to trace: {err}", track + 1));
        assert_eq!(frames.len(), 30);
        let mut track_writes = 0usize;
        for writes in &frames {
            assert!(
                writes
                    .iter()
                    .all(|w| audible_audio::ApuWrite::is_apu_register(w.addr)),
                "track {} emitted non-APU register address",
                track + 1
            );
            track_writes += writes.len();
        }
        if track_writes == 0 {
            silent_tracks.push(track + 1);
        }
        total_writes += track_writes;
    }
    assert!(
        silent_tracks.is_empty(),
        "expected every retail NSF track to emit RP2A03 register writes, silent tracks: {silent_tracks:?}"
    );
    assert!(total_writes > 0, "expected RP2A03 writes across 69 tracks");
    eprintln!("69/69 retail NSF tracks emitted valid RP2A03 writes ({total_writes} total)");
}
