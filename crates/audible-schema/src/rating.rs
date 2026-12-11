//! The cartridge's rating ladder.
//!
//! Every player rating is a nibble (`0..=15`) that indexes a fixed 16-step
//! ladder: `6, 13, 19, 25, ..., 94, 100`, step `i` being `(i + 1) * 6.25`
//! rounded half up. The pack spells the ladder value, so a mod can only
//! write a value the cartridge can encode: anything off the ladder is
//! refused at mount ([`kit_pack::ty::Ty::Ladder`]) and by [`Rating`]'s
//! decoder.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Number of ladder steps (one nibble).
pub const STEPS: usize = 16;

const fn ladder() -> [u8; STEPS] {
    let mut out = [0; STEPS];
    let mut i = 0;
    while i < STEPS {
        // (i + 1) * 6.25, rounded half up, in integers.
        out[i] = (((i + 1) * 25 + 2) / 4) as u8;
        i += 1;
    }
    out
}

/// The ladder values, lowest first.
pub const LADDER: [u8; STEPS] = ladder();

/// One step of the rating ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rating(u8);

impl Rating {
    /// The step stored in `nibble`, if it is one (`0..=15`).
    #[must_use]
    pub const fn from_nibble(nibble: u8) -> Option<Self> {
        if (nibble as usize) < STEPS {
            Some(Self(nibble))
        } else {
            None
        }
    }

    /// The step whose ladder value is `value`, if any.
    #[must_use]
    pub fn from_value(value: u8) -> Option<Self> {
        LADDER
            .iter()
            .position(|v| *v == value)
            .and_then(|i| u8::try_from(i).ok())
            .map(Self)
    }

    /// The nibble the cartridge stores.
    #[must_use]
    pub const fn nibble(self) -> u8 {
        self.0
    }

    /// The ladder value a pack spells.
    #[must_use]
    pub const fn value(self) -> u8 {
        LADDER[self.0 as usize]
    }
}

impl Serialize for Rating {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u8(self.value())
    }
}

impl<'de> Deserialize<'de> for Rating {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = u8::deserialize(d)?;
        Self::from_value(value).ok_or_else(|| {
            serde::de::Error::custom(format!("{value} is not on the rating ladder {LADDER:?}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ladder_is_the_documented_sixteen_steps() {
        assert_eq!(
            LADDER,
            [
                6, 13, 19, 25, 31, 38, 44, 50, 56, 63, 69, 75, 81, 88, 94, 100
            ]
        );
    }

    #[test]
    fn every_nibble_round_trips_and_off_ladder_values_fail() {
        for n in 0..16 {
            let r = Rating::from_nibble(n).expect("a nibble");
            assert_eq!(Rating::from_value(r.value()), Some(r));
            assert_eq!(serde_json::to_value(r).expect("json"), r.value());
        }
        assert_eq!(Rating::from_nibble(16), None);
        assert_eq!(Rating::from_value(7), None);
        assert!(serde_json::from_value::<Rating>(serde_json::json!(50)).is_ok());
        let err = serde_json::from_value::<Rating>(serde_json::json!(51)).expect_err("off ladder");
        assert!(err.to_string().contains("not on the rating ladder"));
    }
}
