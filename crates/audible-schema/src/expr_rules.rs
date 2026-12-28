//! Declarative gameplay formula, rule-table, hook, and script compilation via
//! `kit-expr`.
//!
//! Packs can place optional `rules/*.json` files (root `rules/<name>.json` or
//! overlay `patches/rules/<name>.json`) declaring overrides for Audible's
//! registered gameplay formula slots, ordered CPU play-calling rule tables,
//! declarative match hooks, and bounded coroutine scripts.
//!
//! - Every expression, rule table, hook, and script is validated at mount time
//!   ([`RulesExprValidator`]), failing closed with pack + JSON pointer
//!   diagnostics on any unknown slot, syntax error, type mismatch, or invalid
//!   static CPU play action.
//! - Per-slot provenance queries `kit-pack`'s write [`kit_pack::provenance::Ledger`]
//!   at `/formulas/<slot>`, `/rule_tables/<table>`, `/hooks/<id>`, and
//!   `/scripts/<id>` so patching one formula in a shared file never steals
//!   provenance of untouched sibling formulas, and cross-file conflicts are
//!   classified through [`Content::classify_semantic_resources`].
//! - Unoverridden slots return `Ok(None)` so gameplay runs compiled Rust
//!   defaults bit-for-bit identically, while runtime evaluation faults return
//!   `Err(EvalError)` so hosts can surface diagnostics cleanly.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::expr_decl::{
    HOOK_ROW_FIELDS, MAX_WASM_MODULE_BYTES, RawHookSpec, RawScriptSpec, RawWasmProviderSpec,
    SCRIPT_ROW_FIELDS, WASM_PROVIDER_ROW_FIELDS, extract_hooks, extract_scripts,
    extract_wasm_providers, hook_when_signature,
};
use crate::finding::Finding as SchemaFinding;
use crate::spec::{RULES_DIR, RULES_DOC};
use kit_diag::JsonPointer;
use kit_expr::{
    CompileLimits, CompiledOverrides, CompiledRuleTable, EvalBudget, EvalError, FormulaCatalog,
    HostRegistry, NoHost, RuleEntry, RuleTableLimits, Signature, Val, ValTy, compile, eval,
};
use kit_pack::error::Seg;
use kit_pack::key::Key;
use kit_pack::loader::{Content, FileRole, Finding as PackFinding, Rule, RuleCx, SemanticClaim};
use kit_pack::node::Node;
use kit_pack::provenance::Op;
use kit_pack::source::RelPath;
use serde_json::Value;

pub use crate::expr_decl::{
    DeclaredCommand, DeclaredHook, DeclaredScript, DeclaredScriptStep, DeclaredWasmProvider,
    SLOT_WASM_CPU_PLAYCALL,
};

/// Formula slot: `(rating: int) -> int` returning player speed in milli-yards/tick
/// (`180` = `0.180` yds/tick; vanilla: `95 + clamp(rating, 6, 100) * 85 / 100`).
pub const SLOT_RATING_TO_SPEED_MILLI: &str = "move.rating_to_speed_milli";
/// Formula slot: `(carrier_power: int, def_hit: int, stiff_arm: bool) -> int`
/// returning break-tackle percent (`0..=100`).
pub const SLOT_BREAK_TACKLE_CHANCE: &str = "tackle.break_chance";
/// Formula slot: `(def_hit: int, carrier_control: int) -> int` returning
/// fumble percent (`0..=100`).
pub const SLOT_FUMBLE_CHANCE: &str = "tackle.fumble_chance";
/// Formula slot: `(qb_accuracy: int, receiver_skill: int) -> int` returning
/// catch percent (`0..=100`).
pub const SLOT_CATCH_CHANCE: &str = "pass.catch_chance";
/// Formula slot: `(def_int: int) -> int` returning interception percent (`0..=100`).
pub const SLOT_INTERCEPTION_CHANCE: &str = "pass.interception_chance";
/// Formula slot: `(kicking_ability: int) -> int` returning maximum field-goal
/// range in tenths of a yard (`450` = `45.0` yds; vanilla: `300 + kicking_ability * 3`).
pub const SLOT_FG_MAX_RANGE_TENTHS: &str = "kick.fg_max_range_tenths";
/// Formula slot: `(kind: str) -> int` returning points awarded for
/// `"touchdown"`, `"field_goal"`, `"extra_point"`, or `"safety"`.
pub const SLOT_SCORE_POINTS: &str = "score.points";

/// Ordered rule-table slot: `(down: int, yards_to_go: int, dist_to_goal: int, pass_bias: int) -> str`
/// returning `"run"`, `"pass"`, `"punt"`, `"field_goal"`, or `"default"`.
pub const TABLE_CPU_OFFENSE_PLAY: &str = "cpu.offense_play";

/// Valid string action tags returned by [`TABLE_CPU_OFFENSE_PLAY`].
pub const VALID_CPU_OFFENSE_ACTIONS: [&str; 5] = ["run", "pass", "punt", "field_goal", "default"];

/// Returns Audible's typed [`FormulaCatalog`] declaring every formula slot
/// packs may override in `rules/*.json`.
#[must_use]
pub fn formula_catalog() -> FormulaCatalog {
    let mut catalog = FormulaCatalog::new();
    catalog.register(
        SLOT_RATING_TO_SPEED_MILLI,
        Signature::new(ValTy::Int).param("rating", ValTy::Int),
        HostRegistry::new(),
    );
    catalog.register(
        SLOT_BREAK_TACKLE_CHANCE,
        Signature::new(ValTy::Int)
            .param("carrier_power", ValTy::Int)
            .param("def_hit", ValTy::Int)
            .param("stiff_arm", ValTy::Bool),
        HostRegistry::new(),
    );
    catalog.register(
        SLOT_FUMBLE_CHANCE,
        Signature::new(ValTy::Int)
            .param("def_hit", ValTy::Int)
            .param("carrier_control", ValTy::Int),
        HostRegistry::new(),
    );
    catalog.register(
        SLOT_CATCH_CHANCE,
        Signature::new(ValTy::Int)
            .param("qb_accuracy", ValTy::Int)
            .param("receiver_skill", ValTy::Int),
        HostRegistry::new(),
    );
    catalog.register(
        SLOT_INTERCEPTION_CHANCE,
        Signature::new(ValTy::Int).param("def_int", ValTy::Int),
        HostRegistry::new(),
    );
    catalog.register(
        SLOT_FG_MAX_RANGE_TENTHS,
        Signature::new(ValTy::Int).param("kicking_ability", ValTy::Int),
        HostRegistry::new(),
    );
    catalog.register(
        SLOT_SCORE_POINTS,
        Signature::new(ValTy::Int).param("kind", ValTy::Str),
        HostRegistry::new(),
    );
    catalog
}

/// Returns the typed [`Signature`] for the [`TABLE_CPU_OFFENSE_PLAY`] rule table.
#[must_use]
pub fn cpu_offense_rule_signature() -> Signature {
    Signature::new(ValTy::Str)
        .param("down", ValTy::Int)
        .param("yards_to_go", ValTy::Int)
        .param("dist_to_goal", ValTy::Int)
        .param("pass_bias", ValTy::Int)
}

fn extract_formulas(node: &Node) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Node::Struct(fields) = node else {
        return out;
    };
    let Some(Node::Table(table)) = fields.get("formulas") else {
        return out;
    };
    for (k, v) in &table.rows {
        let slot = k.to_string();
        if let Node::Struct(row) = v
            && let Some(Node::Prim(Value::String(expr))) = row.get("expr")
        {
            out.insert(slot, expr.clone());
        }
    }
    out
}

fn extract_rule_tables(node: &Node) -> BTreeMap<String, Vec<RuleEntry>> {
    let mut out = BTreeMap::new();
    let Node::Struct(fields) = node else {
        return out;
    };
    let Some(Node::Table(table)) = fields.get("rule_tables") else {
        return out;
    };
    for (k, v) in &table.rows {
        let table_id = k.to_string();
        let Node::List(items) = v else {
            continue;
        };
        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            let Node::Struct(row) = item else {
                continue;
            };
            let id = match row.get("id") {
                Some(Node::Prim(Value::String(s))) => Some(s.clone()),
                _ => None,
            };
            let priority = match row.get("priority") {
                Some(Node::Prim(Value::Number(n))) => {
                    n.as_i64().and_then(|v| i32::try_from(v).ok()).unwrap_or(0)
                }
                _ => 0,
            };
            let when = match row.get("when") {
                Some(Node::Prim(Value::String(s))) => Some(s.clone()),
                _ => None,
            };
            let value = match row.get("value") {
                Some(Node::Prim(Value::String(s))) => s.clone(),
                _ => continue,
            };
            entries.push(RuleEntry {
                id,
                priority,
                when,
                value,
            });
        }
        out.insert(table_id, entries);
    }
    out
}

fn validate_static_cpu_actions(entries: &[RuleEntry], table_id: &str, out: &mut Vec<PackFinding>) {
    for entry in entries {
        if let Ok(lit) = serde_json::from_str::<String>(entry.value.trim())
            && !VALID_CPU_OFFENSE_ACTIONS.contains(&lit.as_str())
        {
            out.push(PackFinding {
                at: vec![
                    Seg::Field("rule_tables".to_owned()),
                    Seg::Key(Key::str(table_id)),
                ],
                message: format!(
                    "unknown CPU offense action `{lit}` in rule `{}` (expected one of {})",
                    entry.id.as_deref().unwrap_or("<unnamed>"),
                    VALID_CPU_OFFENSE_ACTIONS.join(", ")
                ),
            });
        }
    }
}

/// Mount-time `kit-pack` validation rule compiling every `rules/*.json`
/// document against Audible's [`formula_catalog`], registered rule tables,
/// declarative hooks, and declarative coroutine scripts.
#[derive(Debug, Default)]
pub(crate) struct RulesExprValidator;

impl Rule for RulesExprValidator {
    fn check(&self, cx: &RuleCx<'_>) -> Vec<PackFinding> {
        if cx.spec != RULES_DOC {
            return Vec::new();
        }
        let mut findings = Vec::new();
        let catalog = formula_catalog();
        let formulas = extract_formulas(cx.node);
        if let Err(errs) = catalog.compile_overrides(&formulas, &CompileLimits::default()) {
            for err in errs {
                let slot = err.slot().to_owned();
                findings.push(PackFinding {
                    at: vec![
                        Seg::Field("formulas".to_owned()),
                        Seg::Key(Key::str(&slot)),
                        Seg::Field("expr".to_owned()),
                    ],
                    message: err.to_string(),
                });
            }
        }
        let tables = extract_rule_tables(cx.node);
        let cpu_sig = cpu_offense_rule_signature();
        let limits = RuleTableLimits::default();
        for (table_id, entries) in tables {
            if table_id != TABLE_CPU_OFFENSE_PLAY {
                findings.push(PackFinding {
                    at: vec![
                        Seg::Field("rule_tables".to_owned()),
                        Seg::Key(Key::str(&table_id)),
                    ],
                    message: format!(
                        "unknown rule table `{table_id}` (supported: `{TABLE_CPU_OFFENSE_PLAY}`)"
                    ),
                });
                continue;
            }
            if let Err(errs) = CompiledRuleTable::compile_with_limits(
                &entries,
                &cpu_sig,
                &HostRegistry::new(),
                &limits,
            ) {
                for err in errs {
                    findings.push(PackFinding {
                        at: vec![
                            Seg::Field("rule_tables".to_owned()),
                            Seg::Key(Key::str(&table_id)),
                        ],
                        message: err.to_string(),
                    });
                }
            } else {
                validate_static_cpu_actions(&entries, &table_id, &mut findings);
            }
        }
        let (_, hook_findings) = extract_hooks(cx.node);
        findings.extend(hook_findings);
        let (_, script_findings) = extract_scripts(cx.node);
        findings.extend(script_findings);
        let (_, wasm_findings) = extract_wasm_providers(cx.node);
        findings.extend(wasm_findings);
        findings
    }
}

enum ClaimPayload {
    Formula(String, String),
    RuleTable(String, Vec<RuleEntry>),
    Hook(String, RawHookSpec),
    Script(String, RawScriptSpec),
    WasmProvider(String, RawWasmProviderSpec),
}

/// Computes the exact load-order layer that determined `(doc_name, section, key)`
/// using `kit-pack`'s per-path write ledger so unrelated patches to sibling keys
/// in the same `rules/*.json` file never steal provenance.
fn slot_owner_layer(
    content: &Content,
    doc_name: &str,
    section: &str,
    key: &str,
    doc_base_layer: usize,
) -> usize {
    let path = [
        Seg::Doc(doc_name.to_owned()),
        Seg::Field(section.to_owned()),
        Seg::Key(Key::str(key)),
    ];
    content
        .ledger()
        .and_then(|ledger| ledger.last_writer_within(&path))
        .map_or(doc_base_layer, |mod_ix| (mod_ix as usize) + 1)
}

fn pack_label(content: &Content, layer: usize) -> String {
    content
        .packs
        .get(layer)
        .map_or_else(|| format!("layer {layer}"), |p| p.id.to_string())
}

/// Resolves the **sole** authoritative owner layer for an executable
/// declaration (`hooks/<key>` or `scripts/<key>`), preventing mixed-author
/// authority escalation where one pack supplies a payload and another pack
/// patches a metadata field to inherit or escalate capability grants.
///
/// - Rejects multi-pack stacks when provenance tracking is unavailable.
/// - Requires the entire executable entry to come from a single pack (either
///   its initial creator or a later pack that atomically replaces the entire
///   object via `$replace` / whole-section replacement).
/// - Rejects any partial field patch by a different pack on an existing
///   executable entry.
fn executable_owner_layer(
    content: &Content,
    doc_name: &str,
    section: &str,
    key: &str,
    known_fields: &[&str],
    extra_fields: &[String],
    doc_base_layer: usize,
) -> Result<usize, SchemaFinding> {
    let pointer = JsonPointer::from_tokens([section, key]);
    let Some(ledger) = content.ledger() else {
        if content.packs.len() > 1 {
            return Err(SchemaFinding::new(
                RULES_DIR,
                pointer,
                format!(
                    "{doc_name}: cannot verify single owner for executable declaration `{section}/{key}` on a multi-pack stack without provenance ledger"
                ),
            ));
        }
        return Ok(doc_base_layer);
    };

    let doc_seg = Seg::Doc(doc_name.to_owned());
    let sec_seg = Seg::Field(section.to_owned());
    let key_seg = Seg::Key(Key::str(key));
    let entry_path = [doc_seg.clone(), sec_seg.clone(), key_seg.clone()];

    // Locate the latest whole-object creation/replacement at the entry or any ancestor.
    let mut whole_seq: u64 = 0;
    let mut whole_layer: usize = doc_base_layer;
    for prefix_len in 1..=entry_path.len() {
        for rec in ledger.writes_at(&entry_path[..prefix_len]) {
            if matches!(rec.op, Op::Add | Op::Replace | Op::Set) && rec.seq >= whole_seq {
                whole_seq = rec.seq;
                whole_layer = (rec.mod_ix as usize) + 1;
            }
        }
    }

    // Reject any field-level edit after the latest whole-object write by another layer.
    let mut all_fields: BTreeSet<&str> = known_fields.iter().copied().collect();
    for field in extra_fields {
        all_fields.insert(field.as_str());
    }
    for field in all_fields {
        let field_path = [
            doc_seg.clone(),
            sec_seg.clone(),
            key_seg.clone(),
            Seg::Field(field.to_owned()),
        ];
        for rec in ledger.writes_at(&field_path) {
            if rec.seq > whole_seq {
                let writer_layer = (rec.mod_ix as usize) + 1;
                if writer_layer != whole_layer {
                    return Err(SchemaFinding::new(
                        RULES_DIR,
                        JsonPointer::from_tokens([section, key, field]),
                        format!(
                            "{doc_name}: mixed-author executable declaration `{section}/{key}`: owned by pack `{}` (layer {whole_layer}) but field `{field}` was patched by pack `{}` (layer {writer_layer}); use `$replace` with `load_after` to atomically replace an executable declaration",
                            pack_label(content, whole_layer),
                            pack_label(content, writer_layer),
                        ),
                    ));
                }
            }
        }
    }

    // Defense-in-depth: ensure no descendant write anywhere under the entry came
    // from a different layer after the latest whole-object write.
    if let Some(last_mod_ix) = ledger.last_writer_within(&entry_path) {
        let last_layer = (last_mod_ix as usize) + 1;
        if last_layer != whole_layer {
            return Err(SchemaFinding::new(
                RULES_DIR,
                pointer,
                format!(
                    "{doc_name}: mixed-author executable declaration `{section}/{key}`: owned by pack `{}` (layer {whole_layer}) but modified by pack `{}` (layer {last_layer}); use `$replace` with `load_after` to atomically replace an executable declaration",
                    pack_label(content, whole_layer),
                    pack_label(content, last_layer),
                ),
            ));
        }
    }

    Ok(whole_layer)
}

/// Compiled gameplay formulas, rule tables, declarative hooks, and declarative
/// scripts resolved from mounted `rules/*.json` documents in a pack stack.
#[derive(Debug, Clone)]
pub struct CompiledRules {
    formulas: CompiledOverrides,
    cpu_offense_play: Option<CompiledRuleTable>,
    hooks: Vec<DeclaredHook>,
    scripts: Vec<DeclaredScript>,
    wasm_providers: Vec<DeclaredWasmProvider>,
    budget: EvalBudget,
}

impl Default for CompiledRules {
    fn default() -> Self {
        Self::empty()
    }
}

impl CompiledRules {
    /// Empty rule set (no overrides; simulation uses compiled Rust defaults).
    #[must_use]
    pub fn empty() -> Self {
        let catalog = formula_catalog();
        let formulas = catalog
            .compile_overrides(&BTreeMap::new(), &CompileLimits::default())
            .expect("empty override map always compiles");
        Self {
            formulas,
            cpu_offense_play: None,
            hooks: Vec::new(),
            scripts: Vec::new(),
            wasm_providers: Vec::new(),
            budget: EvalBudget::default(),
        }
    }

    /// Returns `true` when no pack supplied any gameplay formula or rule-table override.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.formulas.is_empty() && self.cpu_offense_play.is_none()
    }

    /// Number of overridden formula slots.
    #[must_use]
    pub fn formula_count(&self) -> usize {
        self.formulas.len()
    }

    /// Whether the [`TABLE_CPU_OFFENSE_PLAY`] rule table is overridden.
    #[must_use]
    pub const fn has_cpu_offense_table(&self) -> bool {
        self.cpu_offense_play.is_some()
    }

    /// Validated declarative hooks sourced from mounted `rules/*.json` files.
    #[must_use]
    pub fn hooks(&self) -> &[DeclaredHook] {
        &self.hooks
    }

    /// Validated declarative coroutine scripts sourced from mounted `rules/*.json` files.
    #[must_use]
    pub fn scripts(&self) -> &[DeclaredScript] {
        &self.scripts
    }

    /// Validated declarative WASM subsystem providers sourced from mounted `rules/*.json` files.
    #[must_use]
    pub fn wasm_providers(&self) -> &[DeclaredWasmProvider] {
        &self.wasm_providers
    }

    /// Compiles and resolves all mounted `rules/*.json` documents from `content`,
    /// attributing each formula/table/hook/script slot to its exact writing layer
    /// via `content.ledger()` and classifying cross-file conflicts via
    /// [`Content::classify_semantic_resources`].
    ///
    /// # Errors
    ///
    /// Returns [`SchemaFinding`]s if two unordered overlays claim the same
    /// semantic resource across distinct `rules/*.json` files or if compilation
    /// fails.
    pub fn compile_from_content(content: &Content) -> Result<Self, Vec<SchemaFinding>> {
        let mut doc_base_layers: BTreeMap<String, usize> = BTreeMap::new();
        let mut doc_layer_sources: BTreeMap<(String, usize), String> = BTreeMap::new();
        for (layer_idx, pack) in content.packs.iter().enumerate() {
            for file in &pack.files {
                if matches!(file.role, FileRole::Doc | FileRole::Patch | FileRole::Added)
                    && file.target.strip_dir(RULES_DIR).is_some()
                    && file.target.extension() == Some("json")
                {
                    let doc_name = file.target.as_str().to_owned();
                    doc_layer_sources
                        .insert((doc_name.clone(), layer_idx), file.path.as_str().to_owned());
                    doc_base_layers.entry(doc_name).or_insert(layer_idx);
                }
            }
        }
        if doc_base_layers.is_empty() {
            return Ok(Self::empty());
        }

        let mut claims: Vec<SemanticClaim> = Vec::new();
        let mut payloads: Vec<ClaimPayload> = Vec::new();
        let source_for = |doc_name: &str, layer_idx: usize| -> String {
            doc_layer_sources
                .get(&(doc_name.to_owned(), layer_idx))
                .cloned()
                .unwrap_or_else(|| doc_name.to_owned())
        };

        let mut ownership_errors: Vec<SchemaFinding> = Vec::new();
        for (doc_name, &base_layer) in &doc_base_layers {
            let Some(node) = content.get(doc_name) else {
                continue;
            };
            for (slot, expr) in extract_formulas(node) {
                let owner_layer =
                    slot_owner_layer(content, doc_name, "formulas", &slot, base_layer);
                claims.push(SemanticClaim::from_bytes(
                    format!("formula:{slot}"),
                    owner_layer,
                    source_for(doc_name, owner_layer),
                    expr.as_bytes(),
                ));
                payloads.push(ClaimPayload::Formula(slot, expr));
            }
            for (table_id, entries) in extract_rule_tables(node) {
                let owner_layer =
                    slot_owner_layer(content, doc_name, "rule_tables", &table_id, base_layer);
                let canonical = serde_json::to_vec(&entries).unwrap_or_default();
                claims.push(SemanticClaim::from_bytes(
                    format!("rule_table:{table_id}"),
                    owner_layer,
                    source_for(doc_name, owner_layer),
                    &canonical,
                ));
                payloads.push(ClaimPayload::RuleTable(table_id, entries));
            }
            let (raw_hooks, _) = extract_hooks(node);
            for (hook_key, spec) in raw_hooks {
                match executable_owner_layer(
                    content,
                    doc_name,
                    "hooks",
                    &hook_key,
                    HOOK_ROW_FIELDS,
                    &spec.field_names,
                    base_layer,
                ) {
                    Ok(owner_layer) => {
                        claims.push(SemanticClaim::from_bytes(
                            format!("hook:{hook_key}"),
                            owner_layer,
                            source_for(doc_name, owner_layer),
                            &spec.canonical_bytes,
                        ));
                        payloads.push(ClaimPayload::Hook(hook_key, spec));
                    }
                    Err(finding) => ownership_errors.push(finding),
                }
            }
            let (raw_scripts, _) = extract_scripts(node);
            for (script_key, spec) in raw_scripts {
                match executable_owner_layer(
                    content,
                    doc_name,
                    "scripts",
                    &script_key,
                    SCRIPT_ROW_FIELDS,
                    &spec.field_names,
                    base_layer,
                ) {
                    Ok(owner_layer) => {
                        claims.push(SemanticClaim::from_bytes(
                            format!("script:{script_key}"),
                            owner_layer,
                            source_for(doc_name, owner_layer),
                            &spec.canonical_bytes,
                        ));
                        payloads.push(ClaimPayload::Script(script_key, spec));
                    }
                    Err(finding) => ownership_errors.push(finding),
                }
            }
            let (raw_wasm, _) = extract_wasm_providers(node);
            for (slot, spec) in raw_wasm {
                match executable_owner_layer(
                    content,
                    doc_name,
                    "wasm_providers",
                    &slot,
                    WASM_PROVIDER_ROW_FIELDS,
                    &spec.field_names,
                    base_layer,
                ) {
                    Ok(owner_layer) => {
                        claims.push(SemanticClaim::from_bytes(
                            format!("wasm_provider:{slot}"),
                            owner_layer,
                            source_for(doc_name, owner_layer),
                            &spec.canonical_bytes,
                        ));
                        payloads.push(ClaimPayload::WasmProvider(slot, spec));
                    }
                    Err(finding) => ownership_errors.push(finding),
                }
            }
        }
        if !ownership_errors.is_empty() {
            return Err(ownership_errors);
        }

        let resolution = content.classify_semantic_resources(&claims);
        if !resolution.is_ok() {
            let findings = resolution
                .errors
                .into_iter()
                .map(|err| SchemaFinding::new(RULES_DIR, JsonPointer::root(), err.to_string()))
                .collect();
            return Err(findings);
        }

        let mut winning_formulas = BTreeMap::new();
        let mut winning_cpu_entries: Option<Vec<RuleEntry>> = None;
        let mut declared_hooks = Vec::new();
        let mut declared_scripts = Vec::new();
        let mut declared_wasm = Vec::new();

        for winner in resolution.winners.values() {
            match &payloads[winner.claim_index] {
                ClaimPayload::Formula(slot, expr) => {
                    winning_formulas.insert(slot.clone(), expr.clone());
                }
                ClaimPayload::RuleTable(table_id, entries) => {
                    if table_id == TABLE_CPU_OFFENSE_PLAY {
                        winning_cpu_entries = Some(entries.clone());
                    } else {
                        return Err(vec![SchemaFinding::new(
                            RULES_DIR,
                            JsonPointer::root(),
                            format!("unknown rule table `{table_id}`"),
                        )]);
                    }
                }
                ClaimPayload::Hook(id, spec) => {
                    let when = match &spec.when_src {
                        Some(src) => Some(
                            compile(
                                src,
                                &hook_when_signature(&spec.hook, &spec.phase),
                                &HostRegistry::new(),
                                &CompileLimits::default(),
                            )
                            .map_err(|err| {
                                vec![SchemaFinding::new(
                                    RULES_DIR,
                                    JsonPointer::root(),
                                    err.to_string(),
                                )]
                            })?,
                        ),
                        None => None,
                    };
                    declared_hooks.push(DeclaredHook {
                        layer: winner.layer,
                        pack: winner.pack.clone(),
                        id: id.clone(),
                        hook: spec.hook.clone(),
                        phase: spec.phase.clone(),
                        priority: spec.priority,
                        when,
                        command: spec.command.clone(),
                    });
                }
                ClaimPayload::Script(id, spec) => {
                    declared_scripts.push(DeclaredScript {
                        layer: winner.layer,
                        pack: winner.pack.clone(),
                        id: id.clone(),
                        steps: spec.steps.clone(),
                    });
                }
                ClaimPayload::WasmProvider(slot, spec) => {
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
                    // Prevent cross-pack payload hijacking: the `.wasm` bytes MUST
                    // come from the exact same pack/layer that owns the declaration!
                    if asset.layer != winner.layer || *asset.pack != winner.pack {
                        return Err(vec![SchemaFinding::new(
                            RULES_DIR,
                            JsonPointer::from_tokens(["wasm_providers", slot, "module"]),
                            format!(
                                "WASM provider `{slot}` declared by pack `{}` (layer {}) cannot execute `.wasm` asset `{}` supplied by pack `{}` (layer {})",
                                winner.pack,
                                winner.layer,
                                spec.module_path,
                                asset.pack,
                                asset.layer,
                            ),
                        )]);
                    }
                    let bytes = asset.read().map_err(|err| {
                        vec![SchemaFinding::new(
                            RULES_DIR,
                            JsonPointer::from_tokens(["wasm_providers", slot, "module"]),
                            format!("failed to read WASM module `{}`: {err}", spec.module_path),
                        )]
                    })?;
                    if bytes.len() > MAX_WASM_MODULE_BYTES {
                        return Err(vec![SchemaFinding::new(
                            RULES_DIR,
                            JsonPointer::from_tokens(["wasm_providers", slot, "module"]),
                            format!(
                                "WASM module `{}` ({} bytes) exceeds maximum of {MAX_WASM_MODULE_BYTES} bytes",
                                spec.module_path,
                                bytes.len()
                            ),
                        )]);
                    }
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
                    declared_wasm.push(DeclaredWasmProvider {
                        layer: winner.layer,
                        pack: winner.pack.clone(),
                        slot: slot.clone(),
                        module_path: spec.module_path.clone(),
                        export: spec.export.clone(),
                        max_fuel: spec.max_fuel,
                        wasm_bytes: Arc::from(bytes),
                    });
                }
            }
        }

        let catalog = formula_catalog();
        let formulas = catalog
            .compile_overrides(&winning_formulas, &CompileLimits::default())
            .map_err(|errs| {
                errs.into_iter()
                    .map(|err| SchemaFinding::new(RULES_DIR, JsonPointer::root(), err.to_string()))
                    .collect::<Vec<_>>()
            })?;

        let cpu_offense_play = match winning_cpu_entries {
            Some(entries) => Some(
                CompiledRuleTable::compile_with_limits(
                    &entries,
                    &cpu_offense_rule_signature(),
                    &HostRegistry::new(),
                    &RuleTableLimits::default(),
                )
                .map_err(|errs| {
                    errs.into_iter()
                        .map(|err| {
                            SchemaFinding::new(RULES_DIR, JsonPointer::root(), err.to_string())
                        })
                        .collect::<Vec<_>>()
                })?,
            ),
            None => None,
        };

        Ok(Self {
            formulas,
            cpu_offense_play,
            hooks: declared_hooks,
            scripts: declared_scripts,
            wasm_providers: declared_wasm,
            budget: EvalBudget::default(),
        })
    }

    fn eval_int(&self, slot: &str, args: &[Val]) -> Result<Option<i64>, EvalError> {
        let Some(prog) = self.formulas.get(slot) else {
            return Ok(None);
        };
        let val = eval(prog, args, self.budget)?;
        Ok(val.as_int())
    }

    /// Evaluates [`SLOT_RATING_TO_SPEED_MILLI`], returning `Ok(None)` if unoverridden.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError`] if the overridden expression faults at runtime.
    pub fn eval_speed_milli(&self, rating: u8) -> Result<Option<i64>, EvalError> {
        self.eval_int(SLOT_RATING_TO_SPEED_MILLI, &[Val::Int(i64::from(rating))])
    }

    /// Evaluates [`SLOT_BREAK_TACKLE_CHANCE`], returning `Ok(None)` if unoverridden.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError`] if the overridden expression faults at runtime.
    pub fn eval_break_tackle_chance(
        &self,
        carrier_power: u8,
        def_hit: u8,
        stiff_arm: bool,
    ) -> Result<Option<i64>, EvalError> {
        self.eval_int(
            SLOT_BREAK_TACKLE_CHANCE,
            &[
                Val::Int(i64::from(carrier_power)),
                Val::Int(i64::from(def_hit)),
                Val::Bool(stiff_arm),
            ],
        )
    }

    /// Evaluates [`SLOT_FUMBLE_CHANCE`], returning `Ok(None)` if unoverridden.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError`] if the overridden expression faults at runtime.
    pub fn eval_fumble_chance(
        &self,
        def_hit: u8,
        carrier_control: u8,
    ) -> Result<Option<i64>, EvalError> {
        self.eval_int(
            SLOT_FUMBLE_CHANCE,
            &[
                Val::Int(i64::from(def_hit)),
                Val::Int(i64::from(carrier_control)),
            ],
        )
    }

    /// Evaluates [`SLOT_CATCH_CHANCE`], returning `Ok(None)` if unoverridden.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError`] if the overridden expression faults at runtime.
    pub fn eval_catch_chance(
        &self,
        qb_accuracy: u8,
        receiver_skill: u8,
    ) -> Result<Option<i64>, EvalError> {
        self.eval_int(
            SLOT_CATCH_CHANCE,
            &[
                Val::Int(i64::from(qb_accuracy)),
                Val::Int(i64::from(receiver_skill)),
            ],
        )
    }

    /// Evaluates [`SLOT_INTERCEPTION_CHANCE`], returning `Ok(None)` if unoverridden.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError`] if the overridden expression faults at runtime.
    pub fn eval_interception_chance(&self, def_int: u8) -> Result<Option<i64>, EvalError> {
        self.eval_int(SLOT_INTERCEPTION_CHANCE, &[Val::Int(i64::from(def_int))])
    }

    /// Evaluates [`SLOT_FG_MAX_RANGE_TENTHS`], returning `Ok(None)` if unoverridden.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError`] if the overridden expression faults at runtime.
    pub fn eval_fg_max_range_tenths(&self, kicking_ability: u8) -> Result<Option<i64>, EvalError> {
        self.eval_int(
            SLOT_FG_MAX_RANGE_TENTHS,
            &[Val::Int(i64::from(kicking_ability))],
        )
    }

    /// Evaluates [`SLOT_SCORE_POINTS`], returning `Ok(None)` if unoverridden.
    ///
    /// # Errors
    ///
    /// Returns [`EvalError`] if the overridden expression faults at runtime.
    pub fn eval_score_points(&self, kind: &str) -> Result<Option<i64>, EvalError> {
        self.eval_int(SLOT_SCORE_POINTS, &[Val::Str(kind.to_owned())])
    }

    /// Evaluates [`TABLE_CPU_OFFENSE_PLAY`], returning the winning rule's action
    /// string (`"run"`, `"pass"`, `"punt"`, `"field_goal"`, or `"default"`).
    ///
    /// # Errors
    ///
    /// Returns [`EvalError`] if a rule predicate or value faults at runtime.
    pub fn eval_cpu_offense_play(
        &self,
        down: u8,
        yards_to_go: i32,
        dist_to_goal: i32,
        pass_bias: u8,
    ) -> Result<Option<String>, EvalError> {
        let Some(table) = self.cpu_offense_play.as_ref() else {
            return Ok(None);
        };
        let Some((_, val)) = table.eval_first(
            &[
                Val::Int(i64::from(down)),
                Val::Int(i64::from(yards_to_go)),
                Val::Int(i64::from(dist_to_goal)),
                Val::Int(i64::from(pass_bias)),
            ],
            &mut NoHost,
            self.budget,
        )?
        else {
            return Ok(None);
        };
        Ok(val.as_str().map(str::to_owned))
    }
}
