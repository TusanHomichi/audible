//! Declarative gameplay formula and rule-table compilation via `kit-expr`.
//!
//! Packs can place optional `rules/*.json` files (root `rules/<name>.json` or
//! overlay `patches/rules/<name>.json`) declaring overrides for Audible's
//! registered gameplay formula slots and ordered CPU play-calling rule tables.
//!
//! - Every expression and rule table is compiled and type-checked at mount
//!   time ([`RulesExprValidator`]), failing closed with pack + JSON pointer
//!   diagnostics on any unknown slot, syntax error, or type mismatch.
//! - Cross-file claims on the same formula slot or rule table are classified
//!   through [`Content::classify_semantic_resources`], rejecting unordered
//!   overlay conflicts unless ordered with `requires` / `load_after` /
//!   `load_before`.
//! - Unoverridden slots remain `None` so gameplay runs compiled Rust defaults
//!   bit-for-bit identically.

use std::collections::BTreeMap;

use crate::finding::Finding as SchemaFinding;
use crate::spec::{RULES_DIR, RULES_DOC};
use kit_diag::JsonPointer;
use kit_expr::{
    CompileLimits, CompiledOverrides, CompiledRuleTable, EvalBudget, FormulaCatalog, HostRegistry,
    NoHost, RuleEntry, RuleTableLimits, Signature, Val, ValTy, eval,
};
use kit_pack::error::Seg;
use kit_pack::key::Key;
use kit_pack::loader::{Content, FileRole, Finding as PackFinding, Rule, RuleCx, SemanticClaim};
use kit_pack::node::Node;
use serde_json::Value;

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

/// Mount-time `kit-pack` validation rule compiling every `rules/*.json`
/// document against Audible's [`formula_catalog`] and registered rule tables.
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
            }
        }
        findings
    }
}

/// Compiled gameplay formulas and rule tables resolved from mounted `rules/*.json`
/// documents in a pack stack.
#[derive(Debug, Clone)]
pub struct CompiledRules {
    formulas: CompiledOverrides,
    cpu_offense_play: Option<CompiledRuleTable>,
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
            budget: EvalBudget::default(),
        }
    }

    /// Returns `true` when no pack supplied any formula or rule-table override.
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

    /// Compiles and resolves all mounted `rules/*.json` documents from `content`,
    /// rejecting cross-file unordered overlay conflicts via
    /// [`Content::classify_semantic_resources`].
    ///
    /// # Errors
    ///
    /// Returns [`SchemaFinding`]s if two unordered overlays claim the same
    /// formula slot or rule table across distinct `rules/*.json` files, or if
    /// compilation fails.
    pub fn compile_from_content(content: &Content) -> Result<Self, Vec<SchemaFinding>> {
        let mut doc_layers: BTreeMap<String, (usize, String)> = BTreeMap::new();
        for (layer_idx, pack) in content.packs.iter().enumerate() {
            for file in &pack.files {
                if matches!(file.role, FileRole::Doc | FileRole::Patch | FileRole::Added)
                    && file.target.strip_dir(RULES_DIR).is_some()
                    && file.target.extension() == Some("json")
                {
                    doc_layers.insert(
                        file.target.as_str().to_owned(),
                        (layer_idx, file.path.as_str().to_owned()),
                    );
                }
            }
        }
        if doc_layers.is_empty() {
            return Ok(Self::empty());
        }

        let mut claims: Vec<SemanticClaim> = Vec::new();
        let mut formula_payloads: Vec<(String, String)> = Vec::new();
        let mut table_payloads: Vec<(String, Vec<RuleEntry>)> = Vec::new();
        let mut claim_is_table: Vec<(bool, usize)> = Vec::new();

        for (doc_name, (layer_idx, source_path)) in &doc_layers {
            let Some(node) = content.get(doc_name) else {
                continue;
            };
            for (slot, expr) in extract_formulas(node) {
                let resource = format!("formula:{slot}");
                claims.push(SemanticClaim::from_bytes(
                    resource,
                    *layer_idx,
                    source_path.as_str(),
                    expr.as_bytes(),
                ));
                let idx = formula_payloads.len();
                formula_payloads.push((slot, expr));
                claim_is_table.push((false, idx));
            }
            for (table_id, entries) in extract_rule_tables(node) {
                let resource = format!("rule_table:{table_id}");
                let canonical = serde_json::to_vec(&entries).unwrap_or_default();
                claims.push(SemanticClaim::from_bytes(
                    resource,
                    *layer_idx,
                    source_path.as_str(),
                    &canonical,
                ));
                let idx = table_payloads.len();
                table_payloads.push((table_id, entries));
                claim_is_table.push((true, idx));
            }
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

        for winner in resolution.winners.values() {
            let (is_table, payload_idx) = claim_is_table[winner.claim_index];
            if is_table {
                let (ref table_id, ref entries) = table_payloads[payload_idx];
                if table_id == TABLE_CPU_OFFENSE_PLAY {
                    winning_cpu_entries = Some(entries.clone());
                } else {
                    return Err(vec![SchemaFinding::new(
                        RULES_DIR,
                        JsonPointer::root(),
                        format!("unknown rule table `{table_id}`"),
                    )]);
                }
            } else {
                let (ref slot, ref expr) = formula_payloads[payload_idx];
                winning_formulas.insert(slot.clone(), expr.clone());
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
            budget: EvalBudget::default(),
        })
    }

    fn eval_int(&self, slot: &str, args: &[Val]) -> Option<i64> {
        let prog = self.formulas.get(slot)?;
        eval(prog, args, self.budget).ok()?.as_int()
    }

    /// Evaluates [`SLOT_RATING_TO_SPEED_MILLI`], returning `None` if unoverridden.
    #[must_use]
    pub fn eval_speed_milli(&self, rating: u8) -> Option<i64> {
        self.eval_int(SLOT_RATING_TO_SPEED_MILLI, &[Val::Int(i64::from(rating))])
    }

    /// Evaluates [`SLOT_BREAK_TACKLE_CHANCE`], returning `None` if unoverridden.
    #[must_use]
    pub fn eval_break_tackle_chance(
        &self,
        carrier_power: u8,
        def_hit: u8,
        stiff_arm: bool,
    ) -> Option<i64> {
        self.eval_int(
            SLOT_BREAK_TACKLE_CHANCE,
            &[
                Val::Int(i64::from(carrier_power)),
                Val::Int(i64::from(def_hit)),
                Val::Bool(stiff_arm),
            ],
        )
    }

    /// Evaluates [`SLOT_FUMBLE_CHANCE`], returning `None` if unoverridden.
    #[must_use]
    pub fn eval_fumble_chance(&self, def_hit: u8, carrier_control: u8) -> Option<i64> {
        self.eval_int(
            SLOT_FUMBLE_CHANCE,
            &[
                Val::Int(i64::from(def_hit)),
                Val::Int(i64::from(carrier_control)),
            ],
        )
    }

    /// Evaluates [`SLOT_CATCH_CHANCE`], returning `None` if unoverridden.
    #[must_use]
    pub fn eval_catch_chance(&self, qb_accuracy: u8, receiver_skill: u8) -> Option<i64> {
        self.eval_int(
            SLOT_CATCH_CHANCE,
            &[
                Val::Int(i64::from(qb_accuracy)),
                Val::Int(i64::from(receiver_skill)),
            ],
        )
    }

    /// Evaluates [`SLOT_INTERCEPTION_CHANCE`], returning `None` if unoverridden.
    #[must_use]
    pub fn eval_interception_chance(&self, def_int: u8) -> Option<i64> {
        self.eval_int(SLOT_INTERCEPTION_CHANCE, &[Val::Int(i64::from(def_int))])
    }

    /// Evaluates [`SLOT_FG_MAX_RANGE_TENTHS`], returning `None` if unoverridden.
    #[must_use]
    pub fn eval_fg_max_range_tenths(&self, kicking_ability: u8) -> Option<i64> {
        self.eval_int(
            SLOT_FG_MAX_RANGE_TENTHS,
            &[Val::Int(i64::from(kicking_ability))],
        )
    }

    /// Evaluates [`SLOT_SCORE_POINTS`], returning `None` if unoverridden.
    #[must_use]
    pub fn eval_score_points(&self, kind: &str) -> Option<i64> {
        self.eval_int(SLOT_SCORE_POINTS, &[Val::Str(kind.to_owned())])
    }

    /// Evaluates [`TABLE_CPU_OFFENSE_PLAY`], returning the winning rule's action
    /// string (`"run"`, `"pass"`, `"punt"`, `"field_goal"`, or `"default"`).
    #[must_use]
    pub fn eval_cpu_offense_play(
        &self,
        down: u8,
        yards_to_go: i32,
        dist_to_goal: i32,
        pass_bias: u8,
    ) -> Option<String> {
        let table = self.cpu_offense_play.as_ref()?;
        let (_, val) = table
            .eval_first(
                &[
                    Val::Int(i64::from(down)),
                    Val::Int(i64::from(yards_to_go)),
                    Val::Int(i64::from(dist_to_goal)),
                    Val::Int(i64::from(pass_bias)),
                ],
                &mut NoHost,
                self.budget,
            )
            .ok()??;
        val.as_str().map(str::to_owned)
    }
}
