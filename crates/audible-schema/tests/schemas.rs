//! The committed Draft 2020-12 schemas: fresh against the spec, valid
//! Draft 2020-12, and equivalent to the kit's runtime parser on generated
//! patches and single mutations of them. The one disagreement allowed is
//! the kit's documented integral-float gap: Draft 2020-12 counts `2.0` as
//! an integer, while documents that disallow floats refuse it.

use audible_schema::{AudibleExt, AudibleSettings, model, schemas, spec};
use kit_diag::SourceMap;
use kit_pack::compose::{DocWire, diff_doc, doc_patch_to_wire, encode_doc, parse_doc_patch};
use kit_pack::error::PatchErrorKind;
use kit_pack::manifest::PackManifest;
use kit_pack::num::FloatPolicy;
use kit_pack::schema::{patch_schema, value_schema};
use kit_pack::testkit::generate::{Gen, Rng};
use kit_settings::Settings;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `cargo run -p audible-schema --bin gen-schemas` rewrites `schemas/`.
#[test]
fn committed_schemas_are_fresh_and_valid_draft_2020_12() {
    let dir = repo().join(schemas::DIR);
    let generated = schemas::generate();
    let on_disk: BTreeSet<String> = std::fs::read_dir(&dir)
        .expect("schemas/ exists")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".schema.json"))
        .collect();
    let want: BTreeSet<String> = generated.iter().map(|(n, _)| n.clone()).collect();
    assert_eq!(want.len(), generated.len(), "two schemas share a file name");
    assert_eq!(on_disk, want, "rerun gen-schemas");
    for (name, schema) in &generated {
        jsonschema::meta::validate(schema).unwrap_or_else(|e| panic!("{name}: {e}"));
        let text = std::fs::read_to_string(dir.join(name)).expect("reads");
        assert!(
            text == schemas::render(schema),
            "{name} is stale; rerun gen-schemas"
        );
    }
}

const KEYS: [&str; 8] = [
    "$add", "$delete", "$replace", "$remove", "cells", "zzz", "0", "99",
];

fn probe(rng: &mut Rng) -> Value {
    let probes = [
        json!(null),
        json!(true),
        json!(-1),
        json!(0),
        json!(7),
        json!(16),
        json!(100),
        json!(256),
        json!(65_536),
        json!(1.5),
        json!(2.0),
        json!("x"),
        json!("ab CD"),
        json!("two_wide"),
        json!([]),
        json!({}),
    ];
    probes[rng.index(probes.len())].clone()
}

/// One random structural or scalar change somewhere in `v`.
fn mutate_json(v: &mut Value, rng: &mut Rng, depth: u32) {
    let descend = depth < 8 && rng.chance(65);
    match v {
        Value::Object(o) if descend && !o.is_empty() => {
            let k = o
                .keys()
                .nth(rng.index(o.len()))
                .cloned()
                .unwrap_or_default();
            if let Some(child) = o.get_mut(&k) {
                return mutate_json(child, rng, depth + 1);
            }
        }
        Value::Array(a) if descend && !a.is_empty() => {
            let i = rng.index(a.len());
            return mutate_json(&mut a[i], rng, depth + 1);
        }
        _ => {}
    }
    match (v, rng.below(5)) {
        (Value::Object(o), 0) if !o.is_empty() => {
            let k = o
                .keys()
                .nth(rng.index(o.len()))
                .cloned()
                .unwrap_or_default();
            o.remove(&k);
        }
        (Value::Object(o), 1 | 2) => {
            o.insert(KEYS[rng.index(KEYS.len())].to_owned(), probe(rng));
        }
        (Value::Array(a), 0) if !a.is_empty() => {
            let i = rng.index(a.len());
            a.push(a[i].clone());
        }
        (Value::Array(a), 1) if !a.is_empty() => {
            a.remove(rng.index(a.len()));
        }
        (v, 3) => {
            let inner = v.take();
            *v = match rng.below(3) {
                0 => json!({ "$replace": inner }),
                1 => json!([inner]),
                _ => json!({ "$delete": true }),
            };
        }
        (v, _) => *v = probe(rng),
    }
}

#[derive(Debug, Default)]
struct Tally {
    valid: usize,
    invalid: usize,
    integral_floats: usize,
}

#[test]
fn runtime_parser_and_json_schema_agree() {
    let pack = spec::pack_spec();
    let caps = BTreeSet::new();
    let validators: BTreeMap<&String, jsonschema::Validator> = pack
        .docs
        .iter()
        .map(|(name, doc)| {
            (
                name,
                jsonschema::draft202012::new(&patch_schema(doc, &caps)).expect("compiles"),
            )
        })
        .collect();
    let (mut generated, mut mutants) = (Tally::default(), Tally::default());
    for seed in 0..600u64 {
        let mut g = Gen {
            rng: Rng::new(seed),
            floats: FloatPolicy::Disallow,
            caps: &caps,
        };
        let mut rng = Rng::new(seed.wrapping_mul(31));
        for (name, doc) in &pack.docs {
            let base = g.node(&doc.root);
            let x = g.mutate(&doc.root, &base);
            let Some(p) = diff_doc(doc, &base, &x, &caps).expect("diffs") else {
                continue;
            };
            let DocWire::File(patch) = doc_patch_to_wire(doc, &p) else {
                unreachable!("file layout")
            };
            let mut cases = vec![(patch.clone(), true)];
            for _ in 0..6 {
                let mut m = patch.clone();
                mutate_json(&mut m, &mut rng, 0);
                cases.push((m, false));
            }
            for (json, from_differ) in cases {
                let tally = if from_differ {
                    &mut generated
                } else {
                    &mut mutants
                };
                let runtime =
                    parse_doc_patch(doc, &DocWire::File(json.clone()), &caps).map_err(|e| e.kind);
                match (runtime, validators[name].is_valid(&json)) {
                    (Ok(_), true) => tally.valid += 1,
                    (Err(_), false) => tally.invalid += 1,
                    (Err(kind), true) => {
                        assert!(
                            matches!(kind, PatchErrorKind::IntegralFloat),
                            "{name}: schema accepts, runtime refuses {kind:?}:\n{json}"
                        );
                        tally.integral_floats += 1;
                    }
                    (Ok(_), false) => {
                        let err = validators[name]
                            .iter_errors(&json)
                            .next()
                            .map(|e| e.to_string());
                        panic!("{name}: runtime accepts, schema refuses ({err:?}):\n{json}");
                    }
                }
            }
        }
    }
    println!("generated {generated:?}\nmutants {mutants:?}");
    assert!(
        generated.valid > 1200 && generated.invalid == 0,
        "{generated:?}"
    );
    assert!(
        mutants.valid > 1000 && mutants.invalid > 5000,
        "{mutants:?}"
    );
}

#[test]
fn generated_and_sandbox_documents_validate_against_their_value_schemas() {
    let pack = spec::pack_spec();
    let caps = BTreeSet::new();
    let validators: BTreeMap<&String, jsonschema::Validator> = pack
        .docs
        .iter()
        .map(|(name, doc)| {
            (
                name,
                jsonschema::draft202012::new(&value_schema(doc)).expect("compiles"),
            )
        })
        .collect();
    for seed in 0..100u64 {
        let mut g = Gen {
            rng: Rng::new(seed),
            floats: FloatPolicy::Disallow,
            caps: &caps,
        };
        for (name, doc) in &pack.docs {
            let DocWire::File(v) = encode_doc(doc, &g.node(&doc.root)) else {
                unreachable!("file layout")
            };
            assert!(validators[name].is_valid(&v), "{name}: {v}");
        }
    }
    for file in model::FILES {
        let text = std::fs::read_to_string(repo().join("packs/sandbox").join(file)).expect("reads");
        let v: Value = serde_json::from_str(&text).expect("json");
        let errors: Vec<String> = validators[&model::doc_name(file).to_owned()]
            .iter_errors(&v)
            .map(|e| e.to_string())
            .collect();
        assert!(errors.is_empty(), "{file}: {errors:?}");
    }
}

fn committed(name: &str) -> jsonschema::Validator {
    let text = std::fs::read_to_string(repo().join(schemas::DIR).join(name)).expect("reads");
    jsonschema::draft202012::new(&serde_json::from_str(&text).expect("json")).expect("compiles")
}

/// `mod.json`: the committed schema accepts what the kit's manifest decoder
/// accepts (the sandbox's own file and an overlay's) and refuses what it
/// refuses, an unknown member of Audible's block included.
#[test]
fn the_manifest_schema_agrees_with_the_decoder() {
    let schema = committed(schemas::MANIFEST);
    let decodes = |v: &Value| {
        let mut sources = SourceMap::new();
        let text = serde_json::to_vec(v).expect("json");
        let (file, node) = sources.parse("mem", "mod.json", text).expect("parses");
        PackManifest::<AudibleExt>::from_node(file, &node).is_ok()
    };
    let sandbox: Value = serde_json::from_str(
        &std::fs::read_to_string(repo().join("packs/sandbox/mod.json")).expect("reads"),
    )
    .expect("json");
    let overlay = json!({"schema_version": 1, "id": "art", "name": "Art", "version": "0.1.0", "kind": "overlay", "game": {"audible": {}}});
    let mut unknown = overlay.clone();
    unknown["game"]["audible"]["start_week"] = json!(3);
    let mut positional = overlay.clone();
    positional["game"]["audible"] = json!([]);
    let mut bad_kind = overlay.clone();
    bad_kind["kind"] = json!("addon");
    for (v, ok) in [
        (sandbox, true),
        (overlay, true),
        (unknown, false),
        (bad_kind, false),
        (positional, false),
    ] {
        assert_eq!(decodes(&v), ok, "decoder: {v}");
        assert_eq!(schema.is_valid(&v), ok, "schema: {v}");
    }
}

/// Serde only checks the wire type of the version. The kit decides
/// whether the settings can be used, including old and future versions.
#[test]
fn the_settings_schema_agrees_with_the_decoder() {
    let schema = committed(schemas::SETTINGS);
    let default = serde_json::to_value(Settings::<AudibleSettings>::default()).expect("json");
    let mut unknown = default.clone();
    unknown["game"] = json!({"volume": 80});
    let temp = tempfile::tempdir().unwrap();
    let context = kit_settings::MigrationContext::default();
    let version = |version| {
        let mut v = default.clone();
        v["format_version"] = json!(version);
        v
    };
    let mut positional_game = default.clone();
    positional_game["game"] = json!([]);
    let mut positional_mods = default.clone();
    positional_mods["mods"] = json!([]);
    let mut positional_entry = default.clone();
    positional_entry["mods"]["entries"] = json!([["art", true]]);
    // A readable future file supplies settings but stays locked. A bad
    // game block causes the kit to use defaults and preserve the bad file.
    let cases = [
        (default.clone(), true, true, true),
        (unknown, false, false, true),
        // Serde accepts positional structs. Both the published schema
        // and the settings loader require named JSON object members.
        (positional_game, true, false, true),
        (positional_mods, true, false, true),
        (positional_entry, true, false, true),
        (version(0), true, false, false),
        (version(2), true, true, false),
    ];
    for (n, (v, decodes, from_file, writable)) in cases.into_iter().enumerate() {
        let path = temp.path().join(format!("{n}.json"));
        std::fs::write(&path, serde_json::to_vec(&v).unwrap()).unwrap();
        let parsed = serde_json::from_value::<Settings<AudibleSettings>>(v.clone());
        assert_eq!(parsed.is_ok(), decodes, "decoder: {v}");
        let loaded = kit_settings::load::<AudibleSettings>(&path, &context);
        assert_eq!(loaded.from_file, from_file, "settings source: {v}");
        let can_write = matches!(loaded.persistence, kit_settings::Persistence::Writable(_));
        assert_eq!(can_write, writable, "persistence: {v}");
        assert_eq!(
            schema.is_valid(&v),
            loaded.from_file && can_write,
            "schema: {v}"
        );
    }
}
