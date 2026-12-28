//! Deterministic Phase 1 (`kit-expr`) + Phase 2 (`kit-runtime` + `kit-script` +
//! `kit-state`) mod runtime integration for `audible-client`.
//!
//! - [`PackMatchRules`] adapts compiled `kit-expr` overrides (`CompiledRules`)
//!   and an optional `kit-runtime` CPU play-calling provider onto
//!   `audible-core`'s zero-dependency [`MatchRules`] seam, falling back to exact
//!   [`VanillaRules`] defaults for every unoverridden slot.
//! - [`AudibleModRuntime`] binds `kit-pack`'s mounted [`PackOrderGraph`] to
//!   5-phase [`HookRegistry`] dispatch (`Observe`, `Before`, `Replace`, `After`),
//!   [`ProviderRegistry`], capability-gated [`CommandBuffer`] with `<pack_id>:`
//!   [`ModStateFile`] namespace ownership, and a deterministic [`ScriptScheduler`]
//!   driving typed [`AudibleScriptOp`] coroutines under shared step budgets.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use audible_core::{
    AudioEvent, CpuPlayChoice, GameSession, MatchEvent, MatchRules, ScoreKind, SfxCue, TeamSide,
    VanillaRules,
};
use audible_schema::CompiledRules;
use kit_pack::loader::Content;
use kit_pack::manifest::PackId;
use kit_runtime::{
    CapabilitySet, CommandBuffer, CommandError, CommandPolicy, DispatchScope, DispatchTracker,
    HookError, HookId, HookPhase, HookRegistry, OrderGraphError, PackOrderGraph, ProviderError,
    ProviderRegistry, ProviderSlotId, RuntimeBudget,
};
use kit_script::{
    CoroutineId, ExecContext, HostStep, SchedulerBudget, SchedulerError, SchedulerLimits,
    ScriptBudget, ScriptHost, ScriptProgram, ScriptScheduler, ScriptVal,
};
use kit_state::{ModStateFile, StateKey};

/// Host capability granting `<pack_id>:` flag/counter writes into [`ModStateFile`].
pub const CAP_MOD_STATE_WRITE: &str = "mod_state.write";
/// Host capability granting transient match banner display commands.
pub const CAP_MATCH_BANNER: &str = "match.banner";
/// Host capability granting bonus-point awards during a match.
pub const CAP_MATCH_SCORE: &str = "match.score";
/// Host capability granting one-shot SFX cue playback commands.
pub const CAP_AUDIO_CUE: &str = "audio.cue";

/// All host capabilities advertised by Audible's desktop client.
pub const AUDIBLE_HOST_CAPABILITIES: [&str; 4] = [
    CAP_MOD_STATE_WRITE,
    CAP_MATCH_BANNER,
    CAP_MATCH_SCORE,
    CAP_AUDIO_CUE,
];

/// Hook ID fired when a play call is locked in and formations line up.
pub const HOOK_PLAY_START: &str = "match.on_play_start";
/// Hook ID fired when the ball is snapped.
pub const HOOK_SNAP: &str = "match.on_snap";
/// Hook ID fired when a scrimmage play ends.
pub const HOOK_PLAY_END: &str = "match.on_play_end";
/// Hook ID fired when points are scored.
pub const HOOK_SCORE: &str = "match.on_score";

/// Subsystem provider slot ID for replacing CPU offensive play calling.
pub const SLOT_CPU_PLAYCALL: &str = "match.cpu_playcall";

/// Returns the set of host capabilities offered by Audible.
#[must_use]
pub fn audible_host_capabilities() -> BTreeSet<String> {
    AUDIBLE_HOST_CAPABILITIES
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

/// Optional deterministic CPU offensive play-calling provider function.
pub type CpuPlaycallFn = Arc<dyn Fn(u8, i32, i32, u8) -> CpuPlayChoice + Send + Sync>;

/// Wrapper around [`CpuPlaycallFn`] implementing [`fmt::Debug`].
#[derive(Clone)]
pub struct CpuPlaycallProvider(pub CpuPlaycallFn);

impl fmt::Debug for CpuPlaycallProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CpuPlaycallProvider(..)")
    }
}

/// [`MatchRules`] implementation backed by compiled `kit-expr` overrides and
/// optional `kit-runtime` subsystem providers, delegating any unoverridden slot
/// directly to [`VanillaRules`].
#[derive(Debug, Clone)]
pub struct PackMatchRules {
    compiled: Arc<CompiledRules>,
    cpu_playcall: Option<CpuPlaycallProvider>,
}

impl PackMatchRules {
    /// Builds [`PackMatchRules`] from compiled `kit-expr` rules with no custom
    /// provider overrides.
    #[must_use]
    pub fn new(compiled: Arc<CompiledRules>) -> Self {
        Self {
            compiled,
            cpu_playcall: None,
        }
    }

    /// Attaches an optional CPU play-calling provider resolved from
    /// [`ProviderRegistry`].
    #[must_use]
    pub fn with_cpu_playcall(mut self, provider: Option<CpuPlaycallProvider>) -> Self {
        self.cpu_playcall = provider;
        self
    }

    /// Returns the underlying [`CompiledRules`].
    #[must_use]
    pub fn compiled(&self) -> &CompiledRules {
        &self.compiled
    }
}

fn parse_cpu_choice(raw: &str) -> CpuPlayChoice {
    match raw {
        "run" => CpuPlayChoice::Run,
        "pass" => CpuPlayChoice::Pass,
        "punt" => CpuPlayChoice::Punt,
        "field_goal" => CpuPlayChoice::FieldGoal,
        _ => CpuPlayChoice::Default,
    }
}

impl MatchRules for PackMatchRules {
    fn rating_to_speed(&self, rating: u8) -> f32 {
        self.compiled.eval_speed_milli(rating).map_or_else(
            || VanillaRules.rating_to_speed(rating),
            |milli| (milli.clamp(20, 1_000) as f32) / 1_000.0,
        )
    }

    fn break_tackle_chance(&self, carrier_power: u8, def_hit: u8, stiff_arm: bool) -> u8 {
        self.compiled
            .eval_break_tackle_chance(carrier_power, def_hit, stiff_arm)
            .map_or_else(
                || VanillaRules.break_tackle_chance(carrier_power, def_hit, stiff_arm),
                |pct| pct.clamp(0, 100) as u8,
            )
    }

    fn fumble_chance(&self, def_hit: u8, carrier_control: u8) -> u8 {
        self.compiled
            .eval_fumble_chance(def_hit, carrier_control)
            .map_or_else(
                || VanillaRules.fumble_chance(def_hit, carrier_control),
                |pct| pct.clamp(0, 100) as u8,
            )
    }

    fn catch_chance(&self, qb_accuracy: u8, receiver_skill: u8) -> u8 {
        self.compiled
            .eval_catch_chance(qb_accuracy, receiver_skill)
            .map_or_else(
                || VanillaRules.catch_chance(qb_accuracy, receiver_skill),
                |pct| pct.clamp(0, 100) as u8,
            )
    }

    fn interception_chance(&self, def_int: u8) -> u8 {
        self.compiled.eval_interception_chance(def_int).map_or_else(
            || VanillaRules.interception_chance(def_int),
            |pct| pct.clamp(0, 100) as u8,
        )
    }

    fn field_goal_max_range(&self, kicking_ability: u8) -> f32 {
        self.compiled
            .eval_fg_max_range_tenths(kicking_ability)
            .map_or_else(
                || VanillaRules.field_goal_max_range(kicking_ability),
                |tenths| (tenths.clamp(100, 1_000) as f32) / 10.0,
            )
    }

    fn score_points(&self, kind: ScoreKind) -> u16 {
        self.compiled.eval_score_points(kind.as_str()).map_or_else(
            || VanillaRules.score_points(kind),
            |pts| pts.clamp(0, 99) as u16,
        )
    }

    fn cpu_offense_choice(
        &self,
        down: u8,
        yards_to_go: i32,
        dist_to_goal: i32,
        pass_bias: u8,
    ) -> CpuPlayChoice {
        if let Some(provider) = &self.cpu_playcall {
            let choice = (provider.0)(down, yards_to_go, dist_to_goal, pass_bias);
            if choice != CpuPlayChoice::Default {
                return choice;
            }
        }
        self.compiled
            .eval_cpu_offense_play(down, yards_to_go, dist_to_goal, pass_bias)
            .map_or(CpuPlayChoice::Default, |s| parse_cpu_choice(&s))
    }
}

/// Typed commands emitted by hooks and scripts into [`CommandBuffer`] and
/// committed deterministically onto [`GameSession`] and [`ModStateFile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudibleCommand {
    /// Set or clear a `<pack_id>:<name>` boolean flag in [`ModStateFile`].
    SetFlag {
        /// Namespaced state key (`<pack_id>:<name>`).
        key: String,
        /// Flag value.
        value: bool,
    },
    /// Set a `<pack_id>:<name>` signed integer counter in [`ModStateFile`].
    SetVar {
        /// Namespaced state key (`<pack_id>:<name>`).
        key: String,
        /// Counter value.
        value: i64,
    },
    /// Display a transient on-field banner between plays.
    EmitBanner {
        /// Banner headline.
        title: String,
        /// Banner detail text.
        detail: String,
        /// Display duration in 60 Hz ticks.
        ticks: u16,
    },
    /// Queue a one-shot audio SFX cue.
    PlaySfx(SfxCue),
    /// Award bonus points to `side` in the current quarter.
    AwardBonusPoints {
        /// Receiving team side.
        side: TeamSide,
        /// Bonus points (`0..=99`).
        points: u16,
    },
}

impl CommandPolicy for AudibleCommand {
    fn required_capability(&self) -> Option<&str> {
        match self {
            Self::SetFlag { .. } | Self::SetVar { .. } => Some(CAP_MOD_STATE_WRITE),
            Self::EmitBanner { .. } => Some(CAP_MATCH_BANNER),
            Self::PlaySfx(_) => Some(CAP_AUDIO_CUE),
            Self::AwardBonusPoints { .. } => Some(CAP_MATCH_SCORE),
        }
    }

    fn state_key(&self) -> Option<&str> {
        match self {
            Self::SetFlag { key, .. } | Self::SetVar { key, .. } => Some(key.as_str()),
            Self::EmitBanner { .. } | Self::PlaySfx(_) | Self::AwardBonusPoints { .. } => None,
        }
    }
}

/// Context passed into an [`AudibleHookHandler`] during bounded event dispatch.
pub struct AudibleHookContext<'a, 'b> {
    /// Executing pack's load-order layer.
    pub layer: usize,
    /// Executing pack identifier.
    pub pack: &'a PackId,
    /// Capabilities granted to `pack`.
    pub granted: &'a CapabilitySet,
    /// Active dispatch scope enforcing per-event hook and command budgets.
    pub scope: &'a mut DispatchScope<'b>,
    /// Capability-gated command buffer for emitting follow-up mutations.
    pub commands: &'a mut CommandBuffer<AudibleCommand>,
    /// Read-only view of persistent mod state.
    pub mod_state: &'a ModStateFile,
}

impl AudibleHookContext<'_, '_> {
    /// Queues `command` under this handler's pack identity, granted
    /// capabilities, and active event budget.
    ///
    /// # Errors
    ///
    /// Returns [`CommandError`] if the capability is missing, a state key is
    /// outside this pack's `<pack_id>:` namespace, or the command limit is
    /// exceeded.
    pub fn emit(&mut self, command: AudibleCommand) -> Result<(), CommandError> {
        self.scope
            .push_command(self.commands, self.layer, self.pack, self.granted, command)
    }
}

/// Deterministic hook callback stored in [`HookRegistry`].
pub type AudibleHookFn = Arc<dyn Fn(&MatchEvent, &mut AudibleHookContext<'_, '_>) + Send + Sync>;

/// Wrapper around [`AudibleHookFn`] implementing [`fmt::Debug`].
#[derive(Clone)]
pub struct AudibleHookHandler(pub AudibleHookFn);

impl fmt::Debug for AudibleHookHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AudibleHookHandler(..)")
    }
}

/// Explicit typed host opcodes callable from `kit-script` coroutines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudibleScriptOp {
    /// Queue a transient banner: args `[Str(title), Str(detail), Int(ticks)]`.
    EmitBanner,
    /// Queue a named SFX cue: args `[Str("whistle" | "crowd_cheer" | "first_down" | ...)]`.
    PlaySfx,
    /// Award bonus points: args `[Str("away" | "home"), Int(points)]`.
    AwardBonusPoints,
    /// Read current match score: args `[Str("away" | "home")]` -> `Int(score)`.
    ReadScore,
}

fn parse_team_side(raw: &str) -> Result<TeamSide, String> {
    match raw {
        "away" => Ok(TeamSide::Away),
        "home" => Ok(TeamSide::Home),
        other => Err(format!("unknown team side `{other}` (expected away|home)")),
    }
}

fn parse_sfx_cue(raw: &str) -> Result<SfxCue, String> {
    match raw {
        "cursor_move" => Ok(SfxCue::CursorMove),
        "confirm" => Ok(SfxCue::Confirm),
        "cancel" => Ok(SfxCue::Cancel),
        "whistle" => Ok(SfxCue::Whistle),
        "hike" => Ok(SfxCue::Hike),
        "pass_throw" => Ok(SfxCue::PassThrow),
        "catch" => Ok(SfxCue::Catch),
        "incomplete" => Ok(SfxCue::Incomplete),
        "tackle" => Ok(SfxCue::Tackle),
        "break_tackle" => Ok(SfxCue::BreakTackle),
        "kick" => Ok(SfxCue::Kick),
        "first_down" => Ok(SfxCue::FirstDown),
        "crowd_cheer" => Ok(SfxCue::CrowdCheer),
        "quarter_end" => Ok(SfxCue::QuarterEnd),
        other => Err(format!("unknown SFX cue `{other}`")),
    }
}

/// Authoritative `kit-script` host bound to [`AudibleModRuntime`]'s pack
/// capability grants, command buffer, and read-only match/state snapshots.
struct AudibleScriptHost<'a> {
    grants: &'a BTreeMap<PackId, CapabilitySet>,
    commands: &'a mut CommandBuffer<AudibleCommand>,
    mod_state: &'a ModStateFile,
    scores: Option<(u16, u16)>,
}

impl AudibleScriptHost<'_> {
    fn caps_for(&self, pack: &PackId) -> CapabilitySet {
        self.grants.get(pack).cloned().unwrap_or_default()
    }
}

impl ScriptHost<AudibleScriptOp> for AudibleScriptHost<'_> {
    fn exec(
        &mut self,
        ctx: &ExecContext<'_>,
        op: &AudibleScriptOp,
        args: &[ScriptVal],
    ) -> Result<HostStep, String> {
        let caps = self.caps_for(ctx.owner);
        match op {
            AudibleScriptOp::EmitBanner => {
                let title = args
                    .first()
                    .and_then(ScriptVal::as_str)
                    .ok_or("EmitBanner expects string title at arg 0")?;
                let detail = args
                    .get(1)
                    .and_then(ScriptVal::as_str)
                    .ok_or("EmitBanner expects string detail at arg 1")?;
                let ticks = args
                    .get(2)
                    .and_then(ScriptVal::as_int)
                    .ok_or("EmitBanner expects int ticks at arg 2")?;
                let ticks = u16::try_from(ticks.clamp(1, 600)).unwrap_or(60);
                self.commands
                    .push(
                        ctx.layer,
                        ctx.owner,
                        &caps,
                        AudibleCommand::EmitBanner {
                            title: title.to_owned(),
                            detail: detail.to_owned(),
                            ticks,
                        },
                    )
                    .map_err(|e| e.to_string())?;
                Ok(HostStep::Return(ScriptVal::Unit))
            }
            AudibleScriptOp::PlaySfx => {
                let cue_name = args
                    .first()
                    .and_then(ScriptVal::as_str)
                    .ok_or("PlaySfx expects string cue name at arg 0")?;
                let cue = parse_sfx_cue(cue_name)?;
                self.commands
                    .push(ctx.layer, ctx.owner, &caps, AudibleCommand::PlaySfx(cue))
                    .map_err(|e| e.to_string())?;
                Ok(HostStep::Return(ScriptVal::Unit))
            }
            AudibleScriptOp::AwardBonusPoints => {
                let side_name = args
                    .first()
                    .and_then(ScriptVal::as_str)
                    .ok_or("AwardBonusPoints expects string side at arg 0")?;
                let side = parse_team_side(side_name)?;
                let points = args
                    .get(1)
                    .and_then(ScriptVal::as_int)
                    .ok_or("AwardBonusPoints expects int points at arg 1")?;
                let points = u16::try_from(points.clamp(0, 99)).unwrap_or(0);
                self.commands
                    .push(
                        ctx.layer,
                        ctx.owner,
                        &caps,
                        AudibleCommand::AwardBonusPoints { side, points },
                    )
                    .map_err(|e| e.to_string())?;
                Ok(HostStep::Return(ScriptVal::Unit))
            }
            AudibleScriptOp::ReadScore => {
                let side_name = args
                    .first()
                    .and_then(ScriptVal::as_str)
                    .ok_or("ReadScore expects string side at arg 0")?;
                let side = parse_team_side(side_name)?;
                let score = match (self.scores, side) {
                    (Some((away, _)), TeamSide::Away) => i64::from(away),
                    (Some((_, home)), TeamSide::Home) => i64::from(home),
                    (None, _) => 0,
                };
                Ok(HostStep::Return(ScriptVal::Int(score)))
            }
        }
    }

    fn read_flag(&mut self, _ctx: &ExecContext<'_>, key: &str) -> Result<bool, String> {
        let parsed = StateKey::parse(key).map_err(|e| e.to_string())?;
        Ok(self.mod_state.flag(&parsed))
    }

    fn write_flag(&mut self, ctx: &ExecContext<'_>, key: &str, value: bool) -> Result<(), String> {
        let caps = self.caps_for(ctx.owner);
        self.commands
            .push(
                ctx.layer,
                ctx.owner,
                &caps,
                AudibleCommand::SetFlag {
                    key: key.to_owned(),
                    value,
                },
            )
            .map_err(|e| e.to_string())
    }

    fn read_var(&mut self, _ctx: &ExecContext<'_>, key: &str) -> Result<i64, String> {
        let parsed = StateKey::parse(key).map_err(|e| e.to_string())?;
        Ok(self.mod_state.var(&parsed))
    }

    fn write_var(&mut self, ctx: &ExecContext<'_>, key: &str, value: i64) -> Result<(), String> {
        let caps = self.caps_for(ctx.owner);
        self.commands
            .push(
                ctx.layer,
                ctx.owner,
                &caps,
                AudibleCommand::SetVar {
                    key: key.to_owned(),
                    value,
                },
            )
            .map_err(|e| e.to_string())
    }
}

/// Deterministic mod runtime attached to [`crate::game_host::GameHostState`].
pub struct AudibleModRuntime {
    order: Option<PackOrderGraph>,
    grants: BTreeMap<PackId, CapabilitySet>,
    hooks: HookRegistry<AudibleHookHandler>,
    providers: ProviderRegistry<CpuPlaycallProvider>,
    scheduler: ScriptScheduler<AudibleScriptOp>,
    commands: CommandBuffer<AudibleCommand>,
    tracker: DispatchTracker,
    mod_state: ModStateFile,
    warnings: Vec<String>,
}

impl AudibleModRuntime {
    /// Creates an empty runtime for minimal sessions without mounted packs.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            order: None,
            grants: BTreeMap::new(),
            hooks: HookRegistry::new(),
            providers: ProviderRegistry::new(),
            scheduler: ScriptScheduler::new(SchedulerLimits::default()),
            commands: CommandBuffer::new(RuntimeBudget::default().max_commands_per_event),
            tracker: DispatchTracker::new(),
            mod_state: ModStateFile::empty(),
            warnings: Vec::new(),
        }
    }

    /// Creates a runtime bound to mounted `content`'s [`PackOrderGraph`] and
    /// per-pack granted [`CapabilitySet`]s.
    ///
    /// # Errors
    ///
    /// Returns [`OrderGraphError`] if `content` contains duplicate pack IDs.
    pub fn from_content(
        content: &Content,
        grants: BTreeMap<PackId, CapabilitySet>,
    ) -> Result<Self, OrderGraphError> {
        let order = PackOrderGraph::from_content(content)?;
        Ok(Self {
            order: Some(order),
            grants,
            hooks: HookRegistry::new(),
            providers: ProviderRegistry::new(),
            scheduler: ScriptScheduler::new(SchedulerLimits::default()),
            commands: CommandBuffer::new(RuntimeBudget::default().max_commands_per_event),
            tracker: DispatchTracker::new(),
            mod_state: ModStateFile::empty(),
            warnings: Vec::new(),
        })
    }

    /// Returns the mounted [`PackOrderGraph`], if backed by mounted packs.
    #[must_use]
    pub fn order_graph(&self) -> Option<&PackOrderGraph> {
        self.order.as_ref()
    }

    /// Returns the granted [`CapabilitySet`] for `pack`.
    #[must_use]
    pub fn capabilities_for(&self, pack: &PackId) -> CapabilitySet {
        self.grants.get(pack).cloned().unwrap_or_default()
    }

    /// Installs a validated [`HookRegistry`] built against [`Self::order_graph`].
    pub fn set_hooks(&mut self, hooks: HookRegistry<AudibleHookHandler>) {
        self.hooks = hooks;
    }

    /// Installs a validated [`ProviderRegistry`] built against [`Self::order_graph`].
    pub fn set_providers(&mut self, providers: ProviderRegistry<CpuPlaycallProvider>) {
        self.providers = providers;
    }

    /// Returns the winning CPU play-calling provider, if any pack registered one.
    #[must_use]
    pub fn cpu_playcall_provider(&self) -> Option<CpuPlaycallProvider> {
        let slot = ProviderSlotId::new(SLOT_CPU_PLAYCALL).ok()?;
        self.providers.get(&slot).map(|reg| reg.provider.clone())
    }

    /// Builds a validated [`HookRegistry`] against this runtime's pack order graph.
    ///
    /// # Errors
    ///
    /// Returns [`HookError`]s if unordered overlays register conflicting
    /// [`HookPhase::Replace`] handlers or invalid layer metadata.
    pub fn build_hooks(
        &self,
        builder: kit_runtime::hooks::HookRegistryBuilder<AudibleHookHandler>,
    ) -> Result<HookRegistry<AudibleHookHandler>, Vec<HookError>> {
        let order = self
            .order
            .as_ref()
            .expect("build_hooks requires a mounted PackOrderGraph");
        builder.build(order)
    }

    /// Builds a validated [`ProviderRegistry`] against this runtime's pack order graph.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderError`]s if unordered overlays claim the same provider slot.
    pub fn build_providers(
        &self,
        builder: kit_runtime::provider::ProviderRegistryBuilder<CpuPlaycallProvider>,
    ) -> Result<ProviderRegistry<CpuPlaycallProvider>, Vec<ProviderError>> {
        let order = self
            .order
            .as_ref()
            .expect("build_providers requires a mounted PackOrderGraph");
        builder.build(order)
    }

    /// Spawns a validated `kit-script` coroutine owned by `(layer, owner)`.
    ///
    /// # Errors
    ///
    /// Returns [`SchedulerError`] if validation fails or coroutine limits are exceeded.
    pub fn spawn_script(
        &mut self,
        layer: usize,
        owner: PackId,
        program: Arc<ScriptProgram<AudibleScriptOp>>,
    ) -> Result<CoroutineId, SchedulerError> {
        self.scheduler.spawn(layer, owner, program)
    }

    /// Delivers a named signal to waiting coroutines.
    pub fn deliver_signal(&mut self, name: &str, payload: &ScriptVal) {
        let rep = self
            .scheduler
            .deliver_signal(name, payload, ScriptBudget::default());
        for (cid, owner, err) in rep.faulted {
            self.warnings.push(format!(
                "script coroutine {cid:?} (pack `{owner}`) faulted on signal `{name}`: {err}"
            ));
        }
    }

    /// Returns the live persistent [`ModStateFile`] sidecar updated by committed
    /// mod commands.
    #[must_use]
    pub const fn mod_state(&self) -> &ModStateFile {
        &self.mod_state
    }

    /// Drains any non-fatal runtime warnings (such as faulted mod coroutines or
    /// budget violations).
    pub fn drain_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// Runs one deterministic host tick after `session.step(..)`:
    /// 1. Drains [`MatchEvent`]s from `session` and dispatches 5-phase hooks
    ///    under [`DispatchTracker`],
    /// 2. Delivers match-event signals and ticks all [`ScriptScheduler`]
    ///    coroutines under [`SchedulerBudget::default`], and
    /// 3. Commits all authorized [`AudibleCommand`]s atomically to `session`
    ///    and [`ModStateFile`].
    pub fn on_tick(&mut self, session: &mut GameSession) {
        let match_events = session.drain_match_events();
        for event in &match_events {
            self.dispatch_match_event(event);
            let (sig_name, payload) = event_signal(event);
            self.deliver_signal(sig_name, &payload);
        }

        if self.scheduler.active_count() > 0 {
            let mut host = AudibleScriptHost {
                grants: &self.grants,
                commands: &mut self.commands,
                mod_state: &self.mod_state,
                scores: session.match_scores(),
            };
            let report = self
                .scheduler
                .tick_all(&mut host, SchedulerBudget::default());
            for (cid, owner, err) in report.faulted {
                self.warnings.push(format!(
                    "script coroutine {cid:?} (pack `{owner}`) faulted: {err}"
                ));
            }
        }

        self.commit_commands(session);
    }

    fn dispatch_match_event(&mut self, event: &MatchEvent) {
        let hook_name = match_event_hook_name(event);
        let Ok(hook_id) = HookId::new(hook_name) else {
            return;
        };
        let has_any = [
            HookPhase::Observe,
            HookPhase::Before,
            HookPhase::Replace,
            HookPhase::After,
        ]
        .iter()
        .any(|&phase| !self.hooks.handlers(&hook_id, phase).is_empty());
        if !has_any {
            return;
        }

        let grants = &self.grants;
        let hooks = &self.hooks;
        let commands = &mut self.commands;
        let mod_state = &self.mod_state;
        let warnings = &mut self.warnings;

        let res = self.tracker.enter(RuntimeBudget::default(), |scope| {
            for phase in [
                HookPhase::Observe,
                HookPhase::Before,
                HookPhase::Replace,
                HookPhase::After,
            ] {
                for reg in hooks.handlers(&hook_id, phase) {
                    if let Err(err) = scope.record_hook() {
                        warnings.push(format!("hook `{hook_name}` stopped: {err}"));
                        return;
                    }
                    let granted = grants.get(&reg.meta.pack).cloned().unwrap_or_default();
                    let mut ctx = AudibleHookContext {
                        layer: reg.meta.layer,
                        pack: &reg.meta.pack,
                        granted: &granted,
                        scope,
                        commands,
                        mod_state,
                    };
                    (reg.handler.0)(event, &mut ctx);
                }
            }
        });
        if let Err(err) = res {
            warnings.push(format!("hook `{hook_name}` reentry rejected: {err}"));
        }
    }

    fn commit_commands(&mut self, session: &mut GameSession) {
        for envelope in self.commands.drain() {
            match envelope.command {
                AudibleCommand::SetFlag { key, value } => {
                    if let Ok(state_key) = StateKey::parse(&key) {
                        self.mod_state.set_flag(&state_key, value);
                    }
                }
                AudibleCommand::SetVar { key, value } => {
                    if let Ok(state_key) = StateKey::parse(&key) {
                        self.mod_state.set_var(&state_key, value);
                    }
                }
                AudibleCommand::EmitBanner {
                    title,
                    detail,
                    ticks,
                } => {
                    let _ = session.show_mod_banner(&title, &detail, ticks);
                }
                AudibleCommand::PlaySfx(cue) => {
                    session.push_audio_event(AudioEvent::PlaySfx(cue));
                }
                AudibleCommand::AwardBonusPoints { side, points } => {
                    let _ = session.award_bonus_points(side, points);
                }
            }
        }
    }
}

const fn match_event_hook_name(event: &MatchEvent) -> &'static str {
    match event {
        MatchEvent::PlayStart { .. } => HOOK_PLAY_START,
        MatchEvent::Snap { .. } => HOOK_SNAP,
        MatchEvent::PlayEnd { .. } => HOOK_PLAY_END,
        MatchEvent::Score { .. } => HOOK_SCORE,
    }
}

fn event_signal(event: &MatchEvent) -> (&'static str, ScriptVal) {
    match event {
        MatchEvent::PlayStart { down, .. } => (HOOK_PLAY_START, ScriptVal::Int(i64::from(*down))),
        MatchEvent::Snap { play_slot, .. } => (HOOK_SNAP, ScriptVal::Int(i64::from(*play_slot))),
        MatchEvent::PlayEnd { gain, .. } => (HOOK_PLAY_END, ScriptVal::Int(i64::from(*gain))),
        MatchEvent::Score { points, .. } => (HOOK_SCORE, ScriptVal::Int(i64::from(*points))),
    }
}
