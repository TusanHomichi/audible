//! Sandboxed WebAssembly (`kit-wasm`) replaceable subsystem providers.
//!
//! Packs holding [`CAP_WASM_AI`] may declare a `.wasm` module under
//! `rules/*.json`'s `wasm_providers` section (currently `match.cpu_playcall`).
//! Every module runs inside `kit-wasm`'s strict deterministic sandbox:
//! - No WASI, no floating-point instructions, no `start` functions.
//! - Mandatory non-zero fuel cost on every host import (`audible.*`).
//! - Bounded linear memory, table size, call depth, and per-call fuel budget.
//! - Any trap, fuel exhaustion, or invalid capability call poisons the
//!   [`WasmInstance`] fail-closed, records a bounded runtime diagnostic, and
//!   falls back cleanly to [`CpuPlayChoice::Default`] (vanilla Rust AI).

use std::sync::{Arc, Mutex, RwLock};

use audible_core::CpuPlayChoice;
use audible_schema::DeclaredWasmProvider;
use kit_runtime::{CapabilitySet, ProviderRegistry, ProviderSlotId, ProviderSource};
use kit_state::{ModStateFile, StateKey};
use kit_wasm::{
    HostCaller, HostLinker, WasmEngine, WasmHostTrap, WasmInstance, WasmLimits, WasmPolicy,
};
use wasmparser::{CompositeInnerType, ExternalKind, Parser, Payload, TypeRef, ValType};

use super::rules_adapter::{
    CpuPlaycallOutcome, CpuPlaycallProvider, SharedRuleDiagnostics, record_diagnostic,
};
use super::{CAP_WASM_AI, SLOT_CPU_PLAYCALL};

/// Shared read-only snapshot of [`ModStateFile`] readable from sandboxed WASM
/// host imports (`audible.read_var`).
pub(super) type SharedModStateSnapshot = Arc<RwLock<ModStateFile>>;

/// Host import module namespace exposed to Audible WASM AI modules.
pub const WASM_ABI_MODULE: &str = "audible";

#[derive(Debug, Clone, Copy, Default)]
struct CpuSituation {
    down: i32,
    yards_to_go: i32,
    dist_to_goal: i32,
    pass_bias: i32,
}

#[derive(Debug)]
struct WasmCpuHostState {
    situation: CpuSituation,
    last_logged_code: Option<i32>,
    mod_state_snapshot: SharedModStateSnapshot,
}

fn decode_play_outcome(code: i32) -> Option<CpuPlaycallOutcome> {
    match code {
        0 => Some(CpuPlaycallOutcome::Delegate),
        1 => Some(CpuPlaycallOutcome::Choose(CpuPlayChoice::Run)),
        2 => Some(CpuPlaycallOutcome::Choose(CpuPlayChoice::Pass)),
        3 => Some(CpuPlaycallOutcome::Choose(CpuPlayChoice::Punt)),
        4 => Some(CpuPlaycallOutcome::Choose(CpuPlayChoice::FieldGoal)),
        _ => None,
    }
}

/// Validates at staging time that `bytes` exports `export_name` as a function
/// with exact ABI `(i32, i32, i32, i32) -> i32`, rejecting non-function exports
/// (such as memories/tables/globals) or signature mismatches before committing.
fn validate_cpu_playcall_export_abi(bytes: &[u8], export_name: &str) -> Result<(), String> {
    let mut func_types: Vec<Option<(Vec<ValType>, Vec<ValType>)>> = Vec::new();
    let mut func_sig_indices: Vec<u32> = Vec::new();
    let mut found_export: Option<(ExternalKind, u32)> = None;

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|err| format!("invalid WASM binary: {err}"))?;
        match payload {
            Payload::TypeSection(reader) => {
                for rec_group in reader {
                    let rec_group =
                        rec_group.map_err(|err| format!("invalid WASM type section: {err}"))?;
                    for sub_ty in rec_group.into_types() {
                        match sub_ty.composite_type.inner {
                            CompositeInnerType::Func(ft) => {
                                func_types
                                    .push(Some((ft.params().to_vec(), ft.results().to_vec())));
                            }
                            _ => func_types.push(None),
                        }
                    }
                }
            }
            Payload::ImportSection(reader) => {
                for imp in reader {
                    let imp = imp.map_err(|err| format!("invalid WASM import section: {err}"))?;
                    if let TypeRef::Func(type_idx) = imp.ty {
                        func_sig_indices.push(type_idx);
                    }
                }
            }
            Payload::FunctionSection(reader) => {
                for type_idx in reader {
                    let type_idx =
                        type_idx.map_err(|err| format!("invalid WASM function section: {err}"))?;
                    func_sig_indices.push(type_idx);
                }
            }
            Payload::ExportSection(reader) => {
                for exp in reader {
                    let exp = exp.map_err(|err| format!("invalid WASM export section: {err}"))?;
                    if exp.name == export_name {
                        found_export = Some((exp.kind, exp.index));
                    }
                }
            }
            _ => {}
        }
    }

    let Some((kind, index)) = found_export else {
        return Err(format!("missing required export `{export_name}`"));
    };
    if kind != ExternalKind::Func {
        return Err(format!(
            "export `{export_name}` must be a function, found {kind:?}"
        ));
    }
    let Some(&type_idx) = func_sig_indices.get(index as usize) else {
        return Err(format!(
            "export `{export_name}` references out-of-range function index {index}"
        ));
    };
    let Some(Some((params, results))) = func_types.get(type_idx as usize) else {
        return Err(format!(
            "export `{export_name}` does not resolve to a function signature"
        ));
    };
    let expected_params = [ValType::I32, ValType::I32, ValType::I32, ValType::I32];
    let expected_results = [ValType::I32];
    if params.as_slice() != expected_params || results.as_slice() != expected_results {
        return Err(format!(
            "export `{export_name}` has incompatible signature ({params:?}) -> ({results:?}); expected (i32, i32, i32, i32) -> (i32)"
        ));
    }
    Ok(())
}

/// Compiles, validates, and instantiates one declarative WASM CPU play-calling
/// provider under `kit-wasm`'s deterministic sandbox.
///
/// # Errors
///
/// Returns a diagnostic if the owning pack lacks [`CAP_WASM_AI`], if WASM
/// compilation/policy validation fails, if the required export is absent, or
/// if instantiation exceeds limits.
pub(super) fn build_wasm_cpu_playcall_provider(
    decl: &DeclaredWasmProvider,
    granted: CapabilitySet,
    mod_state_snapshot: SharedModStateSnapshot,
    diagnostics: SharedRuleDiagnostics,
) -> Result<CpuPlaycallProvider, String> {
    if !granted.contains(CAP_WASM_AI) {
        return Err(format!(
            "wasm provider `{}` (pack `{}`): missing required capability `{CAP_WASM_AI}`",
            decl.slot, decl.pack
        ));
    }

    let policy = WasmPolicy {
        allow_floats: false,
        allow_start_fn: false,
        ..WasmPolicy::default()
    }
    .allow_import_module(WASM_ABI_MODULE);
    let engine = WasmEngine::new(policy)
        .map_err(|err| format!("wasm engine init failed for `{}`: {err}", decl.slot))?;

    let compiled = engine
        .compile(decl.pack.clone(), decl.layer, &decl.wasm_bytes)
        .map_err(|err| {
            format!(
                "wasm provider `{}` (pack `{}`, module `{}`) failed validation: {err}",
                decl.slot, decl.pack, decl.module_path
            )
        })?;

    validate_cpu_playcall_export_abi(&decl.wasm_bytes, &decl.export).map_err(|err| {
        format!(
            "wasm provider `{}` (pack `{}`, module `{}`): {err}",
            decl.slot, decl.pack, decl.module_path
        )
    })?;

    let mut linker: HostLinker<WasmCpuHostState> = HostLinker::new(&engine);
    linker
        .func_wrap(
            WASM_ABI_MODULE,
            "read_situation_field",
            2,
            |caller: HostCaller<'_, WasmCpuHostState>,
             field_id: i32|
             -> Result<i32, WasmHostTrap> {
                let s = caller.user().situation;
                Ok(match field_id {
                    0 => s.down,
                    1 => s.yards_to_go,
                    2 => s.dist_to_goal,
                    3 => s.pass_bias,
                    _ => -1,
                })
            },
        )
        .map_err(|err| format!("failed to link audible.read_situation_field: {err}"))?;

    linker
        .func_wrap(
            WASM_ABI_MODULE,
            "read_var",
            4,
            |mut caller: HostCaller<'_, WasmCpuHostState>,
             ptr: i32,
             len: i32|
             -> Result<i64, WasmHostTrap> {
                let ptr_u = u32::try_from(ptr).map_err(|_| WasmHostTrap::MemoryOutOfBounds {
                    ptr: 0,
                    len: 0,
                    memory_len: 0,
                })?;
                let len_u = u32::try_from(len).map_err(|_| WasmHostTrap::MemoryOutOfBounds {
                    ptr: ptr_u,
                    len: 0,
                    memory_len: 0,
                })?;
                let raw_key = caller.read_utf8("memory", ptr_u, len_u)?;
                let parsed = StateKey::parse(&raw_key)
                    .map_err(|err| WasmHostTrap::Message(format!("invalid state key: {err}")))?;
                // Strict pack namespace isolation: WASM modules may only read
                // state keys belonging to their own owning pack.
                if parsed.pack_id() != caller.owner().as_str() {
                    return Err(WasmHostTrap::Message(format!(
                        "pack `{}` cannot read foreign state key `{raw_key}` owned by `{}`",
                        caller.owner(),
                        parsed.pack_id()
                    )));
                }
                let val = caller
                    .user()
                    .mod_state_snapshot
                    .read()
                    .map(|state| state.var(&parsed))
                    .unwrap_or(0);
                Ok(val)
            },
        )
        .map_err(|err| format!("failed to link audible.read_var: {err}"))?;

    linker
        .func_wrap_capable(
            WASM_ABI_MODULE,
            "log_decision",
            CAP_WASM_AI,
            2,
            |mut caller: HostCaller<'_, WasmCpuHostState>,
             code: i32|
             -> Result<i32, WasmHostTrap> {
                caller.user_mut().last_logged_code = Some(code);
                Ok(1)
            },
        )
        .map_err(|err| format!("failed to link audible.log_decision: {err}"))?;

    let limits = WasmLimits {
        call_fuel: decl.max_fuel,
        ..WasmLimits::default()
    };
    let host_state = WasmCpuHostState {
        situation: CpuSituation::default(),
        last_logged_code: None,
        mod_state_snapshot,
    };
    let instance =
        WasmInstance::instantiate(&engine, &compiled, &linker, granted, limits, host_state)
            .map_err(|err| {
                format!(
                    "wasm provider `{}` (pack `{}`, module `{}`) failed instantiation: {err}",
                    decl.slot, decl.pack, decl.module_path
                )
            })?;

    let shared_inst = Arc::new(Mutex::new(instance));
    let export = decl.export.clone();
    let max_fuel = decl.max_fuel;
    let slot = decl.slot.clone();
    let pack = decl.pack.clone();

    Ok(CpuPlaycallProvider(Arc::new(
        move |down, yards_to_go, dist_to_goal, pass_bias| {
            let Ok(mut inst) = shared_inst.lock() else {
                return CpuPlaycallOutcome::ForceVanilla;
            };
            if inst.is_poisoned() {
                return CpuPlaycallOutcome::ForceVanilla;
            }
            inst.user_mut().situation = CpuSituation {
                down: i32::from(down),
                yards_to_go,
                dist_to_goal,
                pass_bias: i32::from(pass_bias),
            };
            match inst.call_with_fuel::<(i32, i32, i32, i32), i32>(
                &export,
                (
                    i32::from(down),
                    yards_to_go,
                    dist_to_goal,
                    i32::from(pass_bias),
                ),
                max_fuel,
            ) {
                Ok(outcome) => match decode_play_outcome(outcome.value) {
                    Some(choice) => choice,
                    None => {
                        record_diagnostic(
                            &diagnostics,
                            format!(
                                "wasm provider `{slot}` (pack `{pack}`) returned unknown play code {} (falling back to vanilla)",
                                outcome.value
                            ),
                        );
                        CpuPlaycallOutcome::ForceVanilla
                    }
                },
                Err(err) => {
                    record_diagnostic(
                        &diagnostics,
                        format!(
                            "wasm provider `{slot}` (pack `{pack}`) failed and poisoned (falling back to vanilla): {err}"
                        ),
                    );
                    CpuPlaycallOutcome::ForceVanilla
                }
            }
        },
    )))
}

/// Validates and builds a staged [`ProviderRegistry`] for all declarative WASM
/// providers before any runtime mutation occurs.
pub(super) fn stage_wasm_providers(
    runtime: &super::AudibleModRuntime,
    decls: &[DeclaredWasmProvider],
) -> Result<Option<ProviderRegistry<CpuPlaycallProvider>>, String> {
    if decls.is_empty() {
        return Ok(None);
    }
    let Some(order) = runtime.order_graph() else {
        return Err("cannot install WASM providers without a mounted PackOrderGraph".to_owned());
    };
    let mut builder = ProviderRegistry::builder();
    for decl in decls {
        if decl.slot != SLOT_CPU_PLAYCALL {
            return Err(format!("unsupported WASM provider slot `{}`", decl.slot));
        }
        let expected = order.pack_id(decl.layer);
        if expected != Some(&decl.pack) {
            return Err(format!(
                "wasm provider `{}`: pack `{}` does not match mounted pack at layer {} (expected {expected:?})",
                decl.slot, decl.pack, decl.layer
            ));
        }
        let granted = runtime.capabilities_for(&decl.pack);
        let provider = build_wasm_cpu_playcall_provider(
            decl,
            granted,
            runtime.shared_mod_state_snapshot(),
            runtime.shared_rule_diagnostics(),
        )?;
        let slot_id = ProviderSlotId::new(decl.slot.clone())
            .map_err(|err| format!("invalid provider slot `{}`: {err}", decl.slot))?;
        builder.register(
            slot_id,
            ProviderSource {
                layer: decl.layer,
                pack: decl.pack.clone(),
                provider_id: format!("wasm:{}", decl.module_path),
            },
            provider,
        );
    }
    let registry = runtime.build_providers(builder).map_err(|errs| {
        errs.into_iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    Ok(Some(registry))
}
