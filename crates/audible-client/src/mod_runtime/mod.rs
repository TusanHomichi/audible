//! Deterministic Phase 1 (`kit-expr`) + Phase 2 (`kit-runtime` + `kit-script` +
//! `kit-state`) mod runtime integration for `audible-client`.
//!
//! - [`PackMatchRules`] adapts compiled `kit-expr` overrides (`CompiledRules`)
//!   and a shared `kit-runtime` CPU play-calling provider onto `audible-core`'s
//!   zero-dependency [`audible_core::MatchRules`] seam, surfacing runtime faults
//!   while falling back safely to [`audible_core::VanillaRules`].
//! - [`AudibleModRuntime`] binds `kit-pack`'s mounted [`PackOrderGraph`] to
//!   strict 5-phase [`HookRegistry`] dispatch:
//!   - [`HookPhase::Register`]: executed once at startup/mount via
//!     [`AudibleModRuntime::dispatch_register`].
//!   - [`HookPhase::Observe`]: strictly read-only (`emit` and `veto` are
//!     forbidden).
//!   - [`HookPhase::Before`]: pre-action interceptor that may emit commands or
//!     [`AudibleHookContext::veto`] the action (skipping `Replace` and `After`).
//!   - [`HookPhase::Replace`]: exclusive replacement (ordered conflict-checked
//!     via [`PackOrderGraph`]); runs only when not vetoed.
//!   - [`HookPhase::After`]: post-outcome follow-up commands; runs only when not
//!     vetoed.
//! - Declarative pack `hooks` and `scripts` from `rules/*.json` are mounted,
//!   validated, registered, and spawned automatically in production hosts, and
//!   [`ModStateFile`] persists atomically under the pack's isolated
//!   [`kit_pack::saves::SavePlan`] profile directory.

mod declarative;
mod rules_adapter;
mod script_host;
mod types;
mod wasm_provider;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use audible_core::{AudioEvent, GameSession, MatchEvent, TeamSide};
use audible_schema::CompiledRules;
use kit_pack::loader::Content;
use kit_pack::manifest::PackId;
use kit_pack::saves::{SavePlan, save_dir};
use kit_runtime::{
    CapabilitySet, CommandBuffer, DispatchTracker, HookError, HookId, HookMeta, HookPhase,
    HookRegistry, OrderGraphError, PackOrderGraph, ProviderError, ProviderRegistry, ProviderSlotId,
    RuntimeBudget,
};
use kit_script::{
    CoroutineId, SchedulerBudget, SchedulerLimits, ScriptBudget, ScriptProgram, ScriptScheduler,
    ScriptVal,
};
use kit_state::{ModStateFile, StateKey};

use declarative::{
    event_signal, lower_declared_hook, match_event_hook_name, parse_hook_phase,
    read_mod_state_file, write_mod_state_file,
};
use script_host::{AudibleScriptHost, lower_declared_script};

pub use rules_adapter::{
    CpuPlaycallFn, CpuPlaycallOutcome, CpuPlaycallProvider, PackMatchRules, SharedCpuPlaycall,
    SharedRuleDiagnostics,
};
pub use script_host::AudibleScriptOp;
pub use types::{
    AudibleCommand, AudibleHookContext, AudibleHookFn, AudibleHookHandler, HookEmitError,
    SpawnScriptError,
};
pub use wasm_provider::WASM_ABI_MODULE;

/// Host capability granting `<pack_id>:` flag/counter writes into [`ModStateFile`].
pub const CAP_MOD_STATE_WRITE: &str = "mod_state.write";
/// Host capability granting transient match banner display commands.
pub const CAP_MATCH_BANNER: &str = "match.banner";
/// Host capability granting bonus-point awards during a match.
pub const CAP_MATCH_SCORE: &str = "match.score";
/// Host capability granting one-shot SFX cue playback commands.
pub const CAP_AUDIO_CUE: &str = "audio.cue";
/// Host capability granting sandboxed WebAssembly (`kit-wasm`) AI subsystem registration.
pub const CAP_WASM_AI: &str = "wasm_ai";

/// All host capabilities advertised by Audible's desktop client.
pub const AUDIBLE_HOST_CAPABILITIES: [&str; 5] = [
    CAP_MOD_STATE_WRITE,
    CAP_MATCH_BANNER,
    CAP_MATCH_SCORE,
    CAP_AUDIO_CUE,
    CAP_WASM_AI,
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

/// Maximum bonus points a single [`AudibleCommand::AwardBonusPoints`] may grant.
pub const MAX_BONUS_POINTS_PER_CMD: u16 = 100;

/// Sidecar filename persisted inside the active [`SavePlan`] profile directory.
pub const MOD_STATE_FILE: &str = "audible.mod_state.json";

/// Returns the set of host capabilities offered by Audible.
#[must_use]
pub fn audible_host_capabilities() -> BTreeSet<String> {
    AUDIBLE_HOST_CAPABILITIES
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

/// Deterministic mod runtime attached to [`crate::game_host::GameHostState`].
pub struct AudibleModRuntime {
    order: Option<PackOrderGraph>,
    grants: BTreeMap<PackId, CapabilitySet>,
    hooks: HookRegistry<AudibleHookHandler>,
    providers: ProviderRegistry<CpuPlaycallProvider>,
    shared_cpu_playcall: SharedCpuPlaycall,
    shared_rule_diagnostics: SharedRuleDiagnostics,
    shared_mod_state: wasm_provider::SharedModStateSnapshot,
    scheduler: ScriptScheduler<AudibleScriptOp>,
    commands: CommandBuffer<AudibleCommand>,
    tracker: DispatchTracker,
    mod_state: ModStateFile,
    mod_state_dirty: bool,
    mod_state_locked: bool,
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
            shared_cpu_playcall: Arc::new(RwLock::new(None)),
            shared_rule_diagnostics: Arc::new(Mutex::new(BTreeSet::new())),
            shared_mod_state: Arc::new(RwLock::new(ModStateFile::empty())),
            scheduler: ScriptScheduler::new(SchedulerLimits::default()),
            commands: CommandBuffer::new(RuntimeBudget::default().max_commands_per_event),
            tracker: DispatchTracker::new(),
            mod_state: ModStateFile::empty(),
            mod_state_dirty: false,
            mod_state_locked: false,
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
            shared_cpu_playcall: Arc::new(RwLock::new(None)),
            shared_rule_diagnostics: Arc::new(Mutex::new(BTreeSet::new())),
            shared_mod_state: Arc::new(RwLock::new(ModStateFile::empty())),
            scheduler: ScriptScheduler::new(SchedulerLimits::default()),
            commands: CommandBuffer::new(RuntimeBudget::default().max_commands_per_event),
            tracker: DispatchTracker::new(),
            mod_state: ModStateFile::empty(),
            mod_state_dirty: false,
            mod_state_locked: false,
            warnings: Vec::new(),
        })
    }

    /// Returns the mounted [`PackOrderGraph`], if backed by mounted packs.
    #[must_use]
    pub fn order_graph(&self) -> Option<&PackOrderGraph> {
        self.order.as_ref()
    }

    /// Returns the number of currently active `kit-script` coroutines.
    #[must_use]
    pub fn active_script_count(&self) -> usize {
        self.scheduler.active_count()
    }

    /// Returns the number of registered hook points.
    #[must_use]
    pub fn hook_point_count(&self) -> usize {
        self.hooks.hook_ids().count()
    }

    /// Returns the shared CPU play-calling provider slot connected to
    /// [`PackMatchRules`].
    #[must_use]
    pub fn shared_cpu_playcall(&self) -> SharedCpuPlaycall {
        Arc::clone(&self.shared_cpu_playcall)
    }

    /// Returns the shared runtime formula/rule diagnostic sink connected to
    /// [`PackMatchRules`].
    #[must_use]
    pub fn shared_rule_diagnostics(&self) -> SharedRuleDiagnostics {
        Arc::clone(&self.shared_rule_diagnostics)
    }

    pub(super) fn shared_mod_state_snapshot(&self) -> wasm_provider::SharedModStateSnapshot {
        Arc::clone(&self.shared_mod_state)
    }

    fn has_wasm_providers(&self) -> bool {
        let Ok(slot) = ProviderSlotId::new(SLOT_CPU_PLAYCALL) else {
            return false;
        };
        self.providers
            .get(&slot)
            .is_some_and(|reg| reg.source.provider_id.starts_with("wasm:"))
    }

    fn sync_mod_state_snapshot(&self) {
        if !self.has_wasm_providers() {
            return;
        }
        if let Ok(mut guard) = self.shared_mod_state.write() {
            *guard = self.mod_state.clone();
        }
    }

    /// Returns the granted [`CapabilitySet`] for `pack`.
    #[must_use]
    pub fn capabilities_for(&self, pack: &PackId) -> CapabilitySet {
        self.grants.get(pack).cloned().unwrap_or_default()
    }

    /// Atomically validates and installs declarative `hooks` and `scripts`
    /// compiled from `rules/*.json` into this runtime and runs
    /// [`Self::dispatch_register`].
    ///
    /// All hooks, commands, SFX cues, script programs, owner checks, and
    /// scheduler limits are validated into staging structures before mutating
    /// `self`, so any error leaves hooks, scripts, and mod state untouched.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic if any declared hook conflicts under
    /// [`PackOrderGraph`] or any declared hook/script fails validation or
    /// scheduler limits.
    pub fn install_declared_rules(&mut self, rules: &CompiledRules) -> Result<(), String> {
        let staged_hooks = if rules.hooks().is_empty() {
            None
        } else {
            let mut builder = HookRegistry::builder();
            for decl in rules.hooks() {
                let hook_id = HookId::new(decl.hook.clone())
                    .map_err(|err| format!("hook `{}`: {err}", decl.id))?;
                let phase = parse_hook_phase(&decl.phase)?;
                let granted = self.capabilities_for(&decl.pack);
                let handler = lower_declared_hook(decl, &granted, self.shared_rule_diagnostics())?;
                builder.register(
                    hook_id,
                    HookMeta {
                        layer: decl.layer,
                        pack: decl.pack.clone(),
                        handler_id: decl.id.clone(),
                        phase,
                        priority: decl.priority,
                    },
                    handler,
                );
            }
            let registry = self.build_hooks(builder).map_err(|errs| {
                errs.into_iter()
                    .map(|e| e.to_string())
                    .collect::<Vec<_>>()
                    .join("\n")
            })?;
            Some(registry)
        };

        let limits = SchedulerLimits::default();
        let mut staged_scheduler = ScriptScheduler::new(limits);
        let mut lowered_scripts = Vec::with_capacity(rules.scripts().len());
        if self.scheduler.active_count() + rules.scripts().len() > limits.max_coroutines {
            return Err(format!(
                "declared scripts ({}) would exceed scheduler limit ({}) with {} active coroutines",
                rules.scripts().len(),
                limits.max_coroutines,
                self.scheduler.active_count(),
            ));
        }
        for script in rules.scripts() {
            let expected = self
                .order
                .as_ref()
                .and_then(|o| o.pack_id(script.layer))
                .cloned();
            if expected.as_ref() != Some(&script.pack) {
                return Err(format!(
                    "script `{}`: {}",
                    script.id,
                    SpawnScriptError::InvalidOwner {
                        layer: script.layer,
                        owner: script.pack.clone(),
                        expected,
                    }
                ));
            }
            let granted = self.capabilities_for(&script.pack);
            let prog = lower_declared_script(script, &granted)
                .map_err(|err| format!("script `{}`: {err}", script.id))?;
            staged_scheduler
                .spawn(script.layer, script.pack.clone(), Arc::clone(&prog))
                .map_err(|err| format!("script `{}`: {err}", script.id))?;
            lowered_scripts.push((script.layer, script.pack.clone(), prog));
        }

        let staged_providers = wasm_provider::stage_wasm_providers(self, rules.wasm_providers())?;

        // All validation passed; commit atomically.
        if let Some(registry) = staged_hooks {
            self.set_hooks(registry);
        }
        if let Some(providers) = staged_providers {
            self.set_providers(providers);
        }
        if !lowered_scripts.is_empty() {
            if self.scheduler.active_count() == 0 {
                self.scheduler = staged_scheduler;
            } else {
                for (layer, pack, prog) in lowered_scripts {
                    self.scheduler
                        .spawn(layer, pack, prog)
                        .map_err(|err| format!("atomic script commit failed: {err}"))?;
                }
            }
        }

        self.dispatch_register();
        Ok(())
    }

    /// Installs a validated [`HookRegistry`] built against [`Self::order_graph`].
    pub fn set_hooks(&mut self, hooks: HookRegistry<AudibleHookHandler>) {
        self.hooks = hooks;
    }

    /// Installs a validated [`ProviderRegistry`] built against [`Self::order_graph`]
    /// and updates the shared CPU play-calling provider read by [`PackMatchRules`].
    pub fn set_providers(&mut self, providers: ProviderRegistry<CpuPlaycallProvider>) {
        self.providers = providers;
        let next = self.cpu_playcall_provider();
        if let Ok(mut guard) = self.shared_cpu_playcall.write() {
            *guard = next;
        }
        self.sync_mod_state_snapshot();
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
        let Some(order) = self.order.as_ref() else {
            return Err(vec![HookError::InvalidId(
                "cannot build hooks without a mounted PackOrderGraph".to_owned(),
            )]);
        };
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
        let Some(order) = self.order.as_ref() else {
            return Err(vec![ProviderError::InvalidId(
                "cannot build providers without a mounted PackOrderGraph".to_owned(),
            )]);
        };
        builder.build(order)
    }

    /// Spawns a validated `kit-script` coroutine owned by `(layer, owner)` after
    /// verifying `(layer, owner)` against the mounted [`PackOrderGraph`].
    ///
    /// # Errors
    ///
    /// Returns [`SpawnScriptError::InvalidOwner`] if `(layer, owner)` disagrees
    /// with the mounted pack order graph, or [`SpawnScriptError::Scheduler`] if
    /// validation fails or coroutine limits are exceeded.
    pub fn spawn_script(
        &mut self,
        layer: usize,
        owner: PackId,
        program: Arc<ScriptProgram<AudibleScriptOp>>,
    ) -> Result<CoroutineId, SpawnScriptError> {
        let expected = self.order.as_ref().and_then(|o| o.pack_id(layer)).cloned();
        if expected.as_ref() != Some(&owner) {
            return Err(SpawnScriptError::InvalidOwner {
                layer,
                owner,
                expected,
            });
        }
        self.scheduler
            .spawn(layer, owner, program)
            .map_err(SpawnScriptError::Scheduler)
    }

    /// Executes all [`HookPhase::Register`] handlers across every registered
    /// hook point once during startup/mount initialization and commits any
    /// emitted state-initialization commands into [`ModStateFile`].
    pub fn dispatch_register(&mut self) {
        let hook_ids: Vec<HookId> = self.hooks.hook_ids().cloned().collect();
        let synthetic_event = MatchEvent::PlayStart {
            offense: TeamSide::Away,
            down: 1,
            yards_to_go: 10,
            play_slot: 0,
            play_guessed: false,
        };
        for hook_id in hook_ids {
            if self
                .hooks
                .handlers(&hook_id, HookPhase::Register)
                .is_empty()
            {
                continue;
            }
            let grants = &self.grants;
            let hooks = &self.hooks;
            let commands = &mut self.commands;
            let mod_state = &self.mod_state;
            let warnings = &mut self.warnings;

            let res = self.tracker.enter(RuntimeBudget::default(), |scope| {
                for reg in hooks.handlers(&hook_id, HookPhase::Register) {
                    if let Err(err) = scope.record_hook() {
                        warnings.push(format!("register hook `{hook_id}` stopped: {err}"));
                        return;
                    }
                    let granted = grants.get(&reg.meta.pack).cloned().unwrap_or_default();
                    let mut ctx = AudibleHookContext {
                        layer: reg.meta.layer,
                        pack: &reg.meta.pack,
                        phase: HookPhase::Register,
                        granted: &granted,
                        scope,
                        commands,
                        mod_state,
                        vetoed: false,
                    };
                    (reg.handler.0)(&synthetic_event, &mut ctx);
                }
            });
            if let Err(err) = res {
                warnings.push(format!("register hook `{hook_id}` reentry rejected: {err}"));
            }
        }
        let mut deferred = Vec::new();
        let mut state_changed = false;
        for envelope in self.commands.drain() {
            match envelope.command {
                AudibleCommand::SetFlag { key, value } => {
                    if let Ok(state_key) = StateKey::parse(&key) {
                        self.mod_state.set_flag(&state_key, value);
                        self.mod_state_dirty = true;
                        state_changed = true;
                    }
                }
                AudibleCommand::SetVar { key, value } => {
                    if let Ok(state_key) = StateKey::parse(&key) {
                        self.mod_state.set_var(&state_key, value);
                        self.mod_state_dirty = true;
                        state_changed = true;
                    }
                }
                other => deferred.push((envelope.layer, envelope.pack, other)),
            }
        }
        for (layer, pack, cmd) in deferred {
            let granted = self.capabilities_for(&pack);
            let _ = self.commands.push(layer, &pack, &granted, cmd);
        }
        if state_changed {
            self.sync_mod_state_snapshot();
        }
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

    /// Returns whether [`ModStateFile`] has uncommitted mutations since the last
    /// load or save.
    #[must_use]
    pub const fn is_mod_state_dirty(&self) -> bool {
        self.mod_state_dirty
    }

    /// Returns whether mod-state persistence is locked fail-closed because a
    /// previous [`Self::load_mod_state`] failed (preventing overwrites of an
    /// unreadable or newer-schema save file on disk).
    #[must_use]
    pub const fn is_mod_state_locked(&self) -> bool {
        self.mod_state_locked
    }

    /// Returns the isolated on-disk path for [`MOD_STATE_FILE`] under
    /// `saves_root` and `save_plan`.
    #[must_use]
    pub fn mod_state_path(saves_root: &Path, save_plan: &SavePlan) -> PathBuf {
        save_dir(saves_root, &save_plan.scope).join(MOD_STATE_FILE)
    }

    /// Loads [`ModStateFile`] from the isolated `save_plan` directory under
    /// `saves_root`, returning `Ok(true)` if an existing file was loaded or
    /// `Ok(false)` if none existed yet.
    ///
    /// On error (corrupt JSON, unsupported newer schema, symlink, or I/O error),
    /// locks persistence fail-closed ([`Self::is_mod_state_locked`]) so later
    /// flushes never overwrite the existing file on disk.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic string if the file is a symlink/non-regular file,
    /// exceeds [`kit_state::StateLimits::default`], or fails strict decoding.
    pub fn load_mod_state(
        &mut self,
        saves_root: &Path,
        save_plan: &SavePlan,
    ) -> Result<bool, String> {
        let path = Self::mod_state_path(saves_root, save_plan);
        match read_mod_state_file(&path) {
            Ok(Some(parsed)) => {
                self.mod_state = parsed;
                self.mod_state_dirty = false;
                self.mod_state_locked = false;
                self.sync_mod_state_snapshot();
                Ok(true)
            }
            Ok(None) => {
                self.mod_state = ModStateFile::empty();
                self.mod_state_dirty = false;
                self.mod_state_locked = false;
                self.sync_mod_state_snapshot();
                Ok(false)
            }
            Err(err) => {
                self.mod_state = ModStateFile::empty();
                self.mod_state_dirty = false;
                self.mod_state_locked = true;
                self.sync_mod_state_snapshot();
                self.warnings.push(format!(
                    "mod state persistence locked after failed load: {err}"
                ));
                Err(err)
            }
        }
    }

    /// Atomically persists [`ModStateFile`] to the isolated `save_plan`
    /// directory under `saves_root` via `kit_io::replace_atomic`.
    ///
    /// Refuses to overwrite the file on disk when [`Self::is_mod_state_locked`]
    /// is set after a failed load.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic string if persistence is locked, or if validation,
    /// directory creation, or atomic replacement fails.
    pub fn save_mod_state(
        &mut self,
        saves_root: &Path,
        save_plan: &SavePlan,
    ) -> Result<(), String> {
        let path = Self::mod_state_path(saves_root, save_plan);
        if self.mod_state_locked {
            return Err(format!(
                "{}: mod state persistence is locked after a failed load; refusing to overwrite existing file",
                path.display()
            ));
        }
        write_mod_state_file(&path, &self.mod_state)?;
        self.mod_state_dirty = false;
        Ok(())
    }

    /// Records a non-fatal runtime warning to be surfaced by host logs/CLI.
    pub fn push_warning(&mut self, warning: impl Into<String>) {
        self.warnings.push(warning.into());
    }

    /// Drains all non-fatal runtime warnings (faulted coroutines, hook budget
    /// warnings, and runtime formula/rule evaluation diagnostics).
    pub fn drain_warnings(&mut self) -> Vec<String> {
        let mut out = std::mem::take(&mut self.warnings);
        if let Ok(mut set) = self.shared_rule_diagnostics.lock() {
            out.extend(std::mem::take(&mut *set));
        }
        out
    }

    /// Runs one deterministic host tick after `session.step(..)`:
    /// 1. Drains [`MatchEvent`]s from `session` and dispatches 5-phase hooks
    ///    (`Observe` -> `Before` -> [`Replace` + `After` unless vetoed]) under
    ///    [`DispatchTracker`],
    /// 2. Delivers match-event signals and ticks all [`ScriptScheduler`]
    ///    coroutines under [`SchedulerBudget::default`], and
    /// 3. Commits all authorized [`AudibleCommand`]s atomically to `session`
    ///    and [`ModStateFile`].
    pub fn on_tick(&mut self, session: &mut GameSession) {
        let match_events = session.drain_match_events();
        for event in &match_events {
            let vetoed = self.dispatch_match_event(event);
            if !vetoed {
                let (sig_name, payload) = event_signal(event);
                self.deliver_signal(sig_name, &payload);
            }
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

    fn dispatch_match_event(&mut self, event: &MatchEvent) -> bool {
        let hook_name = match_event_hook_name(event);
        let Ok(hook_id) = HookId::new(hook_name) else {
            return false;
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
            return false;
        }

        let grants = &self.grants;
        let hooks = &self.hooks;
        let commands = &mut self.commands;
        let mod_state = &self.mod_state;
        let warnings = &mut self.warnings;

        let res = self.tracker.enter(RuntimeBudget::default(), |scope| {
            let mut vetoed = false;
            for phase in [
                HookPhase::Observe,
                HookPhase::Before,
                HookPhase::Replace,
                HookPhase::After,
            ] {
                if vetoed && matches!(phase, HookPhase::Replace | HookPhase::After) {
                    break;
                }
                for reg in hooks.handlers(&hook_id, phase) {
                    if let Err(err) = scope.record_hook() {
                        warnings.push(format!("hook `{hook_name}` stopped: {err}"));
                        return vetoed;
                    }
                    let granted = grants.get(&reg.meta.pack).cloned().unwrap_or_default();
                    let mut ctx = AudibleHookContext {
                        layer: reg.meta.layer,
                        pack: &reg.meta.pack,
                        phase,
                        granted: &granted,
                        scope,
                        commands,
                        mod_state,
                        vetoed,
                    };
                    (reg.handler.0)(event, &mut ctx);
                    if ctx.is_vetoed() {
                        vetoed = true;
                    }
                }
            }
            vetoed
        });
        match res {
            Ok(vetoed) => vetoed,
            Err(err) => {
                warnings.push(format!("hook `{hook_name}` reentry rejected: {err}"));
                false
            }
        }
    }

    fn commit_commands(&mut self, session: &mut GameSession) {
        let mut state_changed = false;
        for envelope in self.commands.drain() {
            match envelope.command {
                AudibleCommand::SetFlag { key, value } => {
                    if let Ok(state_key) = StateKey::parse(&key) {
                        self.mod_state.set_flag(&state_key, value);
                        self.mod_state_dirty = true;
                        state_changed = true;
                    }
                }
                AudibleCommand::SetVar { key, value } => {
                    if let Ok(state_key) = StateKey::parse(&key) {
                        self.mod_state.set_var(&state_key, value);
                        self.mod_state_dirty = true;
                        state_changed = true;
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
                    let capped = points.min(MAX_BONUS_POINTS_PER_CMD);
                    if !session.award_bonus_points(side, capped) {
                        self.warnings.push(format!(
                            "pack `{}`: ignored AwardBonusPoints({side:?}, {capped}) because no active in-progress match is running",
                            envelope.pack
                        ));
                    }
                }
            }
        }
        if state_changed {
            self.sync_mod_state_snapshot();
        }
    }
}
