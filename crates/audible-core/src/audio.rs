//! Audio cue identifiers emitted by [`crate::game::GameSession`] for the
//! Ricoh RP2A03 audio synthesizer (`audible-audio`).

/// Looping or fanfare music tracks driven by the NES RP2A03 audio engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MusicTrack {
    /// Opening title screen stadium fanfare.
    Title,
    /// Main menu / matchup / season / team-data browser groove.
    Menu,
    /// Playbook selection pre-snap tension theme.
    PlayCall,
    /// Live on-field football action theme.
    OnField,
    /// Touchdown celebration fanfare.
    Touchdown,
    /// Interception / fumble turnover sting.
    Turnover,
    /// Halftime / intermission march.
    Halftime,
    /// Final whistle postgame theme.
    PostGame,
}

impl MusicTrack {
    /// Canonical lowercase pack asset stem under `audio/music/<stem>.*`.
    #[must_use]
    pub const fn asset_stem(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Menu => "menu",
            Self::PlayCall => "play_call",
            Self::OnField => "on_field",
            Self::Touchdown => "touchdown",
            Self::Turnover => "turnover",
            Self::Halftime => "halftime",
            Self::PostGame => "post_game",
        }
    }

    /// Every music track variant in deterministic order.
    pub const ALL: [Self; 8] = [
        Self::Title,
        Self::Menu,
        Self::PlayCall,
        Self::OnField,
        Self::Touchdown,
        Self::Turnover,
        Self::Halftime,
        Self::PostGame,
    ];
}

/// One-shot sound effects triggered by menus and on-field football events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SfxCue {
    /// Menu cursor movement blip.
    CursorMove,
    /// Menu selection confirm chime.
    Confirm,
    /// Invalid action / menu cancel buzz.
    Cancel,
    /// Referee kickoff / play-dead whistle.
    Whistle,
    /// Quarterback snap / hike bark.
    Hike,
    /// Forward pass throw whoosh.
    PassThrow,
    /// Completed pass catch chirp.
    Catch,
    /// Incomplete pass / deflected ball thud.
    Incomplete,
    /// Defender tackle impact noise burst.
    Tackle,
    /// Ball carrier stiff-arm / broken tackle pop.
    BreakTackle,
    /// First down / chains moved arpeggio.
    FirstDown,
    /// Kickoff / punt / field-goal boot thump.
    Kick,
    /// Touchdown / big play crowd roar.
    CrowdCheer,
    /// End-of-quarter horn.
    QuarterEnd,
}

impl SfxCue {
    /// Canonical lowercase pack asset stem under `audio/sfx/<stem>.*`.
    #[must_use]
    pub const fn asset_stem(self) -> &'static str {
        match self {
            Self::CursorMove => "cursor",
            Self::Confirm => "confirm",
            Self::Cancel => "cancel",
            Self::Whistle => "whistle",
            Self::Hike => "hike",
            Self::PassThrow => "pass_throw",
            Self::Catch => "catch",
            Self::Incomplete => "incomplete",
            Self::Tackle => "tackle",
            Self::BreakTackle => "break_tackle",
            Self::FirstDown => "first_down",
            Self::Kick => "kick",
            Self::CrowdCheer => "crowd_cheer",
            Self::QuarterEnd => "quarter_end",
        }
    }

    /// Every SFX cue variant in deterministic order.
    pub const ALL: [Self; 14] = [
        Self::CursorMove,
        Self::Confirm,
        Self::Cancel,
        Self::Whistle,
        Self::Hike,
        Self::PassThrow,
        Self::Catch,
        Self::Incomplete,
        Self::Tackle,
        Self::BreakTackle,
        Self::FirstDown,
        Self::Kick,
        Self::CrowdCheer,
        Self::QuarterEnd,
    ];
}

/// Ordered audio command emitted by the Bevy-free simulation core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioEvent {
    /// Start or switch to a looping music track.
    PlayMusic(MusicTrack),
    /// Silence active music playback.
    StopMusic,
    /// Trigger a one-shot sound effect.
    PlaySfx(SfxCue),
}

/// First memory-mapped RP2A03 APU register address (`$4000`).
pub const APU_REG_START: u16 = 0x4000;

/// Last memory-mapped RP2A03 APU register address (`$4017`).
pub const APU_REG_END: u16 = 0x4017;

/// Single CPU write to a Ricoh RP2A03 APU register (`$4000..=$4013`, `$4015`,
/// or `$4017`; excludes OAM DMA `$4014` and controller strobe `$4016`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ApuWrite {
    /// 16-bit CPU bus address of the APU register.
    pub addr: u16,
    /// 8-bit value written to `addr`.
    pub value: u8,
}

impl ApuWrite {
    /// Returns `true` if `addr` is a writable RP2A03 APU register
    /// (`$4000..=$4013`, `$4015`, or `$4017`).
    #[must_use]
    pub const fn is_apu_register(addr: u16) -> bool {
        (addr >= APU_REG_START && addr <= 0x4013) || addr == 0x4015 || addr == APU_REG_END
    }

    /// Creates an [`ApuWrite`] if `addr` is a valid RP2A03 APU register.
    #[must_use]
    pub const fn new(addr: u16, value: u8) -> Option<Self> {
        if Self::is_apu_register(addr) {
            Some(Self { addr, value })
        } else {
            None
        }
    }
}
