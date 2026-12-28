//! [`PackMatchRules`] adapter bridging compiled `kit-expr` overrides and
//! `kit-runtime` subsystem providers onto `audible-core`'s zero-dependency
//! [`MatchRules`] seam, with bounded runtime fault diagnostics.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Mutex, RwLock};

use audible_core::{CpuPlayChoice, MatchRules, ScoreKind, VanillaRules};
use audible_schema::CompiledRules;
use audible_schema::expr_rules::{
    SLOT_BREAK_TACKLE_CHANCE, SLOT_CATCH_CHANCE, SLOT_FG_MAX_RANGE_TENTHS, SLOT_FUMBLE_CHANCE,
    SLOT_INTERCEPTION_CHANCE, SLOT_RATING_TO_SPEED_MILLI, SLOT_SCORE_POINTS,
    TABLE_CPU_OFFENSE_PLAY,
};
use kit_expr::EvalError;

/// Maximum unique runtime formula/rule diagnostics retained per session.
const MAX_RUNTIME_DIAGNOSTICS: usize = 64;

/// Outcome returned by a [`CpuPlaycallProvider`].
///
/// Separating intentional delegation from fail-closed vanilla fallback prevents
/// a trapped or fuel-exhausted WASM provider from accidentally falling through
/// to another pack's `cpu.offense_play` rule table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuPlaycallOutcome {
    /// Use this explicit play call.
    Choose(CpuPlayChoice),
    /// Intentionally delegate to the pack's `cpu.offense_play` rule table (or
    /// vanilla Rust AI if no rule matches).
    Delegate,
    /// Provider trapped, hit fuel exhaustion, or is poisoned: bypass rule
    /// tables and run compiled Rust vanilla AI directly.
    ForceVanilla,
}

/// Optional deterministic CPU offensive play-calling provider function.
pub type CpuPlaycallFn = Arc<dyn Fn(u8, i32, i32, u8) -> CpuPlaycallOutcome + Send + Sync>;

/// Wrapper around [`CpuPlaycallFn`] implementing [`fmt::Debug`].
#[derive(Clone)]
pub struct CpuPlaycallProvider(pub CpuPlaycallFn);

impl fmt::Debug for CpuPlaycallProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CpuPlaycallProvider(..)")
    }
}

/// Shared hot-swappable CPU play-calling provider slot owned by
/// [`super::AudibleModRuntime`] and read by [`PackMatchRules`].
pub type SharedCpuPlaycall = Arc<RwLock<Option<CpuPlaycallProvider>>>;

/// Shared bounded diagnostic sink for runtime formula/rule faults.
pub type SharedRuleDiagnostics = Arc<Mutex<BTreeSet<String>>>;

/// Records a bounded, deduplicated runtime diagnostic into `sink`.
pub(super) fn record_diagnostic(sink: &SharedRuleDiagnostics, msg: String) {
    if let Ok(mut set) = sink.lock()
        && set.len() < MAX_RUNTIME_DIAGNOSTICS
    {
        set.insert(msg);
    }
}

/// [`MatchRules`] implementation backed by compiled `kit-expr` overrides and
/// a shared `kit-runtime` subsystem provider slot, delegating any unoverridden
/// or faulting slot cleanly to [`VanillaRules`] while recording bounded
/// diagnostics for every runtime evaluation error or unknown CPU action string.
#[derive(Debug, Clone)]
pub struct PackMatchRules {
    compiled: Arc<CompiledRules>,
    cpu_playcall: SharedCpuPlaycall,
    diagnostics: SharedRuleDiagnostics,
}

impl PackMatchRules {
    /// Builds [`PackMatchRules`] from compiled `kit-expr` rules with private
    /// provider and diagnostic storage.
    #[must_use]
    pub fn new(compiled: Arc<CompiledRules>) -> Self {
        Self {
            compiled,
            cpu_playcall: Arc::new(RwLock::new(None)),
            diagnostics: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }

    /// Attaches a static CPU play-calling provider.
    #[must_use]
    pub fn with_cpu_playcall(self, provider: Option<CpuPlaycallProvider>) -> Self {
        if let Ok(mut guard) = self.cpu_playcall.write() {
            *guard = provider;
        }
        self
    }

    /// Connects this rules adapter to a shared provider slot and diagnostic sink
    /// owned by [`super::AudibleModRuntime`] so live provider updates take effect
    /// immediately and runtime formula faults flow into runtime warnings.
    #[must_use]
    pub fn with_shared_runtime(
        mut self,
        cpu_playcall: SharedCpuPlaycall,
        diagnostics: SharedRuleDiagnostics,
    ) -> Self {
        self.cpu_playcall = cpu_playcall;
        self.diagnostics = diagnostics;
        self
    }

    /// Returns the underlying [`CompiledRules`].
    #[must_use]
    pub fn compiled(&self) -> &CompiledRules {
        &self.compiled
    }

    /// Returns a sorted snapshot of all recorded runtime formula/rule diagnostics.
    #[must_use]
    pub fn runtime_diagnostics(&self) -> Vec<String> {
        self.diagnostics
            .lock()
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Drains all recorded runtime formula/rule diagnostics.
    pub fn drain_runtime_diagnostics(&self) -> Vec<String> {
        self.diagnostics
            .lock()
            .map(|mut set| std::mem::take(&mut *set).into_iter().collect())
            .unwrap_or_default()
    }

    fn record_diag(&self, msg: String) {
        record_diagnostic(&self.diagnostics, msg);
    }

    fn record_eval_err(&self, slot: &str, err: &EvalError) {
        self.record_diag(format!(
            "formula `{slot}` runtime fault (falling back to vanilla): {err}"
        ));
    }
}

fn parse_cpu_choice(raw: &str) -> Option<CpuPlayChoice> {
    match raw {
        "run" => Some(CpuPlayChoice::Run),
        "pass" => Some(CpuPlayChoice::Pass),
        "punt" => Some(CpuPlayChoice::Punt),
        "field_goal" => Some(CpuPlayChoice::FieldGoal),
        "default" => Some(CpuPlayChoice::Default),
        _ => None,
    }
}

impl MatchRules for PackMatchRules {
    fn rating_to_speed(&self, rating: u8) -> f32 {
        match self.compiled.eval_speed_milli(rating) {
            Ok(Some(milli)) => (milli.clamp(20, 1_000) as f32) / 1_000.0,
            Ok(None) => VanillaRules.rating_to_speed(rating),
            Err(err) => {
                self.record_eval_err(SLOT_RATING_TO_SPEED_MILLI, &err);
                VanillaRules.rating_to_speed(rating)
            }
        }
    }

    fn break_tackle_chance(&self, carrier_power: u8, def_hit: u8, stiff_arm: bool) -> u8 {
        match self
            .compiled
            .eval_break_tackle_chance(carrier_power, def_hit, stiff_arm)
        {
            Ok(Some(pct)) => pct.clamp(0, 100) as u8,
            Ok(None) => VanillaRules.break_tackle_chance(carrier_power, def_hit, stiff_arm),
            Err(err) => {
                self.record_eval_err(SLOT_BREAK_TACKLE_CHANCE, &err);
                VanillaRules.break_tackle_chance(carrier_power, def_hit, stiff_arm)
            }
        }
    }

    fn fumble_chance(&self, def_hit: u8, carrier_control: u8) -> u8 {
        match self.compiled.eval_fumble_chance(def_hit, carrier_control) {
            Ok(Some(pct)) => pct.clamp(0, 100) as u8,
            Ok(None) => VanillaRules.fumble_chance(def_hit, carrier_control),
            Err(err) => {
                self.record_eval_err(SLOT_FUMBLE_CHANCE, &err);
                VanillaRules.fumble_chance(def_hit, carrier_control)
            }
        }
    }

    fn catch_chance(&self, qb_accuracy: u8, receiver_skill: u8) -> u8 {
        match self.compiled.eval_catch_chance(qb_accuracy, receiver_skill) {
            Ok(Some(pct)) => pct.clamp(0, 100) as u8,
            Ok(None) => VanillaRules.catch_chance(qb_accuracy, receiver_skill),
            Err(err) => {
                self.record_eval_err(SLOT_CATCH_CHANCE, &err);
                VanillaRules.catch_chance(qb_accuracy, receiver_skill)
            }
        }
    }

    fn interception_chance(&self, def_int: u8) -> u8 {
        match self.compiled.eval_interception_chance(def_int) {
            Ok(Some(pct)) => pct.clamp(0, 100) as u8,
            Ok(None) => VanillaRules.interception_chance(def_int),
            Err(err) => {
                self.record_eval_err(SLOT_INTERCEPTION_CHANCE, &err);
                VanillaRules.interception_chance(def_int)
            }
        }
    }

    fn field_goal_max_range(&self, kicking_ability: u8) -> f32 {
        match self.compiled.eval_fg_max_range_tenths(kicking_ability) {
            Ok(Some(tenths)) => (tenths.clamp(100, 1_000) as f32) / 10.0,
            Ok(None) => VanillaRules.field_goal_max_range(kicking_ability),
            Err(err) => {
                self.record_eval_err(SLOT_FG_MAX_RANGE_TENTHS, &err);
                VanillaRules.field_goal_max_range(kicking_ability)
            }
        }
    }

    fn score_points(&self, kind: ScoreKind) -> u16 {
        match self.compiled.eval_score_points(kind.as_str()) {
            Ok(Some(pts)) => pts.clamp(0, 99) as u16,
            Ok(None) => VanillaRules.score_points(kind),
            Err(err) => {
                self.record_eval_err(SLOT_SCORE_POINTS, &err);
                VanillaRules.score_points(kind)
            }
        }
    }

    fn cpu_offense_choice(
        &self,
        down: u8,
        yards_to_go: i32,
        dist_to_goal: i32,
        pass_bias: u8,
    ) -> CpuPlayChoice {
        let provider_outcome = self
            .cpu_playcall
            .read()
            .ok()
            .and_then(|guard| guard.as_ref().cloned())
            .map(|provider| (provider.0)(down, yards_to_go, dist_to_goal, pass_bias));
        match provider_outcome {
            Some(CpuPlaycallOutcome::Choose(choice)) => return choice,
            Some(CpuPlaycallOutcome::ForceVanilla) => return CpuPlayChoice::Default,
            Some(CpuPlaycallOutcome::Delegate) | None => {}
        }
        match self
            .compiled
            .eval_cpu_offense_play(down, yards_to_go, dist_to_goal, pass_bias)
        {
            Ok(Some(raw)) => match parse_cpu_choice(&raw) {
                Some(choice) => choice,
                None => {
                    self.record_diag(format!(
                        "rule table `{TABLE_CPU_OFFENSE_PLAY}` returned unknown action `{raw}` (falling back to default)"
                    ));
                    CpuPlayChoice::Default
                }
            },
            Ok(None) => CpuPlayChoice::Default,
            Err(err) => {
                self.record_eval_err(TABLE_CPU_OFFENSE_PLAY, &err);
                CpuPlayChoice::Default
            }
        }
    }
}
