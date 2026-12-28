//! `kit-script` host opcode execution and lowering for declarative pack scripts.

use std::collections::BTreeMap;
use std::sync::Arc;

use audible_core::{SfxCue, TeamSide};
use audible_schema::expr_rules::{DeclaredScript, DeclaredScriptStep};
use kit_pack::manifest::PackId;
use kit_runtime::{CapabilitySet, CommandBuffer};
use kit_script::{ExecContext, HostStep, Instr, ScriptHost, ScriptProgram, ScriptVal, YieldKind};
use kit_state::{ModStateFile, StateKey};

use super::declarative::validate_static_state_key;
use super::{AudibleCommand, MAX_BONUS_POINTS_PER_CMD};

/// Explicit typed host opcodes callable from `kit-script` coroutines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudibleScriptOp {
    /// Queue a non-intrusive HUD banner: args `[Str(title), Str(detail), Int(ticks)]`.
    EmitBanner,
    /// Queue a named SFX cue: args `[Str("whistle" | "crowd_cheer" | "first_down" | ...)]`.
    PlaySfx,
    /// Award bonus points: args `[Str("away" | "home"), Int(points)]`.
    AwardBonusPoints,
    /// Read current match score: args `[Str("away" | "home")]` -> `Int(score)`.
    ReadScore,
}

pub(super) fn parse_team_side(raw: &str) -> Result<TeamSide, String> {
    match raw {
        "away" => Ok(TeamSide::Away),
        "home" => Ok(TeamSide::Home),
        other => Err(format!("unknown team side `{other}` (expected away|home)")),
    }
}

pub(super) fn parse_sfx_cue(raw: &str) -> Result<SfxCue, String> {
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

pub(super) fn lower_declared_script(
    script: &DeclaredScript,
    granted: &CapabilitySet,
) -> Result<Arc<ScriptProgram<AudibleScriptOp>>, String> {
    let mut code = Vec::new();
    for step in &script.steps {
        match step {
            DeclaredScriptStep::WaitSignal { signal } => {
                code.push(Instr::Yield(YieldKind::WaitSignal(signal.clone())));
                code.push(Instr::Pop);
            }
            DeclaredScriptStep::WaitTicks { ticks } => {
                code.push(Instr::Yield(YieldKind::WaitFrames(*ticks)));
            }
            DeclaredScriptStep::WriteFlag { key, flag } => {
                let sample = AudibleCommand::SetFlag {
                    key: key.clone(),
                    value: *flag,
                };
                validate_static_state_key(&script.pack, granted, key, &sample)?;
                code.push(Instr::Push(ScriptVal::Bool(*flag)));
                code.push(Instr::WriteFlag(key.clone()));
            }
            DeclaredScriptStep::WriteVar { key, value } => {
                let sample = AudibleCommand::SetVar {
                    key: key.clone(),
                    value: *value,
                };
                validate_static_state_key(&script.pack, granted, key, &sample)?;
                code.push(Instr::Push(ScriptVal::Int(*value)));
                code.push(Instr::WriteVar(key.clone()));
            }
            DeclaredScriptStep::EmitBanner {
                title,
                detail,
                ticks,
            } => {
                code.push(Instr::Push(ScriptVal::str(title.as_str())));
                code.push(Instr::Push(ScriptVal::str(detail.as_str())));
                code.push(Instr::Push(ScriptVal::Int(i64::from(*ticks))));
                code.push(Instr::HostCall {
                    op: AudibleScriptOp::EmitBanner,
                    arity: 3,
                    step_cost: 1,
                });
                code.push(Instr::Pop);
            }
            DeclaredScriptStep::PlaySfx { sfx } => {
                let _ = parse_sfx_cue(sfx)?;
                code.push(Instr::Push(ScriptVal::str(sfx.as_str())));
                code.push(Instr::HostCall {
                    op: AudibleScriptOp::PlaySfx,
                    arity: 1,
                    step_cost: 1,
                });
                code.push(Instr::Pop);
            }
            DeclaredScriptStep::AwardBonusPoints { side, points } => {
                let _ = parse_team_side(side)?;
                let capped = i64::from((*points).min(MAX_BONUS_POINTS_PER_CMD));
                code.push(Instr::Push(ScriptVal::str(side.as_str())));
                code.push(Instr::Push(ScriptVal::Int(capped)));
                code.push(Instr::HostCall {
                    op: AudibleScriptOp::AwardBonusPoints,
                    arity: 2,
                    step_cost: 1,
                });
                code.push(Instr::Pop);
            }
        }
    }
    code.push(Instr::Halt);
    Ok(Arc::new(ScriptProgram::new(0, Vec::new(), code)))
}

pub(super) struct AudibleScriptHost<'a> {
    pub(super) grants: &'a BTreeMap<PackId, CapabilitySet>,
    pub(super) commands: &'a mut CommandBuffer<AudibleCommand>,
    pub(super) mod_state: &'a ModStateFile,
    pub(super) scores: Option<(u16, u16)>,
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
                let points = u16::try_from(points.clamp(0, i64::from(MAX_BONUS_POINTS_PER_CMD)))
                    .unwrap_or(0);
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
