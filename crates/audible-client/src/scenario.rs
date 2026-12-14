//! Reusable synthetic input/readback diagnostic scenarios for Audible's startup
//! clock.
//!
//! Uses only original synthetic save images (`"SYNTH01"`) and synthetic keyboard
//! input scripts; zero cartridge data or private assets.

use audible_core::{
    CHOICE_COUNT, ClockStep, INTRO_SKIP_ACCEPT_OFFSET, INTRO_SKIP_TRANSITION_FRAMES,
    POWER_ON_STALL_FRAMES, Pad, SAVE_CHECKSUM_RANGE, SAVE_HEADER_RANGE, SAVE_PROTECTED_SPANS,
    SAVE_RAM_LEN, SaveClassifier, StartEvent, StartStage, StartStep, StartupCondition,
    TITLE_LOCKOUT_TICKS, TITLE_TO_MENU_FRAMES, TITLE_TO_MENU_STALL_OFFSETS,
};
use audible_verify::Observation;
use bevy::prelude::KeyCode;
use kit_bevy_host::AdapterReceipt;

use crate::probe::ProbeTelemetry;
use crate::{
    ClientError, InertStartupHost, KeyBindings, StartupDriver, StartupHostState,
    StartupOffscreenHost,
};

const SYNTHETIC_HEADER: [u8; 7] = *b"SYNTH01";
const SYNTHETIC_BIAS: u16 = 0x1234;

/// Diagnostic execution backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagnosticMode {
    /// GPU-free Bevy `InputPlugin` + `TimePlugin` + `KeyboardEdgeFeeder` host.
    Inert,
    /// Headless software-Vulkan (lavapipe) offscreen GPU host on `kit-bevy-host`.
    SoftwareVulkan,
}

/// Configuration for [`run_diagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DiagnosticOptions {
    /// Execution backend (GPU-free inert or software-Vulkan offscreen).
    pub mode: DiagnosticMode,
    /// Synthetic startup save condition to classify at power-on.
    pub condition: StartupCondition,
    /// Target four-choice menu row (`0..CHOICE_COUNT`) to select before exiting.
    pub choice: u8,
}

impl Default for DiagnosticOptions {
    fn default() -> Self {
        Self {
            mode: DiagnosticMode::Inert,
            condition: StartupCondition::ValidExisting,
            choice: 2,
        }
    }
}

/// Verified probe checkpoint recorded during [`run_diagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CheckpointRecord {
    /// Short checkpoint identifier (e.g. `"pre_tick"`, `"menu_entered"`).
    pub label: &'static str,
    /// Full host frame counter at this checkpoint.
    pub host_frame: u64,
    /// Full polled tick counter at this checkpoint.
    pub polled_ticks: u64,
    /// Decoded and observation-verified telemetry from the captured RGB24 probe.
    pub telemetry: ProbeTelemetry,
}

/// Structured result of a full synthetic startup input/readback diagnostic run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticReport {
    /// Mode used for the run.
    pub mode: DiagnosticMode,
    /// Classified startup condition.
    pub condition: StartupCondition,
    /// Confirmed menu choice index (`0..CHOICE_COUNT`).
    pub choice: u8,
    /// Verified GPU adapter receipt when running in [`DiagnosticMode::SoftwareVulkan`].
    pub adapter: Option<AdapterReceipt>,
    /// Ordered probe checkpoints verified via exact RGB24 and [`Observation::first_mismatch`].
    pub checkpoints: Vec<CheckpointRecord>,
    /// Final startup stage (expected [`StartStage::Selected`]).
    pub final_stage: StartStage,
    /// Final [`Observation`] projected from `audible_verify`.
    pub final_observation: Observation,
    /// Final host frame counter.
    pub final_host_frame: u64,
    /// Final polled tick counter.
    pub final_polled_ticks: u64,
    /// Final captured `24 x 16` packed RGB24 telemetry probe.
    pub final_rgb24: Vec<u8>,
}

/// Returns an original synthetic [`SaveClassifier`] (zero cartridge bytes).
#[must_use]
pub const fn synthetic_classifier() -> SaveClassifier {
    SaveClassifier::new(SYNTHETIC_HEADER, SYNTHETIC_BIAS)
}

fn synthetic_valid_save() -> [u8; SAVE_RAM_LEN] {
    let mut sram = [0u8; SAVE_RAM_LEN];
    sram[SAVE_HEADER_RANGE].copy_from_slice(&SYNTHETIC_HEADER);
    sram[SAVE_PROTECTED_SPANS[0].start] = 0x11;
    sram[SAVE_PROTECTED_SPANS[1].start] = 0x22;
    let mut sum = SYNTHETIC_BIAS;
    for span in SAVE_PROTECTED_SPANS {
        for &byte in &sram[span] {
            sum = sum.wrapping_add(u16::from(byte));
        }
    }
    sram[SAVE_CHECKSUM_RANGE].copy_from_slice(&sum.to_le_bytes());
    sram
}

/// Builds an optional 8,192-byte synthetic save image classifying to `condition`
/// under [`synthetic_classifier`].
#[must_use]
pub fn synthetic_save(condition: StartupCondition) -> Option<[u8; SAVE_RAM_LEN]> {
    match condition {
        StartupCondition::InitialOrBadHeader => None,
        StartupCondition::ValidExisting => Some(synthetic_valid_save()),
        StartupCondition::CorruptedPayload => {
            let mut sram = synthetic_valid_save();
            sram[SAVE_PROTECTED_SPANS[0].start] ^= 0x01;
            Some(sram)
        }
    }
}

/// Drives any [`StartupDriver`] from power-on through boot, intro skip, title
/// confirmation, and title-to-menu entry using ordinary keyboard presses,
/// invoking `on_checkpoint` at key transition boundaries.
///
/// Injects a single-frame `Start` press on power-on stall frame 3 to prove
/// unpolled stalls drop keyboard input.
///
/// # Errors
///
/// Propagates any [`ClientError`] from stepping or `on_checkpoint`.
pub fn drive_to_menu<H, F>(host: &mut H, mut on_checkpoint: F) -> Result<StartStep, ClientError>
where
    H: StartupDriver,
    F: FnMut(&mut H, &'static str) -> Result<(), ClientError>,
{
    let start_key = host.state().bindings().start;
    for frame in 1..=POWER_ON_STALL_FRAMES {
        let keys: &[KeyCode] = if frame == 3 { &[start_key] } else { &[] };
        let step = host.step_keys(keys)?;
        debug_assert_eq!(step.sample.step, ClockStep::Stall);
        debug_assert_eq!(step.sample.nmi_clock, 0);
        debug_assert_eq!(step.sample.held, Pad::EMPTY);
    }
    on_checkpoint(host, "power_on_done")?;

    let boot_polls = host
        .state()
        .machine()
        .startup_condition()
        .boot_polled_ticks();
    for _ in 0..boot_polls {
        let step = host.step_keys(&[])?;
        debug_assert_eq!(step.sample.step, ClockStep::Poll);
    }
    let boot_done = host.step_keys(&[])?;
    debug_assert_eq!(boot_done.sample.step, ClockStep::Stall);
    debug_assert_eq!(boot_done.event, StartEvent::BootCompleted);
    on_checkpoint(host, "boot_done")?;

    for _ in 1..INTRO_SKIP_ACCEPT_OFFSET {
        host.step_keys(&[])?;
    }
    let skipped = host.step_keys(&[start_key])?;
    debug_assert_eq!(skipped.event, StartEvent::IntroSkipped);
    on_checkpoint(host, "intro_skipped")?;

    let mut title = skipped;
    for _ in 0..INTRO_SKIP_TRANSITION_FRAMES {
        title = host.step_keys(&[])?;
    }
    debug_assert_eq!(title.event, StartEvent::TitleEntered);

    for _ in 0..TITLE_LOCKOUT_TICKS {
        host.step_keys(&[])?;
    }
    let confirmed = host.step_keys(&[start_key])?;
    debug_assert_eq!(confirmed.event, StartEvent::TitleConfirmed);
    on_checkpoint(host, "title_confirmed")?;

    let mut last = confirmed;
    for offset in 1..=TITLE_TO_MENU_FRAMES {
        last = host.step_keys(&[])?;
        if TITLE_TO_MENU_STALL_OFFSETS.contains(&offset) {
            debug_assert_eq!(last.sample.step, ClockStep::Stall);
        }
    }
    debug_assert_eq!(last.event, StartEvent::MenuEntered);
    on_checkpoint(host, "menu_entered")?;
    Ok(last)
}

/// Runs a full synthetic startup input and telemetry-probe diagnostic session,
/// verifying exact RGB24 probes and [`Observation::first_mismatch`] at every
/// checkpoint from pre-tick through menu exit.
///
/// # Errors
///
/// Returns [`ClientError`] on invalid choice, host/adapter error, startup error,
/// pixel mismatch, probe decode error, or observation mismatch.
pub fn run_diagnostic(options: DiagnosticOptions) -> Result<DiagnosticReport, ClientError> {
    if options.choice >= CHOICE_COUNT {
        return Err(ClientError::InvalidChoice {
            choice: options.choice,
            count: CHOICE_COUNT,
        });
    }

    let classifier = synthetic_classifier();
    let save = synthetic_save(options.condition);
    let state = StartupHostState::from_save(
        save.as_ref().map(|bytes| bytes.as_slice()),
        &classifier,
        KeyBindings::default(),
    )?;

    match options.mode {
        DiagnosticMode::Inert => {
            let mut host = InertStartupHost::new(state);
            run_on_driver(&mut host, options, None)
        }
        DiagnosticMode::SoftwareVulkan => {
            let mut host = StartupOffscreenHost::software_vulkan(state)?;
            let receipt = host.adapter_receipt().clone();
            host.prepare()?;
            run_on_driver(&mut host, options, Some(receipt))
        }
    }
}

fn run_on_driver<H: StartupDriver>(
    host: &mut H,
    options: DiagnosticOptions,
    adapter: Option<AdapterReceipt>,
) -> Result<DiagnosticReport, ClientError> {
    let mut checkpoints = Vec::with_capacity(8);

    let record = |host: &mut H,
                  label: &'static str,
                  out: &mut Vec<CheckpointRecord>|
     -> Result<Vec<u8>, ClientError> {
        let (rgb24, telemetry) = host.verify_probe()?;
        let clock = host.state().machine().clock();
        out.push(CheckpointRecord {
            label,
            host_frame: clock.host_frame(),
            polled_ticks: clock.polled_ticks(),
            telemetry,
        });
        Ok(rgb24)
    };

    record(host, "pre_tick", &mut checkpoints)?;
    drive_to_menu(host, |driver, label| {
        record(driver, label, &mut checkpoints).map(|_| ())
    })?;

    let bindings = host.state().bindings();
    for step_idx in 0..options.choice {
        host.step_keys(&[bindings.down])?;
        if step_idx + 1 == options.choice {
            record(host, "cursor_moved", &mut checkpoints)?;
        }
        host.step_keys(&[])?;
    }

    host.step_keys(&[bindings.a])?;
    let final_rgb24 = record(host, "menu_exited", &mut checkpoints)?;
    let machine = host.state().machine();
    let clock = machine.clock();

    Ok(DiagnosticReport {
        mode: options.mode,
        condition: machine.startup_condition(),
        choice: options.choice,
        adapter,
        checkpoints,
        final_stage: machine.stage(),
        final_observation: host.state().observation(),
        final_host_frame: clock.host_frame(),
        final_polled_ticks: clock.polled_ticks(),
        final_rgb24,
    })
}
