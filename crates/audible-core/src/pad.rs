//! Strongly typed 8-button NES controller state in MSB-first serial shift order.

use std::fmt;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, BitXor, BitXorAssign, Not};

/// Standard 8-button NES controller bitmask in MSB-first serial shift order.
///
/// The bit layout matches the serial byte read from bit 7 down to bit 0:
///
/// - `0x80`: [`Pad::A`]
/// - `0x40`: [`Pad::B`]
/// - `0x20`: [`Pad::SELECT`]
/// - `0x10`: [`Pad::START`]
/// - `0x08`: [`Pad::UP`]
/// - `0x04`: [`Pad::DOWN`]
/// - `0x02`: [`Pad::LEFT`]
/// - `0x01`: [`Pad::RIGHT`]
///
/// Use [`Pad::from_lsb_bits`] and [`Pad::to_lsb_bits`] to convert to and from
/// LSB-first (`A = 0x01` .. `Right = 0x80`) representations via `reverse_bits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Pad(u8);

impl Pad {
    /// No buttons pressed (`0x00`).
    pub const EMPTY: Self = Self(0x00);
    /// `A` button (`0x80`).
    pub const A: Self = Self(0x80);
    /// `B` button (`0x40`).
    pub const B: Self = Self(0x40);
    /// `Select` button (`0x20`).
    pub const SELECT: Self = Self(0x20);
    /// `Start` button (`0x10`).
    pub const START: Self = Self(0x10);
    /// `Up` directional button (`0x08`).
    pub const UP: Self = Self(0x08);
    /// `Down` directional button (`0x04`).
    pub const DOWN: Self = Self(0x04);
    /// `Left` directional button (`0x02`).
    pub const LEFT: Self = Self(0x02);
    /// `Right` directional button (`0x01`).
    pub const RIGHT: Self = Self(0x01);

    /// Constructs a [`Pad`] from MSB-first serial shift bits (`0x80 = A` .. `0x01 = Right`).
    #[must_use]
    pub const fn from_serial_bits(bits: u8) -> Self {
        Self(bits)
    }

    /// Returns the raw MSB-first serial shift bits (`0x80 = A` .. `0x01 = Right`).
    #[must_use]
    pub const fn to_serial_bits(self) -> u8 {
        self.0
    }

    /// Constructs a [`Pad`] from LSB-first bits (`0x01 = A` .. `0x80 = Right`).
    #[must_use]
    pub const fn from_lsb_bits(bits: u8) -> Self {
        Self(bits.reverse_bits())
    }

    /// Returns the LSB-first bit representation (`0x01 = A` .. `0x80 = Right`).
    #[must_use]
    pub const fn to_lsb_bits(self) -> u8 {
        self.0.reverse_bits()
    }

    /// Returns `true` when no buttons are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns the number of buttons set in this mask.
    #[must_use]
    pub const fn count(self) -> u32 {
        self.0.count_ones()
    }

    /// Returns `true` if every button in `mask` is set in `self`.
    #[must_use]
    pub const fn contains(self, mask: Self) -> bool {
        (self.0 & mask.0) == mask.0
    }

    /// Returns `true` if any button in `mask` is set in `self`.
    #[must_use]
    pub const fn intersects(self, mask: Self) -> bool {
        (self.0 & mask.0) != 0
    }

    /// Returns the union of `self` and `other`.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns the intersection of `self` and `other`.
    #[must_use]
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Returns buttons set in `self` that are not set in `other`.
    #[must_use]
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Returns `true` if opposite directional buttons (`Up|Down` or `Left|Right`)
    /// are set simultaneously.
    #[must_use]
    pub const fn has_opposite_dpad(self) -> bool {
        self.contains(Self::UP.union(Self::DOWN)) || self.contains(Self::LEFT.union(Self::RIGHT))
    }

    /// Computes newly pressed rising-edge buttons relative to `previous`
    /// (`self & !previous`).
    #[must_use]
    pub const fn rising_edge_from(self, previous: Self) -> Self {
        Self(self.0 & !previous.0)
    }
}

impl BitOr for Pad {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Pad {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for Pad {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for Pad {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

impl BitXor for Pad {
    type Output = Self;

    fn bitxor(self, rhs: Self) -> Self::Output {
        Self(self.0 ^ rhs.0)
    }
}

impl BitXorAssign for Pad {
    fn bitxor_assign(&mut self, rhs: Self) {
        self.0 ^= rhs.0;
    }
}

impl Not for Pad {
    type Output = Self;

    fn not(self) -> Self::Output {
        Self(!self.0)
    }
}

impl fmt::Display for Pad {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const NAMES: [(Pad, &str); 8] = [
            (Pad::A, "A"),
            (Pad::B, "B"),
            (Pad::SELECT, "Select"),
            (Pad::START, "Start"),
            (Pad::UP, "Up"),
            (Pad::DOWN, "Down"),
            (Pad::LEFT, "Left"),
            (Pad::RIGHT, "Right"),
        ];

        if self.is_empty() {
            return f.write_str("Empty");
        }
        let mut first = true;
        for (bit, name) in NAMES {
            if self.contains(bit) {
                if !first {
                    f.write_str("|")?;
                }
                f.write_str(name)?;
                first = false;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Pad;

    #[test]
    fn serial_and_lsb_bit_order_round_trip() {
        let cases = [
            (Pad::A, 0x80u8, 0x01u8, "A"),
            (Pad::B, 0x40, 0x02, "B"),
            (Pad::SELECT, 0x20, 0x04, "Select"),
            (Pad::START, 0x10, 0x08, "Start"),
            (Pad::UP, 0x08, 0x10, "Up"),
            (Pad::DOWN, 0x04, 0x20, "Down"),
            (Pad::LEFT, 0x02, 0x40, "Left"),
            (Pad::RIGHT, 0x01, 0x80, "Right"),
        ];

        for (pad, serial, lsb, label) in cases {
            assert_eq!(pad.to_serial_bits(), serial);
            assert_eq!(Pad::from_serial_bits(serial), pad);
            assert_eq!(pad.to_lsb_bits(), lsb);
            assert_eq!(Pad::from_lsb_bits(lsb), pad);
            assert_eq!(pad.count(), 1);
            assert!(!pad.is_empty());
            assert_eq!(pad.to_string(), label);
        }

        assert_eq!(Pad::EMPTY.to_serial_bits(), 0);
        assert_eq!(Pad::EMPTY.to_lsb_bits(), 0);
        assert!(Pad::EMPTY.is_empty());
        assert_eq!(Pad::EMPTY.to_string(), "Empty");
    }

    #[test]
    fn chords_and_rising_edge_operations() {
        let chord = Pad::UP | Pad::LEFT;
        assert_eq!(chord.to_serial_bits(), 0x0A);
        assert_eq!(chord.to_lsb_bits(), 0x50);
        assert_eq!(chord.count(), 2);
        assert!(chord.contains(Pad::UP));
        assert!(chord.contains(Pad::LEFT));
        assert!(chord.intersects(Pad::UP | Pad::DOWN));
        assert!(!chord.contains(Pad::DOWN));
        assert_eq!(chord.to_string(), "Up|Left");

        assert_eq!(chord.rising_edge_from(Pad::UP), Pad::LEFT);
        assert_eq!(Pad::LEFT.rising_edge_from(chord), Pad::EMPTY);
        assert_eq!(
            (Pad::DOWN | Pad::RIGHT).rising_edge_from(Pad::LEFT),
            Pad::DOWN | Pad::RIGHT
        );
    }

    #[test]
    fn opposite_dpad_detection_covers_all_16_dpad_masks() {
        for bits in 0..=0x0Fu8 {
            let pad = Pad::from_serial_bits(bits);
            let expected = (bits & 0x0C == 0x0C) || (bits & 0x03 == 0x03);
            assert_eq!(pad.has_opposite_dpad(), expected, "bits={bits:#04x}");
            assert_eq!(
                (pad | Pad::A | Pad::START).has_opposite_dpad(),
                expected,
                "with face buttons bits={bits:#04x}"
            );
        }
    }
}
