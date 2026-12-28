//! Declarative hook lowering, event signal mapping, and atomic `ModStateFile`
//! persistence helpers for [`super::AudibleModRuntime`].

use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use audible_core::MatchEvent;
use audible_schema::expr_rules::{DeclaredCommand, DeclaredHook};
use kit_expr::{EvalBudget, Val, eval};
use kit_pack::manifest::PackId;
use kit_runtime::{CapabilitySet, CommandPolicy, HookPhase};
use kit_script::ScriptVal;
use kit_state::{ModStateFile, StateKey, StateLimits, parse_mod_state_str_with_limits};

use super::rules_adapter::{SharedRuleDiagnostics, record_diagnostic};
use super::script_host::{parse_sfx_cue, parse_team_side};
use super::{
    AudibleCommand, AudibleHookHandler, HOOK_PLAY_END, HOOK_PLAY_START, HOOK_SCORE, HOOK_SNAP,
    MAX_BONUS_POINTS_PER_CMD,
};

pub(super) fn parse_hook_phase(raw: &str) -> Result<HookPhase, String> {
    match raw {
        "observe" => Ok(HookPhase::Observe),
        "before" => Ok(HookPhase::Before),
        "replace" => Ok(HookPhase::Replace),
        "after" => Ok(HookPhase::After),
        "register" => Ok(HookPhase::Register),
        other => Err(format!("unknown hook phase `{other}`")),
    }
}

pub(super) fn validate_static_state_key(
    owner: &PackId,
    granted: &CapabilitySet,
    raw_key: &str,
    sample_cmd: &AudibleCommand,
) -> Result<(), String> {
    let parsed = StateKey::parse(raw_key)
        .map_err(|err| format!("pack `{owner}` used invalid state key `{raw_key}`: {err}"))?;
    if parsed.pack_id() != owner.as_str() {
        let allowed_cross = sample_cmd
            .cross_pack_state_capability()
            .is_some_and(|cap| granted.contains(cap));
        if !allowed_cross {
            return Err(format!(
                "pack `{owner}` cannot write foreign state key `{raw_key}` owned by `{}`",
                parsed.pack_id()
            ));
        }
    }
    Ok(())
}

pub(super) fn lower_declared_command(
    cmd: &DeclaredCommand,
    owner: &PackId,
    granted: &CapabilitySet,
) -> Result<Option<AudibleCommand>, String> {
    match cmd {
        DeclaredCommand::None => Ok(None),
        DeclaredCommand::SetFlag { key, flag } => {
            let out = AudibleCommand::SetFlag {
                key: key.clone(),
                value: *flag,
            };
            validate_static_state_key(owner, granted, key, &out)?;
            Ok(Some(out))
        }
        DeclaredCommand::SetVar { key, value } => {
            let out = AudibleCommand::SetVar {
                key: key.clone(),
                value: *value,
            };
            validate_static_state_key(owner, granted, key, &out)?;
            Ok(Some(out))
        }
        DeclaredCommand::EmitBanner {
            title,
            detail,
            ticks,
        } => Ok(Some(AudibleCommand::EmitBanner {
            title: title.clone(),
            detail: detail.clone(),
            ticks: *ticks,
        })),
        DeclaredCommand::PlaySfx { sfx } => Ok(Some(AudibleCommand::PlaySfx(parse_sfx_cue(sfx)?))),
        DeclaredCommand::AwardBonusPoints { side, points } => {
            Ok(Some(AudibleCommand::AwardBonusPoints {
                side: parse_team_side(side)?,
                points: (*points).min(MAX_BONUS_POINTS_PER_CMD),
            }))
        }
    }
}

pub(super) fn hook_event_args(event: &MatchEvent) -> Vec<Val> {
    match event {
        MatchEvent::PlayStart {
            down,
            yards_to_go,
            play_slot,
            play_guessed,
            ..
        } => vec![
            Val::Int(i64::from(*down)),
            Val::Int(i64::from(*yards_to_go)),
            Val::Int(i64::from(*play_slot)),
            Val::Bool(*play_guessed),
        ],
        MatchEvent::Snap {
            play_slot,
            is_pass,
            play_guessed,
            ..
        } => vec![
            Val::Int(i64::from(*play_slot)),
            Val::Bool(*is_pass),
            Val::Bool(*play_guessed),
        ],
        MatchEvent::PlayEnd {
            gain,
            first_down,
            turnover,
            incomplete,
            sack,
            ..
        } => vec![
            Val::Int(i64::from(*gain)),
            Val::Bool(*first_down),
            Val::Bool(*turnover),
            Val::Bool(*incomplete),
            Val::Bool(*sack),
        ],
        MatchEvent::Score {
            points,
            away_score,
            home_score,
            ..
        } => vec![
            Val::Int(i64::from(*points)),
            Val::Int(i64::from(*away_score)),
            Val::Int(i64::from(*home_score)),
        ],
    }
}

pub(super) fn lower_declared_hook(
    decl: &DeclaredHook,
    granted: &CapabilitySet,
    diagnostics: SharedRuleDiagnostics,
) -> Result<AudibleHookHandler, String> {
    let command = lower_declared_command(&decl.command, &decl.pack, granted)?;
    let when = decl.when.clone();
    let is_register = decl.phase == "register";
    let hook_id = decl.id.clone();
    let hook_name = decl.hook.clone();
    Ok(AudibleHookHandler(Arc::new(move |event, ctx| {
        if let Some(ref prog) = when {
            let args = if is_register {
                Vec::new()
            } else {
                hook_event_args(event)
            };
            match eval(prog, &args, EvalBudget::default()) {
                Ok(val) => {
                    if val.as_bool() != Some(true) {
                        return;
                    }
                }
                Err(err) => {
                    record_diagnostic(
                        &diagnostics,
                        format!("hook `{hook_id}` (`{hook_name}`) predicate fault: {err}"),
                    );
                    return;
                }
            }
        }
        if let Some(ref cmd) = command
            && let Err(err) = ctx.emit(cmd.clone())
        {
            record_diagnostic(
                &diagnostics,
                format!("hook `{hook_id}` (`{hook_name}`) emit failed: {err}"),
            );
        }
    })))
}

pub(super) const fn match_event_hook_name(event: &MatchEvent) -> &'static str {
    match event {
        MatchEvent::PlayStart { .. } => HOOK_PLAY_START,
        MatchEvent::Snap { .. } => HOOK_SNAP,
        MatchEvent::PlayEnd { .. } => HOOK_PLAY_END,
        MatchEvent::Score { .. } => HOOK_SCORE,
    }
}

pub(super) fn event_signal(event: &MatchEvent) -> (&'static str, ScriptVal) {
    match event {
        MatchEvent::PlayStart { down, .. } => (HOOK_PLAY_START, ScriptVal::Int(i64::from(*down))),
        MatchEvent::Snap { play_slot, .. } => (HOOK_SNAP, ScriptVal::Int(i64::from(*play_slot))),
        MatchEvent::PlayEnd { gain, .. } => (HOOK_PLAY_END, ScriptVal::Int(i64::from(*gain))),
        MatchEvent::Score { points, .. } => (HOOK_SCORE, ScriptVal::Int(i64::from(*points))),
    }
}

pub(super) fn read_mod_state_file(path: &Path) -> Result<Option<ModStateFile>, String> {
    let limits = StateLimits::default();
    let file = match kit_io::open_regular_nofollow(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    let mut buf = Vec::new();
    let cap = limits.max_file_bytes.saturating_add(1) as u64;
    file.take(cap)
        .read_to_end(&mut buf)
        .map_err(|err| format!("{}: {err}", path.display()))?;
    let text = String::from_utf8(buf)
        .map_err(|err| format!("{}: invalid UTF-8: {err}", path.display()))?;
    let parsed = parse_mod_state_str_with_limits(&text, &limits)
        .map_err(|err| format!("{}: {err}", path.display()))?;
    Ok(Some(parsed))
}

pub(super) fn write_mod_state_file(path: &Path, state: &ModStateFile) -> Result<(), String> {
    if state.is_empty() && !path.exists() {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("{}: missing parent directory", path.display()))?;
    fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
    let bytes = state
        .to_json_bytes(&StateLimits::default())
        .map_err(|err| format!("{}: {err}", path.display()))?;
    kit_io::replace_atomic(path, &bytes).map_err(|err| format!("{}: {err}", path.display()))?;
    let _ = kit_io::sync_dir(parent);
    Ok(())
}
