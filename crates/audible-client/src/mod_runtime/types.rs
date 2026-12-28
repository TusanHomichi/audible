//! Public command, hook context, and error types for [`super::AudibleModRuntime`].

use std::error::Error;
use std::fmt;
use std::sync::Arc;

use audible_core::{MatchEvent, SfxCue, TeamSide};
use kit_pack::manifest::PackId;
use kit_runtime::{
    CapabilitySet, CommandBuffer, CommandError, CommandPolicy, DispatchScope, HookPhase,
};
use kit_script::SchedulerError;
use kit_state::ModStateFile;

use super::{CAP_AUDIO_CUE, CAP_MATCH_BANNER, CAP_MATCH_SCORE, CAP_MOD_STATE_WRITE};

/// Failure when emitting a command or vetoing from an [`AudibleHookContext`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookEmitError {
    /// Handlers in [`HookPhase::Observe`] are strictly read-only and may not emit commands.
    ObservePhaseForbidden,
    /// Only handlers in [`HookPhase::Before`] may veto an event.
    VetoOnlyInBeforePhase,
    /// Underlying [`CommandBuffer`] authorization, namespace, or budget failure.
    Command(CommandError),
}

impl fmt::Display for HookEmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ObservePhaseForbidden => {
                f.write_str("observe-phase hook handlers are read-only and cannot emit commands")
            }
            Self::VetoOnlyInBeforePhase => {
                f.write_str("only before-phase hook handlers may veto an event")
            }
            Self::Command(err) => err.fmt(f),
        }
    }
}

impl Error for HookEmitError {}

impl From<CommandError> for HookEmitError {
    fn from(err: CommandError) -> Self {
        Self::Command(err)
    }
}

/// Failure when spawning a `kit-script` coroutine on [`super::AudibleModRuntime`].
#[derive(Debug)]
pub enum SpawnScriptError {
    /// `(layer, owner)` does not match the mounted [`kit_runtime::PackOrderGraph`].
    InvalidOwner {
        /// Supplied load-order layer.
        layer: usize,
        /// Supplied pack identifier.
        owner: PackId,
        /// Authoritative pack identifier at `layer`, if any.
        expected: Option<PackId>,
    },
    /// Underlying `kit-script` validation or scheduler limit error.
    Scheduler(SchedulerError),
}

impl fmt::Display for SpawnScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidOwner {
                layer,
                owner,
                expected,
            } => write!(
                f,
                "script owner `{owner}` does not match mounted pack at layer {layer} (expected {expected:?})"
            ),
            Self::Scheduler(err) => err.fmt(f),
        }
    }
}

impl Error for SpawnScriptError {}

impl From<SchedulerError> for SpawnScriptError {
    fn from(err: SchedulerError) -> Self {
        Self::Scheduler(err)
    }
}

/// Typed commands emitted by hooks and scripts into [`CommandBuffer`] and
/// committed deterministically onto [`audible_core::GameSession`] and [`ModStateFile`].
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
    /// Display a non-intrusive HUD banner overlay.
    EmitBanner {
        /// Banner headline.
        title: String,
        /// Banner detail text.
        detail: String,
        /// Display duration in unpaused 60 Hz ticks.
        ticks: u16,
    },
    /// Queue a one-shot audio SFX cue.
    PlaySfx(SfxCue),
    /// Award bonus points to `side` in the current quarter (capped at [`super::MAX_BONUS_POINTS_PER_CMD`]).
    AwardBonusPoints {
        /// Receiving team side.
        side: TeamSide,
        /// Bonus points (`0..=super::MAX_BONUS_POINTS_PER_CMD`).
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

/// Sealed context passed into an [`AudibleHookHandler`] during bounded event
/// dispatch. Authorization metadata (`layer`, `owner`, `phase`, `granted`,
/// `scope`, `commands`) is private so handlers can never spoof pack identity or
/// bypass phase/capability/budget gates.
pub struct AudibleHookContext<'a, 'b> {
    pub(super) layer: usize,
    pub(super) pack: &'a PackId,
    pub(super) phase: HookPhase,
    pub(super) granted: &'a CapabilitySet,
    pub(super) scope: &'a mut DispatchScope<'b>,
    pub(super) commands: &'a mut CommandBuffer<AudibleCommand>,
    pub(super) mod_state: &'a ModStateFile,
    pub(super) vetoed: bool,
}

impl AudibleHookContext<'_, '_> {
    /// Authoritative load-order layer of the executing handler.
    #[must_use]
    pub const fn layer(&self) -> usize {
        self.layer
    }

    /// Authoritative pack identifier of the executing handler.
    #[must_use]
    pub const fn owner(&self) -> &PackId {
        self.pack
    }

    /// Active execution [`HookPhase`] of this handler invocation.
    #[must_use]
    pub const fn phase(&self) -> HookPhase {
        self.phase
    }

    /// Read-only view of capabilities granted to [`Self::owner`].
    #[must_use]
    pub const fn granted(&self) -> &CapabilitySet {
        self.granted
    }

    /// Read-only view of persistent mod state.
    #[must_use]
    pub const fn mod_state(&self) -> &ModStateFile {
        self.mod_state
    }

    /// Whether a [`HookPhase::Before`] handler has vetoed this event.
    #[must_use]
    pub const fn is_vetoed(&self) -> bool {
        self.vetoed
    }

    /// Vetoes the current event during [`HookPhase::Before`], suppressing
    /// `Replace` and `After` phase handlers for this event.
    ///
    /// # Errors
    ///
    /// Returns [`HookEmitError::VetoOnlyInBeforePhase`] outside [`HookPhase::Before`].
    pub fn veto(&mut self) -> Result<(), HookEmitError> {
        if self.phase != HookPhase::Before {
            return Err(HookEmitError::VetoOnlyInBeforePhase);
        }
        self.vetoed = true;
        Ok(())
    }

    /// Queues `command` under this handler's authoritative pack identity,
    /// granted capabilities, and active event budget.
    ///
    /// # Errors
    ///
    /// Returns [`HookEmitError::ObservePhaseForbidden`] during
    /// [`HookPhase::Observe`], or [`HookEmitError::Command`] on missing
    /// capability, foreign `<pack_id>:` namespace, or budget exhaustion.
    pub fn emit(&mut self, command: AudibleCommand) -> Result<(), HookEmitError> {
        if self.phase == HookPhase::Observe {
            return Err(HookEmitError::ObservePhaseForbidden);
        }
        self.scope
            .push_command(self.commands, self.layer, self.pack, self.granted, command)
            .map_err(HookEmitError::Command)
    }
}

/// Deterministic hook callback stored in [`kit_runtime::HookRegistry`].
pub type AudibleHookFn = Arc<dyn Fn(&MatchEvent, &mut AudibleHookContext<'_, '_>) + Send + Sync>;

/// Wrapper around [`AudibleHookFn`] implementing [`fmt::Debug`].
#[derive(Clone)]
pub struct AudibleHookHandler(pub AudibleHookFn);

impl fmt::Debug for AudibleHookHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AudibleHookHandler(..)")
    }
}
