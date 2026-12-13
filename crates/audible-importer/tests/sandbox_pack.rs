//! `packs/sandbox/`: freshness against its generator, mounting through
//! the kit, overlays editing it, and where saves go.

mod common;

use audible_importer::pack;
use audible_schema::chr;
use audible_schema::ext::{PRESENTATION, chr_sheet};
use audible_schema::model::{self, Game};
use audible_schema::rating::Rating;
use audible_schema::spec;
use common::{docs, json_file, mount_dirs, overlay, sandbox, sandbox_dir};
use kit_pack::compose::{DocWire, decode_doc, diff_doc, doc_patch_to_wire};
use kit_pack::saves::{SaveScope, save_plan};
use kit_pack::source::RelPath;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;

/// Every file below `dir`, by pack path.
fn tree(dir: &Path) -> BTreeSet<String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).expect("lists") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).expect("below root");
                out.insert(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(dir, dir, &mut out);
    out
}

/// `AUDIBLE_BLESS=1` rewrites the committed pack from the generator;
/// otherwise every document must match byte for byte and every sheet
/// pixel for pixel (PNG compression may differ between encoder versions).
#[test]
fn the_committed_sandbox_is_what_the_generator_writes() {
    let files =
        pack::files(&sandbox::manifest(), &sandbox::league(), &sandbox::chr()).expect("files");
    let dir = sandbox_dir();
    if std::env::var_os("AUDIBLE_BLESS").is_some() {
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("clears the old pack");
        }
        pack::write(&dir, &files).expect("writes");
    }
    let want: BTreeSet<String> = files.iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(
        tree(&dir),
        want,
        "packs/sandbox holds other files; rerun with AUDIBLE_BLESS=1"
    );
    for (path, bytes) in &files {
        let on_disk = std::fs::read(dir.join(path)).expect("reads");
        if path.ends_with(".png") {
            assert_eq!(
                chr::decode_sheet(&on_disk).expect("a sheet"),
                chr::decode_sheet(bytes).expect("a sheet"),
                "{path} is stale; rerun with AUDIBLE_BLESS=1"
            );
        } else {
            assert!(
                on_disk == *bytes,
                "{path} is stale; rerun with AUDIBLE_BLESS=1"
            );
        }
    }
}

#[test]
fn the_sandbox_mounts_through_the_kit_and_reads_back_as_generated() {
    let mounted = mount_dirs(&[&sandbox_dir()]).expect("mounts");
    assert_eq!(mounted.league, sandbox::league());
    let l = &mounted.league;
    assert_eq!(l.rosters.iter().map(|r| r.0.len()).sum::<usize>(), 840);
    assert_eq!(l.schedule.iter().map(Vec::len).sum::<usize>(), 224);
    assert!(
        audible_importer::retail::deviations(l).is_empty(),
        "the sandbox keeps the retail shape"
    );
    let plan = save_plan(&mounted.content, &PRESENTATION);
    assert!(
        matches!(plan.scope, SaveScope::Profile { .. }),
        "a sandbox root never shares vanilla saves"
    );
}

/// The patch an overlay needs to turn `before` into `after` for `file`,
/// produced by the kit's own differ.
fn kit_diff(file: &str, before: &Value, after: &Value) -> Value {
    let pack = spec::pack_spec();
    let doc = &pack.docs[model::doc_name(file)];
    let node = |v: &Value| decode_doc(doc, &DocWire::File(v.clone())).expect("decodes");
    let diff = diff_doc(doc, &node(before), &node(after), &BTreeSet::new())
        .expect("diffs")
        .expect("differs");
    match doc_patch_to_wire(doc, &diff) {
        DocWire::File(v) => v,
        DocWire::Dir(_) => unreachable!("one file per document"),
    }
}

/// A data overlay edits a player rating, a playbook slot, a uniform color
/// and a schedule matchup with hand-written patches; the composed league
/// carries every edit, the kit's differ writes the same patches, and the
/// overlay moves saves to its own profile.
#[test]
fn a_data_overlay_composes_over_the_sandbox() {
    let before = sandbox::league();
    let mut after = before.clone();
    after.rosters[3].0[0].profile.max_speed = Rating::from_value(100).expect("on the ladder");
    let play = (before.playbooks[5][2] + 1) % 8;
    after.playbooks[5][2] = play;
    after.teams[7].uniform.home.jersey = 0x2A;
    let game = before.schedule[0][0];
    after.schedule[0][0] = Game {
        away: game.home,
        home: game.away,
    };
    let patches = [
        (model::ROSTERS, json!({"3": {"0": {"max_speed": 100}}})),
        (model::PLAYBOOKS, json!({"5": {"2": play}})),
        (
            model::TEAMS,
            json!({"7": {"uniform": {"home": {"jersey": 0x2A}}}}),
        ),
        (
            model::SCHEDULE,
            json!({"0": {"0": {"away": game.home, "home": game.away}}}),
        ),
    ];
    let (b, a) = (docs(&before), docs(&after));
    for (file, p) in &patches {
        assert_eq!(&kit_diff(file, &b[file], &a[file]), p, "{file}");
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let edit = tmp.path().join("edit");
    let files: Vec<(String, Vec<u8>)> = patches
        .iter()
        .map(|(f, p)| (format!("patches/{f}"), json_file(p)))
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
    overlay(&edit, "edit", &refs);
    let mounted = mount_dirs(&[&sandbox_dir(), &edit]).expect("mounts");
    assert_eq!(mounted.league, after);
    let plan = save_plan(&mounted.content, &PRESENTATION);
    assert!(plan.affecting.iter().any(|(id, _)| id.as_str() == "edit"));
    assert!(plan.art_only.is_empty());
    assert!(matches!(plan.scope, SaveScope::Profile { .. }));
}

/// An overlay that only replaces a CHR sheet is art-only: it wins the
/// asset, leaves the league alone and adds no save cause of its own (the
/// sandbox root still isolates saves; a base root keeps them vanilla, see
/// `synthetic_cartridge.rs`).
#[test]
fn an_art_overlay_replaces_a_sheet_and_is_art_only() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let art = tmp.path().join("art");
    let mut bank = sandbox::chr()[..chr::BANK].to_vec();
    bank.iter_mut().for_each(|b| *b = !*b);
    overlay(
        &art,
        "art",
        &[(
            "assets/chr/bank_00.png",
            chr::encode_sheet(&bank).expect("sheet"),
        )],
    );
    let mounted = mount_dirs(&[&sandbox_dir(), &art]).expect("mounts");
    assert_eq!(mounted.league, sandbox::league());
    assert_eq!(&mounted.chr[..chr::BANK], bank.as_slice());
    assert_eq!(&mounted.chr[chr::BANK..], &sandbox::chr()[chr::BANK..]);
    let sheet = RelPath::parse(&chr_sheet(0)).expect("path");
    assert_eq!(mounted.content.assets[&sheet].layer, 1);
    assert_eq!(mounted.content.assets[&sheet].pack.as_str(), "art");
    let plan = save_plan(&mounted.content, &PRESENTATION);
    assert_eq!(
        plan.art_only.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
        ["art"]
    );
    assert!(plan.affecting.iter().all(|(id, _)| id.as_str() != "art"));
}

/// Overlays the kit or the league rules refuse, each with its location:
/// the kit's refusals (a value off its ladder, range or character set, a
/// read-only field, a dangling reference, a table's row count) name the
/// overlay's patch file; Audible's post-merge rules name the composed
/// document and pointer they read, which every layer contributed to.
#[test]
fn bad_overlays_report_their_patch_locations() {
    let league = sandbox::league();
    // A fifteenth game in week 0, as the kit's differ writes it.
    let mut crowded = league.clone();
    let extra = crowded.schedule[3][0];
    crowded.schedule[0].push(extra);
    let fifteen = kit_diff(
        model::SCHEDULE,
        &docs(&league)[model::SCHEDULE],
        &docs(&crowded)[model::SCHEDULE],
    );
    // Week 1's game 1 given game 0's away team.
    let week = &league.schedule[1];
    let twice = week[0].away;
    let mut cases: Vec<(&str, &str, Value, Vec<String>)> = vec![
        (
            "lowercase-last",
            model::ROSTERS,
            json!({"2": {"5": {"last_name": "Quill"}}}),
            vec![
                "OutsideCharset('u') at `/2/5/last_name`".into(),
                "lowercase-last/patches/rosters.json".into(),
            ],
        ),
        (
            "fifteen-games",
            model::SCHEDULE,
            fifteen,
            vec![
                "the table has 15 rows, not 0 to 14 at `/0`".into(),
                "fifteen-games/patches/schedule.json".into(),
            ],
        ),
        (
            "double-booked",
            model::SCHEDULE,
            json!({"1": {"1": {"away": twice}}}),
            vec![format!(
                "team {twice} already plays game 0 of week 1 at `/1/1/away`"
            )],
        ),
    ];
    let fixed: [(&str, &str, Value, &str); 6] = [
        (
            "off-ladder",
            model::ROSTERS,
            json!({"0": {"0": {"max_speed": 99}}}),
            "patches/rosters.json",
        ),
        (
            "read-only",
            model::TEAMS,
            json!({"0": {"base_formation": "four_wide"}}),
            "patches/teams.json",
        ),
        (
            "dangling",
            model::SCHEDULE,
            json!({"0": {"0": {"home": 28}}}),
            "patches/schedule.json",
        ),
        (
            "bad-palette",
            model::TEAMS,
            json!({"1": {"uniform": {"away": {"jersey": 64}}}}),
            "patches/teams.json",
        ),
        (
            "long-name",
            model::ROSTERS,
            json!({"2": {"5": {"first_name": "abcdefgh", "last_name": "ABCDEFGHIJ"}}}),
            "first and last together allow 16 at `/2/5`",
        ),
        (
            "self-game",
            model::SCHEDULE,
            json!({"1": {"0": {"away": 4, "home": 4}}}),
            "team 4 plays itself at `/1/0`",
        ),
    ];
    cases.extend(
        fixed
            .into_iter()
            .map(|(id, file, p, needle)| (id, file, p, vec![needle.to_owned()])),
    );
    let tmp = tempfile::tempdir().expect("tempdir");
    for (id, file, p, needles) in cases {
        let dir = tmp.path().join(id);
        overlay(&dir, id, &[(&format!("patches/{file}"), json_file(&p))]);
        let root = sandbox_dir();
        for loader in [mount_dirs, common::load_dirs] {
            let err = loader(&[&root, &dir]).expect_err(id);
            for needle in &needles {
                assert!(err.contains(needle), "{id}: {needle:?} in {err}");
            }
        }
    }
}

/// Compare the typed rules with each entry point. The problem and
/// logical path must be identical. Mounted problems must also name the
/// right pack and the token in the file that supplied the value.
fn rule_locations(
    root: &Path,
    overlay: &Path,
    league: &audible_schema::League,
    from_patch: bool,
    pointers: &[&str],
) {
    use audible_schema::{mount, rules};
    use kit_diag::SourceMap;
    use kit_pack::constraints::Violation;
    use kit_pack::loader::LoadOptions;
    use kit_pack::report::{KitPackErrorKind, pointer_of};

    let expected = rules::check(league);
    assert_eq!(expected.len(), pointers.len());
    assert_eq!(
        expected
            .iter()
            .map(|finding| finding.pointer.to_string())
            .collect::<BTreeSet<_>>(),
        pointers.iter().map(|p| p.to_string()).collect()
    );
    for loader in [mount::load, mount::check_and_load] {
        let mut sources = SourceMap::new();
        let base = mount::open_dir(root, &mut sources).unwrap();
        let patch = mount::open_dir(overlay, &mut sources).unwrap();
        let err = loader(&[&base, &patch], &LoadOptions::default(), &mut sources)
            .expect_err("broken pack");
        let mount::MountError::Kit(report) = err else {
            panic!("expected kit rule failures, got {err:?}")
        };
        assert_eq!(report.errors.len(), expected.len(), "{report:?}");
        for finding in &expected {
            let path = if from_patch {
                format!("patches/{}", finding.file)
            } else {
                finding.file.to_owned()
            };
            let error = report
                .errors
                .iter()
                .find(|e| {
                    matches!(&*e.kind,
                        KitPackErrorKind::Constraint(Violation::Rule{at,message})
                        if message == &finding.message && pointer_of(at) == finding.pointer
                    )
                })
                .unwrap_or_else(|| panic!("{finding}: {report:?}"));
            assert_eq!(
                error.pack.as_ref().map(kit_pack::PackId::as_str),
                from_patch.then_some("broken")
            );
            let location = error.at.as_ref().expect("source location");
            let file = sources.file(location.file).expect("a real file");
            assert_eq!(file.path, path);
            assert_eq!(location.pointer, finding.pointer);
        }
    }
}

#[test]
fn checking_a_valid_pack_keeps_caller_rules_and_visits_each_document_once() {
    use audible_schema::mount;
    use kit_diag::SourceMap;
    use kit_pack::loader::{Finding, LoadOptions, Rule, RuleCx};
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Default)]
    struct Seen(Mutex<Vec<String>>);
    impl Rule for Seen {
        fn check(&self, cx: &RuleCx<'_>) -> Vec<Finding> {
            self.0.lock().unwrap().push(cx.spec.into());
            Vec::new()
        }
    }
    for loader in [mount::load, mount::check_and_load] {
        let mut sources = SourceMap::new();
        let base = mount::open_dir(&sandbox_dir(), &mut sources).unwrap();
        let seen = Arc::new(Seen::default());
        let mut options = LoadOptions::default();
        options.rules.push(seen.clone());
        let mounted = loader(&[&base], &options, &mut sources).unwrap();
        assert_eq!(mounted.league, sandbox::league());
        let mut visits = seen.0.lock().unwrap().clone();
        visits.sort();
        let mut expected = model::FILES.map(model::doc_name);
        expected.sort();
        assert_eq!(visits, expected);
        assert!(sources.parse_counts().values().all(|count| *count == 1));
    }
}

/// Check per-document rules in both the offline and direct mount paths.
#[test]
fn league_rule_errors_name_the_patch_and_value_that_need_editing() {
    let base = sandbox::league();
    let mut broken = base.clone();
    broken.rosters[3].0[9].profile.last_name = ".BALL".into();
    broken.rosters[2].0[5].profile.first_name = "abcdefgh".into();
    broken.rosters[2].0[5].profile.last_name = "ABCDEFGHI".into();
    broken.all_stars[1][0].slot = 2;
    broken.plays.menu[0][2].name = "SLOT ".into();
    broken.schedule[0][3].away = broken.schedule[0][3].home;
    broken.schedule[1][2].home = broken.schedule[1][0].away;
    let temp = tempfile::tempdir().unwrap();
    let root = sandbox_dir();
    let dir = temp.path().join("broken");
    let from = docs(&base);
    let to = docs(&broken);
    let files = [
        model::ROSTERS,
        model::ALL_STARS,
        model::PLAYS,
        model::SCHEDULE,
    ];
    let paths = files.map(|file| format!("patches/{file}"));
    let patches = files
        .iter()
        .zip(&paths)
        .map(|(&file, path)| {
            (
                path.as_str(),
                json_file(&kit_diff(file, &from[file], &to[file])),
            )
        })
        .collect::<Vec<_>>();
    overlay(&dir, "broken", &patches);
    rule_locations(
        &root,
        &dir,
        &broken,
        true,
        &[
            "/2/5",
            "/3/9/last_name",
            "/menu/0/2/name",
            "/1/0/slot",
            "/0/3",
            "/1/2/home",
        ],
    );
}

/// Only a root can add script IDs. An overlay editing a different play
/// in the same file must never be blamed for these invalid keys.
#[test]
fn league_rule_errors_on_script_ids_name_the_root_even_under_an_overlay() {
    use audible_schema::model::ScriptEntry;
    let mut broken = sandbox::league();
    broken.plays.defense_scripts.insert(
        300,
        ScriptEntry {
            cartridge_scripts: None,
        },
    );
    broken.plays.offense_scripts.insert(
        301,
        ScriptEntry {
            cartridge_scripts: None,
        },
    );
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("broken");
    let files = pack::files(&sandbox::manifest(), &broken, &sandbox::chr()).unwrap();
    pack::write(&root, &files).unwrap();
    let patch = temp.path().join("rename");
    overlay(
        &patch,
        "rename",
        &[(
            "patches/plays.json",
            json_file(&json!({"menu":{"1":{"1":{"name":"WIDE"}}}})),
        )],
    );
    rule_locations(
        &root,
        &patch,
        &broken,
        false,
        &["/defense_scripts/300", "/offense_scripts/301"],
    );
}

/// The rules the kit's type model cannot express, each refusing a league
/// that breaks it.
#[test]
fn league_rules_refuse_what_the_type_model_cannot_express() {
    use audible_schema::League;
    use audible_schema::model::ScriptEntry;
    use audible_schema::rules;
    let base = sandbox::league();
    type Damage = fn(&mut League);
    let breaks: [(&str, Damage); 5] = [
        ("bytes", |l| {
            for p in l.rosters.iter_mut().flat_map(|r| r.0.iter_mut()) {
                p.profile.first_name = "abcdefg".into();
                p.profile.last_name = "ABCDEFGHI".into();
            }
        }),
        ("ends with a space", |l| {
            l.plays.menu[0][0].name = "SLOT ".into()
        }),
        ("class", |l| l.all_stars[0][0].slot = 2),
        ("already plays", |l| {
            l.schedule[0][1].away = l.schedule[0][0].away
        }),
        ("255", |l| {
            l.plays.defense_scripts.insert(
                300,
                ScriptEntry {
                    cartridge_scripts: None,
                },
            );
        }),
    ];
    assert!(rules::check(&base).is_empty());
    for (needle, damage) in breaks {
        let mut l = base.clone();
        damage(&mut l);
        let found: Vec<String> = rules::check(&l).iter().map(ToString::to_string).collect();
        assert!(
            found.iter().any(|f| f.contains(needle)),
            "{needle}: {found:?}"
        );
    }
}

/// A root pack whose table is short of its count: the kit's row counts
/// refuse it (no overlay moved the count, so none is blamed), as they
/// refuse an overlay that adds a row past one.
#[test]
fn a_root_holds_every_table_to_its_count() {
    use audible_schema::League;
    type Damage = fn(&mut League);
    let cases: [(&str, Damage, &str); 4] = [
        (
            "weeks",
            |l| {
                l.schedule.pop();
            },
            "the table has 16 rows, not 17",
        ),
        (
            "options",
            |l| {
                l.plays.menu[0].pop();
            },
            "the table has 7 rows, not 8",
        ),
        (
            "slots",
            |l| {
                l.rosters[0].0.pop();
            },
            "the table has 29 rows, not 30",
        ),
        (
            "all-stars",
            |l| {
                l.all_stars[1].pop();
            },
            "the table has 29 rows, not 30",
        ),
    ];
    let tmp = tempfile::tempdir().expect("tempdir");
    for (id, damage, needle) in cases {
        let mut league = sandbox::league();
        damage(&mut league);
        let files = pack::files(&sandbox::manifest(), &league, &sandbox::chr()).expect("files");
        let dir = tmp.path().join(id);
        pack::write(&dir, &files).expect("writes");
        for loader in [mount_dirs, common::load_dirs] {
            let err = loader(&[&dir]).expect_err(id);
            assert!(err.contains(needle), "{id}: {needle:?} in {err}");
        }
    }
}

/// A patch can cross the joint budget even though every individual name
/// fits its own slot. A smaller edit in a later pack must not take blame.
#[test]
fn the_name_heap_counts_both_names_and_one_jersey_byte_in_each_slot() {
    use audible_schema::rules::NAME_HEAP_BYTES;
    let mut full = sandbox::league();
    let slots = full.rosters.iter().map(|r| r.0.len()).sum::<usize>();
    let (width, extra) = (
        (NAME_HEAP_BYTES - slots) / slots,
        (NAME_HEAP_BYTES - slots) % slots,
    );
    for (i, p) in full.rosters.iter_mut().flat_map(|r| &mut r.0).enumerate() {
        // The jersey byte also counts for a player without a first name.
        let first = if i == 0 { 0 } else { 4 };
        p.profile.first_name = "a".repeat(first);
        p.profile.last_name = "A".repeat(width - first + usize::from(i < extra));
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("full");
    let files = pack::files(&sandbox::manifest(), &full, &sandbox::chr()).unwrap();
    pack::write(&root, &files).unwrap();
    let add = |id: &str, changes: Value| {
        let path = tmp.path().join(id);
        overlay(&path, id, &[("patches/rosters.json", json_file(&changes))]);
        path
    };
    let over = add("over", json!({"0":{"1":{"first_name":"aaaaaa"}}}));
    let trim = add("trim", json!({"0":{"2":{"first_name":"aaa"}}}));
    let short = full.rosters[0].0[0].profile.last_name.clone();
    let longer = add(
        "longer",
        json!({"0":{"0":{"last_name":format!("{short}B")}}}),
    );
    for loader in [mount_dirs, common::load_dirs] {
        assert_eq!(loader(&[&root]).unwrap().league, full);
        let err = loader(&[&root, &longer]).expect_err("one extra last-name byte");
        assert!(err.contains("longer/patches/rosters.json"), "{err}");
        let corrected = loader(&[&root, &longer, &trim]).unwrap();
        assert_eq!(
            corrected.league.rosters[0].0[0].profile.last_name,
            format!("{short}B")
        );
        for (stack, excess) in [
            (vec![root.as_path(), &over], 2),
            (vec![root.as_path(), &over, &trim], 1),
        ] {
            let err = loader(&stack).expect_err("name heap must be within its limit");
            assert!(err.contains("over/patches/rosters.json"), "{err}");
            assert!(
                err.contains(&format!(
                    "needs {} bytes, over its {NAME_HEAP_BYTES}",
                    NAME_HEAP_BYTES + excess
                )),
                "{err}"
            );
        }
    }
}
