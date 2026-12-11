//! Where the cartridge keeps each table, as PRG offsets.
//!
//! Offsets are written as the documented file offsets (which include the
//! 16-byte header) through [`file`], so each constant can be checked
//! against the data map in the repository docs. CPU pointers are mapped
//! through the bank window the game reads them in ([`Window`]); decoders
//! follow pointers as the game does instead of assuming strides.

use crate::ines::HEADER_LEN;

/// The PRG offset of documented file offset `offset`.
#[must_use]
pub const fn file(offset: usize) -> usize {
    offset - HEADER_LEN
}

/// The file offset of PRG offset `prg` (for messages).
#[must_use]
pub const fn file_of(prg: usize) -> usize {
    prg + HEADER_LEN
}

/// A CPU address window mapped onto PRG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// First CPU address.
    pub cpu: u16,
    /// PRG offset it maps to.
    pub prg: usize,
    /// Window length.
    pub len: usize,
}

impl Window {
    /// The PRG offset of `ptr`, if it is in the window.
    #[must_use]
    pub fn prg_of(&self, ptr: u16) -> Option<usize> {
        let rel = usize::from(ptr.checked_sub(self.cpu)?);
        (rel < self.len).then_some(self.prg + rel)
    }

    /// The CPU address of PRG offset `prg`, if the window shows it.
    #[must_use]
    pub fn cpu_of(&self, prg: usize) -> Option<u16> {
        let rel = prg.checked_sub(self.prg).filter(|r| *r < self.len)?;
        u16::try_from(usize::from(self.cpu) + rel).ok()
    }
}

/// Banks 0-1 at `$8000`: team roster pointers, name pointers, name heap.
pub const NAMES_WINDOW: Window = Window {
    cpu: 0x8000,
    prg: 0,
    len: 0x4000,
};
/// Bank 1 at `$A000`: player attribute records.
pub const ATTRIBUTE_WINDOW: Window = Window {
    cpu: 0xA000,
    prg: 0x2000,
    len: 0x2000,
};
/// Bank 12 at `$A000`: team simulation blocks.
pub const SIM_WINDOW: Window = Window {
    cpu: 0xA000,
    prg: 0x18000,
    len: 0x2000,
};
/// Bank 25 at `$8000`: the schedule.
pub const SCHEDULE_WINDOW: Window = Window {
    cpu: 0x8000,
    prg: 0x32000,
    len: 0x2000,
};
/// Play script addresses the pools may hold (read at `$A000..=$BFFF`).
pub const SCRIPT_ADDRESSES: std::ops::RangeInclusive<u16> = 0xA000..=0xBFFF;

/// Team -> first name pointer of its roster (28 words).
pub const TEAM_ROSTERS: usize = file(0x10);
/// Name pointers: 840 records plus the heap-end sentinel.
pub const NAME_POINTERS: usize = file(0x48);
/// End of the shared name heap (exclusive).
pub const NAME_HEAP_END: usize = file(0x3010);
/// Team -> attribute block pointers (28 words, `$A000` window).
pub const ATTRIBUTE_POINTERS: usize = file(0x3DF87);
/// Where attribute blocks start.
pub const ATTRIBUTE_DATA: usize = file(0x3010);
/// Team -> simulation block pointers (28 words, `$A000` window).
pub const SIM_POINTERS: usize = file(0x18127);
/// Where simulation blocks start.
pub const SIM_DATA: usize = file(0x18163);
/// Bytes of one team's simulation block.
pub const SIM_BLOCK: usize = 0x30;
/// Offense preference codes (28 bytes).
pub const OFFENSE_PREFERENCE: usize = file(0x27526);
/// Playbooks (28 x 4 bytes of nibbles).
pub const PLAYBOOKS: usize = file(0x1D310);
/// Menu plays (64 x 24 bytes).
pub const MENU: usize = file(0x1D410);
/// Bytes of one menu play record.
pub const MENU_RECORD: usize = 24;
/// Defensive reaction ids (64 x 8 bytes).
pub const REACTIONS: usize = file(0x1DC10);
/// Computer boost table (17 x 5 bytes).
pub const COMPUTER_BOOST: usize = file(0x1DF10);
/// Offensive script pool: 11 player pointers per id.
pub const OFFENSE_POOL: usize = file(0x4410);
/// Defensive script pool: 256 ids of 11 player pointers.
pub const DEFENSE_POOL: usize = file(0x6010);
/// Bytes of one pool entry (11 words).
pub const POOL_ENTRY: usize = 22;
/// Ids in the defensive pool.
pub const DEFENSE_POOL_IDS: usize = 256;
/// Kick/punt returner nibbles: both copies the game reads.
pub const RETURNERS: [usize; 2] = [file(0x328D3), file(0x239D3)];
/// All-star entries (2 x 30 x (team, slot)).
pub const ALL_STARS: usize = file(0x32853);
/// Week -> first game pointers (17 words, schedule window).
pub const WEEK_POINTERS: usize = file(0x329A7);
/// Games per week (17 bytes).
pub const WEEK_COUNTS: usize = file(0x329C9);
/// First game (2 bytes each: away, home).
pub const GAMES: usize = file(0x329DB);
/// In-game uniforms (10 bytes per team).
pub const UNIFORMS: usize = file(0x2C2E4);
/// Cutscene uniforms (8 bytes per team).
pub const CUTSCENE_UNIFORMS: usize = file(0x342D8);
/// Division champion colors (5 bytes per team).
pub const DIVISION_CHAMP: usize = file(0x343E8);
/// Conference champion colors (4 bytes per team).
pub const CONFERENCE_CHAMP: usize = file(0x34494);
/// The team-id compare chain that picks each team's base formation.
pub const FORMATION_CODE: usize = file(0x21642);
/// The zero-page byte the formation chain reads the team id from.
pub const FORMATION_TEAM_ZP: u8 = 0x6E;
/// The zero-page byte the formation chain stores the code index to.
pub const FORMATION_RESULT_ZP: u8 = 0x8F;
/// Every copy of the four-digit year string.
pub const YEAR_SITES: [usize; 6] = [
    file(0xC4E4),
    file(0x1E128),
    file(0x1E28A),
    file(0x1E2BD),
    file(0x1F89B),
    file(0xC129),
];
/// Operand of the `LDA #imm` that sets the quarter length.
pub const QUARTER_LENGTH: usize = file(0x2224B);
/// Operand of the `LDX #imm` that sets the clock rate.
pub const CLOCK_RATE: usize = file(0x222A5);

/// 6502 opcodes the code-encoded fields are read through.
pub mod op {
    /// `LDA #imm`.
    pub const LDA_IMM: u8 = 0xA9;
    /// `LDX #imm`.
    pub const LDX_IMM: u8 = 0xA2;
    /// `LDY #imm`.
    pub const LDY_IMM: u8 = 0xA0;
    /// `LDA zp`.
    pub const LDA_ZP: u8 = 0xA5;
    /// `CMP #imm`.
    pub const CMP_IMM: u8 = 0xC9;
    /// `BEQ rel`.
    pub const BEQ: u8 = 0xF0;
    /// `DEY`.
    pub const DEY: u8 = 0x88;
    /// `STY zp`.
    pub const STY_ZP: u8 = 0x84;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_map_both_ways_and_refuse_outside() {
        assert_eq!(ATTRIBUTE_WINDOW.prg_of(0xB000), Some(ATTRIBUTE_DATA));
        assert_eq!(ATTRIBUTE_WINDOW.cpu_of(ATTRIBUTE_DATA), Some(0xB000));
        assert_eq!(ATTRIBUTE_WINDOW.prg_of(0x9FFF), None);
        assert_eq!(ATTRIBUTE_WINDOW.prg_of(0xC000), None);
        assert_eq!(NAMES_WINDOW.cpu_of(NAME_POINTERS), Some(0x8038));
        assert_eq!(SIM_WINDOW.cpu_of(SIM_DATA), Some(0xA153));
        assert_eq!(SCHEDULE_WINDOW.cpu_of(GAMES), Some(0x89CB));
        // The name pointer table (841 words) ends where the heap starts.
        assert_eq!(NAME_HEAP_END - (NAME_POINTERS + 841 * 2), 10_550);
    }
}
