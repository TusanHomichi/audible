//! `audible-client`: synthetic input and telemetry-probe readback diagnostic CLI
//! for Audible's startup clock on `kit-bevy-host`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use audible_client::probe::encode_ppm;
use audible_client::scenario::{DiagnosticMode, DiagnosticOptions, run_diagnostic};
use audible_core::StartupCondition;
use audible_verify::CursorObservation;

const USAGE: &str = "\
usage: audible-client [--mode inert|gpu] [--condition initial|corrupted|valid]
                      [--choice 0..3] [--dump-ppm <path>] [--help]";

struct CliArgs {
    options: DiagnosticOptions,
    dump_ppm: Option<PathBuf>,
    help: bool,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut options = DiagnosticOptions::default();
    let mut dump_ppm = None;
    let mut args = std::env::args_os().skip(1);

    while let Some(raw) = args.next() {
        let flag = raw
            .to_str()
            .ok_or_else(|| format!("non-UTF-8 argument: {}", raw.to_string_lossy()))?;
        match flag {
            "-h" | "--help" => {
                return Ok(CliArgs {
                    options,
                    dump_ppm,
                    help: true,
                });
            }
            "--mode" => {
                let value = next_str(&mut args, "--mode")?;
                options.mode = match value.as_str() {
                    "inert" => DiagnosticMode::Inert,
                    "gpu" => DiagnosticMode::SoftwareVulkan,
                    other => {
                        return Err(format!(
                            "invalid --mode '{other}': expected 'inert' or 'gpu'"
                        ));
                    }
                };
            }
            "--condition" => {
                let value = next_str(&mut args, "--condition")?;
                options.condition = match value.as_str() {
                    "initial" => StartupCondition::InitialOrBadHeader,
                    "corrupted" => StartupCondition::CorruptedPayload,
                    "valid" => StartupCondition::ValidExisting,
                    other => {
                        return Err(format!(
                            "invalid --condition '{other}': expected 'initial', 'corrupted', or 'valid'"
                        ));
                    }
                };
            }
            "--choice" => {
                let value = next_str(&mut args, "--choice")?;
                options.choice = value
                    .parse::<u8>()
                    .map_err(|_| format!("invalid --choice '{value}': expected 0..=3"))?;
            }
            "--dump-ppm" => {
                let path = args
                    .next()
                    .ok_or_else(|| "missing path after --dump-ppm".to_owned())?;
                dump_ppm = Some(PathBuf::from(path));
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }

    Ok(CliArgs {
        options,
        dump_ppm,
        help: false,
    })
}

fn next_str(
    args: &mut impl Iterator<Item = std::ffi::OsString>,
    flag: &str,
) -> Result<String, String> {
    let raw = args
        .next()
        .ok_or_else(|| format!("missing value after {flag}"))?;
    raw.into_string()
        .map_err(|bad| format!("non-UTF-8 value for {flag}: {}", bad.to_string_lossy()))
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

fn run(cli: CliArgs) -> Result<(), String> {
    let report = run_diagnostic(cli.options).map_err(|err| err.to_string())?;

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

    if let Some(path) = cli.dump_ppm {
        let ppm = encode_ppm(&report.final_rgb24).map_err(|err| err.to_string())?;
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        tempfile::NamedTempFile::new_in(parent)
            .and_then(|mut file| {
                file.write_all(&ppm)?;
                file.persist_noclobber(&path)?;
                Ok(())
            })
            .map_err(|err| format!("{}: {err}", path.display()))?;
        println!("wrote synthetic telemetry probe PPM to {}", path.display());
    }
    Ok(())
}

fn main() -> ExitCode {
    let cli = match parse_args() {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("audible-client: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if cli.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("audible-client: {err}");
            ExitCode::FAILURE
        }
    }
}
