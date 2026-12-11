//! Roster slots and the record schema each slot fixes.
//!
//! A team has 30 fixed slots and the slot index is the player's identity:
//! there are no player ids. Which fields a player has depends on the slot's
//! class, never on a tag in the data, so a player cannot change class by
//! being written into another slot (that would be lossy).

/// Slots per team.
pub const SLOTS: usize = 30;

/// Slot labels in slot order.
pub const SLOT_LABELS: [&str; SLOTS] = [
    "QB1", "QB2", "RB1", "RB2", "RB3", "RB4", "WR1", "WR2", "WR3", "WR4", "TE1", "TE2", "C", "LG",
    "RG", "LT", "RT", "RE", "NT", "LE", "ROLB", "RILB", "LILB", "LOLB", "RCB", "LCB", "FS", "SS",
    "K", "P",
];

/// The record schema of a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PositionClass {
    /// Quarterbacks: passing ratings and three sim values.
    Quarterback,
    /// Running backs, receivers and tight ends: ball control, receiving.
    Skill,
    /// Offensive linemen: the four base ratings only, no sim data.
    Lineman,
    /// Defenders: interceptions, quickness, pass rush and coverage sim.
    Defender,
    /// Kicker and punter: kicking ratings and one sim nibble.
    Kicker,
}

impl PositionClass {
    /// Every class with its slot range, in slot order.
    pub const RANGES: [(Self, usize, usize); 5] = [
        (Self::Quarterback, 0, 1),
        (Self::Skill, 2, 11),
        (Self::Lineman, 12, 16),
        (Self::Defender, 17, 27),
        (Self::Kicker, 28, 29),
    ];

    /// The class of `slot`, if it is one.
    #[must_use]
    pub fn of_slot(slot: usize) -> Option<Self> {
        Self::RANGES
            .iter()
            .find(|(_, first, last)| (*first..=*last).contains(&slot))
            .map(|(class, ..)| *class)
    }

    /// Bytes of the slot's attribute record (ratings and face).
    #[must_use]
    pub const fn attribute_bytes(self) -> usize {
        match self {
            Self::Quarterback => 5,
            Self::Lineman => 3,
            Self::Skill | Self::Defender | Self::Kicker => 4,
        }
    }
}

/// The highest slot a kick or punt returner can name (a nibble).
pub const MAX_RETURNER_SLOT: u8 = 15;

/// The slots that are offensive players with simulation bytes (QB1..TE2).
pub const OFFENSE_SIM_SLOTS: usize = 12;

/// First defender slot.
pub const FIRST_DEFENDER: usize = 17;

/// Defender slots.
pub const DEFENDERS: usize = 11;

/// Kicker slot.
pub const KICKER: usize = 28;

/// Punter slot.
pub const PUNTER: usize = 29;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_cover_every_slot_once_and_records_fill_the_team_stride() {
        let mut bytes = 0;
        for slot in 0..SLOTS {
            bytes += PositionClass::of_slot(slot)
                .expect("covered")
                .attribute_bytes();
        }
        assert_eq!(PositionClass::of_slot(SLOTS), None);
        // The documented per-team attribute stride, 0x75.
        assert_eq!(bytes, 0x75);
        assert_eq!(SLOT_LABELS[KICKER], "K");
        assert_eq!(SLOT_LABELS[PUNTER], "P");
        assert_eq!(
            PositionClass::of_slot(FIRST_DEFENDER),
            Some(PositionClass::Defender)
        );
        assert_eq!(
            PositionClass::of_slot(FIRST_DEFENDER + DEFENDERS - 1),
            Some(PositionClass::Defender)
        );
        assert_eq!(
            PositionClass::of_slot(OFFENSE_SIM_SLOTS - 1),
            Some(PositionClass::Skill)
        );
    }
}
