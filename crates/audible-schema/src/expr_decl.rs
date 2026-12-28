//! Declarative pack hook and coroutine script specifications parsed from
//! `rules/*.json` and validated at mount time.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use crate::finding::Finding as SchemaFinding;
use crate::spec::RULES_DIR;
use kit_diag::JsonPointer;
use kit_expr::{CompileLimits, HostRegistry, Program, Signature, ValTy, compile};
use kit_pack::error::Seg;
use kit_pack::key::Key;
use kit_pack::loader::{AssetFile, Content, Finding as PackFinding};
use kit_pack::manifest::{PackId, PackKind};
use kit_pack::node::Node;
use kit_pack::source::RelPath;
use serde_json::Value;

/// Supported WASM replaceable subsystem slot for CPU offensive play calling.
pub const SLOT_WASM_CPU_PLAYCALL: &str = "match.cpu_playcall";
/// Default WASM call fuel budget when omitted in `wasm_providers`.
pub const DEFAULT_WASM_CALL_FUEL: u64 = 50_000;
/// Maximum raw `.wasm` binary size loaded from a pack (2 MiB, matching `kit-wasm`).
pub const MAX_WASM_MODULE_BYTES: usize = 2 * 1024 * 1024;

/// Validated declarative WASM subsystem provider sourced from `rules/*.json`
/// and paired with its owning pack's `.wasm` module bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredWasmProvider {
    /// Load-order layer owning both the declaration and the `.wasm` asset.
    pub layer: usize,
    /// Pack identifier owning both the declaration and the `.wasm` asset.
    pub pack: PackId,
    /// Target replaceable provider slot (currently [`SLOT_WASM_CPU_PLAYCALL`]).
    pub slot: String,
    /// Pack-relative path of the `.wasm` asset (e.g. `"wasm/cpu_playcall.wasm"`).
    pub module_path: String,
    /// Exported WASM function name (defaults to `"choose_play"`).
    pub export: String,
    /// Per-call fuel budget enforced by `kit-wasm`.
    pub max_fuel: u64,
    /// Raw validated `.wasm` binary bytes owned by [`Self::pack`].
    pub wasm_bytes: Arc<[u8]>,
}

/// Declarative command emitted by a pack hook defined in `rules/*.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclaredCommand {
    /// No-op command (valid in `observe` and `register` phases).
    None,
    /// Set or clear a `<pack_id>:<name>` flag.
    SetFlag {
        /// Namespaced state key.
        key: String,
        /// Flag value.
        flag: bool,
    },
    /// Set a `<pack_id>:<name>` signed integer counter.
    SetVar {
        /// Namespaced state key.
        key: String,
        /// Counter value.
        value: i64,
    },
    /// Display a non-intrusive mod banner overlay.
    EmitBanner {
        /// Banner headline.
        title: String,
        /// Banner detail line.
        detail: String,
        /// Display duration in unpaused 60 Hz ticks.
        ticks: u16,
    },
    /// Queue a named one-shot SFX cue.
    PlaySfx {
        /// Canonical SFX cue name (e.g. `"crowd_cheer"`, `"first_down"`).
        sfx: String,
    },
    /// Award bonus points to `"away"` or `"home"`.
    AwardBonusPoints {
        /// Side name (`"away"` or `"home"`).
        side: String,
        /// Points to award (`0..=100`).
        points: u16,
    },
}

/// Validated declarative hook registration sourced from a pack's `rules/*.json`.
#[derive(Debug, Clone)]
pub struct DeclaredHook {
    /// Load-order layer owning this hook declaration.
    pub layer: usize,
    /// Pack identifier owning this hook declaration.
    pub pack: PackId,
    /// Unique handler identifier (map key in `"hooks"`).
    pub id: String,
    /// Hook point identifier (`"match.on_play_start"`, `"match.on_snap"`,
    /// `"match.on_play_end"`, or `"match.on_score"`).
    pub hook: String,
    /// Execution phase (`"observe"`, `"before"`, `"replace"`, `"after"`, or `"register"`).
    pub phase: String,
    /// Deterministic priority within the phase (higher runs first).
    pub priority: i32,
    /// Optional compiled `kit-expr` boolean predicate gating execution.
    pub when: Option<Program>,
    /// Command to emit when triggered.
    pub command: DeclaredCommand,
}

/// One step inside a declarative pack coroutine script in `rules/*.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclaredScriptStep {
    /// Suspend until a named match signal arrives (payload discarded).
    WaitSignal {
        /// Signal name (e.g. `"match.on_snap"`).
        signal: String,
    },
    /// Suspend for `ticks` scheduler ticks.
    WaitTicks {
        /// Tick count (`1..=600`).
        ticks: u32,
    },
    /// Write a `<pack_id>:<name>` flag.
    WriteFlag {
        /// Namespaced state key.
        key: String,
        /// Flag value.
        flag: bool,
    },
    /// Write a `<pack_id>:<name>` counter variable.
    WriteVar {
        /// Namespaced state key.
        key: String,
        /// Counter value.
        value: i64,
    },
    /// Emit a non-intrusive mod banner.
    EmitBanner {
        /// Banner headline.
        title: String,
        /// Banner detail line.
        detail: String,
        /// Display duration in unpaused ticks.
        ticks: u16,
    },
    /// Play a named one-shot SFX cue.
    PlaySfx {
        /// Canonical SFX cue name.
        sfx: String,
    },
    /// Award bonus points to `"away"` or `"home"`.
    AwardBonusPoints {
        /// Side name (`"away"` or `"home"`).
        side: String,
        /// Bonus points (`0..=100`).
        points: u16,
    },
}

/// Validated declarative coroutine script sourced from a pack's `rules/*.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredScript {
    /// Load-order layer owning this script declaration.
    pub layer: usize,
    /// Pack identifier owning this script declaration.
    pub pack: PackId,
    /// Script identifier (map key in `"scripts"`).
    pub id: String,
    /// Ordered steps lowered into a `kit_script::ScriptProgram`.
    pub steps: Vec<DeclaredScriptStep>,
}

/// All declared schema field names on a `rules/*.json` hook entry.
pub(crate) const HOOK_ROW_FIELDS: &[&str] = &[
    "hook", "phase", "priority", "when", "command", "key", "flag", "value", "title", "detail",
    "ticks", "sfx", "side", "points",
];

/// All declared schema field names on a `rules/*.json` script entry.
pub(crate) const SCRIPT_ROW_FIELDS: &[&str] = &["steps"];

/// All declared schema field names on a `rules/*.json` WASM provider entry.
pub(crate) const WASM_PROVIDER_ROW_FIELDS: &[&str] = &["module", "export", "max_fuel"];

/// Intermediate unowned WASM provider spec parsed from one `rules/*.json` row.
#[derive(Debug, Clone)]
pub(crate) struct RawWasmProviderSpec {
    pub(crate) module_path: String,
    pub(crate) export: String,
    pub(crate) max_fuel: u64,
    pub(crate) field_names: Vec<String>,
    pub(crate) canonical_bytes: Vec<u8>,
}

/// Intermediate unowned hook spec parsed from one `rules/*.json` row.
#[derive(Debug, Clone)]
pub(crate) struct RawHookSpec {
    pub(crate) hook: String,
    pub(crate) phase: String,
    pub(crate) priority: i32,
    pub(crate) when_src: Option<String>,
    pub(crate) command: DeclaredCommand,
    pub(crate) field_names: Vec<String>,
    pub(crate) canonical_bytes: Vec<u8>,
}

/// Intermediate unowned script spec parsed from one `rules/*.json` row.
#[derive(Debug, Clone)]
pub(crate) struct RawScriptSpec {
    pub(crate) steps: Vec<DeclaredScriptStep>,
    pub(crate) field_names: Vec<String>,
    pub(crate) canonical_bytes: Vec<u8>,
}

/// Returns the typed `kit-expr` predicate [`Signature`] for a hook point's
/// `when` clause in the given execution `phase`.
///
/// [`HookPhase::Register`] (`"register"`) runs at mount/startup before any
/// match event exists, so it uses a zero-parameter boolean signature.
#[must_use]
pub fn hook_when_signature(hook: &str, phase: &str) -> Signature {
    if phase == "register" {
        return Signature::new(ValTy::Bool);
    }
    match hook {
        "match.on_play_start" => Signature::new(ValTy::Bool)
            .param("down", ValTy::Int)
            .param("yards_to_go", ValTy::Int)
            .param("play_slot", ValTy::Int)
            .param("play_guessed", ValTy::Bool),
        "match.on_snap" => Signature::new(ValTy::Bool)
            .param("play_slot", ValTy::Int)
            .param("is_pass", ValTy::Bool)
            .param("play_guessed", ValTy::Bool),
        "match.on_play_end" => Signature::new(ValTy::Bool)
            .param("gain", ValTy::Int)
            .param("first_down", ValTy::Bool)
            .param("turnover", ValTy::Bool)
            .param("incomplete", ValTy::Bool)
            .param("sack", ValTy::Bool),
        "match.on_score" => Signature::new(ValTy::Bool)
            .param("points", ValTy::Int)
            .param("away_score", ValTy::Int)
            .param("home_score", ValTy::Int),
        _ => Signature::new(ValTy::Bool),
    }
}

fn str_field<'a>(row: &'a BTreeMap<String, Node>, name: &str) -> Option<&'a str> {
    match row.get(name) {
        Some(Node::Prim(Value::String(s))) => Some(s.as_str()),
        _ => None,
    }
}

fn bool_field(row: &BTreeMap<String, Node>, name: &str) -> Option<bool> {
    match row.get(name) {
        Some(Node::Prim(Value::Bool(b))) => Some(*b),
        _ => None,
    }
}

fn i64_field(row: &BTreeMap<String, Node>, name: &str) -> Option<i64> {
    match row.get(name) {
        Some(Node::Prim(Value::Number(n))) => n.as_i64(),
        _ => None,
    }
}

fn parse_declared_command(
    row: &BTreeMap<String, Node>,
    op_field: &str,
) -> Result<DeclaredCommand, String> {
    let op = str_field(row, op_field).ok_or_else(|| format!("missing `{op_field}`"))?;
    match op {
        "none" => Ok(DeclaredCommand::None),
        "set_flag" | "write_flag" => {
            let key = str_field(row, "key")
                .ok_or_else(|| format!("`{op}` requires string field `key`"))?;
            let flag = bool_field(row, "flag").unwrap_or(true);
            Ok(DeclaredCommand::SetFlag {
                key: key.to_owned(),
                flag,
            })
        }
        "set_var" | "write_var" => {
            let key = str_field(row, "key")
                .ok_or_else(|| format!("`{op}` requires string field `key`"))?;
            let value = i64_field(row, "value").unwrap_or(0);
            Ok(DeclaredCommand::SetVar {
                key: key.to_owned(),
                value,
            })
        }
        "emit_banner" => {
            let title = str_field(row, "title")
                .ok_or_else(|| "`emit_banner` requires string field `title`".to_owned())?;
            let detail = str_field(row, "detail").unwrap_or("");
            let ticks = i64_field(row, "ticks").unwrap_or(60).clamp(1, 600) as u16;
            Ok(DeclaredCommand::EmitBanner {
                title: title.to_owned(),
                detail: detail.to_owned(),
                ticks,
            })
        }
        "play_sfx" => {
            let sfx = str_field(row, "sfx")
                .ok_or_else(|| "`play_sfx` requires string field `sfx`".to_owned())?;
            Ok(DeclaredCommand::PlaySfx {
                sfx: sfx.to_owned(),
            })
        }
        "award_bonus_points" => {
            let side = str_field(row, "side").ok_or_else(|| {
                "`award_bonus_points` requires `side` (\"away\"|\"home\")".to_owned()
            })?;
            let points = i64_field(row, "points")
                .ok_or_else(|| "`award_bonus_points` requires integer `points`".to_owned())?
                .clamp(0, 100) as u16;
            Ok(DeclaredCommand::AwardBonusPoints {
                side: side.to_owned(),
                points,
            })
        }
        other => Err(format!("unsupported command `{other}`")),
    }
}

pub(crate) fn extract_hooks(node: &Node) -> (BTreeMap<String, RawHookSpec>, Vec<PackFinding>) {
    let mut out = BTreeMap::new();
    let mut findings = Vec::new();
    let Node::Struct(fields) = node else {
        return (out, findings);
    };
    let Some(Node::Table(table)) = fields.get("hooks") else {
        return (out, findings);
    };
    for (k, v) in &table.rows {
        let id = k.to_string();
        let Node::Struct(row) = v else {
            continue;
        };
        let Some(hook) = str_field(row, "hook") else {
            continue;
        };
        let Some(phase) = str_field(row, "phase") else {
            continue;
        };
        let priority = i64_field(row, "priority")
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0);
        let when_src = str_field(row, "when").map(str::to_owned);
        if let Some(ref src) = when_src {
            let sig = hook_when_signature(hook, phase);
            if let Err(err) = compile(src, &sig, &HostRegistry::new(), &CompileLimits::default()) {
                findings.push(PackFinding {
                    at: vec![
                        Seg::Field("hooks".to_owned()),
                        Seg::Key(Key::str(&id)),
                        Seg::Field("when".to_owned()),
                    ],
                    message: err.to_string(),
                });
                continue;
            }
        }
        let command = match parse_declared_command(row, "command") {
            Ok(cmd) => cmd,
            Err(msg) => {
                findings.push(PackFinding {
                    at: vec![
                        Seg::Field("hooks".to_owned()),
                        Seg::Key(Key::str(&id)),
                        Seg::Field("command".to_owned()),
                    ],
                    message: msg,
                });
                continue;
            }
        };
        if phase == "observe" && command != DeclaredCommand::None {
            findings.push(PackFinding {
                at: vec![
                    Seg::Field("hooks".to_owned()),
                    Seg::Key(Key::str(&id)),
                    Seg::Field("command".to_owned()),
                ],
                message: "hooks in `observe` phase are read-only and must use `command: \"none\"`"
                    .to_owned(),
            });
            continue;
        }
        let canonical_bytes =
            format!("{hook}|{phase}|{priority}|{when_src:?}|{command:?}").into_bytes();
        out.insert(
            id,
            RawHookSpec {
                hook: hook.to_owned(),
                phase: phase.to_owned(),
                priority,
                when_src,
                command,
                field_names: row.keys().cloned().collect(),
                canonical_bytes,
            },
        );
    }
    (out, findings)
}

pub(crate) fn extract_scripts(node: &Node) -> (BTreeMap<String, RawScriptSpec>, Vec<PackFinding>) {
    let mut out = BTreeMap::new();
    let mut findings = Vec::new();
    let Node::Struct(fields) = node else {
        return (out, findings);
    };
    let Some(Node::Table(table)) = fields.get("scripts") else {
        return (out, findings);
    };
    for (k, v) in &table.rows {
        let id = k.to_string();
        let Node::Struct(row) = v else {
            continue;
        };
        let Some(Node::List(items)) = row.get("steps") else {
            continue;
        };
        let mut steps = Vec::with_capacity(items.len());
        let mut ok = true;
        for item in items {
            let Node::Struct(step_row) = item else {
                continue;
            };
            let Some(op) = str_field(step_row, "op") else {
                continue;
            };
            let parsed = match op {
                "wait_signal" => str_field(step_row, "signal")
                    .map(|s| DeclaredScriptStep::WaitSignal {
                        signal: s.to_owned(),
                    })
                    .ok_or_else(|| "`wait_signal` requires string field `signal`".to_owned()),
                "wait_ticks" => i64_field(step_row, "ticks")
                    .map(|t| DeclaredScriptStep::WaitTicks {
                        ticks: t.clamp(1, 600) as u32,
                    })
                    .ok_or_else(|| "`wait_ticks` requires integer field `ticks`".to_owned()),
                _ => parse_declared_command(step_row, "op").and_then(|cmd| match cmd {
                    DeclaredCommand::SetFlag { key, flag } => {
                        Ok(DeclaredScriptStep::WriteFlag { key, flag })
                    }
                    DeclaredCommand::SetVar { key, value } => {
                        Ok(DeclaredScriptStep::WriteVar { key, value })
                    }
                    DeclaredCommand::EmitBanner {
                        title,
                        detail,
                        ticks,
                    } => Ok(DeclaredScriptStep::EmitBanner {
                        title,
                        detail,
                        ticks,
                    }),
                    DeclaredCommand::PlaySfx { sfx } => Ok(DeclaredScriptStep::PlaySfx { sfx }),
                    DeclaredCommand::AwardBonusPoints { side, points } => {
                        Ok(DeclaredScriptStep::AwardBonusPoints { side, points })
                    }
                    DeclaredCommand::None => Err("script step cannot be `none`".to_owned()),
                }),
            };
            match parsed {
                Ok(step) => steps.push(step),
                Err(msg) => {
                    findings.push(PackFinding {
                        at: vec![
                            Seg::Field("scripts".to_owned()),
                            Seg::Key(Key::str(&id)),
                            Seg::Field("steps".to_owned()),
                        ],
                        message: msg,
                    });
                    ok = false;
                }
            }
        }
        if ok {
            let canonical_bytes = format!("{steps:?}").into_bytes();
            out.insert(
                id,
                RawScriptSpec {
                    steps,
                    field_names: row.keys().cloned().collect(),
                    canonical_bytes,
                },
            );
        }
    }
    (out, findings)
}

/// Builds an unambiguous, length/escape-delimited canonical byte encoding for a
/// WASM provider semantic claim so distinct `(module, export)` pairs can never
/// collide regardless of delimiter characters.
pub(crate) fn canonical_wasm_claim_bytes(
    slot: &str,
    module_path: &str,
    export: &str,
    max_fuel: u64,
) -> Vec<u8> {
    serde_json::to_vec(&(slot, module_path, export, max_fuel))
        .expect("serializing WASM claim tuple is infallible")
}

/// Reads an asset bounded by `max_bytes`, checking on-disk metadata and reading
/// at most `max_bytes + 1` bytes via descriptor-relative
/// `kit_io::open_regular_under_root` when backed by a pack directory on disk so
/// symlinks, special files, and oversized files are rejected before allocating
/// an unbounded buffer.
pub(crate) fn read_bounded_asset(
    asset: &AssetFile<'_>,
    pack_root: Option<&Path>,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(root) = pack_root
        && root.is_dir()
    {
        let segments: Vec<&str> = asset.file.segments().collect();
        let file = kit_io::open_regular_under_root(root, &segments)
            .map_err(|err| format!("{}/{}: {err}", root.display(), asset.file))?;
        if let Ok(meta) = file.metadata()
            && meta.len() > max_bytes as u64
        {
            return Err(format!(
                "{} ({} bytes) exceeds maximum of {max_bytes} bytes",
                asset.file,
                meta.len()
            ));
        }
        let cap = (max_bytes as u64).saturating_add(1);
        let mut buf = Vec::new();
        file.take(cap)
            .read_to_end(&mut buf)
            .map_err(|err| format!("{}/{}: {err}", root.display(), asset.file))?;
        if buf.len() > max_bytes {
            return Err(format!(
                "{} exceeds maximum of {max_bytes} bytes",
                asset.file
            ));
        }
        return Ok(buf);
    }

    let bytes = asset.read().map_err(|err| err.to_string())?;
    if bytes.len() > max_bytes {
        return Err(format!(
            "{} ({} bytes) exceeds maximum of {max_bytes} bytes",
            asset.file,
            bytes.len()
        ));
    }
    Ok(bytes)
}

/// Validates and loads the `.wasm` module referenced by a winning
/// `wasm_providers/<slot>` declaration, enforcing non-Base root policy,
/// strict owner-asset binding, bounded reads, and binary WASM magic header.
pub(crate) fn load_declared_wasm_provider(
    content: &Content,
    pack_roots: &[Option<std::path::PathBuf>],
    layer: usize,
    pack: &PackId,
    slot: &str,
    spec: &RawWasmProviderSpec,
) -> Result<DeclaredWasmProvider, Vec<SchemaFinding>> {
    if content
        .packs
        .get(layer)
        .is_some_and(|p| p.kind == PackKind::Base)
    {
        return Err(vec![SchemaFinding::new(
            RULES_DIR,
            JsonPointer::from_tokens(["wasm_providers", slot]),
            format!(
                "WASM provider `{slot}` cannot be declared in `base` root pack `{pack}` (executable WASM requires an overlay, sandbox, or total_conversion pack for save isolation)"
            ),
        )]);
    }
    let rel = RelPath::parse(&spec.module_path).map_err(|_| {
        vec![SchemaFinding::new(
            RULES_DIR,
            JsonPointer::from_tokens(["wasm_providers", slot, "module"]),
            format!("invalid WASM module path `{}`", spec.module_path),
        )]
    })?;
    let asset = content.asset(&rel).ok_or_else(|| {
        vec![SchemaFinding::new(
            RULES_DIR,
            JsonPointer::from_tokens(["wasm_providers", slot, "module"]),
            format!(
                "WASM provider `{slot}` references missing asset `{}`",
                spec.module_path
            ),
        )]
    })?;
    if asset.layer != layer || *asset.pack != *pack {
        return Err(vec![SchemaFinding::new(
            RULES_DIR,
            JsonPointer::from_tokens(["wasm_providers", slot, "module"]),
            format!(
                "WASM provider `{slot}` declared by pack `{pack}` (layer {layer}) cannot execute `.wasm` asset `{}` supplied by pack `{}` (layer {})",
                spec.module_path, asset.pack, asset.layer,
            ),
        )]);
    }
    let pack_root = pack_roots.get(asset.layer).and_then(Option::as_deref);
    let bytes = read_bounded_asset(&asset, pack_root, MAX_WASM_MODULE_BYTES).map_err(|err| {
        vec![SchemaFinding::new(
            RULES_DIR,
            JsonPointer::from_tokens(["wasm_providers", slot, "module"]),
            format!("failed to read WASM module `{}`: {err}", spec.module_path),
        )]
    })?;
    if bytes.len() < 4 || &bytes[..4] != b"\0asm" {
        return Err(vec![SchemaFinding::new(
            RULES_DIR,
            JsonPointer::from_tokens(["wasm_providers", slot, "module"]),
            format!(
                "WASM module `{}` does not begin with binary WebAssembly magic header",
                spec.module_path
            ),
        )]);
    }
    Ok(DeclaredWasmProvider {
        layer,
        pack: pack.clone(),
        slot: slot.to_owned(),
        module_path: spec.module_path.clone(),
        export: spec.export.clone(),
        max_fuel: spec.max_fuel,
        wasm_bytes: Arc::from(bytes),
    })
}

pub(crate) fn extract_wasm_providers(
    node: &Node,
) -> (BTreeMap<String, RawWasmProviderSpec>, Vec<PackFinding>) {
    let mut out = BTreeMap::new();
    let mut findings = Vec::new();
    let Node::Struct(fields) = node else {
        return (out, findings);
    };
    let Some(Node::Table(table)) = fields.get("wasm_providers") else {
        return (out, findings);
    };
    for (k, v) in &table.rows {
        let slot = k.to_string();
        if slot != SLOT_WASM_CPU_PLAYCALL {
            findings.push(PackFinding {
                at: vec![
                    Seg::Field("wasm_providers".to_owned()),
                    Seg::Key(Key::str(&slot)),
                ],
                message: format!(
                    "unknown WASM provider slot `{slot}` (supported: `{SLOT_WASM_CPU_PLAYCALL}`)"
                ),
            });
            continue;
        }
        let Node::Struct(row) = v else {
            continue;
        };
        let Some(module_path) = str_field(row, "module") else {
            continue;
        };
        let valid_rel = RelPath::parse(module_path)
            .ok()
            .is_some_and(|p| p.extension() == Some("wasm"));
        if !valid_rel {
            findings.push(PackFinding {
                at: vec![
                    Seg::Field("wasm_providers".to_owned()),
                    Seg::Key(Key::str(&slot)),
                    Seg::Field("module".to_owned()),
                ],
                message: format!(
                    "WASM provider `{slot}` module `{module_path}` must be a clean pack-relative `.wasm` path"
                ),
            });
            continue;
        }
        let export = str_field(row, "export").unwrap_or("choose_play").to_owned();
        if export.trim().is_empty() {
            findings.push(PackFinding {
                at: vec![
                    Seg::Field("wasm_providers".to_owned()),
                    Seg::Key(Key::str(&slot)),
                    Seg::Field("export".to_owned()),
                ],
                message: format!("WASM provider `{slot}` export name must not be empty"),
            });
            continue;
        }
        let max_fuel = i64_field(row, "max_fuel")
            .and_then(|v| u64::try_from(v).ok())
            .unwrap_or(DEFAULT_WASM_CALL_FUEL)
            .clamp(100, 1_000_000);
        let canonical_bytes = canonical_wasm_claim_bytes(&slot, module_path, &export, max_fuel);
        out.insert(
            slot,
            RawWasmProviderSpec {
                module_path: module_path.to_owned(),
                export,
                max_fuel,
                field_names: row.keys().cloned().collect(),
                canonical_bytes,
            },
        );
    }
    (out, findings)
}

#[cfg(test)]
mod tests {
    use super::canonical_wasm_claim_bytes;

    #[test]
    fn wasm_claim_encoding_is_unambiguous_across_pipe_delimiters() {
        let a = canonical_wasm_claim_bytes("match.cpu_playcall", "a.wasm", "b.wasm|choose", 1000);
        let b = canonical_wasm_claim_bytes("match.cpu_playcall", "a.wasm|b.wasm", "choose", 1000);
        assert_ne!(a, b);
    }
}
