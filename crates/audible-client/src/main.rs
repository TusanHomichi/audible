//! `audible-client`: Bevy 0.20.1 playable NES football client (256x240 PPU +
//! Ricoh RP2A03 hardware audio), headless smoke verifier, and startup
//! input/readback diagnostic CLI.

use std::num::NonZeroU64;
use std::path::PathBuf;
use std::process::ExitCode;

use audible_client::game_host::{WindowLaunchConfig, run_windowed};
use audible_client::mods_cli::{inspect_mods, scaffold_mod, validate_mods};
use audible_client::probe::encode_ppm;
use audible_client::scenario::{DiagnosticMode, DiagnosticOptions, run_diagnostic};
use audible_client::smoke::run_pack_smoke_with_dump;
use audible_core::StartupCondition;
use audible_verify::CursorObservation;
use clap::{Parser, Subcommand, ValueEnum};
use kit_pack::manifest::PackKind;
use kit_ui::cli::{ModInspectReport, ModValidateReport};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliDiagnosticMode {
    Inert,
    Gpu,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliCondition {
    Initial,
    Corrupted,
    Valid,
}

impl From<CliCondition> for StartupCondition {
    fn from(value: CliCondition) -> Self {
        match value {
            CliCondition::Initial => Self::InitialOrBadHeader,
            CliCondition::Corrupted => Self::CorruptedPayload,
            CliCondition::Valid => Self::ValidExisting,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "audible-client",
    about = "Audible: clean-room Rust + Bevy NES football engine with Ricoh RP2A03 hardware audio"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Content pack directories in load order (earliest = root; defaults to packs/base or packs/sandbox).
    #[arg(long = "pack")]
    packs: Vec<PathBuf>,

    /// Path to persisted `settings.json` [default: settings.json].
    #[arg(long)]
    settings: Option<PathBuf>,

    /// Initial integer window scale (1..=8 multiple of 256x240, default 3 = 768x720).
    #[arg(long)]
    scale: Option<u8>,

    /// Finite presented frame cap for bounded verification runs.
    #[arg(long)]
    max_frames: Option<NonZeroU64>,

    /// Disable OS audio output device.
    #[arg(long)]
    mute_device: bool,

    /// Backward-compatible startup diagnostic backend (`inert` or `gpu`).
    #[arg(long, value_enum)]
    mode: Option<CliDiagnosticMode>,

    /// Startup save condition (`initial`, `corrupted`, or `valid`).
    #[arg(long, value_enum)]
    condition: Option<CliCondition>,

    /// Backward-compatible diagnostic four-choice menu row (`0..=3`).
    #[arg(long)]
    choice: Option<u8>,

    /// Backward-compatible diagnostic final 24x16 telemetry probe PPM output path.
    #[arg(long)]
    dump_ppm: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliPackKind {
    Overlay,
    TotalConversion,
}

impl From<CliPackKind> for PackKind {
    fn from(value: CliPackKind) -> Self {
        match value {
            CliPackKind::Overlay => Self::Overlay,
            CliPackKind::TotalConversion => Self::TotalConversion,
        }
    }
}

#[derive(Debug, Subcommand)]
enum ModsCommand {
    /// Inspect discovered or explicit packs (load order, save scope, stack fingerprint).
    Inspect {
        /// Output machine-readable JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
        /// Optional explicit pack directories in load order.
        packs: Vec<PathBuf>,
    },
    /// Strictly validate discovered or explicit packs against Audible's schemas and rules.
    Validate {
        /// Output machine-readable JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
        /// Optional explicit pack directories in load order.
        packs: Vec<PathBuf>,
    },
    /// Create a starter mod directory with a valid `mod.json`.
    Scaffold {
        /// Target directory to create (must not already exist).
        dir: PathBuf,
        /// Pack identifier (lowercase slug).
        #[arg(long)]
        id: String,
        /// Human-readable pack display name.
        #[arg(long)]
        name: String,
        /// Pack kind (`overlay` or `total-conversion`).
        #[arg(long, value_enum, default_value_t = CliPackKind::Overlay)]
        kind: CliPackKind,
        /// Optional target root pack id declared in `requires` (for overlays).
        #[arg(long)]
        base: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Launch the playable windowed Bevy 0.20.1 NES game (default when no subcommand is given).
    Play,
    /// Inspect, validate, or scaffold Audible content packs and mods.
    Mods {
        #[command(subcommand)]
        action: ModsCommand,
    },
    /// Run a headless end-to-end smoke check (pack mount, 60Hz match, 256x240 PPU, RP2A03 audio).
    Smoke {
        /// Optional output directory to write 256x240 PPM screenshots of each screen.
        #[arg(long)]
        dump_dir: Option<PathBuf>,
        /// Optional pack directories in load order (defaults to packs/base or packs/sandbox).
        packs: Vec<PathBuf>,
    },
    /// Run the synthetic startup input and 24x16 telemetry-probe readback diagnostic.
    Diagnostic {
        /// Execution backend (`inert` or `gpu`).
        #[arg(long, value_enum, default_value_t = CliDiagnosticMode::Inert)]
        mode: CliDiagnosticMode,
        /// Startup save condition (`initial`, `corrupted`, or `valid`).
        #[arg(long, value_enum, default_value_t = CliCondition::Valid)]
        condition: CliCondition,
        /// Target four-choice menu row (`0..=3`).
        #[arg(long, default_value_t = 2)]
        choice: u8,
        /// Optional output path for the final 24x16 RGB24 telemetry probe PPM image.
        #[arg(long)]
        dump_ppm: Option<PathBuf>,
    },
}

fn format_cursor(cursor: Option<CursorObservation>) -> String {
    match cursor {
        None => "none".to_owned(),
        Some(CursorObservation::Active {
            index,
            repeat_timer,
            sprite_y,
        }) => format!("active(idx={index}, timer={repeat_timer}, y={sprite_y:#04x})"),
        Some(CursorObservation::Exited { sprite_y }) => format!("exited(y={sprite_y:#04x})"),
    }
}

fn run_diag(options: DiagnosticOptions, dump_ppm: Option<PathBuf>) -> Result<(), String> {
    let report = run_diagnostic(options).map_err(|err| err.to_string())?;

    println!(
        "audible-client: mode={:?} condition={:?} choice={}",
        report.mode, report.condition, report.choice
    );
    if let Some(adapter) = &report.adapter {
        println!(
            "adapter: {} ({:?}, {:?}, driver={})",
            adapter.name, adapter.backend, adapter.device_type, adapter.driver
        );
    }
    for cp in &report.checkpoints {
        let obs = cp.telemetry.observation;
        println!(
            "  {:<15} frame={:<4} polls={:<4} nmi={:#04x} stage={:?} held={} pressed={} cursor={}",
            cp.label,
            cp.host_frame,
            cp.polled_ticks,
            obs.nmi_clock,
            cp.telemetry.stage,
            obs.held,
            obs.pressed,
            format_cursor(obs.cursor),
        );
    }
    println!(
        "verified: {} checkpoints ok (final frame={}, polls={}, stage={:?})",
        report.checkpoints.len(),
        report.final_host_frame,
        report.final_polled_ticks,
        report.final_stage,
    );

    if let Some(path) = dump_ppm {
        let ppm = encode_ppm(&report.final_rgb24).map_err(|err| err.to_string())?;
        kit_io::publish_new(&path, &ppm).map_err(|err| format!("{}: {err}", path.display()))?;
        println!("wrote synthetic telemetry probe PPM to {}", path.display());
    }
    Ok(())
}

fn run(cli: Cli) -> Result<(), String> {
    let settings_path = cli
        .settings
        .clone()
        .unwrap_or_else(|| PathBuf::from(kit_settings::SETTINGS_FILE));
    match cli.command {
        Some(Command::Mods { action }) => match action {
            ModsCommand::Inspect { json, packs } => {
                let effective = if packs.is_empty() { cli.packs } else { packs };
                match inspect_mods(&effective, &settings_path) {
                    Ok(report) => {
                        if json {
                            let out = serde_json::to_string_pretty(&report)
                                .map_err(|err| err.to_string())?;
                            println!("{out}");
                        } else {
                            print!("{}", report.format_human());
                        }
                        if report.ready && report.mount_errors.is_empty() {
                            Ok(())
                        } else {
                            Err("mod stack is blocked or failed to mount".to_owned())
                        }
                    }
                    Err(err) => {
                        if json {
                            let report = ModInspectReport {
                                ready: false,
                                plan_summary: err.clone(),
                                load_order: Vec::new(),
                                save_scope: None,
                                stack_fingerprint: None,
                                stack_fingerprint_error: None,
                                incomplete_scan: false,
                                packs: Vec::new(),
                                invalid: Vec::new(),
                                ignored: Vec::new(),
                                mount_errors: vec![err.clone()],
                            };
                            if let Ok(out) = serde_json::to_string_pretty(&report) {
                                println!("{out}");
                            }
                        }
                        Err(err)
                    }
                }
            }
            ModsCommand::Validate { json, packs } => {
                let effective = if packs.is_empty() { cli.packs } else { packs };
                match validate_mods(&effective, &settings_path) {
                    Ok(report) => {
                        if json {
                            let out = serde_json::to_string_pretty(&report)
                                .map_err(|err| err.to_string())?;
                            println!("{out}");
                        } else {
                            print!("{}", report.format_human());
                        }
                        if report.ok {
                            Ok(())
                        } else {
                            Err("mod validation failed".to_owned())
                        }
                    }
                    Err(err) => {
                        if json {
                            let report = ModValidateReport {
                                ok: false,
                                plan_summary: err.clone(),
                                load_order: Vec::new(),
                                errors: vec![err.clone()],
                            };
                            if let Ok(out) = serde_json::to_string_pretty(&report) {
                                println!("{out}");
                            }
                        }
                        Err(err)
                    }
                }
            }
            ModsCommand::Scaffold {
                dir,
                id,
                name,
                kind,
                base,
            } => {
                let written = scaffold_mod(&dir, &id, &name, kind.into(), base.as_deref())?;
                println!("scaffolded {} ({})", dir.display(), written.join(", "));
                Ok(())
            }
        },
        Some(Command::Smoke { dump_dir, packs }) => {
            let effective = if packs.is_empty() { cli.packs } else { packs };
            let summary = run_pack_smoke_with_dump(&effective, dump_dir.as_deref())?;
            println!("{}", summary.format_report());
            Ok(())
        }
        Some(Command::Diagnostic {
            mode,
            condition,
            choice,
            dump_ppm,
        }) => {
            let options = DiagnosticOptions {
                mode: match mode {
                    CliDiagnosticMode::Inert => DiagnosticMode::Inert,
                    CliDiagnosticMode::Gpu => DiagnosticMode::SoftwareVulkan,
                },
                condition: condition.into(),
                choice,
            };
            run_diag(options, dump_ppm)
        }
        Some(Command::Play) => run_windowed(WindowLaunchConfig {
            packs: cli.packs,
            settings_path: cli
                .settings
                .unwrap_or_else(|| PathBuf::from(kit_settings::SETTINGS_FILE)),
            condition: cli
                .condition
                .map_or(StartupCondition::ValidExisting, Into::into),
            scale_override: cli.scale,
            max_frames: cli.max_frames,
            mute_device: cli.mute_device,
            ..WindowLaunchConfig::default()
        }),
        None => {
            // Preserve compatibility with legacy top-level diagnostic CLI flags
            // (`--mode`, `--choice`, `--dump-ppm`, or bare `--condition` without `--pack`/`--scale`).
            if cli.mode.is_some()
                || cli.choice.is_some()
                || cli.dump_ppm.is_some()
                || (cli.condition.is_some()
                    && cli.packs.is_empty()
                    && cli.scale.is_none()
                    && cli.max_frames.is_none()
                    && cli.settings.is_none())
            {
                let options = DiagnosticOptions {
                    mode: match cli.mode.unwrap_or(CliDiagnosticMode::Inert) {
                        CliDiagnosticMode::Inert => DiagnosticMode::Inert,
                        CliDiagnosticMode::Gpu => DiagnosticMode::SoftwareVulkan,
                    },
                    condition: cli
                        .condition
                        .map_or(StartupCondition::ValidExisting, Into::into),
                    choice: cli.choice.unwrap_or(2),
                };
                run_diag(options, cli.dump_ppm)
            } else {
                run_windowed(WindowLaunchConfig {
                    packs: cli.packs,
                    settings_path: cli
                        .settings
                        .unwrap_or_else(|| PathBuf::from(kit_settings::SETTINGS_FILE)),
                    condition: cli
                        .condition
                        .map_or(StartupCondition::ValidExisting, Into::into),
                    scale_override: cli.scale,
                    max_frames: cli.max_frames,
                    mute_device: cli.mute_device,
                    ..WindowLaunchConfig::default()
                })
            }
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("audible-client: {err}");
            ExitCode::FAILURE
        }
    }
}
