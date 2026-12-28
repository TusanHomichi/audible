//! Headless end-to-end smoke check verifying pack mounting, 60 Hz deterministic
//! gameplay from verified power-on into live football, `256 x 240` NES PPU
//! rendering, and live Ricoh RP2A03 hardware audio synthesis.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use audible_audio::{LiveRp2a03Command, LiveRp2a03Session, OutputFilter, render_nsf_pcm};
use audible_core::{
    AudioEvent, FrameBuffer, GameScreen, GameSession, MatchPhase, MatchRules, MusicTrack,
    NES_HEIGHT, NES_WIDTH, Pad, StartStage, StartupCondition,
};
use kit_pack::source::RelPath;

use crate::league_load::{
    audible_reserved_roots, discover_default_catalog, invalid_installed_root_error,
    load_catalog_plan, load_pack_stack,
};
use crate::mod_runtime::{AudibleModRuntime, PackMatchRules};

/// Structured summary of a passing headless smoke check.
#[derive(Debug, Clone)]
pub struct SmokeSummary {
    /// Mounted pack display name.
    pub pack_name: String,
    /// Total 60 Hz frames stepped.
    pub frames_stepped: u64,
    /// Total audio events synthesized through `rp2a03`.
    pub audio_events: usize,
    /// Peak amplitude observed across rendered 48 kHz RP2A03 stereo PCM.
    pub audio_peak: f32,
    /// Number of non-black pixels in the final `256 x 240` NES frame.
    pub lit_pixels: usize,
    /// Non-fatal mod runtime warnings drained during the smoke run.
    pub runtime_warnings: Vec<String>,
}

impl SmokeSummary {
    /// Formats a concise multi-line report for CLI output.
    #[must_use]
    pub fn format_report(&self) -> String {
        format!(
            "smoke passed: pack='{}' frames={} frame_size={}x{} lit_pixels={} rp2a03_events={} rp2a03_peak={:.3}",
            self.pack_name,
            self.frames_stepped,
            NES_WIDTH,
            NES_HEIGHT,
            self.lit_pixels,
            self.audio_events,
            self.audio_peak,
        )
    }
}

/// Runs the end-to-end headless smoke check on `packs` (or the default discovered pack).
///
/// # Errors
///
/// Returns a diagnostic message if pack mounting, simulation, PPU rendering,
/// or RP2A03 audio synthesis fails any invariant.
pub fn run_pack_smoke(packs: &[PathBuf]) -> Result<SmokeSummary, String> {
    run_pack_smoke_with_dump(packs, None)
}

fn dump_frame(
    session: &GameSession,
    fb: &mut FrameBuffer,
    dump_dir: Option<&Path>,
    name: &str,
) -> Result<(), String> {
    let Some(dir) = dump_dir else {
        return Ok(());
    };
    session.render(fb);
    let img = kit_oracle::Rgb24::new(NES_WIDTH, NES_HEIGHT, fb.as_rgb24())
        .map_err(|e| format!("NES framebuffer invalid: {e}"))?;
    let ppm = kit_oracle::encode_ppm(img);
    let path = dir.join(format!("{name}.ppm"));
    fs::write(&path, ppm).map_err(|err| format!("{}: {err}", path.display()))
}

/// Runs the end-to-end headless smoke check and optionally dumps 256x240 PPM
/// screenshots of each major screen into `dump_dir`.
///
/// # Errors
///
/// Returns a diagnostic message if pack mounting, simulation, PPU rendering,
/// RP2A03 audio synthesis, or optional PPM writing fails.
pub fn run_pack_smoke_with_dump(
    packs: &[PathBuf],
    dump_dir: Option<&Path>,
) -> Result<SmokeSummary, String> {
    if let Some(dir) = dump_dir {
        fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    let loaded = if packs.is_empty() {
        let mut catalog = discover_default_catalog();
        if let Some(err) = invalid_installed_root_error(&catalog) {
            return Err(err);
        }
        let reserved = audible_reserved_roots();
        let plan = catalog.plan(&reserved, None, &[]);
        load_catalog_plan(&mut catalog, &plan)?
    } else {
        load_pack_stack(packs)?
    };
    let pack_name = loaded.league.pack_name.clone();
    // An imported retail pack must include and cleanly render `audio/soundtrack.nsf`.
    if let Some(ref retail) = loaded.league.retail {
        let rel = RelPath::parse("audio/soundtrack.nsf")
            .map_err(|err| format!("invalid soundtrack path: {err:?}"))?;
        let asset = loaded
            .content
            .asset(&rel)
            .ok_or_else(|| "retail pack is missing required audio/soundtrack.nsf".to_owned())?;
        let bytes = asset
            .read()
            .map_err(|err| format!("failed to read audio/soundtrack.nsf: {err}"))?;
        let song = Some(retail.nsf_track_for(MusicTrack::Title));
        let pcm = render_nsf_pcm(&bytes, song, OutputFilter::NesAnalog, 16_000)
            .map_err(|err| format!("mounted soundtrack.nsf failed to render: {err}"))?;
        let nsf_peak = pcm.samples().iter().fold(0.0_f32, |m, &s| m.max(s.abs()));
        if nsf_peak <= 0.02 {
            return Err(format!(
                "mounted soundtrack.nsf produced silent output (peak={nsf_peak})"
            ));
        }
    }
    let mut mod_runtime = AudibleModRuntime::from_content(&loaded.content, loaded.pack_grants)
        .map_err(|err| format!("mod runtime order graph failed: {err}"))?;
    mod_runtime
        .install_declared_rules(&loaded.rules)
        .map_err(|err| format!("failed to install declarative pack hooks/scripts: {err}"))?;
    let rules: Arc<dyn MatchRules> = Arc::new(
        PackMatchRules::new(Arc::new(loaded.rules)).with_shared_runtime(
            mod_runtime.shared_cpu_playcall(),
            mod_runtime.shared_rule_diagnostics(),
        ),
    );
    let mut session =
        GameSession::with_rules(loaded.league, StartupCondition::ValidExisting, rules);
    let mut apu = LiveRp2a03Session::new();
    let mut fb = FrameBuffer::new();
    let mut audio_events = 0usize;
    let mut audio_peak = 0.0_f32;
    let mut pcm_scratch = vec![0.0_f32; 800 * 2];

    let mut step_and_mix = |s: &mut GameSession, pad: Pad| -> Result<(), String> {
        s.step(pad);
        mod_runtime.on_tick(s);
        for ev in s.drain_audio_events() {
            audio_events += 1;
            match ev {
                AudioEvent::PlayMusic(t) => apu.apply(LiveRp2a03Command::PlayMusic(t)),
                AudioEvent::StopMusic => apu.apply(LiveRp2a03Command::StopMusic),
                AudioEvent::PlaySfx(c) => apu.apply(LiveRp2a03Command::PlaySfx(c)),
            }
        }
        apu.render_stereo(&mut pcm_scratch);
        if pcm_scratch.iter().any(|x| !x.is_finite()) {
            return Err("RP2A03 emitted non-finite audio sample".to_owned());
        }
        for &x in &pcm_scratch {
            audio_peak = audio_peak.max(x.abs());
        }
        Ok(())
    };

    // 1. Boot through verified StartMachine to the 4-choice main menu.
    let mut dumped_title = false;
    let mut guard = 0usize;
    while session.startup().stage() != StartStage::Menu {
        if !dumped_title && session.startup().stage() == StartStage::Title {
            dump_frame(&session, &mut fb, dump_dir, "01_title")?;
            dumped_title = true;
        }
        let pad = match session.startup().stage() {
            StartStage::Intro | StartStage::Title => {
                if session.frame().is_multiple_of(2) {
                    Pad::START
                } else {
                    Pad::EMPTY
                }
            }
            _ => Pad::EMPTY,
        };
        step_and_mix(&mut session, pad)?;
        guard += 1;
        if guard > 500 {
            return Err("startup failed to reach main menu within 500 frames".to_owned());
        }
    }
    dump_frame(&session, &mut fb, dump_dir, "02_main_menu")?;

    // 2. Select Preseason -> PreseasonMode -> PreseasonSelect -> Kickoff -> Live Play.
    step_and_mix(&mut session, Pad::A)?;
    if !matches!(session.screen(), GameScreen::PreseasonMode { .. }) {
        return Err("expected PreseasonMode after choosing menu row 0".to_owned());
    }
    dump_frame(&session, &mut fb, dump_dir, "03_preseason_mode")?;
    step_and_mix(&mut session, Pad::EMPTY)?;
    step_and_mix(&mut session, Pad::A)?;
    if !matches!(session.screen(), GameScreen::PreseasonSelect { .. }) {
        return Err("expected PreseasonSelect after confirming PreseasonMode".to_owned());
    }
    dump_frame(&session, &mut fb, dump_dir, "04_team_select")?;
    step_and_mix(&mut session, Pad::EMPTY)?;
    step_and_mix(&mut session, Pad::START)?;
    if !matches!(session.screen(), GameScreen::Match { .. }) {
        return Err("expected Match after confirming Preseason kickoff".to_owned());
    }
    dump_frame(&session, &mut fb, dump_dir, "05_coin_toss")?;

    let mut dumped_kickoff = false;
    let mut dumped_playbook = false;
    let mut dumped_live = false;
    for f in 0..720u32 {
        let phase_kind = match session.screen() {
            GameScreen::Match { state, .. } => match &state.phase {
                MatchPhase::KickoffMeter { .. } | MatchPhase::KickoffReturn { .. } => 1,
                MatchPhase::PlayCall { .. } => 2,
                MatchPhase::LivePlay { .. } => 3,
                _ => 0,
            },
            _ => 0,
        };
        if !dumped_kickoff && phase_kind == 1 {
            dump_frame(&session, &mut fb, dump_dir, "06_kickoff_field")?;
            dumped_kickoff = true;
        }
        if !dumped_playbook && phase_kind == 2 {
            dump_frame(&session, &mut fb, dump_dir, "07_playbook")?;
            dumped_playbook = true;
        }
        if !dumped_live && phase_kind == 3 {
            dump_frame(&session, &mut fb, dump_dir, "08_live_play")?;
            dumped_live = true;
        }
        let pad = if f % 30 == 0 { Pad::A } else { Pad::RIGHT };
        step_and_mix(&mut session, pad)?;
    }

    session.render(&mut fb);
    let lit_pixels = fb
        .as_rgb24()
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|&&px| px != [0, 0, 0])
        .count();

    if lit_pixels == 0 {
        return Err("final 256x240 NES frame was completely black".to_owned());
    }
    if audio_events == 0 || audio_peak <= 0.02 {
        return Err(format!(
            "RP2A03 audio failed to produce audible output (events={audio_events}, peak={audio_peak})"
        ));
    }

    let runtime_warnings = mod_runtime.drain_warnings();
    for warning in &runtime_warnings {
        eprintln!("smoke warning: {warning}");
    }

    Ok(SmokeSummary {
        pack_name,
        frames_stepped: session.frame(),
        audio_events,
        audio_peak,
        lit_pixels,
        runtime_warnings,
    })
}
